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
        (middle.entity.is_some(), middle.body_alpha, middle.body_tint),
        (true, Some(0.4), Some([1, 2, 3]))
    );
    assert!(!rooms
        .actor_pose_admission(roots[1])
        .unwrap()
        .pose_admitted());
    assert!(rooms.binding(roots[2]).unwrap().entity.is_none());
    // Removing an earlier root compacts the Vec. Subsequent targeted writes
    // must still reach the middle/tail rather than their former numeric slot.
    let stale_parts: BTreeSet<_> = rooms.binding(roots[0]).unwrap()
        .parts.iter().map(|part| part.node).collect();
    scene.remove_node(roots[0]);
    rooms.retain_bindings(&scene);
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
    assert!(rooms.binding(replacement).unwrap().entity.is_none());
    assert_eq!(rooms.binding(replacement).unwrap().body_alpha, None);
    // Retired handles from the removed generation cannot clear/write the
    // fresh binding, even when its allocator slot is reused.
    rooms.set_actor_despawn_alphas(&[(roots[0], 0.2, &stale_parts)], &BTreeMap::new());
    let fresh = rooms.binding(replacement).unwrap();
    assert_eq!(fresh.despawn_alpha, None);
    assert!(fresh.despawn_nodes.is_empty());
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
    rooms.prop_lights.insert((prop.placement, prop.doodad_index), prop.clone());
    for root in [roots[2], replacement] {
        // Match the placed source SRT without propagating scene globals yet,
        // as an async MODD does before this frame's Engine.update.
        scene.edit_node(root).set_position(100.,200.,300.)
            .set_rotation(Quat::from_rotation_y(0.3)).set_scale(2.);
        rooms.bind_doodad(root, prop.placement, prop.doodad_index);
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
    let mut redressed = model.clone();
    redressed.authored_bounds = Some(benilla_formats::M2Bounds {
        sphere_radius: 1.,
        bbox_min: [49.; 3],
        bbox_max: [51.; 3],
        vert_max_from_origin: 0.,
        ring_footprint: 0.,
        pivot_z: None,
        stand_box_z: 0.,
        swim_pivot_drop: 0.,
    });
    rooms.redress_model(&mut scene, &assets, roots[2], &redressed).unwrap();
    let report = publish(&mut rooms, &mut scene, &mut lights);
    assert_eq!(report.live_probe_slots, 2);
    let new_slot = rooms.binding(roots[2]).unwrap().static_probe_slot.flatten().unwrap();
    assert_ne!(new_slot, slot, "the neighbouring MOLR lobe leaves the new anchor");
    let probe = prop.probe(&source_world_lights::StaticM2LightInput {
        bounds: redressed.authored_bounds,
        lights: Vec::new(),
    }).unwrap();
    let expected_bytes = probe.into_iter().flat_map(|v| v.to_array())
        .flat_map(f32::to_le_bytes).collect::<Vec<_>>();
    let published = lights.bindings().probes.snapshot();
    let start = usize::from(new_slot) * expected_bytes.len();
    assert_eq!(&published.bytes()[start..start + expected_bytes.len()], expected_bytes.as_slice());
    let PropLight::Interior { ambient, diffuse, lights: lobes } = &prop.light else {
        unreachable!()
    };
    let reference = prop.reference_point(&redressed.authored_bounds);
    assert_eq!(
        rooms.effect_policy(roots[2]).unwrap().committed_light,
        Some(interior_light_up(*ambient, *diffuse, reference, lobes)),
    );
    // Returning to the original source reuses the other holder's shared slot.
    rooms.redress_model(&mut scene, &assets, roots[2], &model).unwrap();
    assert_eq!(publish(&mut rooms, &mut scene, &mut lights).live_probe_slots, 1);
    rooms.bind_model(&mut scene, &assets, roots[2], &model, Some(PlacementId(17)), Some(&[3])).unwrap();
    rooms.bind_doodad(roots[2], prop.placement, prop.doodad_index);
    rooms.bind_doodad(roots[2], prop.placement, usize::MAX);
    assert_eq!(publish(&mut rooms, &mut scene, &mut lights).live_probe_slots, 1);
    let unlit = rooms.binding(roots[2]).unwrap();
    assert_eq!(unlit.placement, Some(PlacementId(17)));
    assert_eq!(unlit.groups.as_deref(), Some([3u16].as_slice()));
    assert_eq!(lights.probe_slot(&unlit.probe_key), None);
    assert_eq!(rooms.effect_policy(roots[2]).unwrap().committed_light, None);
    let entity_light = rooms.entity_light(roots[1]).expect("published entity light");
    rooms
        .redress_model(&mut scene, &assets, roots[1], &model)
        .unwrap();
    assert_eq!(
        rooms.entity_light(roots[1]),
        Some(entity_light),
        "redress keeps the entity's light before the next publication"
    );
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
    rooms.bind_doodad(fresh, prop.placement, prop.doodad_index);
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
    rooms.prop_lights.insert((prop.placement, 5), Arc::new(source_world_lights::StaticPropLight {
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
    rooms.bind_doodad(refused, prop.placement, 5);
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

    // Exercise the retained consumer, including membership that arrives after
    // binding. A real published WMO batch must pass its live material contract.
    let mut wmo_decoded = decoded.clone();
    wmo_decoded.meshes[0].wmo_batch = Some(benilla_formats::WmoBatchClass::Ext);
    wmo_decoded.source_info = Some(Arc::new(menilla_assets::ModelSourceInfo {
        batch_groups: vec![Some(0)],
        ..Default::default()
    }));
    let wmo_model = menilla_assets::publish_decoded_appearance(
        &assets, "binding-index-wmo", &wmo_decoded,
    ).unwrap();
    let wmo_prefab = assets.prefabs.get(wmo_model.handle).unwrap();
    let wmo_roots = [scene.instantiate(wmo_prefab.as_ref()), scene.instantiate(wmo_prefab.as_ref())];
    let camera = scene.add_camera(Camera::new_perspective(60., 1., 0.1));
    scene.active_camera = Some(camera);
    scene.edit_node(camera).set_position(0.5, 0.5, 5.);
    scene.flush_render_state();
    let light_bindings = lights.bindings();
    fn light_wmo(rooms: &mut WorldRooms, assets: &AssetServer, root: NodeHandle,
        lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>) {
        let binding = rooms.binding_mut(root).unwrap();
        for (part, gate) in binding.parts.iter().zip(binding.gate.0.write().edit()) {
            let material = assets.materials.get(part.material).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap().clone()
                .with_source_lighting(lights.clone());
            gate.fog = surface.uniforms().source_tag & 0x4000_0000 != 0;
            assets.materials.insert_ready(part.material, myth::resources::Material::new_custom(surface));
        }
    }
    let retained = |rooms: &WorldRooms, scene: &Scene| {
        rooms.retained_wmos(scene, &assets, Vec3::ZERO, &light_bindings).into_iter().map(|source| {
            assert!(source.parts.iter().any(|part|part.state.drawn),
                "the actual triangle must be admitted, not merely registered");
            source.root
        }).collect::<Vec<_>>()
    };
    let placement = WmoPlacement {
        id: PlacementId(77), model: rooms.source().wmo_models.len() as u32, name_set: 0,
        transform: menilla_assets::environment_data::SourceTransform {
            translation: [0.; 3], rotation: Quat::IDENTITY.to_array(), scale: [1.; 3],
        },
    };
    rooms.bind_model(&mut scene, &assets, wmo_roots[0], &wmo_model, Some(placement.id), None).unwrap();
    rooms.bind_model(&mut scene, &assets, wmo_roots[1], &wmo_model, None, None).unwrap();
    for root in wmo_roots { light_wmo(&mut rooms, &assets, root, &light_bindings); }
    assert!(retained(&rooms, &scene).is_empty());
    rooms.own_source();
    rooms.raw.wmo_models.push(menilla_assets::environment_data::WmoEnvironmentModel {
        source_path: "binding-index-wmo".into(), skybox: None,
        material_diff_colors: vec![], material_ground_types: vec![], wmo_id: 0,
        groups: vec![None], portal_vertices: vec![], portal_infos: vec![], portal_refs: vec![],
        fogs: vec![], lights: vec![], doodads: vec![], doodad_sets: vec![],
        doodad_owner: vec![], doodad_groups: vec![],
    });
    rooms.raw.wmo_placements.push(placement.clone());
    assert_eq!(retained(&rooms, &scene), [wmo_roots[0]], "late source membership must enter without rebinding");
    let handle = rooms.binding(wmo_roots[0]).unwrap().parts[0].material;
    let material = assets.materials.get(handle).unwrap();
    material.as_custom::<WowSurfaceMaterial>().unwrap().uniforms_mut().sun_scale.y = 17.;
    let rebuilt = rooms.retained_wmos(&scene, &assets, Vec3::ZERO, &light_bindings);
    assert!(!rebuilt[0].parts.has_drawn_parts(), "ordinary drawing owns the rebake frame");
    assert_eq!(rebuilt[0].parts.shared()[0].item.wmo.unwrap().order, 17);
    rooms.bind_model(&mut scene, &assets, wmo_roots[1], &wmo_model, Some(placement.id), None).unwrap();
    assert_eq!(retained(&rooms, &scene), wmo_roots, "enrichment preserves the original binding order");
    let mut rigged = wmo_model.clone();
    rigged.has_rig = true;
    assert!(rooms.redress_model(&mut scene, &assets, wmo_roots[0], &rigged).is_err(),
        "this formerly constant binding has no animation publisher; the model still changes before the error");
    assert_eq!(retained(&rooms, &scene), [wmo_roots[1]]);
    rooms.redress_model(&mut scene, &assets, wmo_roots[0], &wmo_model).unwrap();
    assert_eq!(retained(&rooms, &scene), wmo_roots, "a static redress must re-enter at its original position");
    rooms.remove_placement(placement.id);
    assert!(retained(&rooms, &scene).is_empty());
    rooms.raw.wmo_placements.push(placement.clone());
    assert_eq!(retained(&rooms, &scene), wmo_roots, "source unload/republication remains live");
    scene.remove_node(wmo_roots[0]);
    rooms.retain_bindings(&scene);
    assert_eq!(retained(&rooms, &scene), [wmo_roots[1]], "compaction must retain the actual later WMO");
    let old_slot = wmo_roots[0].to_bits() & u64::from(u32::MAX);
    let fresh = (0..8).map(|_|scene.create_node())
        .find(|node|node.to_bits() & u64::from(u32::MAX) == old_slot).unwrap();
    assert_ne!(fresh, wmo_roots[0]);
    let child = scene.instantiate(wmo_prefab.as_ref());
    scene.attach(child, fresh);
    scene.flush_render_state();
    rooms.bind_model(&mut scene, &assets, fresh, &wmo_model, Some(placement.id), None).unwrap();
    light_wmo(&mut rooms, &assets, fresh, &light_bindings);
    rooms.set_entity(wmo_roots[0]);
    assert_eq!(retained(&rooms, &scene), [wmo_roots[1], fresh], "a stale generation must not remove a fresh WMO");
    rooms.set_entity(wmo_roots[1]);
    assert_eq!(retained(&rooms, &scene), [fresh]);
    rooms.bind_doodad(fresh, placement.id, 0);
    assert!(retained(&rooms, &scene).is_empty(), "a prop must return to its ordinary path");

    // A real placed-light output must remain live across a warm geometry frame.
    // The header/point rows below are the same immutable payload the GPU consumes.
    let mut lamp_model = model.clone();
    lamp_model.path = "binding-index-light.m2".into();
    let mut lamp_rooms = WorldRooms::default();
    lamp_rooms.register_prepared_m2(&lamp_model.path, Arc::new(StaticM2LightInput {
        bounds: lamp_model.authored_bounds.clone(),
        lights: vec![source_world_lights::DecodedModelLight {
            def: benilla_formats::M2Light {
                light_type: 1, bone: 4, position: [1., 2., 3.],
                ambient_color: [1.; 3], ambient_intensity: 9.,
                diffuse_color: [0.7, 0.4, 0.2], diffuse_intensity: 3.,
                attenuation_start: 0., attenuation_end: 1.,
                bone_z: [0., 0., 1.], visibility_off: false,
            },
            bone_pivot: [999.; 3],
        }],
    }));
    let lamp = scene.instantiate(prefab.as_ref());
    scene.edit_node(lamp).set_position(10., 20., 30.).set_scale(2.);
    scene.update_matrix_world();
    lamp_rooms.bind_model(&mut scene, &assets, lamp, &lamp_model,
        Some(PlacementId(7)), Some(&[0])).unwrap();
    lamp_rooms.sample(query).unwrap();
    for id in [7, 8, 9] {
        lamp_rooms.frame.as_mut().unwrap().placements.push(
            menilla_assets::source_wmo_portal::PlacementPvs {
                id: PlacementId(id), visible: vec![id == 7, true],
                interior_fog: vec![false; 2], liquid_visited: vec![false; 2], iters: 1,
            });
    }
    lamp_rooms.wmo_lights.push(source_world_lights::PlacedPointLight {
        owner_placement: None, authored_index: 0, position: Vec3::ZERO,
        color: [0.1, 0.2, 0.3], intensity: 4. * std::f32::consts::PI,
        range: 48., room: None,
    });
    let mut lamp_publisher = SourceLightPublisher::new();
    let publish_lamp = |rooms: &mut WorldRooms, scene: &mut Scene,
        publisher: &mut SourceLightPublisher, origin| {
        rooms.publish_models(scene, origin, 0., publisher, &light).unwrap();
        assert!(rooms.published_points.is_none());
        let header = ModelLightHeader::pack(&light, true);
        rooms.publish_point_lights(publisher, header, Vec3::ZERO).unwrap();
        for eye in [Vec3::ZERO, origin + Vec3::X * 350.] {
            let mut expected_header = header;
            let expected = menilla_assets::model_lighting::pack_point_lights(
                &mut expected_header, eye, rooms.point_lights());
            let mut effect_header = header;
            let selected = rooms.effect_points(&mut effect_header, eye);
            assert_eq!(&*selected, expected.as_slice());
            assert_eq!(effect_header, expected_header);
            if eye == Vec3::ZERO {
                assert!(Arc::ptr_eq(&selected, &rooms.published_points.as_ref().unwrap().1));
            }
        }
        publisher.bindings().frame.snapshot().bytes().chunks_exact(4)
            .map(|word| f32::from_le_bytes(word.try_into().unwrap())).collect::<Vec<_>>()
    };
    let point_row = (menilla_assets::model_lighting::LIGHT_HEADER_ROWS + 2) * 4;
    let first = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, Vec3::ZERO);
    assert_eq!(lamp_rooms.point_lights().len(), 2);
    assert_eq!(lamp_rooms.point_lights()[0].position, Vec3::ZERO,
        "WMO fixtures keep their source order ahead of placed M2 lights");
    assert_eq!(&first[point_row..point_row + 8], &[6., 26., 28., 48., 2.1, 1.2, 0.6, 0.]);
    assert_eq!(publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, Vec3::ZERO), first);

    lamp_rooms.frame.as_mut().unwrap().placements[0].visible[0] = false;
    let hidden = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, Vec3::ZERO);
    assert!(!lamp_rooms.point_lights()[1].room_admitted);
    assert_eq!(hidden[20 * 4], 1., "warm geometry does not freeze camera PVS admission");
    assert_eq!(&hidden[point_row..point_row + 8], &[0.; 8]);
    lamp_rooms.frame.as_mut().unwrap().placements[0].visible[0] = true;
    assert_eq!(publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, Vec3::ZERO), first);

    scene.edit_node(lamp).set_position(20., 20., 30.);
    scene.update_matrix_world();
    let moved = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, Vec3::ZERO);
    assert_eq!(&moved[point_row..point_row + 3], &[16., 26., 28.]);
    let origin = Vec3::new(100., 0., 0.);
    let shifted = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(&shifted[point_row..point_row + 3], &[116., 26., 28.],
        "an origin-only change still changes the actual absolute placement");
    lamp_rooms.bind_model(&mut scene, &assets, lamp, &lamp_model,
        Some(PlacementId(8)), Some(&[0])).unwrap();
    let rebound = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(rebound[20 * 4], 1., "a new room is effective even at the same transform");
    lamp_rooms.bind_model(&mut scene, &assets, lamp, &lamp_model,
        Some(PlacementId(8)), Some(&[1])).unwrap();
    let regrouped = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(regrouped[20 * 4], 2., "same-placement group enrichment invalidates old room inputs");
    lamp_rooms.redress_model(&mut scene, &assets, lamp, &lamp_model).unwrap();
    assert_eq!(publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin), regrouped);

    lamp_rooms.prop_lights.insert((PlacementId(9), 0), Arc::new(
        source_world_lights::StaticPropLight {
            placement: PlacementId(9), doodad_index: 0, model_path: lamp_model.path.clone(),
            world: menilla_assets::environment_data::SourceTransform {
                translation: [120., 20., 30.], rotation: Quat::IDENTITY.to_array(), scale: [2.; 3],
            },
            groups: Arc::from([0]), room: None, light: PropLight::Exterior,
        }));
    // Neither bind can advance the point light's room before this publication.
    lamp_rooms.bind_doodad(lamp, PlacementId(9), 0);
    lamp_rooms.bind_doodad(lamp, PlacementId(9), 0);
    let old_room = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(old_room[20 * 4], 2., "late prop metadata retains this pass's already-captured room");
    let new_room = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(new_room[20 * 4], 1., "the next pass must capture the prop's new room");
    lamp_rooms.bind_model(&mut scene, &assets, lamp, &lamp_model,
        Some(PlacementId(8)), Some(&[1])).unwrap();
    assert_eq!(publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin), old_room,
        "explicit registration first supplies the light's room");
    assert_eq!(publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin), new_room,
        "the bound MODD restores its authored group on the next light pass");
    scene.remove_node(lamp);
    let removed = publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin);
    assert_eq!(lamp_rooms.point_lights().len(), 1, "a missing root cannot leak its retained light");
    assert_eq!(removed[20 * 4], 1.);

    // Positively decoded empty lights retain source provenance without adding point rows.
    let typed_models = lamp_rooms.stats()["typed_m2_light_models"]
        .as_u64()
        .unwrap();
    let mut empty_light_model = model.clone();
    empty_light_model.path = "binding-index-empty-light.m2".into();
    lamp_rooms.register_prepared_m2(
        &empty_light_model.path,
        Arc::new(StaticM2LightInput {
            bounds: empty_light_model.authored_bounds.clone(),
            lights: Vec::new(),
        }),
    );
    let empty_light = scene.instantiate(prefab.as_ref());
    lamp_rooms
        .bind_model(
            &mut scene,
            &assets,
            empty_light,
            &empty_light_model,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        lamp_rooms.stats()["typed_m2_light_models"].as_u64(),
        Some(typed_models + 1)
    );
    assert_eq!(
        publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin),
        removed
    );
    scene.edit_node(empty_light).set_position(40., 50., 60.);
    scene.update_matrix_world();
    lamp_rooms
        .redress_model(&mut scene, &assets, empty_light, &empty_light_model)
        .unwrap();
    assert_eq!(
        publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin),
        removed
    );
    scene.remove_node(empty_light);
    assert_eq!(
        publish_lamp(&mut lamp_rooms, &mut scene, &mut lamp_publisher, origin),
        removed
    );
    assert_eq!(
        lamp_rooms.stats()["typed_m2_light_models"].as_u64(),
        Some(typed_models + 1),
        "unloading an empty-light instance must not erase its decoded source"
    );
}

#[test]
fn constant_leaf_consumers_follow_overlaps_redress_compaction_and_failed_material_recovery() {
    use menilla_assets::{
        model_lighting::{resolve_model_lighting, LightingSampleInput, WmoCrossfade},
        source_wmo_portal::PlacementPvs,
    };
    struct Fixture {
        assets: AssetServer,
        scene: Scene,
        rooms: WorldRooms,
        lights: SourceLightPublisher,
        model: PublishedModel,
        victim: NodeHandle,
        outer: NodeHandle,
        inner: NodeHandle,
        tail: NodeHandle,
    }
    impl Fixture {
        fn new(reuse: bool, query: CameraQuery) -> Self {
            let assets = AssetServer::new();
            let decoded = menilla_assets::DecodedModel::static_mesh(
                "binding-visibility-triangle",
                vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
                vec![[0., 0., 1.]; 3],
                vec![[0., 0.], [1., 0.], [0., 1.]],
                vec![0, 1, 2],
                vec![255; 4],
                [1, 1],
            )
            .unwrap();
            let model = menilla_assets::publish_decoded_appearance(
                &assets,
                "binding-visibility-triangle",
                &decoded,
            )
            .unwrap();
            let prefab = assets.prefabs.get(model.handle).unwrap();
            let mut scene = Scene::new();
            let victim = scene.instantiate(prefab.as_ref());
            let outer = scene.create_node_with_name("outer visibility owner");
            let inner = scene.instantiate(prefab.as_ref());
            scene.attach(inner, outer);
            let tail = scene.instantiate(prefab.as_ref());
            for root in [victim, outer, tail] {
                scene.edit_node(root).set_position(0., 0., -3.);
            }
            scene.update_matrix_world();
            let mut rooms = WorldRooms::default();
            for root in [victim, outer, inner, tail] {
                rooms
                    .bind_model(&mut scene, &assets, root, &model, Some(PlacementId(7)), Some(&[1]))
                    .unwrap();
            }
            rooms.set_visibility_reuse(reuse);
            rooms.sample(query).unwrap();
            rooms.frame.as_mut().unwrap().placements.push(PlacementPvs {
                id: PlacementId(7),
                visible: vec![false, true],
                interior_fog: vec![false; 2],
                liquid_visited: vec![false; 2],
                iters: 1,
            });
            Self { assets, scene, rooms, lights: SourceLightPublisher::new(), model,
                   victim, outer, inner, tail }
        }

        fn leaf(&self, root: NodeHandle) -> NodeHandle {
            self.rooms.binding(root).unwrap().parts[0].node
        }

        fn publish(&mut self, light: &ResolvedModelLighting) -> serde_json::Value {
            self.rooms
                .publish_models(&mut self.scene, Vec3::ZERO, 0., &mut self.lights, light)
                .unwrap();
            self.rooms.publication_snapshot(&self.scene, &self.assets)
        }

        fn redress_shared_leaf(&mut self) {
            let previous = self.leaf(self.inner);
            let mesh = self.scene.mesh(previous).unwrap().clone();
            self.scene.remove_node(previous);
            let leaf = self.scene.add_mesh_to_parent(mesh, self.inner);
            self.scene.set_name(leaf, "batch_0");
            for root in [self.outer, self.inner] {
                self.rooms.redress_model(&mut self.scene, &self.assets, root, &self.model).unwrap();
            }
            self.scene.update_matrix_world();
        }

        fn reuse_removed_root_slot(&mut self) -> NodeHandle {
            let slot = self.victim.to_bits() & u64::from(u32::MAX);
            let root = (0..16)
                .map(|_| self.scene.create_node())
                .find(|node| node.to_bits() & u64::from(u32::MAX) == slot)
                .expect("the removed actual prefab releases its root slot");
            let prefab = self.assets.prefabs.get(self.model.handle).unwrap();
            let body = self.scene.instantiate(prefab.as_ref());
            self.scene.attach(body, root);
            self.scene.edit_node(root).set_position(0., 0., -3.);
            self.scene.update_matrix_world();
            self.rooms
                .bind_model(&mut self.scene, &self.assets, root, &self.model,
                            Some(PlacementId(7)), Some(&[1]))
                .unwrap();
            // A real stale handle must not tint or fade the new generation.
            self.rooms.set_actor_body_visual(self.victim, Some(0.), Some([9; 3]));
            root
        }
    }
    let query = CameraQuery {
        eye_wow: [0.; 3],
        rotation: Quat::IDENTITY,
        clip_from_world: Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.),
        projection: menilla_assets::source_liquid::CameraProjection::Perspective {
            fov_y: 45f32.to_radians(), aspect: 1., near: 0.1,
        },
    };
    let light = resolve_model_lighting(
        &benilla_formats::Atmosphere::DEFAULT,
        LightingSampleInput {
            map: 0, camera_wow: query.eye_wow, minute: 720, minute_f: 720.,
            submersion: benilla_formats::Submersion::Dry, eye_z: 0., ghost: false,
            sky_density: 0., farclip: 100., wmo_fog_target: None, delta_seconds: 0.,
        },
        &mut WmoCrossfade::default(),
    );
    let mut cached = Fixture::new(true, query);
    let mut full = Fixture::new(false, query);
    let publish_equal = |cached: &mut Fixture, full: &mut Fixture| {
        assert_eq!(cached.publish(&light), full.publish(&light),
                   "incremental constant-leaf publication must match the real full walk");
    };
    for _ in 0..3 {
        publish_equal(&mut cached, &mut full);
    }
    // A logical owner still controls the visibility of a node with an editor-installed mesh.
    // A later, already current physical owner must observe its hide during this same pass.
    for fixture in [&mut cached, &mut full] {
        let leaf = fixture.leaf(fixture.inner);
        let mesh = fixture.scene.mesh(leaf).unwrap().clone();
        fixture.rooms.binding_mut(fixture.outer).unwrap().parts[0].logical =
            Some(Box::new(native_cells::LogicalCellPart { mesh, parent: fixture.outer }));
        fixture.rooms.bind_model(&mut fixture.scene, &fixture.assets, fixture.outer,
                                 &fixture.model, Some(PlacementId(7)), Some(&[0])).unwrap();
    }
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        assert!(fixture.scene.node(fixture.leaf(fixture.inner)).unwrap().visible);
        fixture.rooms.binding_mut(fixture.outer).unwrap().parts[0].logical = None;
        fixture.rooms.bind_model(&mut fixture.scene, &fixture.assets, fixture.outer,
                                 &fixture.model, Some(PlacementId(7)), Some(&[1])).unwrap();
    }
    for _ in 0..3 {
        publish_equal(&mut cached, &mut full);
    }
    for fixture in [&mut cached, &mut full] {
        assert_eq!(fixture.leaf(fixture.outer), fixture.leaf(fixture.inner));
        fixture.rooms.bind_model(&mut fixture.scene, &fixture.assets, fixture.outer,
                                 &fixture.model, Some(PlacementId(7)), Some(&[0])).unwrap();
    }
    // No camera/PVS/transform edit dirties the later owner: only the earlier
    // binding's same-pass hide can wake its warmed validation.
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        assert!(!fixture.rooms.binding(fixture.outer).unwrap().gate.0.read()[0].visible);
        assert!(fixture.rooms.binding(fixture.inner).unwrap().gate.0.read()[0].visible);
        assert!(fixture.scene.node(fixture.leaf(fixture.inner)).unwrap().visible,
                "the later overlapping owner must restore the physical leaf in this pass");
        fixture.redress_shared_leaf();
    }
    for _ in 0..3 {
        publish_equal(&mut cached, &mut full);
    }
    for fixture in [&mut cached, &mut full] {
        fixture.scene.remove_node(fixture.victim);
    }
    // Exercise production root-loss compaction before a later, unique leaf is
    // touched, so an old Vec index cannot accidentally target a surviving row.
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        let tail = fixture.leaf(fixture.tail);
        fixture.scene.edit_node(tail).set_visible(false);
    }
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        assert!(fixture.scene.node(fixture.leaf(fixture.tail)).unwrap().visible);
    }
    let fresh = [cached.reuse_removed_root_slot(), full.reuse_removed_root_slot()];
    for _ in 0..3 {
        publish_equal(&mut cached, &mut full);
    }
    for (fixture, root) in [(&mut cached, fresh[0]), (&mut full, fresh[1])] {
        let leaf = fixture.leaf(root);
        fixture.scene.edit_node(leaf).set_visible(false);
    }
    publish_equal(&mut cached, &mut full);
    for (fixture, root) in [(&mut cached, fresh[0]), (&mut full, fresh[1])] {
        let part = &fixture.rooms.binding(root).unwrap().parts[0];
        assert!(fixture.scene.node(part.node).unwrap().visible);
        let material = fixture.assets.materials.get(part.material).unwrap();
        assert_eq!(material.as_custom::<WowSurfaceMaterial>().unwrap().instance().w, 1.,
                   "the removed generation cannot contribute its body alpha to a new root");
    }

    let mut pending = Vec::new();
    for fixture in [&mut cached, &mut full] {
        let part = &fixture.rooms.binding(fixture.tail).unwrap().parts[0];
        assert!(part.last_published.is_some(), "the real tail publication was warm and complete");
        let handle = part.material;
        let material = fixture.assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap().clone();
        fixture.assets.materials.mark_failed(handle, "fixture late material".into());
        assert!(fixture.assets.materials.get(handle).is_none());
        fixture.rooms.set_actor_body_visual(fixture.tail, Some(0.4), None);
        pending.push((handle, surface));
    }
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        assert!(fixture.rooms.binding(fixture.tail).unwrap().parts[0].last_published.is_none(),
                "the real failed material must leave publication incomplete");
    }
    for (fixture, (handle, surface)) in [&mut cached, &mut full].into_iter().zip(pending) {
        surface.set_instance(Vec3::ONE.extend(0.125));
        fixture.assets.materials.insert_ready(handle, myth::resources::Material::new_custom(surface));
        let material = fixture.assets.materials.get(handle).unwrap();
        assert_eq!(material.as_custom::<WowSurfaceMaterial>().unwrap().instance().w, 0.125,
                   "same-handle restoration really starts with the wrong physical alpha");
    }
    // No node/gate/camera event follows restoration: failed publication itself
    // must remain a retry reason, including after the frontier was consumed.
    publish_equal(&mut cached, &mut full);
    for fixture in [&mut cached, &mut full] {
        let part = &fixture.rooms.binding(fixture.tail).unwrap().parts[0];
        let material = fixture.assets.materials.get(part.material).unwrap();
        let expected = menilla_assets::source_auras::quantized_alpha(0.4);
        assert_eq!(material.as_custom::<WowSurfaceMaterial>().unwrap().instance().w, expected);
        assert!(part.last_published.is_some());
    }
}
