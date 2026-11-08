//! Installed-source animation evidence, isolated from accounts and sockets.
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent, messages::ObjectType};
use menilla_assets::source_creature_animation::{MovementState, move_flags as f};
use menilla_session::world::ObjectWorld;
use menilla_world::{
    ViewOptions, WorldView,
    presentation::actors::{ActorChange, ActorFacingFrame, ActorInput, ActorMotionFrame},
};
use myth::prelude::*;
use serde_json::json;
#[path = "locomotion_tests/body.rs"]
mod body;

fn bone_rotation(engine: &Engine, root: NodeHandle, index: usize) -> Quat {
    bone_matrix(engine, root, index)
        .to_scale_rotation_translation()
        .1
}
fn bone_matrix(engine: &Engine, root: NodeHandle, index: usize) -> Mat4 {
    let scene = engine.scene_manager.active_scene().unwrap();
    let name = format!("m2_bone_{index}");
    let bone = scene
        .animation_mixers
        .get(root)
        .unwrap()
        .rig()
        .bones
        .iter()
        .copied()
        .find(|&node| scene.name(node) == Some(name.as_str()))
        .unwrap();
    Mat4::from(scene.world_transform(bone).unwrap())
}
fn angle(a: Quat, b: Quat) -> f32 {
    a.angle_between(b).abs()
}
fn scan_source_events(view: &WorldView, engine: &Engine) {
    // This standalone host performs the same one read-only event phase as
    // Native: after its drivers, before the world PostUpdate LOD election and
    // the Engine pose/clock update. No scanner runs from a repeated render.
    for actor in view.client_actor_entities() {
        view.scan_client_actor_entity_events(engine, actor.entity)
            .unwrap();
    }
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU; no socket/account/OS input"]
fn installed_human_locomotion_rotates_feet_and_countertwists_head_on_the_same_clock() {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    const SIZE: u32 = 512;
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("set MYTH_WOW_DATA");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let chars = benilla_formats::CharCreateCatalog::load(&mut chain).unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(SIZE, SIZE, None)).unwrap();
    let options = ViewOptions {
        data: data.clone(),
        ..Default::default()
    };
    let origin = options.anchor_wow;
    let mut view = WorldView::load_client_at(&mut engine, options, 1.).unwrap();
    let mut objects = ObjectWorld::default();
    objects.begin(42);
    let mut pairs = Vec::new();
    for sex in 0..2u8 {
        let display = chars.body_display(1, sex).unwrap();
        let path = if sex == 0 {
            r"Character\Human\Male\HumanMale.m2"
        } else {
            r"Character\Human\Female\HumanFemale.m2"
        };
        let bytes = chain.read(path).unwrap();
        let skeleton = benilla_formats::parse_m2_skeleton(&bytes).unwrap();
        let spine = skeleton.bones.iter().position(|b| b.key_bone == 4).unwrap();
        let head = skeleton.bones.iter().position(|b| b.key_bone == 6).unwrap();
        let foot = usize::from(
            benilla_formats::parse_m2_event_markers(&bytes)
                .unwrap()
                .iter()
                .find(|e| e.ident == *b"$FL0")
                .expect("actual left-foot marker")
                .bone,
        );
        let mut guids = [0; 2];
        let mut roots = Vec::new();
        for leg in 0..2 {
            let guid = 42 + u64::from(sex) * 2 + leg as u64;
            guids[leg] = guid;
            let position = [
                origin[0],
                origin[1] + if sex == 0 { 1.2 } else { -1.2 },
                origin[2],
            ];
            objects
                .apply(&SessionEvent::ObjectCreate {
                    guid,
                    kind: EntityKind::Player,
                    display_id: Some(display),
                    position,
                    orientation: 0.,
                    scale: 1.,
                    speeds: None,
                    mover: None,
                    transport_progress: None,
                    transport: None,
                    spline: None,
                    fields: ObjectFields::from_pairs(&[
                        (0, guid as u32),
                        (2, 0x19),
                        (4, 1f32.to_bits()),
                        (22, 100),
                        (28, 100),
                        (36, 0x0801 | (u32::from(sex) << 16)),
                        (46, 8),
                        (131, display),
                        (132, display),
                        (193, 0),
                        (194, 0),
                    ])
                    .into_created(ObjectType::Player),
                })
                .unwrap();
            objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
            let record = objects.object(guid).unwrap();
            view.observe_client_actor(
                &mut engine,
                ActorInput {
                    guid,
                    kind: EntityKind::Player,
                    fields: &record.fields,
                    position_wow: position,
                    orientation: 0.,
                },
                ActorChange::Create,
            )
            .unwrap();
            roots.push(view.client_actor_root(guid).unwrap());
        }
        pairs.push((sex, guids, [roots[0], roots[1]], [spine, head, foot]));
    }
    engine.update(0.);
    let center = pairs
        .iter()
        .map(|(_, _, roots, _)| {
            Vec3::from(
                engine
                    .scene_manager
                    .active_scene()
                    .unwrap()
                    .world_transform(roots[0])
                    .unwrap()
                    .translation,
            )
        })
        .sum::<Vec3>()
        / 2.;
    let target = center + Vec3::Y;
    let camera = view.camera_node();
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(camera)
        .set_position_vec(target + Vec3::new(3., 1.1, 5.8))
        .look_at(target);
    view.set_client_camera_lens(&mut engine, Camera::new_perspective(45., 1., 0.1))
        .unwrap();
    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .join("outputs/locomotion");
    std::fs::create_dir_all(&out).unwrap();
    let render = |engine: &mut Engine, show_controls: bool| {
        let mut pixels = Vec::new();
        for _ in 0..3 {
            engine.update(0.);
            // The real renderer's visibility is per renderable, and room
            // publication has just reasserted the source mesh gates. Hide the
            // one control subtree after that settlement, without changing any
            // source geosets, pose, clock, alpha or material.
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            for (_, _, roots, _) in &pairs {
                let mut pending = vec![roots[usize::from(!show_controls)]];
                while let Some(node) = pending.pop() {
                    if let Some(n) = scene.node(node) {
                        pending.extend_from_slice(n.children());
                    }
                    if scene.mesh(node).is_some() {
                        scene.edit_node(node).set_visible(false);
                    }
                }
            }
            assert!(engine.render_active_scene());
            pixels = engine.renderer.readback_pixels().unwrap();
        }
        pixels
    };
    let save = |name: &str, pixels: &[u8]| {
        image::save_buffer(
            out.join(format!("{name}.png")),
            pixels,
            SIZE,
            SIZE,
            image::ColorType::Rgba8,
        )
        .unwrap()
    };
    let mut now = 1.;
    let mut evidence = Vec::new();
    for (name, flags, wanted) in [
        ("forward", f::FORWARD, 0.),
        ("backward", f::BACKWARD, 0.),
        ("left", f::STRAFE_LEFT, FRAC_PI_2),
        ("right", f::STRAFE_RIGHT, -FRAC_PI_2),
        ("forward-left", f::FORWARD | f::STRAFE_LEFT, FRAC_PI_4),
        ("forward-right", f::FORWARD | f::STRAFE_RIGHT, -FRAC_PI_4),
        ("backward-left", f::BACKWARD | f::STRAFE_LEFT, -FRAC_PI_4),
        ("backward-right", f::BACKWARD | f::STRAFE_RIGHT, FRAC_PI_4),
    ] {
        for _ in 0..12 {
            now += 0.1;
            view.set_client_clock(now).unwrap();
            for (_, guids, roots, _) in &pairs {
                for (leg, &guid) in guids.iter().enumerate() {
                    let record = objects.object(guid).unwrap();
                    let pose = record.pose().unwrap();
                    let input = ActorInput {
                        guid,
                        kind: EntityKind::Player,
                        fields: &record.fields,
                        position_wow: pose.position,
                        orientation: pose.orientation,
                    };
                    view.update_client_actor_pose(&mut engine, input).unwrap();
                    view.animate_client_actor(
                        &mut engine,
                        input,
                        ActorMotionFrame {
                            movement: MovementState {
                                flags,
                                speed: if flags & f::BACKWARD != 0 { 4.5 } else { 7. },
                                ..Default::default()
                            },
                            walk_speed: 2.5,
                            dt: 0.1,
                            facing: (leg == 0).then_some(ActorFacingFrame {
                                active_mover: true,
                                embodied: true,
                                turn_rate: std::f32::consts::PI,
                                ..Default::default()
                            }),
                        },
                    )
                    .unwrap();
                }
                // The control samples the exact same clip/clock with the same
                // rendered lower-body yaw, but no countertwist. It is not a
                // second gameplay owner and never writes canonical pose.
                let yaw = view.client_actor_animation_diagnostics(guids[0]).unwrap()
                    ["display_facing"]["body_yaw"]
                    .as_f64()
                    .unwrap() as f32;
                let scene = engine.scene_manager.active_scene_mut().unwrap();
                let display_seat = scene
                    .node(roots[1])
                    .unwrap()
                    .parent()
                    .expect("real source body display seat");
                // Native's display facing belongs to the actual body's seat,
                // which the next ordinary pose projection resets. M2 local
                // TRS remains authored and cannot carry a stale control yaw.
                scene
                    .edit_node(display_seat)
                    .set_rotation(Quat::from_rotation_y(yaw));
                scene.edit_node(roots[1]).set_visible(false);
            }
            scan_source_events(&view, &engine);
            view.update_at(&mut engine, 0.1, now).unwrap();
            let before = view
                .client_actor_animation_diagnostics(pairs[0].1[0])
                .unwrap()["source_ticks"]
                .as_u64()
                .unwrap();
            engine.update(0.1);
            let after = view
                .client_actor_animation_diagnostics(pairs[0].1[0])
                .unwrap()["source_ticks"]
                .as_u64()
                .unwrap();
            assert_eq!(
                after,
                before + 1,
                "exactly one source pose hook per engine update"
            );
            for (_, _, roots, _) in &pairs {
                for &root in roots {
                    assert!(
                        !engine
                            .scene_manager
                            .active_scene()
                            .unwrap()
                            .animation_mixers
                            .get(root)
                            .unwrap()
                            .pose_evaluation_enabled(),
                        "room publication cannot enable a second imported sampler"
                    );
                }
            }
        }
        for (sex, guids, roots, bones) in &pairs {
            let actual = view.client_actor_animation_diagnostics(guids[0]).unwrap();
            let control = view.client_actor_animation_diagnostics(guids[1]).unwrap();
            let model = view.client_actor_model(guids[0]).unwrap();
            let clip = actual["base_clip"].as_str().unwrap();
            let id = model.clips.iter().find(|c| c.name == clip).unwrap().anim_id;
            assert_eq!(
                id,
                if flags & f::BACKWARD != 0 { 13 } else { 5 },
                "source ground gait {name}"
            );
            assert_eq!(actual["base_clip"], control["base_clip"]);
            assert_eq!(actual["source_age_seconds"], control["source_age_seconds"]);
            assert!(actual["error"].is_null(), "{actual}");
            let yaw = actual["display_facing"]["body_yaw"].as_f64().unwrap() as f32;
            assert!(
                (yaw - wanted).abs() < 0.0001,
                "{name} yaw {yaw} != {wanted}"
            );
            assert_eq!(
                objects
                    .object(guids[0])
                    .unwrap()
                    .pose()
                    .unwrap()
                    .orientation,
                0.,
                "render facing never changes canonical aim/wire orientation"
            );
            let deltas = bones.map(|bone| {
                angle(
                    bone_rotation(&engine, roots[0], bone),
                    bone_rotation(&engine, roots[1], bone),
                )
            });
            evidence.push(json!({"sex":sex,"case":name,"flags":flags,"gait_id":id,
                "actual":actual,"control":control,"spine_head_foot_radians":deltas}));
            // Save numeric failures before asserting, so one expensive installed
            // world load provides usable evidence even when the rig path fails.
            std::fs::write(out.join("locomotion-gpu.json"),serde_json::to_vec_pretty(&json!({
                "scope":"actual installed Human Male/Female source driver/pose/GPU; no live server or OS input",
                "cases":evidence})).unwrap()).unwrap();
            assert!(
                (deltas[0] - wanted.abs() * 0.5).abs() < 0.002,
                "{name} SpineLow: {deltas:?}"
            );
            assert!(
                (deltas[1] - wanted.abs()).abs() < 0.002,
                "{name} Head: {deltas:?}"
            );
            assert!(
                deltas[2] < 0.002,
                "{name} source foot must keep the lower-body animation: {deltas:?}"
            );
        }
        // Adjacent one-variable images: the old raw-heading/no-twist display
        // and the production facing chain, with the exact same clip cursor.
        if matches!(name, "forward" | "left" | "right" | "backward-left") {
            for (_, _, roots, _) in &pairs {
                let scene = engine.scene_manager.active_scene_mut().unwrap();
                scene.edit_node(roots[0]).set_visible(false);
                scene.edit_node(roots[1]).set_visible(true);
                let display_seat = scene
                    .node(roots[1])
                    .unwrap()
                    .parent()
                    .expect("real source body display seat");
                scene.edit_node(display_seat).set_rotation(Quat::IDENTITY);
            }
            let baseline = render(&mut engine, true);
            save(&format!("{name}-raw-heading-control"), &baseline);
            for (_, _, roots, _) in &pairs {
                let scene = engine.scene_manager.active_scene_mut().unwrap();
                scene.edit_node(roots[0]).set_visible(true);
                scene.edit_node(roots[1]).set_visible(false);
            }
            let actual = render(&mut engine, false);
            save(&format!("{name}-facing"), &actual);
            if wanted != 0. {
                let changed = baseline
                    .chunks_exact(4)
                    .zip(actual.chunks_exact(4))
                    .filter(|(a, b)| {
                        a.iter()
                            .zip(b.iter())
                            .take(3)
                            .any(|(a, b)| a.abs_diff(*b) > 4)
                    })
                    .count();
                assert!(
                    changed > 24,
                    "{name} actual facing must reach GPU pixels: {changed}"
                );
            }
        }
    }
    // Source LOD is tested on these same real rigs, not a separate fixture
    // renderer. A controlled Embodied twin remains exempt behind the camera.
    let lod_step =
        |view: &mut WorldView, engine: &mut Engine, now: &mut f64, audible: bool, dt: f32| {
            *now += f64::from(dt);
            view.set_client_clock(*now).unwrap();
            for (sex, guids, _, _) in &pairs {
                for (leg, &guid) in guids.iter().enumerate() {
                    let record = objects.object(guid).unwrap();
                    let pose = record.pose().unwrap();
                    let input = ActorInput {
                        guid,
                        kind: EntityKind::Player,
                        fields: &record.fields,
                        position_wow: pose.position,
                        orientation: pose.orientation,
                    };
                    view.update_client_actor_pose(engine, input).unwrap();
                    view.animate_client_actor(
                        engine,
                        input,
                        ActorMotionFrame {
                            movement: MovementState {
                                flags: f::FORWARD,
                                speed: 7.,
                                ..Default::default()
                            },
                            walk_speed: 2.5,
                            dt,
                            facing: (leg == 0).then_some(ActorFacingFrame {
                                active_mover: *sex == 1,
                                embodied: *sex == 1,
                                more_audible: audible,
                                turn_rate: std::f32::consts::PI,
                                real_dt: dt,
                                ..Default::default()
                            }),
                        },
                    )
                    .unwrap();
                }
            }
            scan_source_events(view, engine);
            view.update_at(engine, dt, *now).unwrap();
            engine.update(dt);
        };
    let eye = Vec3::from(
        engine
            .scene_manager
            .active_scene()
            .unwrap()
            .world_transform(camera)
            .unwrap()
            .translation,
    );
    let largest_radius = pairs
        .iter()
        .map(|(_, guids, _, _)| {
            view.client_actor_model(guids[0])
                .unwrap()
                .authored_bounds
                .unwrap()
                .ring_footprint
                * 2.
                + 4.
        })
        .fold(6., f32::max);
    let away_eye = target + Vec3::Z * (largest_radius * 3. + 20.);
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(camera)
        .set_position_vec(away_eye)
        .look_at(away_eye + Vec3::Z);
    lod_step(&mut view, &mut engine, &mut now, false, 0.25);
    let initial = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert_eq!(initial["pose_parked"], false);
    lod_step(&mut view, &mut engine, &mut now, false, 0.25);
    assert_eq!(
        view.client_actor_animation_diagnostics(pairs[0].1[0])
            .unwrap()["pose_parked"],
        false
    );
    lod_step(&mut view, &mut engine, &mut now, false, 0.25);
    let parked = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert_eq!(
        parked["pose_parked"], true,
        "exact source half-second deadline"
    );
    let frozen = bone_matrix(&engine, pairs[0].2[0], pairs[0].3[2]);
    for _ in 0..4 {
        lod_step(&mut view, &mut engine, &mut now, false, 0.25);
    }
    let quiet = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert_eq!(
        quiet["frames"], parked["frames"],
        "parked pose writer performs no bone sample"
    );
    assert_eq!(
        quiet["source_event_scans"], parked["source_event_scans"],
        "unflagged parked event tracks are silent"
    );
    assert!(
        (quiet["source_age_seconds"].as_f64().unwrap()
            - parked["source_age_seconds"].as_f64().unwrap()
            - 1.)
            .abs()
            < 1e-5
    );
    assert_eq!(
        bone_matrix(&engine, pairs[0].2[0], pairs[0].3[2]),
        frozen,
        "actual parked foot matrix remains unchanged while the action clock advances"
    );
    lod_step(&mut view, &mut engine, &mut now, true, 0.25);
    let first_audible = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert!(
        first_audible["source_event_scans"].as_u64().unwrap()
            > quiet["source_event_scans"].as_u64().unwrap(),
        "this frame's MORE_AUDIBLE fact reaches the source scanner before the next PostUpdate LOD election"
    );
    assert_eq!(
        first_audible["frames"], quiet["frames"],
        "the current event flag does not wake or resample the parked pose"
    );
    for _ in 0..3 {
        lod_step(&mut view, &mut engine, &mut now, true, 0.25);
    }
    let audible = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert_eq!(audible["frames"], quiet["frames"]);
    assert!(
        audible["source_event_scans"].as_u64().unwrap()
            > quiet["source_event_scans"].as_u64().unwrap()
    );
    assert!(
        audible["source_event_markers"].as_u64().unwrap()
            > quiet["source_event_markers"].as_u64().unwrap(),
        "MORE_AUDIBLE retains actual Human run event crossings offscreen"
    );
    let embodied = view
        .client_actor_animation_diagnostics(pairs[1].1[0])
        .unwrap();
    assert_eq!(
        embodied["pose_parked"], false,
        "the source camera body never parks"
    );
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(camera)
        .set_position_vec(eye)
        .look_at(target);
    lod_step(&mut view, &mut engine, &mut now, false, 0.1);
    let awake = view
        .client_actor_animation_diagnostics(pairs[0].1[0])
        .unwrap();
    assert_eq!(awake["pose_parked"], false);
    assert_eq!(
        awake["frames"].as_u64().unwrap(),
        audible["frames"].as_u64().unwrap() + 1
    );
    std::fs::write(out.join("lod-gpu.json"),serde_json::to_vec_pretty(&json!({
        "scope":"actual Human rig/room publication/Engine animation phase; controlled source MORE_AUDIBLE fact, no server or OS input",
        "initial":initial,"parked":parked,"quiet":quiet,"audible":audible,
        "embodied":embodied,"awake":awake,"frozen_foot":frozen.to_cols_array(),
        "awake_foot":bone_matrix(&engine,pairs[0].2[0],pairs[0].3[2]).to_cols_array(),
        "never_parked_foot":bone_matrix(&engine,pairs[0].2[1],pairs[0].3[2]).to_cols_array(),
        "never_parked_driver":view.client_actor_animation_diagnostics(pairs[0].1[1]).unwrap()
    })).unwrap()).unwrap();
    assert!(
        bone_matrix(&engine, pairs[0].2[0], pairs[0].3[2])
            .abs_diff_eq(bone_matrix(&engine, pairs[0].2[1], pairs[0].3[2]), 0.0001),
        "waking source rig samples the same absolute-clock foot matrix as its never-parked twin"
    );
    body::verify(
        &mut view,
        &mut engine,
        objects,
        data,
        pairs[0].1[0],
        pairs[0].2[0],
        &mut now,
        &out,
    );
    view.unload(&mut engine);
}
