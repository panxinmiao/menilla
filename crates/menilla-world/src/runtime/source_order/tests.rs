use super::*;
use menilla_assets::{
    source_order_metadata::set_no_depth_fill, surface_material::WowSurfaceMaterial,
};
use myth::scene::{BehaviorMetadata, BehaviorOwner};

fn accepted_draw(scene: &Scene, node: NodeHandle) -> TransparentOrderDraw {
    let mesh = scene.mesh(node).unwrap();
    TransparentOrderDraw {
        draw: TransparentDrawIdentity {
            node,
            geometry: mesh.geometry,
            material: mesh.material,
        },
        alpha_mode: AlphaMode::Blend,
        transparent_sort_bias: None,
    }
}

#[test]
fn frozen_anchor_follows_reparenting_and_keeps_the_earlier_pose() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let mut model = |name, z| {
        let root = scene.add_node(Node::new());
        scene.edit_node(root).set_position(0., 0., z);
        let mut meta = BehaviorMetadata::new(name);
        meta.owner = BehaviorOwner::Node(root);
        scene
            .add_behavior(
                meta,
                Bindings::new(
                    root,
                    vec![Batch {
                        node: root,
                        order: BatchOrder::default(),
                        pivot: Vec3::ZERO,
                        instance: 0,
                        primes_depth: false,
                    }],
                ),
            )
            .unwrap();
        root
    };
    let outer = model("outer", -10.);
    let inner = model("inner", -2.);
    let socket = scene.add_node(Node::new());
    scene.attach(inner, socket);
    let mut order = SourceOrder::default();
    order.prepare_scene(&mut scene, &assets);
    let row = order.catalog.rows_by_node[&inner][0];
    let anchor = order.catalog.batches[row].anchor;
    let freeze = |order: &SourceOrder, scene: &mut Scene| {
        order
            .freeze(&scene.publish_frame(), Affine3A::IDENTITY)
            .unwrap()
    };
    let original = freeze(&order, &mut scene);
    // Parentage changes after prepare, without changing any sort metadata.
    scene.attach(socket, outer);
    let late = freeze(&order, &mut scene);
    assert_eq!(late.anchors[anchor].unwrap().position.z, -10.);
    order.prepare_scene(&mut scene, &assets);
    let linked = freeze(&order, &mut scene);
    assert_eq!(linked.anchors[anchor].unwrap().position.z, -10.);
    scene.edit_node(outer).set_position(0., 0., -16.);
    order.prepare_scene(&mut scene, &assets);
    let moved = freeze(&order, &mut scene);
    assert_eq!(moved.anchors[anchor].unwrap().position.z, -16.);
    assert_eq!(original.anchors[anchor].unwrap().position.z, -2.);
    assert_eq!(linked.anchors[anchor].unwrap().position.z, -10.);

    // The outer model's own hidden batch drops out, but the visible child's
    // key must continue to use the outer model's current pose.
    scene.edit_node(outer).set_visible(false);
    order.prepare_scene(&mut scene, &assets);
    let hidden_parent = freeze(&order, &mut scene);
    assert_eq!(hidden_parent.sampled_anchor_count(), 1);
    assert_eq!(hidden_parent.anchors[anchor].unwrap().position.z, -16.);

    scene.edit_node(inner).set_visible(false);
    order.prepare_scene(&mut scene, &assets);
    let hidden = freeze(&order, &mut scene);
    assert_eq!(hidden.sampled_anchor_count(), 0);
    // Showing a leaf after prepare must remain legal for this publication.
    scene.edit_node(inner).set_visible(true);
    let late_show = freeze(&order, &mut scene);
    assert_eq!(late_show.anchors[anchor].unwrap().position.z, -16.);
    assert!(hidden.anchors[anchor].is_none());
}

#[test]
fn frozen_view_orders_only_sealed_draws_and_survives_later_source_edits() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let geometry = assets.geometries.add(Geometry::new_plane(1., 1.));
    let surface = WowSurfaceMaterial::default();
    surface.set_instance(Vec4::new(1., 1., 1., 0.5));
    surface.settings_mut().alpha_mode = AlphaMode::Blend;
    let material = assets.materials.add(Material::new_custom(surface));
    let mut add_batch = |name: &str, depth: f32, primes_depth: bool| {
        let root = scene.add_node(Node::new());
        scene.edit_node(root).set_position(0., 0., depth);
        let node = scene.add_mesh_to_parent(Mesh::new(geometry, material), root);
        let mut metadata = BehaviorMetadata::new(name);
        metadata.owner = BehaviorOwner::Node(root);
        scene
            .add_behavior(
                metadata,
                Bindings::new(
                    root,
                    vec![Batch {
                        node,
                        order: BatchOrder {
                            depth_write: primes_depth,
                            ..Default::default()
                        },
                        pivot: Vec3::ZERO,
                        instance: u64::from(primes_depth),
                        primes_depth,
                    }],
                ),
            )
            .unwrap();
        (root, node)
    };
    let (near_root, near) = add_batch("near", -4., false);
    let (far_root, far) = add_batch("far", -8., true);
    let mut order = SourceOrder::default();
    order.prepare_scene(&mut scene, &assets);
    let topology = scene.render_mutations().topology_epoch;
    let [companion] = order.depth_companions() else {
        panic!("the half-alpha source publishes one depth companion");
    };
    assert_eq!(companion.source, far);
    let mut depth_draw = accepted_draw(&scene, far);
    depth_draw.draw.material = companion.material;
    let view_draws = [
        accepted_draw(&scene, near),
        accepted_draw(&scene, far),
        depth_draw,
    ];
    let camera_world = Affine3A::IDENTITY;
    let describe = |keys: Vec<Key>| {
        keys.into_iter()
            .map(|key| (key.draw.node, key.fill_copy))
            .collect::<Vec<_>>()
    };

    let (frame_id, owned, leaf_transforms) = {
        let publication = scene.publish_frame();
        let owned = order.freeze(&publication, camera_world).unwrap();
        assert!(std::ptr::eq(order.depth_companions(), owned.depth_companions()));
        let leaf_transforms =
            [near, far, far].map(|node| publication.scene().world_transform(node).unwrap());
        let reverse = order
            .freeze(&publication, Affine3A::from_translation(Vec3::NEG_Z * 12.))
            .unwrap();
        assert!(Arc::ptr_eq(&owned.companions, &reverse.companions));
        let mut reverse_keys = reverse.accepted_keys(
            publication.id(),
            &view_draws,
            |index| Some(leaf_transforms[index]),
            |index| Some(index == 2),
        ).unwrap();
        sort_keys(&mut reverse_keys);
        assert_eq!(describe(reverse_keys), [(near, false), (far, true), (far, false)]);
        let live = order.visible_order(publication.scene(), camera_world, &view_draws);
        assert_eq!(live.len(), 3);
        assert_eq!(
            order.last_order(),
            &[(far, true), (far, false), (near, false)]
        );
        (publication.id(), owned, leaf_transforms)
    };
    let frozen_keys = |frame, draws: &[TransparentOrderDraw]| {
        owned
            .accepted_keys(
                frame,
                draws,
                |index| leaf_transforms.get(index).copied(),
                |index| Some(index == 2),
            )
            .map(|mut keys| {
                sort_keys(&mut keys);
                keys
            })
    };
    assert_eq!(
        describe(frozen_keys(frame_id, &view_draws).unwrap()),
        order.last_order()
    );

    // New pose and source mode retire the requested draw and reverse the live order.
    scene.edit_node(near_root).set_position(0., 0., -12.);
    set_no_depth_fill(&scene, far_root, true);
    order.prepare_scene(&mut scene, &assets);
    assert!(order.depth_companions().is_empty());
    assert_eq!(scene.render_mutations().topology_epoch, topology);
    let next_frame = scene.publish_frame();
    let new_live = order.visible_order(next_frame.scene(), camera_world, &view_draws);
    assert_eq!(new_live.len(), 2);
    assert_eq!(order.last_order(), &[(near, false), (far, false)]);
    assert!(frozen_keys(next_frame.id(), &view_draws).is_err());
    assert_eq!(
        describe(frozen_keys(frame_id, &view_draws).unwrap()),
        &[(far, true), (far, false), (near, false)]
    );

    // Only physically sealed identities and alpha modes qualify. A changed
    // stored bias must reorder and shift time-of-merge depth for the old view.
    let mut biased = view_draws;
    biased[0].transparent_sort_bias = Some(-2.);
    let keys = frozen_keys(frame_id, &biased).unwrap();
    assert_eq!(keys[0].draw.node, near);
    assert_eq!(keys[0].entry().merge_depth.to_bits(), (-6_f32).to_bits());
    biased[0].alpha_mode = AlphaMode::Opaque;
    biased[1].alpha_mode = AlphaMode::Opaque;
    assert_eq!(
        describe(frozen_keys(frame_id, &biased).unwrap()),
        &[(far, true)]
    );
    biased[2].draw.material = material;
    assert!(frozen_keys(frame_id, &biased).unwrap().is_empty());
}
