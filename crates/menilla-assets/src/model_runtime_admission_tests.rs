use super::*;
use benilla_formats::{AlphaAnim, AlphaSeq, FogPolicy, ModelBlend, RenderSubmesh, ScalarAnim};
use myth::resources::Input;

fn animated_alpha() -> MaterialAnimation {
    let mesh = RenderSubmesh {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        uvs2: vec![],
        indices: vec![],
        texture: None,
        skin_slot: None,
        geoset_id: 0,
        char_slot: None,
        blend: ModelBlend::Opaque,
        wrap_x: false,
        wrap_y: false,
        two_sided: false,
        joints: vec![],
        weights: vec![],
        vertex_colors: vec![],
        interior: false,
        emissive: false,
        icon_slot: false,
        sidn: None,
        window: false,
        additive: false,
        no_depth_write: false,
        no_depth_test: false,
        no_hit_test: false,
        fog_policy: FogPolicy::Off,
        billboard: None,
        welded_billboard: false,
        alpha_anim: AlphaAnim::new(vec![AlphaSeq {
            color: Some(ScalarAnim {
                period: 1.,
                step: false,
                wrap: true,
                gseq: true,
                keys: vec![(0., 0.), (1., 1.)],
            }),
            weight: None,
        }]),
        uv_anim: None,
        uv_seq: None,
        uv_rot_seq: None,
        uv_scale_seq: None,
        rgb_anim: None,
        rgb_seq: None,
        wmo_batch: None,
        wmo_group: None,
        section: None,
        env_map: false,
        stage1: None,
        combine: 0,
        order: None,
    };
    MaterialAnimation::for_model(&mesh, 0., ModelAnimationKind::Unit, true, false)
}
fn frame(seconds: f64) -> HostFrame {
    HostFrame {
        playing: None,
        scene_seconds: Some(seconds),
    }
}

#[test]
fn hidden_parts_keep_the_global_alpha_attach_clock_without_gpu_publication() {
    let mut scene = Scene::new();
    let node = scene.add_node(Node::new());
    let admission = InstanceAdmission::default();
    assert!(
        admission.admitted(node),
        "UI/portrait and unspecified parts default to admitted"
    );
    admission.set_many([(node, false)]);
    let mut animation = animated_alpha();
    let mut published = Vec::new();
    for seconds in [10., 10.5] {
        let visible = sample_and_publish_material(
            &mut animation,
            seconds,
            frame(seconds),
            true,
            admission.admitted(node),
            |sample| published.push(sample.alpha),
        );
        assert!(!visible);
    }
    assert!(
        published.is_empty(),
        "hidden CPU alpha sampling does not publish the full UV/tint material state"
    );
    assert_eq!(
        animation.current().alpha,
        0.5,
        "the hidden first sample stamped the real global attach time"
    );
    scene.edit_node(node).set_visible(false);
    admission.set_many([(node, true)]);
    let visible = sample_and_publish_material(
        &mut animation,
        10.75,
        frame(10.75),
        true,
        admission.admitted(node),
        |sample| published.push(sample.alpha),
    );
    assert!(
        visible,
        "readmission is independent of the last frame's hidden node"
    );
    assert_eq!(published, [0.75]);
}

#[test]
fn zero_alpha_recovers_without_changing_source_admission() {
    let mut animation = animated_alpha();
    let mut published = Vec::new();
    assert!(!sample_and_publish_material(
        &mut animation,
        10.,
        frame(10.),
        true,
        true,
        |sample| published.push(sample.alpha)
    ));
    assert!(
        sample_and_publish_material(&mut animation, 10.5, frame(10.5), true, true, |sample| {
            published.push(sample.alpha)
        }),
        "alpha zero is never persisted as source PVS admission"
    );
    assert_eq!(published, [0., 0.5]);
}

#[test]
fn highlight_uses_disabled_constant_instance_lease_and_never_shared_prefab_materials() {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let camera = scene.add_camera(Camera::new_perspective(45., 1., 0.1));
    let lights = crate::source_light_gpu::SourceLightPublisher::new();
    let decoded = crate::DecodedModel {
        meshes: vec![RenderSubmesh {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.]; 3],
            indices: vec![0, 1, 2],
            ..Default::default()
        }],
        textures: Default::default(),
        bones: vec![],
        clips: vec![],
        source_info: None,
        source_rig: None,
        metadata: serde_json::json!({}),
    };
    let model = crate::publish_decoded_model(&assets, &decoded, Some(lights.bindings())).unwrap();
    let prefab = assets.prefabs.get(model.handle).unwrap();
    let a = scene.instantiate(prefab.as_ref());
    let b = scene.instantiate(prefab.as_ref());
    for root in [a, b] {
        model
            .attach_runtime_with_deferred_pipeline(
                &mut scene,
                &assets,
                root,
                camera,
                SharedSceneClock::default(),
                ModelAnimationKind::PlacedDoodad,
                InstanceAdmission::default(),
            )
            .unwrap();
    }
    let owner = |root| {
        scene
            .behavior_instances()
            .find_map(|behavior| {
                let live =
                    (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
                (live.root == root).then(|| {
                    assert!(
                        !behavior.metadata().enabled,
                        "constant owner stays registered even with no tick"
                    );
                    live.batches[0].own
                })
            })
            .unwrap()
    };
    let (ma, mb) = (owner(a), owner(b));
    assert_ne!(ma, mb);
    assert!(
        model
            .materials
            .iter()
            .all(|(shared, _)| *shared != ma && *shared != mb)
    );
    let tag = |handle| {
        assets
            .materials
            .get(handle)
            .unwrap()
            .as_custom::<WowSurfaceMaterial>()
            .unwrap()
            .source_tag()
    };
    let original = tag(mb);
    assert!(set_source_highlight_nodes(&scene, &[(a, true)].into()));
    assert_ne!(tag(ma) & 0x8000_0000, 0);
    assert_eq!(tag(mb), original);
    for (handle, _) in &model.materials {
        assert_eq!(tag(*handle) & 0x8000_0000, 0);
    }
    // The actual room publisher is allowed to replace the bit. Reasserting
    // this root restores it without touching the other instance's material.
    assets
        .materials
        .get(ma)
        .unwrap()
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_source_tag(17);
    assert!(set_source_highlight_nodes(&scene, &[(a, true)].into()));
    assert_eq!(tag(ma), 17 | 0x8000_0000);
    assert_eq!(tag(mb), original);
    assert!(set_source_highlight_nodes(&scene, &[(a, false)].into()));
    assert_eq!(tag(ma), 17);
    assert_eq!(tag(mb), original);
}

fn fade_lease_fixture(
    alpha: Option<(f32, f32)>,
) -> (
    Scene,
    AssetServer,
    NodeHandle,
    NodeHandle,
    MaterialHandle,
    SharedSceneClock,
    PublishedModel,
) {
    let assets = AssetServer::new();
    let mut scene = Scene::new();
    let camera = scene.add_camera(Camera::new_perspective(45., 1., 0.1));
    let decoded = crate::DecodedModel {
        meshes: vec![RenderSubmesh {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.]; 3],
            indices: vec![0, 1, 2],
            alpha_anim: alpha.and_then(|(start, end)| {
                AlphaAnim::new(vec![AlphaSeq {
                    color: Some(ScalarAnim {
                        period: 2.,
                        step: false,
                        wrap: false,
                        gseq: true,
                        keys: vec![(0., start), (2., end)],
                    }),
                    weight: None,
                }])
            }),
            ..Default::default()
        }],
        textures: Default::default(),
        bones: vec![],
        clips: vec![],
        source_info: None,
        source_rig: None,
        metadata: serde_json::json!({}),
    };
    let model = crate::publish_decoded_model(&assets, &decoded, None).unwrap();
    let prefab = assets.prefabs.get(model.handle).unwrap();
    let root = scene.instantiate(prefab.as_ref());
    let clock = SharedSceneClock::default();
    clock.set(10.);
    model
        .attach_runtime_with_deferred_pipeline(
            &mut scene,
            &assets,
            root,
            camera,
            clock.clone(),
            ModelAnimationKind::Unit,
            InstanceAdmission::default(),
        )
        .unwrap();
    let (node, material) = scene
        .behavior_instances()
        .find_map(|behavior| {
            let live =
                (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
            (live.root == root).then_some((live.batches[0].node, live.batches[0].own))
        })
        .unwrap();
    (scene, assets, root, node, material, clock, model)
}

#[test]
fn deferred_samples_require_the_actual_batch_and_resume_direct_writes_on_drop() {
    let (mut scene, assets, root, node, handle, clock, model) = fade_lease_fixture(Some((0.5, 1.)));
    let shared = model.materials[0].0;
    assert_ne!(handle, shared);
    assert!(bind_room_material_samples(&scene, root, [(node, shared)].into_iter()).is_none());
    let room = bind_room_material_samples(&scene, root, [(node, handle)].into_iter()).unwrap();
    let material = assets.materials.get(handle).unwrap();
    let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
    let previous = Vec3::ZERO.extend(0.25);
    surface.set_instance(previous);
    scene.update(&Input::default(), 0.);
    assert_eq!(surface.instance(), previous);
    {
        let mut take = room.take_frame();
        assert_eq!(take(0).unwrap().sample.alpha, 0.5);
        assert!(take(0).is_none());
    }
    drop(room);
    clock.set(11.);
    scene.update(&Input::default(), 0.);
    assert_eq!(surface.instance(), Vec3::ONE.extend(0.75));
}

#[test]
fn despawn_arms_the_actual_disabled_constant_lease_without_enabling_another_writer() {
    let (mut scene, assets, root, node, material, clock, model) = fade_lease_fixture(None);
    let id = format!("menilla-material-clocks-{root:?}");
    let surface = assets.materials.get(material).unwrap();
    let surface = surface.as_custom::<WowSurfaceMaterial>().unwrap();
    // The source body/room writer's previous absolute instance-alpha output.
    surface.set_instance(Vec3::new(0.2, 0.4, 0.6).extend(0.4));
    let nodes = arm_source_despawn_nodes(&mut scene, &[root, node].into(), 10.);
    assert_eq!(nodes, [node].into());
    assert!(
        !scene
            .behavior_instances()
            .find(|b| b.metadata().id == id)
            .unwrap()
            .metadata()
            .enabled
    );
    let from = crate::source_auras::quantized_alpha(0.4);
    let expected = crate::source_auras::quantized_alpha(source_teardown_fade_alpha(from, 0.5));
    let first = source_despawn_constant_alphas(&scene, 11.);
    assert_eq!(first[&node], expected);
    assert_eq!(source_despawn_constant_alphas(&scene, 11.), first);
    clock.set(11.);
    scene.update(&Input::default(), 0.);
    assert_eq!(
        surface.instance(),
        Vec3::new(0.2, 0.4, 0.6).extend(0.4),
        "the existing room writer still owns constant publication"
    );
    for (shared, _) in &model.materials {
        assert_ne!(
            *shared, material,
            "arming stays on the actual instance lease"
        );
    }
    scene.remove_node(root);
    assert!(source_despawn_constant_alphas(&scene, 11.).is_empty());
}

#[test]
fn despawn_actual_animated_lease_uses_captured_tag_then_fresh_authored_alpha_once() {
    for initial in [0., 0.5] {
        let (mut scene, assets, root, node, material, clock, _model) =
            fade_lease_fixture(Some((initial, 1.)));
        scene.update(&Input::default(), 0.);
        let material = assets.materials.get(material).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.instance().w, initial);
        // Exactly the native room writer's tag projection with body-alpha < 1;
        // no division by authored alpha (especially at zero) is possible/needed.
        let from = crate::source_auras::quantized_alpha(initial * 0.4);
        surface.set_instance(Vec3::ONE.extend(from));
        assert_eq!(
            arm_source_despawn_nodes(&mut scene, &[root, node].into(), 10.),
            [node].into()
        );
        clock.set(11.);
        scene.update(&Input::default(), 0.);
        let authored = (initial + 1.) * 0.5;
        let expected =
            crate::source_auras::quantized_alpha(source_teardown_fade_alpha(from, 0.5) * authored);
        assert_eq!(surface.instance().w, expected);
        assert!(source_despawn_constant_alphas(&scene, 11.).is_empty());
        scene.update(&Input::default(), 0.);
        assert_eq!(
            surface.instance().w,
            expected,
            "same-clock publication never compounds the preceding uniform"
        );
        let current = scene
            .behavior_instances()
            .find_map(|behavior| {
                let live =
                    (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
                (live.root == root).then_some(live.batches[0].animation.current().alpha)
            })
            .unwrap();
        assert_eq!(
            current, authored,
            "MatAnim.current retains only the authored clock sample"
        );
    }
}
