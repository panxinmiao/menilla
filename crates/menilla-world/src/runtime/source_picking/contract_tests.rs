use super::*;
use menilla_assets::{DecodedBone, PreparedRig};
use myth::scene::{BindMode, Node, Skeleton};

fn model(normal: Vec3, billboard: bool) -> Arc<DecodedModel> {
    Arc::new(DecodedModel {
        meshes: vec![benilla_formats::RenderSubmesh {
            positions: vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
            normals: vec![normal.to_array(); 3],
            uvs: vec![[0.; 2]; 3],
            joints: vec![[0; 4]; 3],
            weights: vec![[1., 0., 0., 0.]; 3],
            indices: vec![0, 1, 2],
            billboard: billboard.then(|| benilla_formats::Billboard {
                pivot: [20., 30., 40.],
                bone: 0,
                kind: benilla_formats::BillboardKind::Spherical,
                scale_anim: None,
                seq_translations: vec![],
            }),
            ..Default::default()
        }],
        bones: vec![DecodedBone {
            name: "m2_bone_0".into(),
            parent: None,
            translation: Vec3::ZERO,
            inverse_bind: Mat4::IDENTITY,
            billboard: None,
            parent_arm: None,
        }],
        clips: vec![],
        textures: Default::default(),
        source_info: None,
        source_rig: Some(Arc::new(PreparedRig {
            skeleton: benilla_formats::Skeleton {
                bones: vec![benilla_formats::SkeletonBone {
                    parent: -1,
                    pivot: [0.; 3],
                    key_bone: -1,
                    billboard: None,
                    parent_arm: None,
                }],
            },
            globals: vec![],
            animations: Arc::new(vec![]),
            names: Default::default(),
        })),
        metadata: serde_json::json!({"source":"generated-pick-contract","menilla_pose_rig":true}),
    })
}

fn add(scene: &mut Scene, assets: &AssetServer, at: Vec3) -> (NodeHandle, NodeHandle) {
    let root = scene.add_node(Node::new());
    let bone = scene.add_node(Node::new());
    scene.attach(bone, root);
    scene.edit_node(bone).set_position_vec(at);
    let geometry = assets.geometries.add(Geometry::new());
    let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
    let mut mesh = Mesh::new(geometry, material);
    mesh.name = "native_batch_0".into();
    let leaf = scene.add_mesh_to_parent(mesh, root);
    let skin = scene.add_skeleton(Skeleton::new(
        "source rig",
        vec![bone],
        vec![Affine3A::IDENTITY],
        0,
    ));
    scene.bind_skeleton(leaf, skin, BindMode::Attached);
    (root, bone)
}
fn source<'a>(
    root: NodeHandle,
    model: &'a Arc<DecodedModel>,
    key: u64,
    kind: PickKind,
    selectable: bool,
) -> SourceCandidate<'a> {
    SourceCandidate {
        geometry: Candidate {
            root,
            model,
            kind,
            key: if kind.unit_lane() {
                PickKey::Unit(key)
            } else {
                PickKey::Object(key)
            },
        },
        mounted: false,
        selectable,
    }
}

#[test]
fn all_models_of_one_owner_receive_sticky_priority_and_keep_their_own_batches() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let left = model(Vec3::NEG_X, false);
    let right = model(Vec3::X, false);
    let (body, _) = add(&mut scene, &assets, Vec3::Z * 2.);
    let (worn, _) = add(&mut scene, &assets, Vec3::new(0.5, 0., 2.));
    scene.attach(worn, body);
    let (other, _) = add(&mut scene, &assets, Vec3::new(0.5, 0., 1.));
    let candidates = || {
        vec![
            source(body, &left, 1, PickKind::Unit { alive: false }, true),
            source(worn, &right, 1, PickKind::Unit { alive: false }, true),
            source(other, &right, 2, PickKind::Unit { alive: true }, true),
        ]
    };
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let first = pick.pick_source(
        &scene,
        PickRay {
            origin: Vec3::ZERO,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
    );
    assert_eq!(first.nearest.unwrap().key, PickKey::Unit(1));
    let halo = pick.pick_source(
        &scene,
        PickRay {
            origin: Vec3::X * 1.5,
            direction: Vec3::Z,
        },
        &world,
        candidates(),
        [],
        [],
    );
    let hit = halo.nearest.unwrap();
    assert_eq!(
        hit.key,
        PickKey::Unit(1),
        "the sticky owner's second model outranks the closer living halo"
    );
    assert!((hit.distance - 2.).abs() < 1e-6);
}

#[test]
fn refused_nearer_unit_blocks_selection_while_corpse_and_refusal_do_not_shut_go_halo() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let model = model(Vec3::X, false);
    let (unit, _) = add(&mut scene, &assets, Vec3::Z * 2.);
    let (object, _) = add(&mut scene, &assets, Vec3::new(-1., 0., 4.));
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let query = |kind, selectable| {
        PickState::default().pick_source(
            &scene,
            PickRay {
                origin: Vec3::ZERO,
                direction: Vec3::Z,
            },
            &world,
            [
                source(unit, &model, 1, kind, selectable),
                source(
                    object,
                    &model,
                    2,
                    PickKind::Object { interactive: true },
                    true,
                ),
            ],
            [],
            [],
        )
    };
    let refused = query(PickKind::Unit { alive: true }, false);
    assert!(refused.nearest.unwrap().refused);
    assert_eq!(refused.nearest.unwrap().key, PickKey::Unit(1));
    assert_eq!(refused.object.unwrap().key, PickKey::Object(2));
    let corpse = query(PickKind::Corpse { lootable: false }, false);
    assert!(!corpse.unit.unwrap().refused);
    assert!(corpse.object.is_some());
    assert!(
        query(PickKind::Unit { alive: true }, true).object.is_none(),
        "a graded unit target alone shuts the GO halo"
    );
}

#[test]
#[ignore = "requires a native GPU adapter; generated geometry only"]
fn actual_skinned_billboard_pixels_and_published_static_pick_share_the_affine_pose() {
    use menilla_assets::surface_material::WowSurfaceMaterial;
    use myth::resources::AntiAliasingMode;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(32, 32, None)).unwrap();
    let model = model(Vec3::Z, true);
    let published = menilla_assets::publish_decoded_model(&engine.assets, &model, None).unwrap();
    let prefab = engine.assets.prefabs.get(published.handle).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    crate::atmosphere::Atmosphere::configure_scene(scene);
    let root = scene.instantiate(prefab.as_ref());
    let mut pending = vec![root];
    let mut leaf = None;
    while let Some(node) = pending.pop() {
        if let Some(n) = scene.node(node) {
            pending.extend_from_slice(n.children());
        }
        if scene.mesh(node).is_some() {
            leaf = Some(node);
            break;
        }
    }
    let leaf = leaf.unwrap();
    let bone = scene
        .skeleton_pool
        .get(scene.skin_binding(leaf).unwrap().skeleton)
        .unwrap()
        .bones[0];
    let material = scene.mesh(leaf).unwrap().material;
    engine
        .assets
        .materials
        .get(material)
        .unwrap()
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_color(Vec4::new(1., 0., 0., 1.));
    scene.set_node_local_affine_override(bone, Some(Affine3A::from_translation(Vec3::X)));
    let mut camera = Camera::new_perspective(45., 1., 0.1);
    camera.aa_mode = AntiAliasingMode::None;
    let camera = scene.add_camera(camera);
    scene
        .edit_node(camera)
        .set_position(1., 0., 4.)
        .look_at(Vec3::X);
    scene.active_camera = Some(camera);
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(
        pixel[0] > 50 && pixel[1] < 8 && pixel[2] < 8,
        "the actual skinned source surface is red: {pixel:?}"
    );
    let ray = PickRay {
        origin: Vec3::new(1., 0., 4.),
        direction: Vec3::NEG_Z,
    };
    let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
    let pick = PickState::default();
    let scene = engine.scene_manager.active_scene().unwrap();
    let hit = pick.pick_source(
        scene,
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
    );
    assert_eq!(hit.nearest.unwrap().key, PickKey::Unit(1));
    assert!(
        (hit.world_distance.unwrap() - 4.).abs() < 1e-5,
        "WoW-space source batches use the rendered palette and coordinate basis"
    );
    // Query before transform propagation: the old root's cached world matrix
    // cannot keep a body clickable after this exact local affine pose changes.
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .set_node_local_affine_override(bone, Some(Affine3A::from_translation(Vec3::NEG_X)));
    let gone = pick.pick_source(
        engine.scene_manager.active_scene().unwrap(),
        ray,
        &world,
        [source(
            root,
            &model,
            1,
            PickKind::Unit { alive: true },
            true,
        )],
        [],
        [PublishedStaticModel {
            root,
            model: &published,
        }],
    );
    assert!(gone.nearest.is_none() && gone.world_distance.is_none());
    engine.update(0.);
    engine.render_active_scene();
    let pixels = engine.readback_pixels().unwrap();
    let pixel = &pixels[((16 * 32 + 16) * 4)..][..4];
    assert!(
        pixel[..3].iter().all(|c| *c < 8),
        "the same pose change clears actual pixels: {pixel:?}"
    );
}
