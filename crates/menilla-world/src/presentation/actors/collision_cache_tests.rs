use super::*;
use crate::presentation::actors::{ActorChange, ActorInput, ClientPickFacts, ClientPicking};
use crate::runtime::{
    camera::CameraCollision,
    source_picking::{PickKind, PickRay},
};
use benilla_protocol::{EntityKind, ObjectFields};
use menilla_movement::{BodyWorld, Capsule, Vec3 as BodyVec3};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires installed WoW MPQs and a headless GPU; real Mesa elevator model"]
fn installed_unloaded_transport_holds_only_its_current_chunk_until_attachment_or_failure() {
    use crate::presentation::actors::prepare::ActorPreparation;
    use menilla_movement::BodyGeometry;

    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let a = [10., 10., 20.];
    let b = [110., 10., 30.];
    let mut geometry = BodyGeometry::flat_floor(150.);
    geometry.terrain_tiles = Some(vec![[31, 31]]);
    let body = BodyWorld::new(&geometry).unwrap().with_gather_readiness(
        view.gather_readiness.clone(),
        view.gather_readiness.generation(),
    );
    let ready = |p| body.gather_ready(p, p, 0xf00000);
    assert!(ready(a) && ready(b));
    let fields = |kind, display| {
        ObjectFields::from_pairs(&[
            (2, 0x21),
            (4, 1f32.to_bits()),
            (8, display),
            (13, 1f32.to_bits()),
            (21, kind),
        ])
    };
    let guid = 0xf120_0000_0000_0001;
    let input = |fields, position_wow| ActorInput {
        guid,
        kind: EntityKind::GameObject,
        fields,
        position_wow,
        orientation: 0.,
    };
    let lift = fields(11, 360); // Mesa Elevator, ElevatorCar.mdx
    let mobile_lift = fields(15, 360);
    let ship = fields(15, 3015); // TransportShip.wmo
    let door = fields(0, 360);

    // Force an actual asynchronous open failure, keeping the display DBC from the install.
    view.client_actors.preparation = Some(
        ActorPreparation::start(std::env::temp_dir().join("menilla-absent-transport-model-data"))
            .unwrap(),
    );
    view.observe_client_actor(&mut engine, input(&lift, a), ActorChange::Create)
        .unwrap();
    assert!(!ready(a) && ready(b));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready(a) {
        assert!(Instant::now() < deadline, "failed transport stayed pending");
        view.poll_client_actor_preparation().unwrap();
        std::thread::yield_now();
    }
    assert_eq!(view.client_actor_preparation_stats().failed, 1);
    view.remove_client_actor(&mut engine, guid);
    view.cancel_client_actor_preparation();
    view.enable_client_actor_preparation().unwrap();

    for fields in [&ship, &door] {
        view.observe_client_actor(&mut engine, input(fields, a), ActorChange::Create)
            .unwrap();
        assert!(ready(a), "only transport doodads register a chunk");
        view.remove_client_actor(&mut engine, guid);
    }
    view.observe_client_actor(&mut engine, input(&mobile_lift, a), ActorChange::Create)
        .unwrap();
    assert!(!ready(a));
    view.retire_client_actor(&mut engine, guid);
    assert!(
        ready(a),
        "the entity stops holding the chunk when it retires"
    );
    view.observe_client_actor(&mut engine, input(&lift, a), ActorChange::Create)
        .unwrap();
    assert!(!ready(a) && ready(b));
    view.update_client_transport_pose(&mut engine, guid, b, Quat::IDENTITY.to_array())
        .unwrap();
    assert!(ready(a) && !ready(b));
    let deadline = Instant::now() + Duration::from_secs(20);
    while view.client_actor_root(guid).is_none() {
        assert!(Instant::now() < deadline, "real elevator did not attach");
        view.poll_client_actor_preparation().unwrap();
        view.finish_client_actor_frame(&mut engine, &[input(&lift, b)])
            .unwrap();
        std::thread::yield_now();
    }
    assert!(
        ready(b),
        "the installed elevator no longer blocks gathering"
    );
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU; real transport ship"]
fn installed_transport_keeps_visible_deck_and_current_collision_on_the_same_gameobject() {
    use crate::presentation::actors::ActorStatus;
    use myth::resources::AntiAliasingMode;

    let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut chain).unwrap();
    // GAMEOBJECT_DISPLAYID 3015 is also used by the pinned transport packet fixture.
    let display = 3015;
    let source = catalog
        .model_path(display)
        .expect("authored transport display");
    assert!(source.to_ascii_lowercase().ends_with("transportship.wmo"));
    let ship = menilla_assets::scene::PreparedWmo::read_permissive(&mut chain, source).unwrap();
    let raw_rotation = Quat::from_rotation_z(0.65).to_array();
    let rotation = menilla_assets::coords::wow_rotation(raw_rotation);
    let vertices: Vec<_> = ship
        .physical
        .positions
        .iter()
        .map(|&vertex| rotation * menilla_assets::wow_to_myth(vertex))
        .collect();
    let radius = vertices.iter().map(|p| p.length()).fold(1.0, f32::max);
    let (deck_point, _) = ship
        .physical
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(|triangle| {
            let [a, b, c] = triangle.map(|i| vertices[i as usize]);
            let normal = (b - a).cross(c - a);
            let area = normal.length();
            (area > 1e-3 && normal.y >= area * 0.95).then_some(((a + b + c) / 3., area))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("an authored horizontal physical deck face");

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let mut first = view.options.anchor_wow;
    first[2] += 200. + radius;
    let first_world = menilla_assets::wow_to_myth(first);
    let shift = Vec3::new(4. * radius + 40., 23., 0.);
    let second = menilla_assets::myth_to_wow(first_world + shift);
    // The spawn quaternion and sampled yaw intentionally differ.
    let fields = ObjectFields::from_pairs(&[
        (2, 0x21),
        (4, 1f32.to_bits()),
        (8, display),
        (13, 1f32.to_bits()),
        (14, 1),
    ]);
    let guid = 0xF120_0000_0000_0001;
    let input = |position_wow| ActorInput {
        guid,
        kind: EntityKind::GameObject,
        fields: &fields,
        position_wow,
        orientation: 0.,
    };
    let ActorStatus::Ready(root) = view
        .observe_client_actor(&mut engine, input(first), ActorChange::Create)
        .unwrap()
    else {
        panic!("transport should use its real GameObject model");
    };
    assert!(view
        .update_client_transport_pose(&mut engine, guid, first, raw_rotation)
        .unwrap());
    view.client_motion_collision_source(&engine).unwrap();
    let first_query = first_world + deck_point + Vec3::Y * 0.25;
    let first_floor = view
        .client_ground_height(menilla_assets::myth_to_wow(first_query))
        .unwrap();
    assert!((first_floor - (first_query.y - view.origin.y - 0.25)).abs() < 0.26);
    let origin = view.origin;
    let cast_deck_support = |body: &BodyWorld, query: Vec3| {
        let center = query + Vec3::Y * 2. - origin;
        body.cast_mover(
            &Capsule::player(),
            BodyVec3::from_array(center.to_array()),
            BodyVec3::NEG_Y * 2.,
            0.01,
        )
        .map(|hit| hit.entity)
    };
    let support = cast_deck_support(&view.client_prepared_body_world().unwrap(), first_query)
        .expect("physical deck support");
    assert_eq!(view.client_transport_for_support(support), Some(guid));
    assert_eq!(view.client_transport_for_support(0), None);
    // This point in the ship's authored MCVP volume is above the walking surface.
    let aboard = first_world + rotation * menilla_assets::wow_to_myth([0., 0., 5.]);
    let contains = |view: &WorldView, engine: &Engine, point: Vec3| {
        view.client_transport_contains(engine, guid, menilla_assets::myth_to_wow(point))
    };
    assert!(contains(&view, &engine, aboard));
    assert!(!contains(&view, &engine, aboard + Vec3::Y * 500.));

    let eye = first_world + Vec3::new(0.8, 0.85, 1.1) * radius;
    let camera_rotation = {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        scene
            .edit_node(view.camera.node)
            .set_position_vec(eye - view.origin)
            .look_at(first_world - view.origin);
        scene
            .camera_mut(view.camera.node)
            .unwrap()
            .set_aa_mode(AntiAliasingMode::None);
        scene.node(view.camera.node).unwrap().transform.rotation
    };
    view.set_client_camera(
        &mut engine,
        menilla_assets::myth_to_wow(eye),
        camera_rotation,
    )
    .unwrap();
    view.update(&mut engine, 0.).unwrap();
    engine.update(0.);
    let leaves: Vec<_> = {
        let scene = engine.scene_manager.active_scene().unwrap();
        let mut pending = vec![root];
        let mut leaves = Vec::new();
        while let Some(node) = pending.pop() {
            let entry = scene.node(node).unwrap();
            pending.extend_from_slice(entry.children());
            if scene.mesh(node).is_some() {
                leaves.push((node, entry.visible));
            }
        }
        leaves
    };
    assert!(
        !leaves.is_empty(),
        "the canonical GameObject supplied real ship geometry"
    );
    let render = |view: &mut WorldView, engine: &mut Engine| {
        view.prepare_render(engine).unwrap();
        view.compose(engine).unwrap().0.render();
        engine.readback_pixels().unwrap()
    };
    let first_rgba = render(&mut view, &mut engine);
    for &(node, _) in &leaves {
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(node)
            .set_visible(false);
    }
    let hidden_rgba = render(&mut view, &mut engine);
    assert!(
        first_rgba
            .chunks_exact(4)
            .zip(hidden_rgba.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
            > 8
    );
    for &(node, visible) in &leaves {
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(node)
            .set_visible(visible);
    }

    // Seat the same snapshot entry point used by the native controller after
    // the world/render work above, so any settled terrain is part of the base.
    let stationary = view.client_motion_collision_source(&engine).unwrap();
    let first_body = view.client_prepared_body_world().unwrap();
    let first_ground = view.client_ground_query().unwrap();
    let support = cast_deck_support(&first_body, first_query).expect("settled deck support");
    assert_eq!(view.client_transport_for_support(support), Some(guid));
    let installed = view.client_collision_parts.borrow().dynamic.clone();
    let before_move = view.client_collision_stats();
    let revision = view.client_collision_revision();
    assert!(view
        .update_client_transport_pose(&mut engine, guid, second, raw_rotation)
        .unwrap());
    assert_ne!(view.client_collision_revision(), revision);
    assert!(view.client_ground_query().is_none());
    assert!(view.client_prepared_body_world().is_none());
    assert_eq!(view.client_transport_for_support(support), None);
    assert!(!contains(&view, &engine, aboard));
    assert!(contains(&view, &engine, aboard + shift));
    let revision = view.client_collision_revision();
    assert_eq!(
        view.observe_client_actor(&mut engine, input(second), ActorChange::Refresh)
            .unwrap(),
        ActorStatus::Ready(root),
    );
    assert!(view
        .update_client_actor_pose(&mut engine, input(second))
        .unwrap());
    assert_eq!(view.client_collision_revision(), revision);
    let moved_source = view.client_motion_collision_source(&engine).unwrap();
    assert!(installed.shares_shapes(&view.client_collision_parts.borrow().dynamic));
    let moved_body = view.client_prepared_body_world().unwrap();
    let moved_ground = view.client_ground_query().unwrap();
    let after_move = view.client_collision_stats();
    assert!(Arc::ptr_eq(&stationary, &moved_source));
    assert!(!Arc::ptr_eq(&first_body, &moved_body));
    assert_eq!(
        after_move.static_body_builds,
        before_move.static_body_builds
    );
    assert_eq!(after_move.dynamic_builds, before_move.dynamic_builds + 1);
    assert_eq!(
        after_move.go_camera_piece_builds,
        before_move.go_camera_piece_builds
    );
    assert!(after_move.go_camera_piece_reuses > before_move.go_camera_piece_reuses);

    let moved_query = first_query + shift;
    let second_floor = view
        .client_ground_height(menilla_assets::myth_to_wow(moved_query))
        .expect("authored deck at the updated GameObject position");
    let moved_support = cast_deck_support(&moved_body, moved_query).expect("moved deck support");
    assert_eq!(view.client_transport_for_support(moved_support), Some(guid));
    assert!((second_floor - first_floor - shift.y).abs() < 0.01);
    assert!(cast_deck_support(&moved_body, first_query).is_none());
    assert!(cast_deck_support(&first_body, moved_query).is_none());
    assert_eq!(cast_deck_support(&first_body, first_query), Some(support));
    assert!(moved_ground.cast_down(first_query, 2.).is_none());
    assert!(first_ground.cast_down(moved_query, 2.).is_none());
    assert!(
        (first_ground.cast_down(first_query, 2.).unwrap() - (first_floor + origin.y)).abs() < 0.01
    );

    let second_rgba = render(&mut view, &mut engine);
    assert_ne!(second_rgba, first_rgba);
    let scene = engine.scene_manager.active_scene().unwrap();
    let (_, rendered_rotation, rendered_position) = scene
        .world_transform(root)
        .unwrap()
        .to_scale_rotation_translation();
    assert!(rendered_rotation.dot(rotation).abs() > 0.99999);
    assert!(rendered_position.distance(first_world + shift - view.origin) < 0.01);

    // A further timetable sample must reuse every already prepared hull.
    let third_shift = shift * 2.;
    let third = menilla_assets::myth_to_wow(first_world + third_shift);
    assert!(view
        .update_client_transport_pose(&mut engine, guid, third, raw_rotation)
        .unwrap());
    assert_eq!(view.client_transport_for_support(moved_support), None);
    view.client_motion_collision_source(&engine).unwrap();
    let third_body = view.client_prepared_body_world().unwrap();
    let third_support = cast_deck_support(&third_body, first_query + third_shift)
        .expect("third sampled deck support");
    assert_eq!(view.client_transport_for_support(third_support), Some(guid));
    assert_eq!(
        cast_deck_support(&moved_body, moved_query),
        Some(moved_support)
    );
    assert!(cast_deck_support(&third_body, moved_query).is_none());
    assert!(moved_ground.cast_down(moved_query, 2.).is_some());
    let third_ground = view.client_ground_query().unwrap();
    assert!(third_ground.cast_down(moved_query, 2.).is_none());
    assert!(third_ground
        .cast_down(first_query + third_shift, 2.)
        .is_some());
    let after_third = view.client_collision_stats();
    assert_eq!(after_third.dynamic_builds, after_move.dynamic_builds + 1);
    assert_eq!(
        after_third.go_camera_piece_builds,
        before_move.go_camera_piece_builds
    );
    assert_eq!(
        after_third.go_camera_piece_reuses - after_move.go_camera_piece_reuses,
        after_move.go_camera_piece_reuses - before_move.go_camera_piece_reuses,
    );

    // A descriptor notice may perform a real transform write before the later
    // identical frame projection. The current collision must already be stale.
    let revision = view.client_collision_revision();
    let descriptor_move = menilla_assets::myth_to_wow(first_world + third_shift + Vec3::Y * 3.);
    view.observe_client_actor(&mut engine, input(descriptor_move), ActorChange::Refresh)
        .unwrap();
    assert_ne!(view.client_collision_revision(), revision);
    assert!(view.client_ground_query().is_none());
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU; real Mesa elevator"]
fn installed_mesa_elevator_uses_its_scaled_m2_header_volume() {
    use crate::presentation::actors::ActorStatus;

    let data = benilla_formats::wow_data().expect("installed read-only WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut chain).unwrap();
    // The Mesa Elevator GO (entry 4170) has GameObjectDisplayInfo display 360.
    let display = 360;
    let source = catalog.model_path(display).expect("authored lift display");
    assert!(source.to_ascii_lowercase().ends_with("elevatorcar.mdx"));
    let bounds = benilla_formats::load_m2_bounds(&mut chain, source).unwrap();

    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(128, 128, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let guid = 0xF110_0000_0000_104A;
    let scale = 1.5f32;
    let fields = ObjectFields::from_pairs(&[
        (2, 0x21),
        (3, 4170),
        (4, scale.to_bits()),
        (8, display),
        (13, 1f32.to_bits()),
        (14, 1),
        (21, 11),
    ]);
    let first = view.options.anchor_wow;
    let rotation = Quat::from_rotation_z(0.65);
    let sample_point = |at: [f32; 3], local: Vec3| {
        (Vec3::from_array(at) + rotation * (local * scale)).to_array()
    };
    let low = Vec3::from_array(bounds.bbox_min);
    let high = Vec3::from_array(bounds.bbox_max);
    let mut near_roof = (low + high) * 0.5;
    near_roof.z = high.z - 0.25;
    let inside = sample_point(first, near_roof);
    let outside = sample_point(first, near_roof + Vec3::Z * 0.5);

    assert!(matches!(
        view.observe_client_actor(
            &mut engine,
            ActorInput {
                guid,
                kind: EntityKind::GameObject,
                fields: &fields,
                position_wow: first,
                orientation: 0.,
            },
            ActorChange::Create,
        )
        .unwrap(),
        ActorStatus::Ready(_)
    ));
    assert!(!view.client_transport_contains(&engine, guid, inside));
    view.update_client_transport_pose(&mut engine, guid, first, rotation.to_array())
        .unwrap();
    assert!(view.client_transport_contains(&engine, guid, inside));
    assert!(!view.client_transport_contains(&engine, guid, outside));

    let mut second = first;
    second[2] += 100.;
    view.update_client_transport_pose(&mut engine, guid, second, rotation.to_array())
        .unwrap();
    assert!(!view.client_transport_contains(&engine, guid, inside));
    assert!(view.client_transport_contains(&engine, guid, sample_point(second, near_roof)));
    assert!(!view.client_transport_contains(
        &engine,
        guid,
        sample_point(second, near_roof + Vec3::Z * 0.5),
    ));
}

/// Reuse the resident-world setup for an optimized, socket-free publication probe.
/// Run in separate processes with/without MENILLA_PROFILE: its per-binding probes
/// have measurable cost and are excluded from the primary before/after comparison.
#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; publication CPU timing, no socket/account"]
fn installed_resident_model_publication_timing_uses_fixed_source_clocks() {
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA");
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(320, 200, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    assert!(
        view.stats.load_errors.is_empty(),
        "actual resident geometry must load"
    );
    let mut eye = view.options.anchor_wow;
    eye[2] += 2.;
    let mut tick = 0u32;
    let summary = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        let count = values.len();
        serde_json::json!({
            "count":count, "mean":values.iter().sum::<f64>() / count as f64,
            "p50":values[count / 2], "p95":values[(count * 95 / 100).min(count - 1)],
            "max":values[count - 1],
        })
    };
    let mut cases = Vec::new();
    for moving in [false, true] {
        let mut phases = std::collections::BTreeMap::<String, Vec<f64>>::new();
        let mut probes = std::collections::BTreeMap::<String, Vec<f64>>::new();
        for index in 0..300 {
            tick += 1;
            view.set_client_clock(100. + f64::from(tick) / 60.).unwrap();
            let yaw = if moving {
                0.9 + index as f32 * 0.002
            } else {
                0.9
            };
            view.set_client_camera(
                &mut engine,
                eye,
                Quat::from_euler(EulerRot::YXZ, yaw, -0.25, 0.),
            )
            .unwrap();
            let before = Instant::now();
            view.update(&mut engine, 1. / 60.).unwrap();
            let world = before.elapsed();
            let before = Instant::now();
            engine.update(1. / 60.);
            let engine_time = before.elapsed();
            if index < 60 {
                continue;
            }
            for (name, duration) in view.update_timings().into_iter().chain([
                ("world_update_total", world),
                ("engine_update_total", engine_time),
            ]) {
                phases
                    .entry(name.into())
                    .or_default()
                    .push(duration.as_secs_f64() * 1000.);
            }
            if let Some(profile) = view.model_publication_profile() {
                for (name, duration) in profile.timings() {
                    probes
                        .entry(name.into())
                        .or_default()
                        .push(duration.as_secs_f64() * 1000.);
                }
            }
        }
        cases.push(serde_json::json!({
            "camera":if moving {"rotating"} else {"stationary"},
            "milliseconds":phases.into_iter().map(|(key, values)|(key,summary(values))).collect::<std::collections::BTreeMap<_,_>>(),
            "instrumented_milliseconds":probes.into_iter().map(|(key, values)|(key,summary(values))).collect::<std::collections::BTreeMap<_,_>>(),
        }));
    }
    let report = serde_json::json!({
        "scope":"Actual installed resident world; CPU publication/engine update only, no UI, sockets, render submit or FPS claim",
        "data":"User-provided installed MPQ patch chain; not archived",
        "warmup_frames_per_case":60,"sample_frames_per_case":240,"step_seconds":1. / 60.,
        "fine_probes":std::env::var("MENILLA_PROFILE").is_ok_and(|value|value == "1"),
        "map":view.options.map,"anchor_wow":view.options.anchor_wow,
        "cases":cases,
    });
    if let Some(path) = std::env::var_os("MENILLA_PUBLICATION_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }
    eprintln!("[model-publication-actual] {report}");
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; actual geometry, no socket/account"]
fn installed_resident_collision_bvhs_survive_real_go_create_move_and_remove() {
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::load_gameobject_catalog(&mut chain).unwrap();
    let mut candidates = catalog
        .iter()
        .filter(|(_, path)| path.to_ascii_lowercase().contains("barrel"))
        .map(|(id, path)| (id, path.to_owned()))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(id, _)| *id);
    let mut available = candidates.into_iter().filter_map(|(id, path)| {
        let hull = benilla_formats::load_m2_collision_hull(&mut chain, &path).ok()?;
        (!hull.is_empty()).then_some((id, path, hull))
    });
    let (display, path, hull) = available
        .next()
        .expect("installed barrel with an actual physical M2 hull");
    let (other_display, other_path, _) = available
        .find(|(_, other_path, _)| !other_path.eq_ignore_ascii_case(&path))
        .expect("a second installed barrel model with a distinct physical source");
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut view = WorldView::load_client_at(
        &mut engine,
        crate::ViewOptions {
            data,
            ..Default::default()
        },
        100.,
    )
    .unwrap();
    let cold_walking = view.client_collision_stats().static_body_prepare;
    let geometry = view.client_collision_geometry(&engine).unwrap();
    let base = view.client_prepared_body_world().unwrap();
    let t = Instant::now();
    let camera = view.client_camera_collision(&engine).unwrap();
    let cold_camera = t.elapsed();
    let static_camera = view.client_static_camera_collision(&engine).unwrap();
    let static_epoch = view.client_static_collision_revision();
    let fields = ObjectFields::from_pairs(&[(2, 0x21), (4, 1f32.to_bits()), (8, display), (14, 1)]);
    let mut at = view.options.anchor_wow;
    at[2] += 200.; // isolate this real hull from resident roofs/terrain, without changing geometry
    let local = menilla_assets::wow_to_myth(at) - view.origin;
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for p in &hull.positions {
        let p = menilla_assets::wow_to_myth(*p) + local;
        lo = lo.min(p);
        hi = hi.max(p);
    }
    let center = (lo + hi) * 0.5;
    let from = center + Vec3::Z * ((hi.z - lo.z) + 4.);
    let movement = Vec3::NEG_Z * ((hi.z - lo.z) * 2. + 8.);
    assert!(
        base.cast_mover(
            &Capsule::player(),
            BodyVec3::from_array(from.to_array()),
            BodyVec3::from_array(movement.to_array()),
            0.01
        )
        .is_none()
    );
    let old_camera = camera.cast_camera(from, movement, false);
    let mut picking = ClientPicking::default();
    let ray = PickRay {
        origin: from,
        direction: Vec3::NEG_Z,
    };
    let t = Instant::now();
    let old_pick = view
        .client_pick_ray(&engine, &mut picking, ray, [], |_| None)
        .unwrap();
    let cold_pick = t.elapsed();
    let mut samples = Vec::new();
    let mut publication_checks = Vec::new();
    let mut check_publication = |view: &mut WorldView,
                                 engine: &mut Engine,
                                 phase: &str,
                                 camera_case: usize| {
        let eye = center + view.origin + Vec3::new(camera_case as f32 * 1.5, 3., 12.);
        view.set_client_camera(
            engine,
            menilla_assets::myth_to_wow(eye),
            Quat::from_euler(
                EulerRot::YXZ,
                camera_case as f32 * 0.2,
                -0.2 - camera_case as f32 * 0.08,
                0.,
            ),
        )
        .unwrap();
        // Run the real clocks/ramps once, then compare each publication
        // route at that same source time and zero further simulation delta.
        view.set_client_clock(100. + publication_checks.len() as f64 / 60.)
            .unwrap();
        view.update(engine, 1. / 60.).unwrap();
        engine.update(1. / 60.);
        view.prepare_render(engine).unwrap();
        let publish = |view: &mut WorldView, engine: &mut Engine| {
            // Isolate the actual writer. Repeating WorldView/Engine.update(0)
            // would rerun sibling sky/pose/loading owners despite zero delta.
            let light = view.last_light.expect("real source light frame");
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            view.rooms
                .publish_models(scene, view.origin, 0., &mut view.lights, &light)
                .unwrap();
            view.rooms.publication_snapshot(scene, &engine.assets)
        };
        let render = |view: &mut WorldView, engine: &mut Engine| {
            let mut pixels = Vec::new();
            for _ in 0..3 {
                // Use the actual source composition contract. It configures
                // source gamma and disables generic temporal SSAO/SSR/SSGI;
                // raw Engine rendering would retain unrelated default passes.
                let (composer, _) = view
                    .compose(engine)
                    .expect("actual source world composition");
                composer.render();
                pixels = engine.renderer.readback_pixels().unwrap();
            }
            pixels
        };
        view.rooms.set_visibility_reuse(false);
        let full = publish(view, engine);
        let full_profile = view.model_publication_profile();
        assert!(full.as_array().is_some_and(|rows| !rows.is_empty()));
        let full_pixels = render(view, engine);
        assert_eq!(full_pixels.len(), 64 * 64 * 4);
        let first = &full_pixels[..4];
        let nonuniform_pixels = full_pixels
            .chunks_exact(4)
            .filter(|pixel| *pixel != first)
            .count();
        assert!(
            nonuniform_pixels > 24,
            "the actual resident frame must contain visible source output"
        );
        let render_only_pixels = render(view, engine);
        let render_control_changed = full_pixels
            .chunks_exact(4)
            .zip(render_only_pixels.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "[model-publication-render-control] {}",
            serde_json::json!({
                "phase":phase,"camera_case":camera_case,"render_render_changed_pixels":render_control_changed,
                "engine_frame":engine.frame_time().frame_count,"engine_time":engine.frame_time().time,
            })
        );
        assert_eq!(
            render_control_changed, 0,
            "render/render GPU control: {phase}/{camera_case}"
        );
        // A zero simulation delta does not freeze every GPU temporal input.
        // Prove that an ordinary full/full repeat is stable before attributing
        // any pixel difference to the memoization switch.
        let full_frame_time = engine.frame_time();
        let full_repeat = publish(view, engine);
        assert_eq!(
            full, full_repeat,
            "full/full CPU control: {phase}/{camera_case}"
        );
        let full_repeat_pixels = render(view, engine);
        let full_control_changed = full_pixels
            .chunks_exact(4)
            .zip(full_repeat_pixels.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        eprintln!(
            "[model-publication-gpu-control] {}",
            serde_json::json!({
                "phase":phase,"camera_case":camera_case,"full_full_changed_pixels":full_control_changed,
                "engine_frame_before":full_frame_time.frame_count,
                "engine_frame_after":engine.frame_time().frame_count,
                "engine_time_before":full_frame_time.time,"engine_time_after":engine.frame_time().time,
            })
        );
        assert_eq!(
            full_control_changed, 0,
            "same-clock full/full GPU control: {phase}/{camera_case}"
        );
        view.rooms.set_visibility_reuse(true);
        let cached = publish(view, engine);
        let initial_profile = view.model_publication_profile();
        assert_eq!(
            full, cached,
            "actual gates/materials/effects: {phase}/{camera_case}"
        );
        let cached_pixels = render(view, engine);
        assert_eq!(
            full_pixels, cached_pixels,
            "same-clock actual GPU output: {phase}/{camera_case}"
        );
        let hit = publish(view, engine);
        assert_eq!(
            full, hit,
            "memo-hit gates/materials/effects: {phase}/{camera_case}"
        );
        let hit_pixels = render(view, engine);
        assert_eq!(
            full_pixels, hit_pixels,
            "memo-hit GPU output: {phase}/{camera_case}"
        );
        let counters = view.model_publication_profile().map(|profile| {
                let full = full_profile.unwrap();
                let initial = initial_profile.unwrap();
                assert!(full.part_writes > 0 && full.writer_reuses == 0);
                assert!(initial.part_writes > 0 && initial.writer_reuses == 0);
                assert!(profile.writer_reuses > 0);
                serde_json::json!({
                    "full":{"part_writes":full.part_writes,"writer_reuses":full.writer_reuses,
                        "scene_reused":full.scene_visibility_reused},
                    "initial":{"part_writes":initial.part_writes,"writer_reuses":initial.writer_reuses,
                        "scene_reused":initial.scene_visibility_reused},
                    "hit":{"part_writes":profile.part_writes,"writer_reuses":profile.writer_reuses,
                        "scene_reused":profile.scene_visibility_reused}})
            });
        let hidden_leaf = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            view.rooms
                .hide_published_constant_leaf(scene)
                .expect("real world constant leaf")
        };
        let repaired = publish(view, engine);
        assert!(
            engine
                .scene_manager
                .active_scene()
                .unwrap()
                .node(hidden_leaf)
                .unwrap()
                .visible,
            "an external constant-leaf visibility flip must reenter and repair the writer"
        );
        assert_eq!(
            full, repaired,
            "external-hide repair: {phase}/{camera_case}"
        );
        // A foreign visibility writer can run after the renderer has consumed
        // its own journal. Exercise the real constant-leaf consumer, including
        // raw storage replacement and expiry of its independent bounded history.
        if phase == "create" && camera_case == 0 {
            for case in [
                "borrow_then_render_ack",
                "raw_mutation",
                "raw_store_replacement",
                "history_overflow",
            ] {
                // Settle the previous repair's owned write before the foreign
                // edit, so an already-dirty row cannot mask a missing event.
                for _ in 0..2 {
                    assert_eq!(
                        full,
                        publish(view, engine),
                        "stable publication before foreign edit: {case}"
                    );
                }
                let scene = engine.scene_manager.active_scene_mut().unwrap();
                match case {
                    "borrow_then_render_ack" => {
                        scene.node_mut(hidden_leaf).unwrap().visible = false
                    }
                    "raw_mutation" => scene.nodes.get_mut(hidden_leaf).unwrap().visible = false,
                    "raw_store_replacement" => {
                        let mut replacement = Scene::new();
                        *replacement.nodes = scene.nodes.clone();
                        replacement.nodes.get_mut(hidden_leaf).unwrap().visible = false;
                        std::mem::swap(&mut scene.nodes, &mut replacement.nodes);
                    }
                    "history_overflow" => {
                        scene.edit_node(hidden_leaf).set_visible(false);
                        let unrelated = scene.create_node();
                        for index in 0..8_200 {
                            scene.edit_node(unrelated).set_visible(index % 2 == 0);
                        }
                        scene.remove_node(unrelated);
                    }
                    _ => unreachable!(),
                }
                assert!(
                    !scene.node(hidden_leaf).unwrap().visible,
                    "foreign edit must actually hide the leaf: {case}"
                );
                let render_cursor = scene.render_mutations().cursor;
                assert!(scene.acknowledge_render_mutations(render_cursor));
                let repaired = publish(view, engine);
                assert!(
                    engine
                        .scene_manager
                        .active_scene()
                        .unwrap()
                        .node(hidden_leaf)
                        .unwrap()
                        .visible,
                    "publication must repair a foreign hide after renderer acknowledgement: {case}"
                );
                assert_eq!(
                    full, repaired,
                    "foreign visibility consumer snapshot: {case}"
                );
                assert_eq!(
                    full_pixels,
                    render(view, engine),
                    "foreign visibility consumer GPU bytes: {case}"
                );
                eprintln!(
                    "[constant-leaf-change-consumer] {}",
                    serde_json::json!({
                        "case":case,"actual_hidden_leaf_repaired":true,"same_clock_snapshot_equal":true,
                        "actual_gpu_bytes_equal":true,"renderer_acknowledged_before_repair":true,
                    })
                );
            }
        }
        if let Some(profile) = view.model_publication_profile() {
            assert!(profile.part_writes > 0);
        }
        publication_checks.push(serde_json::json!({"phase":phase,"camera_case":camera_case,
                "same_clock_gate_material_effect_parity":true,"gpu_changed_pixels":0,
                "nonuniform_pixels":nonuniform_pixels,"bindings":full.as_array().unwrap().len(),
                "external_leaf_hide_repaired":true,"profile":counters}));
    };
    let probe_reach = (hi - lo).length() * 4. + 10.;
    let probes = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ];
    let signatures = |world: &BodyWorld| {
        probes.map(|axis| {
            world
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array((center + axis * probe_reach).to_array()),
                    BodyVec3::from_array((-axis * probe_reach * 2.).to_array()),
                    0.01,
                )
                .map(|hit| hit.distance.to_bits())
        })
    };
    let mut unscaled = None;
    for (phase, shift) in [
        ("create", 0.),
        ("scale", 0.),
        ("move", 30.),
        ("remove", 30.),
    ] {
        if phase == "create" {
            view.observe_client_actor(
                &mut engine,
                ActorInput {
                    guid: 0xf110_0000_0000_0042,
                    kind: EntityKind::GameObject,
                    fields: &fields,
                    position_wow: at,
                    orientation: 0.,
                },
                ActorChange::Create,
            )
            .unwrap();
        } else if phase == "scale" {
            let scaled =
                ObjectFields::from_pairs(&[(2, 0x21), (4, 2f32.to_bits()), (8, display), (14, 1)]);
            view.observe_client_actor(
                &mut engine,
                ActorInput {
                    guid: 0xf110_0000_0000_0042,
                    kind: EntityKind::GameObject,
                    fields: &scaled,
                    position_wow: at,
                    orientation: 0.,
                },
                ActorChange::Field {
                    index: 4,
                    old: 1f32.to_bits(),
                    new: 2f32.to_bits(),
                },
            )
            .unwrap();
            view.tick_client_scales(&mut engine, 1.);
        } else if phase == "move" {
            let mut moved = at;
            moved[1] -= shift;
            view.update_client_pose(&mut engine, 0xf110_0000_0000_0042, moved, 0.)
                .unwrap();
        } else {
            assert!(view.remove_client_actor(&mut engine, 0xf110_0000_0000_0042));
        }
        engine.update(0.);
        let t = Instant::now();
        let now_geometry = view.client_collision_geometry(&engine).unwrap();
        let now = view.client_prepared_body_world().unwrap();
        let walking = t.elapsed();
        let t = Instant::now();
        let now_camera = view.client_camera_collision(&engine).unwrap();
        let camera_time = t.elapsed();
        let t = Instant::now();
        let pick = view
            .client_pick_ray(&engine, &mut picking, ray, [], |_| None)
            .unwrap();
        let pick_time = t.elapsed();
        assert_eq!(view.client_static_collision_revision(), static_epoch);
        assert!(Arc::ptr_eq(
            &static_camera,
            &view.client_static_camera_collision(&engine).unwrap()
        ));
        assert_eq!(
            pick.world_distance, old_pick.world_distance,
            "GO hull is not mouse-world occlusion"
        );
        let full = BodyWorld::new(&now_geometry).unwrap();
        assert_eq!(now.fingerprint(), full.fingerprint());
        let all_hulls = {
            let cache = view.client_collision_parts.borrow();
            let mut hulls = cache.body.as_ref().unwrap().ground.to_vec();
            hulls.extend_from_slice(&cache.dynamic.ground);
            hulls
        };
        let full_ground =
            SourceGroundQuery::with_body_hulls(Arc::new(view.rooms.source().clone()), &all_hulls);
        let ground = view.client_ground_query().unwrap();
        for point in [center + Vec3::Y * 10., Vec3::new(0., 10., 0.)] {
            let absolute = point + view.origin;
            for length in [1., 20., 300.] {
                assert_eq!(
                    ground.cast_hit(absolute, length),
                    full_ground.cast_hit(absolute, length),
                    "actual cached ground must keep full source height and normal"
                );
            }
            assert_eq!(
                ground.entity_outdoors(absolute),
                full_ground.entity_outdoors(absolute)
            );
        }
        for (origin, step) in [
            (from, movement),
            (Vec3::new(0., 10., 0.), Vec3::NEG_Y * 20.),
        ] {
            let a = now
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(origin.to_array()),
                    BodyVec3::from_array(step.to_array()),
                    0.01,
                )
                .map(|h| (h.entity, h.distance.to_bits()));
            let b = full
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(origin.to_array()),
                    BodyVec3::from_array(step.to_array()),
                    0.01,
                )
                .map(|h| (h.entity, h.distance.to_bits()));
            assert_eq!(
                a, b,
                "same actual geometry must return the same authoritative hit"
            );
        }
        if phase == "create" {
            assert!(
                now.cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(from.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01
                )
                .is_some(),
                "actual GO adds a physical blocker"
            );
            assert!(
                now_camera.cast_camera(from, movement, false).is_some(),
                "actual GO blocks the camera"
            );
            let target = view
                .client_pick_ray(&engine, &mut picking, ray, [0xf110_0000_0000_0042], |_| {
                    Some(ClientPickFacts {
                        kind: PickKind::Object { interactive: true },
                        admitted: true,
                        selectable: true,
                        mounted: false,
                    })
                })
                .unwrap();
            assert!(
                target.object.is_some(),
                "GO target remains a separate real posed-model candidate"
            );
            unscaled = Some(signatures(&now));
        } else if phase == "scale" {
            assert_ne!(
                Some(signatures(&now)),
                unscaled,
                "actual GO scale easing must change the queried hull, not only an epoch counter"
            );
        } else {
            assert!(
                now.cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(from.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01
                )
                .is_none(),
                "moved/removed GO leaves no stale hull"
            );
            assert_eq!(now_camera.cast_camera(from, movement, false), old_camera);
        }
        for camera_case in 0..2 {
            check_publication(&mut view, &mut engine, phase, camera_case);
        }
        samples.push(
            serde_json::json!({"phase":phase,"walking_ms":walking.as_secs_f64()*1000.,
            "camera_ms":camera_time.as_secs_f64()*1000.,"pick_ms":pick_time.as_secs_f64()*1000.,
            "geometry_clone_ms":view.client_collision_stats().geometry_clone.as_secs_f64()*1000.,
            "prepared_overlay_ms":view.client_collision_stats().prepared_overlay.as_secs_f64()*1000.,
            "ground_publication_ms":view.client_collision_stats().ground_publication.as_secs_f64()*1000.,
            "prepared_static_meshes_reused":now.preparation_stats().reused_shapes}),
        );
    }
    // Two real overlapping objects share no allocation identity. Rebuilding one
    // must keep the other's prepared piece and the previous query snapshot live.
    let first = 0xf110_0000_0000_0042;
    let second = 0xf110_0000_0000_0043;
    let create = |view: &mut WorldView, engine: &mut Engine, guid, position_wow| {
        view.observe_client_actor(
            engine,
            ActorInput {
                guid,
                kind: EntityKind::GameObject,
                fields: &fields,
                position_wow,
                orientation: 0.,
            },
            ActorChange::Create,
        )
        .unwrap();
    };
    create(&mut view, &mut engine, first, at);
    create(&mut view, &mut engine, second, at);
    engine.update(0.);
    let _ = view.client_collision_geometry(&engine).unwrap();
    let old_query = view.client_camera_collision(&engine).unwrap();
    let old_body = view.client_prepared_body_world().unwrap();
    let (old_root, first_piece, second_piece) = {
        let cache = view.client_collision_parts.borrow();
        let record = |guid| {
            cache
                .dynamic
                .records
                .iter()
                .find(|r| r.key.guid == guid)
                .unwrap()
        };
        (
            record(first).key.root,
            record(first).camera.clone(),
            record(second).camera.clone(),
        )
    };
    // Drive the real static publication boundary, with another independently
    // prepared resident base. Unchanged GO owners must survive that boundary;
    // the old full body/camera snapshots above remain concurrently live.
    let republish_static = |view: &mut WorldView, engine: &Engine, ready: bool| {
        let inputs = view.client_static_collision_inputs(engine).unwrap();
        let source = view.rooms.source_snapshot();
        let prepared = inputs.prepare(&mut view.chain, source).unwrap();
        assert!(view.publish_client_static_collision(prepared));
        assert_eq!(view.client_prepared_body_world().is_some(), ready);
        assert_eq!(view.client_ground_query().is_some(), ready);
    };
    let before_static = view.client_collision_stats();
    republish_static(&mut view, &engine, true);
    let published_overlay = view.client_prepared_body_world().unwrap();
    let unchanged = view.client_collision_geometry(&engine).unwrap();
    let unchanged_body = view.client_prepared_body_world().unwrap();
    assert!(Arc::ptr_eq(&published_overlay, &unchanged_body), "consume the worker publication without rebuilding it");
    let full_unchanged = BodyWorld::new(&unchanged).unwrap();
    let after_static = view.client_collision_stats();
    assert_eq!(
        after_static.static_body_builds - before_static.static_body_builds,
        1
    );
    assert_eq!(
        after_static.static_camera_builds - before_static.static_camera_builds,
        1
    );
    assert_eq!(
        after_static.go_camera_piece_builds - before_static.go_camera_piece_builds,
        0
    );
    assert_eq!(
        after_static.go_camera_piece_reuses - before_static.go_camera_piece_reuses,
        2
    );
    assert_eq!(unchanged_body.fingerprint(), old_body.fingerprint());
    assert_eq!(unchanged_body.fingerprint(), full_unchanged.fingerprint());
    let cast_body = |world: &BodyWorld, start: Vec3, step: Vec3| {
        world
            .cast_mover(
                &Capsule::player(),
                BodyVec3::from_array(start.to_array()),
                BodyVec3::from_array(step.to_array()),
                0.01,
            )
            .map(|hit| {
                (
                    hit.entity,
                    hit.distance.to_bits(),
                    hit.normal1.to_array().map(f32::to_bits),
                )
            })
    };
    for (start, step) in [(from, movement), (from, Vec3::ZERO), (center, Vec3::Y)] {
        assert_eq!(
            cast_body(&unchanged_body, start, step),
            cast_body(&full_unchanged, start, step)
        );
        assert_eq!(
            cast_body(&unchanged_body, start, step),
            cast_body(&old_body, start, step)
        );
    }
    assert!(!Arc::ptr_eq(
        &static_camera,
        &view.client_static_camera_collision(&engine).unwrap()
    ));
    {
        let cache = view.client_collision_parts.borrow();
        for (guid, expected) in [(first, &first_piece), (second, &second_piece)] {
            let record = cache
                .dynamic
                .records
                .iter()
                .find(|r| r.key.guid == guid)
                .unwrap();
            assert!(Arc::ptr_eq(expected, &record.camera));
            assert!(record.body_pin.is_some());
        }
    }
    let static_query = view.client_camera_collision(&engine).unwrap();
    for (start, step) in [(from, movement), (from, Vec3::ZERO), (center, Vec3::Y)] {
        assert_eq!(
            static_query.cast_camera(start, step, false),
            old_query.cast_camera(start, step, false)
        );
    }
    // A GO transform can change while the residency worker owns its snapshot.
    // Publish the valid static base, but never install the stale combined query.
    let before_stale = view.client_collision_stats();
    let pending_inputs = view.client_static_collision_inputs(&engine).unwrap();
    let pending_source = view.rooms.source_snapshot();
    let pending = pending_inputs.prepare(&mut view.chain, pending_source).unwrap();
    let entity = view.client_actors.actors[&first].entity;
    engine.scene_manager.get_scene_mut(view.scene_handle).unwrap()
        .edit_node(entity).set_scale_xyz(1.125, 0.875, 1.25);
    view.note_go_collision_change(first, "scale");
    engine.update(0.);
    assert!(view.publish_client_static_collision(pending));
    let after_stale_publication = view.client_collision_stats();
    // The static base is valid: this extra publication must count once even
    // though its captured GO overlay is rejected. The fallback below must not
    // build that already-published static base again.
    assert_eq!(after_stale_publication.static_body_builds, before_stale.static_body_builds + 1);
    assert_eq!(after_stale_publication.static_camera_builds, before_stale.static_camera_builds + 1);
    assert_eq!(after_stale_publication.dynamic_builds, before_stale.dynamic_builds);
    assert!(view.client_prepared_body_world().is_none());
    assert!(view.client_ground_query().is_none());
    let fallback_geometry = view.client_collision_geometry(&engine).unwrap();
    let after_stale_fallback = view.client_collision_stats();
    assert_eq!(after_stale_fallback.static_body_builds, after_stale_publication.static_body_builds);
    assert_eq!(after_stale_fallback.static_camera_builds, after_stale_publication.static_camera_builds);
    assert_eq!(after_stale_fallback.dynamic_builds, before_stale.dynamic_builds + 1);
    let fallback = view.client_prepared_body_world().unwrap();
    let oracle = BodyWorld::new(&fallback_geometry).unwrap();
    assert_eq!(fallback.fingerprint(), oracle.fingerprint());
    for axis in probes {
        let start = center + axis * probe_reach;
        let step = -axis * probe_reach * 2.;
        assert_eq!(cast_body(&fallback, start, step), cast_body(&oracle, start, step));
    }
    // A real same-GUID create with a different display/model at the next
    // static boundary still rebuilds it; the unchanged peer keeps its piece.
    let other_fields =
        ObjectFields::from_pairs(&[(2, 0x21), (4, 1f32.to_bits()), (8, other_display), (14, 1)]);
    assert!(view.remove_client_actor(&mut engine, first));
    view.observe_client_actor(
        &mut engine,
        ActorInput {
            guid: first,
            kind: EntityKind::GameObject,
            fields: &other_fields,
            position_wow: at,
            orientation: 0.,
        },
        ActorChange::Create,
    )
    .unwrap();
    engine.update(0.);
    let before_model = view.client_collision_stats();
    republish_static(&mut view, &engine, false);
    let changed = view.client_collision_geometry(&engine).unwrap();
    let changed_body = view.client_prepared_body_world().unwrap();
    let full_changed = BodyWorld::new(&changed).unwrap();
    assert_eq!(changed_body.fingerprint(), full_changed.fingerprint());
    for axis in probes {
        let start = center + axis * probe_reach;
        let step = -axis * probe_reach * 2.;
        assert_eq!(
            cast_body(&changed_body, start, step),
            cast_body(&full_changed, start, step)
        );
    }
    let after_model = view.client_collision_stats();
    assert_eq!(
        after_model.go_camera_piece_builds - before_model.go_camera_piece_builds,
        1
    );
    assert_eq!(
        after_model.go_camera_piece_reuses - before_model.go_camera_piece_reuses,
        1
    );
    {
        let cache = view.client_collision_parts.borrow();
        let changed = cache
            .dynamic
            .records
            .iter()
            .find(|r| r.key.guid == first)
            .unwrap();
        let peer = cache
            .dynamic
            .records
            .iter()
            .find(|r| r.key.guid == second)
            .unwrap();
        assert!(
            changed
                .key
                .model
                .contains(&format!("client-object:{other_display}:"))
        );
        assert!(
            changed
                .key
                .model
                .to_ascii_lowercase()
                .contains(&other_path.to_ascii_lowercase())
        );
        assert!(!Arc::ptr_eq(&first_piece, &changed.camera));
        assert!(Arc::ptr_eq(&second_piece, &peer.camera));
    }
    let before_recreate = view.client_collision_stats();
    assert!(view.remove_client_actor(&mut engine, first));
    let mut far_at = at;
    far_at[1] -= 30.;
    create(&mut view, &mut engine, first, far_at);
    let entity = view.client_actors.actors[&first].entity;
    engine
        .scene_manager
        .get_scene_mut(view.scene_handle)
        .unwrap()
        .edit_node(entity)
        .set_scale_xyz(1.5, 0.75, 2.);
    view.note_go_collision_change(first, "scale");
    engine.update(0.);
    let complete = view.client_collision_geometry(&engine).unwrap();
    let current = view.client_prepared_body_world().unwrap();
    let after_recreate = view.client_collision_stats();
    assert_eq!(
        after_recreate.go_camera_piece_builds - before_recreate.go_camera_piece_builds,
        1
    );
    assert_eq!(
        after_recreate.go_camera_piece_reuses - before_recreate.go_camera_piece_reuses,
        1
    );
    let full = BodyWorld::new(&complete).unwrap();
    assert_eq!(current.fingerprint(), full.fingerprint());
    {
        let cache = view.client_collision_parts.borrow();
        let record = |guid| {
            cache
                .dynamic
                .records
                .iter()
                .find(|r| r.key.guid == guid)
                .unwrap()
        };
        assert_ne!(old_root, record(first).key.root);
        assert!(!Arc::ptr_eq(&first_piece, &record(first).camera));
        assert!(Arc::ptr_eq(&second_piece, &record(second).camera));
    }
    for start in [from, from + Vec3::X * 30.] {
        let cast = |world: &BodyWorld| {
            world
                .cast_mover(
                    &Capsule::player(),
                    BodyVec3::from_array(start.to_array()),
                    BodyVec3::from_array(movement.to_array()),
                    0.01,
                )
                .map(|hit| {
                    (
                        hit.entity,
                        hit.distance.to_bits(),
                        hit.normal1.to_array().map(f32::to_bits),
                    )
                })
        };
        assert_eq!(cast(&current), cast(&full));
    }
    for guid in [first, second] {
        assert!(view.remove_client_actor(&mut engine, guid));
    }
    let _ = view.client_collision_geometry(&engine).unwrap();
    let removed_query = view.client_camera_collision(&engine).unwrap();
    assert_eq!(removed_query.cast_camera(from, movement, false), old_camera);
    assert!(old_query.cast_camera(from, movement, false).is_some());
    assert!(
        old_body
            .cast_mover(
                &Capsule::player(),
                BodyVec3::from_array(from.to_array()),
                BodyVec3::from_array(movement.to_array()),
                0.01
            )
            .is_some()
    );
    let stats = view.client_collision_stats();
    // Initial base plus unchanged, stale-GO, and model-change publications.
    assert_eq!(stats.static_body_builds, 4);
    assert_eq!(stats.static_camera_builds, 4);
    assert_eq!(
        view.client_prepared_body_world().unwrap().fingerprint(),
        base.fingerprint()
    );
    assert_eq!(
        view.client_collision_geometry(&engine).unwrap().meshes,
        geometry.meshes
    );
    let publication_evidence = serde_json::json!({
        "scope":"Actual existing resident WorldView and GO lifecycle; normal scene/pose/material update once per case, then isolated production room writer with frozen sibling owners; actual source world composition and exact render/render, full/full, full/memo/hit controls; generic SSAO/SSR/SSGI disabled by the production composition contract",
        "size":[64,64],"cases":publication_checks,
    });
    if let Some(path) = std::env::var_os("MENILLA_VISIBILITY_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(
            path,
            serde_json::to_vec_pretty(&publication_evidence).unwrap(),
        )
        .unwrap();
    }
    eprintln!("[model-publication-parity] {publication_evidence}");
    eprintln!(
        "[collision-cache-actual] {}",
        serde_json::json!({"model":path,"display":display,
        "cold_walking_prepare_ms":cold_walking.as_secs_f64()*1000.,"cold_camera_ms":cold_camera.as_secs_f64()*1000.,
        "cold_pick_ms":cold_pick.as_secs_f64()*1000.,"samples":samples,"static_body_builds":stats.static_body_builds,
        "static_camera_builds":stats.static_camera_builds,
        "go_camera_piece_builds":stats.go_camera_piece_builds,
        "go_camera_piece_reuses":stats.go_camera_piece_reuses,
        "changes":view.client_collision_changes()})
    );
}
