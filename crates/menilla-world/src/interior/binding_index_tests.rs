//! Real Scene root lifecycle against the source-ordered publication bindings.
use super::*;

#[test]
fn root_registration_redress_compaction_and_generation_reuse_keep_distinct_room_state() {
    let assets = AssetServer::new();
    let decoded = menilla_assets::DecodedModel::static_mesh(
        "binding-index-triangle",
        vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        vec![[0., 0., 1.]; 3],
        vec![[0., 0.], [1., 0.], [0., 1.]],
        vec![0, 1, 2],
        vec![255; 4],
        [1, 1],
    )
    .unwrap();
    let model =
        menilla_assets::publish_decoded_appearance(&assets, "binding-index-triangle", &decoded)
            .unwrap();
    let prefab = assets.prefabs.get(model.handle).unwrap();
    let mut scene = Scene::new();
    let roots = [
        scene.instantiate(prefab.as_ref()),
        scene.instantiate(prefab.as_ref()),
        scene.instantiate(prefab.as_ref()),
    ];
    let mut rooms = WorldRooms::default();
    for root in roots {
        assert_eq!(
            rooms
                .bind_model(&mut scene, &assets, root, &model, None, None)
                .unwrap(),
            1
        );
    }
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        roots
    );
    // The second registration enriches this actual existing root, without
    // reordering either the source model Vec or its gate/clock owner.
    assert_eq!(
        rooms
            .bind_model(
                &mut scene,
                &assets,
                roots[1],
                &model,
                Some(PlacementId(7)),
                Some(&[2, 5])
            )
            .unwrap(),
        0
    );
    let admission = InstanceAdmission::default();
    admission.set_pose_admitted(false);
    rooms.set_material_admission(roots[1], admission);
    rooms.set_entity(roots[1]);
    rooms.set_actor_body_visual(roots[1], Some(0.4), Some([1, 2, 3]));
    rooms
        .redress_model(&mut scene, &assets, roots[1], &model)
        .unwrap();
    let middle = rooms.binding(roots[1]).unwrap();
    assert_eq!(middle.placement, Some(PlacementId(7)));
    assert_eq!(middle.groups.as_deref(), Some([2, 5].as_slice()));
    assert_eq!(
        (middle.entity, middle.body_alpha, middle.body_tint),
        (true, Some(0.4), Some([1, 2, 3]))
    );
    assert!(!rooms
        .actor_pose_admission(roots[1])
        .unwrap()
        .pose_admitted());
    assert!(!rooms.binding(roots[2]).unwrap().entity);
    // Removing an earlier root compacts the Vec. Subsequent targeted writes
    // must still reach the middle/tail rather than their former numeric slot.
    scene.remove_node(roots[0]);
    retain_bindings(&mut rooms.bindings, &mut rooms.binding_indices, &scene);
    rooms.set_actor_body_visual(roots[2], Some(0.7), None);
    rooms.bind_doodad(roots[2], PlacementId(9), 4);
    assert_eq!(rooms.binding(roots[1]).unwrap().body_alpha, Some(0.4));
    assert_eq!(rooms.binding(roots[2]).unwrap().body_alpha, Some(0.7));
    assert_eq!(
        rooms.binding(roots[2]).unwrap().prop,
        Some((PlacementId(9), 4))
    );
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        [roots[1], roots[2]]
    );
    // Reuse the actual removed node slot with a fresh generation, then put
    // real published geometry below it. Stale handles cannot target its state.
    let old_slot = roots[0].to_bits() & u64::from(u32::MAX);
    let replacement = (0..8)
        .map(|_| scene.create_node())
        .find(|node| node.to_bits() & u64::from(u32::MAX) == old_slot)
        .expect("the small removed prefab releases its root slot");
    assert_ne!(replacement.to_bits(), roots[0].to_bits());
    let body = scene.instantiate(prefab.as_ref());
    scene.attach(body, replacement);
    assert_eq!(
        rooms
            .bind_model(&mut scene, &assets, replacement, &model, None, None)
            .unwrap(),
        1
    );
    rooms.set_entity(roots[0]);
    rooms.set_actor_body_visual(roots[0], Some(0.2), Some([9; 3]));
    assert!(rooms.binding(roots[0]).is_none());
    assert!(!rooms.binding(replacement).unwrap().entity);
    assert_eq!(rooms.binding(replacement).unwrap().body_alpha, None);
    assert_eq!(
        rooms.bindings.iter().map(|b| b.root).collect::<Vec<_>>(),
        [roots[1], roots[2], replacement]
    );
    assert_eq!(rooms.binding_indices.len(), rooms.bindings.len());
    for (index, binding) in rooms.bindings.iter().enumerate() {
        assert_eq!(rooms.binding_indices.get(&binding.root), Some(&index));
    }

    // Static-prop aliases belong to these actual generational bindings. Equal
    // recipes share a publisher slot, while each holder keeps its own reference.
    use menilla_assets::model_lighting::{
        resolve_model_lighting, LightingSampleInput, ModelLightHeader, WmoCrossfade,
    };
    let prop = Arc::new(source_world_lights::StaticPropLight {
        placement: PlacementId(9),
        doodad_index: 4,
        model_path: model.path.clone(),
        world: menilla_assets::environment_data::SourceTransform {
            translation: [100., 200., 300.],
            rotation: Quat::from_rotation_y(0.3).to_array(),
            scale: [2.; 3],
        },
        groups: Arc::from([]),
        room: None,
        light: PropLight::Interior {
            ambient: [0.2, 0.3, 0.4],
            diffuse: [0.5, 0.6, 0.7],
            lights: vec![menilla_assets::source_prop_light::PropLobeLight {
                pos: Vec3::new(101., 201., 300.), color_i: [1.,0.5,0.25],
                atten_start: 2., atten_end: 10.,
            }],
        },
    });
    for root in [roots[2], replacement] {
        // Match the placed source SRT without propagating scene globals yet,
        // as an async MODD does before this frame's Engine.update.
        scene.edit_node(root).set_position(100.,200.,300.)
            .set_rotation(Quat::from_rotation_y(0.3)).set_scale(2.);
        rooms.binding_mut(root).unwrap().prop_light = Some(prop.clone());
    }
    let query = CameraQuery {
        eye_wow: menilla_assets::myth_to_wow(Vec3::new(0., 2., 10.)),
        rotation: Quat::IDENTITY,
        clip_from_world: Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.),
        projection: menilla_assets::source_liquid::CameraProjection::Perspective {
            fov_y: 45f32.to_radians(),
            aspect: 1.,
            near: 0.1,
        },
    };
    rooms.sample(query).unwrap();
    let light = resolve_model_lighting(
        &benilla_formats::Atmosphere::DEFAULT,
        LightingSampleInput {
            map: 0,
            camera_wow: query.eye_wow,
            minute: 720,
            minute_f: 720.,
            submersion: benilla_formats::Submersion::Dry,
            eye_z: query.eye_wow[2],
            ghost: false,
            sky_density: 0.,
            farclip: 100.,
            wmo_fog_target: None,
            delta_seconds: 0.,
        },
        &mut WmoCrossfade::default(),
    );
    let mut lights = SourceLightPublisher::new();
    let publish = |rooms: &mut WorldRooms, scene: &mut Scene, lights: &mut SourceLightPublisher| {
        rooms
            .publish_models(scene, Vec3::ZERO, 0., lights, &light)
            .unwrap();
        lights
            .publish_frame(&ModelLightHeader::pack(&light, true), Vec3::ZERO, &[])
            .unwrap()
    };
    let first = publish(&mut rooms, &mut scene, &mut lights);
    let slot = rooms
        .binding(roots[2])
        .unwrap()
        .static_probe_slot
        .unwrap()
        .unwrap();
    assert_eq!(
        rooms.binding(replacement).unwrap().static_probe_slot,
        Some(Some(slot))
    );
    assert_eq!(first.live_probe_slots, 1);
    assert_ne!(Vec3::from(scene.world_transform(roots[2]).unwrap().translation),
        Vec3::from_array(prop.world.translation), "the first scene global really is unpropagated");
    let expected_probe = prop.probe(&source_world_lights::StaticM2LightInput {
        bounds: model.authored_bounds.clone(), lights: Vec::new(),
    }).unwrap();
    assert_ne!(expected_probe[0].x.to_bits(), expected_probe[0].z.to_bits(),
        "the nearby actual MOLR lobe must differ from the fixed-axis-only probe");
    let expected_words = expected_probe.into_iter().flat_map(|v|v.to_array())
        .flat_map(f32::to_le_bytes).collect::<Vec<_>>();
    let snapshot = lights.bindings().probes.snapshot();
    assert_eq!(&snapshot.bytes()[slot as usize*112..(slot as usize+1)*112], expected_words.as_slice(),
        "first publication must use the source SRT anchor, not the dirty scene cache");
    let snapshot = rooms.publication_snapshot(&scene, &assets);
    let stable = publish(&mut rooms, &mut scene, &mut lights);
    assert_eq!(stable.probe_generation, first.probe_generation);
    assert!(!stable.probe_buffer_published);
    assert_eq!(rooms.publication_snapshot(&scene, &assets), snapshot);
    scene.remove_node(roots[2]);
    assert_eq!(
        publish(&mut rooms, &mut scene, &mut lights).live_probe_slots,
        1
    );
    assert!(rooms.binding(roots[2]).is_none());
    assert_eq!(
        lights.probe_slot(&rooms.binding(replacement).unwrap().probe_key),
        Some(slot)
    );
    scene.remove_node(replacement);
    assert_eq!(
        publish(&mut rooms, &mut scene, &mut lights).live_probe_slots,
        0
    );
    // A new binding may reuse the freed slot but never borrows the old alias.
    let fresh = scene.instantiate(prefab.as_ref());
    rooms
        .bind_model(&mut scene, &assets, fresh, &model, None, None)
        .unwrap();
    assert_eq!(rooms.binding(fresh).unwrap().static_probe_slot, None);
    rooms.binding_mut(fresh).unwrap().prop_light = Some(prop.clone());
    assert_eq!(
        publish(&mut rooms, &mut scene, &mut lights).live_probe_slots,
        1
    );
    assert_eq!(
        rooms.binding(fresh).unwrap().static_probe_slot,
        Some(Some(slot))
    );

    // Exhaust the real table, then free a seat. The original one-attempt
    // refusal remains refused; caching None must not silently turn into retry.
    let occupied = lights.with_probes(|table| {
        let probe = menilla_assets::model_lighting::prop_probe_coeffs([0.1; 3], &[]);
        (0..menilla_assets::source_prop_light::MAX_PROP_PROBES - 1)
            .map(|_| table.alloc_owned(probe).unwrap())
            .collect::<Vec<_>>()
    });
    let refused = scene.instantiate(prefab.as_ref());
    rooms
        .bind_model(&mut scene, &assets, refused, &model, None, None)
        .unwrap();
    rooms.binding_mut(refused).unwrap().prop_light =
        Some(Arc::new(source_world_lights::StaticPropLight {
            placement: prop.placement,
            doodad_index: 5,
            model_path: prop.model_path.clone(),
            world: prop.world,
            groups: prop.groups.clone(),
            room: None,
            light: PropLight::Interior {
                // A distinct fold, so the full table cannot share the live prop's slot.
                ambient: [0.8, 0.7, 0.6],
                diffuse: [0.1; 3],
                lights: vec![],
            },
        }));
    publish(&mut rooms, &mut scene, &mut lights);
    assert_eq!(
        rooms.binding(refused).unwrap().static_probe_slot,
        Some(None)
    );
    lights.with_probes(|table| table.release(occupied[0]));
    let after_free = publish(&mut rooms, &mut scene, &mut lights);
    assert_eq!(
        rooms.binding(refused).unwrap().static_probe_slot,
        Some(None)
    );
    assert_eq!(
        lights.probe_slot(&rooms.binding(refused).unwrap().probe_key),
        None
    );
    assert_eq!(
        after_free.live_probe_slots,
        menilla_assets::source_prop_light::MAX_PROP_PROBES - 1
    );
}
