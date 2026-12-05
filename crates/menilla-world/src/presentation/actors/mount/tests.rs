use super::*;
use crate::presentation::actors::{ActorChange, ActorFacingFrame, ActorMotionFrame, ActorStatus};
use benilla_protocol::{field::FIELD_UNIT_MOUNTDISPLAYID, EntityKind, ObjectFields};
use menilla_assets::source_creature_animation::move_flags;
use myth::resources::AntiAliasingMode;

const RIDER: u64 = 0x42;
const HORSE_DISPLAY: u32 = 2404;
const RUN: u16 = 5;
const DT: f32 = 0.05;

fn tick(view: &mut WorldView, engine: &mut Engine, input: ActorInput<'_>, movement: MovementState) {
    tick_facing(view, engine, input, movement, None);
}

fn tick_facing(
    view: &mut WorldView,
    engine: &mut Engine,
    input: ActorInput<'_>,
    movement: MovementState,
    facing: Option<ActorFacingFrame>,
) {
    view.set_client_clock(view.seconds + f64::from(DT)).unwrap();
    if facing.is_some() {
        view.update_client_actor_pose(engine, input).unwrap();
    }
    assert!(view
        .animate_client_actor(
            engine,
            input,
            ActorMotionFrame {
                movement,
                walk_speed: select::DEFAULT_WALK_SPEED,
                dt: DT,
                facing,
            },
        )
        .unwrap());
    let entity = view.client_actors.actors[&input.guid].entity;
    view.scan_client_actor_entity_events(engine, entity)
        .unwrap();
    view.update(engine, DT).unwrap();
    engine.update(DT);
}

fn sampled_animation(pose: &ActorPoseHandle, model: &PublishedModel) -> Option<u16> {
    let (sequence, _) = pose.material_sequence()?;
    model
        .clips
        .iter()
        .find(|clip| clip.sequence == sequence)
        .map(|clip| clip.anim_id)
}

fn horse_animation(view: &WorldView) -> Option<u16> {
    let visual = view.client_actors.actors[&RIDER]
        .mount
        .visual
        .as_ref()
        .unwrap();
    sampled_animation(visual.pose.as_ref().unwrap(), &visual.model)
}

fn rider_animation(view: &WorldView) -> Option<u16> {
    let actor = &view.client_actors.actors[&RIDER];
    sampled_animation(
        actor.pose.as_ref().unwrap(),
        view.client_actor_model(RIDER).unwrap(),
    )
}

fn render(view: &mut WorldView, engine: &mut Engine) -> Vec<u8> {
    view.prepare_render(engine).unwrap();
    view.compose(engine).unwrap().0.render();
    engine.readback_pixels().unwrap()
}

fn check_settled_display_heading(
    view: &mut WorldView,
    engine: &mut Engine,
    input: ActorInput<'_>,
    display_seat: NodeHandle,
) {
    let input = ActorInput {
        orientation: 0.37,
        ..input
    };
    let motion = || ActorMotionFrame {
        movement: MovementState {
            flags: move_flags::SWIMMING | move_flags::FORWARD,
            speed: 3.,
            ..Default::default()
        },
        walk_speed: select::DEFAULT_WALK_SPEED,
        dt: DT,
        facing: Some(ActorFacingFrame {
            pitch: 0.45,
            real_dt: DT,
            ..Default::default()
        }),
    };
    let clear_journal = |engine: &mut Engine| {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        let cursor = scene.render_mutations().cursor;
        assert!(scene.acknowledge_render_mutations(cursor));
    };
    let seat_was_written = |engine: &Engine| {
        let scene = engine.scene_manager.active_scene().unwrap();
        scene.render_mutations().entries.iter().any(|change| change.node == display_seat)
    };
    let rotation = |engine: &Engine| {
        let scene = engine.scene_manager.active_scene().unwrap();
        scene.node(display_seat).unwrap().transform.rotation
    };
    let animate = |view: &mut WorldView, engine: &mut Engine| {
        view.animate_client_actor_combat(engine, input, motion(), Default::default())
            .unwrap().unwrap();
    };
    view.update_client_actor_pose(engine, input).unwrap();
    animate(view, engine);
    let expected = rotation(engine);
    assert!(expected.angle_between(Quat::IDENTITY) > 0.1);
    clear_journal(engine);
    view.update_client_actor_pose(engine, input).unwrap();
    assert_eq!(rotation(engine), Quat::IDENTITY);
    assert!(seat_was_written(engine));
    clear_journal(engine);
    animate(view, engine);
    assert_eq!(rotation(engine), expected);
    assert!(seat_was_written(engine));

    clear_journal(engine);
    view.update_and_animate_client_actor_combat(engine, input, motion(), Default::default())
        .unwrap().unwrap();
    assert_eq!(rotation(engine), expected);
    assert!(!seat_was_written(engine), "unchanged heading must keep the seat clean");

    let raw = ActorMotionFrame {
        facing: None,
        ..motion()
    };
    view.update_and_animate_client_actor_combat(engine, input, raw, Default::default())
        .unwrap().unwrap();
    assert_eq!(rotation(engine), Quat::IDENTITY);

    engine.scene_manager.active_scene_mut().unwrap()
        .edit_node(display_seat).set_rotation(expected);
    let pose = view.client_actors.actors.get_mut(&input.guid).unwrap().pose.take().unwrap();
    assert!(view.update_and_animate_client_actor_combat(engine, input, motion(), Default::default())
        .unwrap().is_none());
    assert_eq!(rotation(engine), Quat::IDENTITY);
    view.client_actors.actors.get_mut(&input.guid).unwrap().pose = Some(pose);
}

fn check_installed_strafe(view: &mut WorldView, engine: &mut Engine, rider: ActorInput<'_>) {
    use std::f32::consts::{FRAC_PI_2, PI};

    let rider = ActorInput {
        orientation: 0.37,
        ..rider
    };
    let actor = &view.client_actors.actors[&rider.guid];
    let entity = actor.entity;
    let body_seat = actor.body_seat;
    let horse = actor.mount.visual.as_ref().unwrap().root;
    for active_mover in [true, false] {
        let facing = ActorFacingFrame {
            active_mover,
            turn_rate: PI,
            real_dt: DT,
            ..Default::default()
        };
        for (flags, offset) in [
            (move_flags::STRAFE_LEFT, FRAC_PI_2),
            (move_flags::STRAFE_RIGHT, -FRAC_PI_2),
        ] {
            let movement = MovementState {
                speed: 7.,
                flags,
                ..Default::default()
            };
            for _ in 0..12 {
                tick_facing(view, engine, rider, movement, Some(facing));
            }
            let scene = engine.scene_manager.active_scene().unwrap();
            let local_rotation = |node| scene.node(node).unwrap().transform.rotation;
            let heading = scene
                .world_transform(horse)
                .unwrap()
                .transform_vector3(Vec3::NEG_Z)
                .normalize();
            let direction = Quat::from_rotation_y(rider.orientation + offset) * Vec3::NEG_Z;
            assert!(
                heading.abs_diff_eq(direction, 1e-3),
                "mounted body must run into the strafe, active={active_mover}, flags={flags}, heading={heading:?}, want={direction:?}"
            );
            assert!(
                local_rotation(entity).abs_diff_eq(Quat::from_rotation_y(rider.orientation), 1e-5)
            );
            assert!(local_rotation(body_seat).abs_diff_eq(Quat::IDENTITY, 1e-5));
            assert_eq!(horse_animation(view), Some(RUN));
            assert_eq!(rider_animation(view), Some(select::MOUNT));
        }
    }

    // The next authoritative raw pose (e.g. a server spline) clears the
    // display offset left by strafe without moving the authored rider seat.
    view.update_client_actor_pose(engine, rider).unwrap();
    let scene = engine.scene_manager.active_scene().unwrap();
    assert!(scene
        .node(horse)
        .unwrap()
        .transform
        .rotation
        .abs_diff_eq(Quat::IDENTITY, 1e-5));
}

fn check_installed_slope(
    view: &mut WorldView,
    engine: &mut Engine,
    rider: ActorInput<'_>,
    entity: NodeHandle,
    horse: NodeHandle,
    seat: NodeHandle,
) {
    let mount = view.client_actors.actors[&rider.guid]
        .mount
        .visual
        .as_ref()
        .unwrap();
    assert_eq!(
        mount
            .source
            .decoded
            .source_info
            .as_ref()
            .unwrap()
            .terrain_tilt,
        1
    );
    let carrier = mount.conform.as_ref().unwrap().carrier();
    let query = view.rooms.ground_query().unwrap();
    let probe = menilla_assets::wow_to_myth(view.options.anchor_wow) + 20. * Vec3::Y;
    let (sample, ground) = (-12..=12)
        .flat_map(|z| (-12..=12).map(move |x| probe + Vec3::new(4. * x as f32, 0., 4. * z as f32)))
        .find_map(|at| {
            let hit = query.cast_decal_hit(at, 50.)?;
            (0.4..=0.98).contains(&hit.normal.y).then_some((at, hit))
        })
        .expect("actual Elwynn terrain around the probe includes a walkable slope");
    let n = ground.normal;
    let yaw = n.x.atan2(n.z);
    let feet = Vec3::new(sample.x, ground.height + 0.05, sample.z);
    let rider_on_slope = ActorInput {
        position_wow: menilla_assets::myth_to_wow(feet),
        orientation: yaw,
        ..rider
    };
    view.update_client_actor_pose(engine, rider_on_slope)
        .unwrap();
    // A parked host retains the rendered stance. Its first awake step seeds
    // at the real slope instead of interpolating in from the earlier air pose.
    // Clear the preceding strafe's visibility facts so the visible host does
    // not immediately wake while testing the parked conform step.
    let lod = &mut view.client_actors.actors.get_mut(&rider.guid).unwrap().lod;
    lod.facts = None;
    lod.parked = true;
    tick(view, engine, rider_on_slope, MovementState::default());
    let scene = engine.scene_manager.active_scene().unwrap();
    assert!(
        scene
            .node(carrier)
            .unwrap()
            .transform
            .rotation
            .angle_between(Quat::IDENTITY)
            < 1e-4
    );
    view.client_actors
        .actors
        .get_mut(&rider.guid)
        .unwrap()
        .lod
        .parked = false;
    tick(view, engine, rider_on_slope, MovementState::default());
    let scene = engine.scene_manager.active_scene().unwrap();
    let up_in_yaw_frame = Quat::from_rotation_y(yaw).inverse() * n;
    let expected = Quat::from_rotation_x(up_in_yaw_frame.z.atan2(up_in_yaw_frame.y));
    let rotation = |node| scene.node(node).unwrap().transform.rotation;
    assert!(rotation(carrier).angle_between(expected) < 1e-3);
    assert!(rotation(carrier).angle_between(Quat::IDENTITY) > 0.1);
    assert!(rotation(entity).abs_diff_eq(Quat::from_rotation_y(yaw), 1e-5));
    assert!(rotation(horse).angle_between(Quat::IDENTITY) < 1e-4);
    let ancestors = std::iter::successors(Some(seat), |&node| scene.node(node)?.parent());
    assert!(ancestors.into_iter().any(|node| node == carrier));
    view.update_client_actor_pose(engine, rider).unwrap();
    check_unmounted_displays_on_slope(view, engine, feet, n);
}

fn check_unmounted_displays_on_slope(
    view: &mut WorldView,
    engine: &mut Engine,
    feet: Vec3,
    normal: Vec3,
) {
    use benilla_protocol::{field::FIELD_UNIT_DISPLAYID, messages::ObjectType};
    const CREATURE: u64 = 0x43;
    // Face obliquely to the slope so pitch-only and pitch plus roll are distinguishable.
    let yaw = normal.x.atan2(normal.z) + std::f32::consts::FRAC_PI_4;
    let facing = Quat::from_rotation_y(yaw);
    let local_normal = facing.inverse() * normal;
    let pitch = Quat::from_rotation_x(local_normal.z.atan2(local_normal.y));
    let mut previous = None;
    // Installed M2 flags: Wolf = 1, Crab = 3, Kobold = 0.
    for (display, expected_up) in [
        (161, facing * pitch * Vec3::Y),
        (342, normal),
        (26, Vec3::Y),
    ] {
        let fields = ObjectFields::from_pairs(&[
            (0, CREATURE as u32),
            (2, 9),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (FIELD_UNIT_DISPLAYID, display),
        ])
        .into_created(ObjectType::Unit);
        let creature = ActorInput {
            guid: CREATURE,
            kind: EntityKind::Unit,
            fields: &fields,
            position_wow: menilla_assets::myth_to_wow(feet),
            orientation: yaw,
        };
        let change = if let Some(old) = previous {
            ActorChange::Field {
                index: FIELD_UNIT_DISPLAYID,
                old,
                new: display,
            }
        } else {
            view.begin_client_actor_entity(
                engine,
                creature,
                crate::effects::client::Owner {
                    guid: CREATURE,
                    allocation: 1,
                },
            )
            .unwrap();
            ActorChange::Create
        };
        let ActorStatus::Ready(body) = view.observe_client_actor(engine, creature, change).unwrap()
        else {
            panic!("installed creature display {display} must publish");
        };
        previous = Some(display);
        tick(view, engine, creature, MovementState::default());
        let entity = view.client_actor_entity(CREATURE).unwrap();
        let scene = engine.scene_manager.active_scene().unwrap();
        let movement = scene.world_transform(entity).unwrap();
        assert!(Vec3::from(movement.translation).abs_diff_eq(feet - view.origin, 1e-3));
        assert!(movement
            .to_scale_rotation_translation()
            .1
            .abs_diff_eq(facing, 1e-4));
        // Inspect the live frame that drives the first M2 bone's skinning, independent
        // of the bone's authored animation and of the implementation's carrier handle.
        let rig = scene.animation_mixers.get(body).unwrap().rig();
        let bone = *rig
            .bones
            .iter()
            .find(|&&node| scene.name(node) == Some("m2_bone_0"))
            .unwrap();
        let frame = scene.node(bone).unwrap().parent().unwrap();
        let actual_up = scene
            .world_transform(frame)
            .unwrap()
            .transform_vector3(Vec3::Y)
            .normalize();
        assert!(
            actual_up.abs_diff_eq(expected_up, 1e-3),
            "unmounted display {display}: root-bone frame up {actual_up:?}, expected {expected_up:?}"
        );
        if display == 161 {
            check_wolf_slope_pixels(view, engine, creature, frame, feet, facing);
            let mut mounted_fields = fields.clone();
            mounted_fields.merge(ObjectFields::from_pairs(&[(
                FIELD_UNIT_MOUNTDISPLAYID,
                HORSE_DISPLAY,
            )]));
            for (old, new, fields) in [
                (0, HORSE_DISPLAY, &mounted_fields),
                (HORSE_DISPLAY, 0, &fields),
            ] {
                let input = ActorInput { fields, ..creature };
                let change = ActorChange::Field {
                    index: FIELD_UNIT_MOUNTDISPLAYID,
                    old,
                    new,
                };
                assert_eq!(
                    view.observe_client_actor(engine, input, change).unwrap(),
                    ActorStatus::Ready(body)
                );
                tick(view, engine, input, MovementState::default());
                let scene = engine.scene_manager.active_scene().unwrap();
                let up = |node| {
                    scene
                        .world_transform(node)
                        .unwrap()
                        .transform_vector3(Vec3::Y)
                        .normalize()
                };
                if new != 0 {
                    let rider_seat = view.client_actors.actors[&CREATURE].body_seat;
                    assert!(
                        up(frame).abs_diff_eq(up(rider_seat), 1e-3),
                        "a flagged rider must inherit the mount seat without a second pitch"
                    );
                } else {
                    assert!(
                        up(frame).abs_diff_eq(expected_up, 1e-3),
                        "dismount must restore the wolf's own ground pitch immediately"
                    );
                }
                assert!(up(entity).abs_diff_eq(Vec3::Y, 1e-4));
            }
        }
    }
}

fn check_wolf_slope_pixels(
    view: &mut WorldView,
    engine: &mut Engine,
    creature: ActorInput<'_>,
    bone_frame: NodeHandle,
    feet: Vec3,
    facing: Quat,
) {
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    let original_camera = scene.node(view.camera.node).unwrap().transform.clone();
    let eye = feet + 4. * (facing * Vec3::X) + 1.6 * Vec3::Y;
    scene
        .edit_node(view.camera.node)
        .set_position_vec(eye - view.origin)
        .look_at(feet + Vec3::Y - view.origin);
    let camera = scene.node(view.camera.node).unwrap().transform.rotation;
    let tilt = scene.node(bone_frame).unwrap().transform.rotation;
    view.set_client_camera(engine, menilla_assets::myth_to_wow(eye), camera)
        .unwrap();
    view.update(engine, 0.).unwrap();
    engine.update(0.);
    let tilted = render(view, engine);
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(bone_frame)
        .set_rotation(Quat::IDENTITY);
    engine.update(0.);
    let level = render(view, engine);
    let out_of_view = ActorInput {
        position_wow: menilla_assets::myth_to_wow(feet + Vec3::Y * 100.),
        ..creature
    };
    view.update_client_actor_pose(engine, out_of_view).unwrap();
    view.update(engine, 0.).unwrap();
    engine.update(0.);
    let background = render(view, engine);
    // Compare the silhouette in two poses against the same empty hillside, with the clock frozen.
    let differs = |a: &[u8], b: &[u8]| a[..3].iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 8);
    let (mut on_slope, mut on_level, mut changed) = (0, 0, 0);
    for ((slope, flat), empty) in tilted
        .chunks_exact(4)
        .zip(level.chunks_exact(4))
        .zip(background.chunks_exact(4))
    {
        let slope_visible = differs(slope, empty);
        let flat_visible = differs(flat, empty);
        on_slope += usize::from(slope_visible);
        on_level += usize::from(flat_visible);
        changed += usize::from(slope_visible != flat_visible);
    }
    assert!(
        on_slope > 100 && on_level > 100,
        "wolf pixel coverage: {on_slope} tilted, {on_level} flat"
    );
    assert!(
        changed > 8,
        "tilting the wolf changed only {changed} silhouette pixels"
    );
    eprintln!("wolf silhouette: {on_slope} tilted, {on_level} flat, {changed} pixels changed");
    view.update_client_actor_pose(engine, creature).unwrap();
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    scene.edit_node(bone_frame).set_rotation(tilt);
    view.set_client_camera(
        engine,
        menilla_assets::myth_to_wow(original_camera.position + view.origin),
        original_camera.rotation,
    )
    .unwrap();
    engine.update(0.);
}

#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_mount_drives_live_rider_seat_and_flourish_without_rebuilding_body() {
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let human_male = benilla_formats::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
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
    let position = menilla_assets::wow_to_myth(view.options.anchor_wow) + 100. * Vec3::Y;
    let unmounted_fields = ObjectFields::from_pairs(&[
        (0, RIDER as u32),
        (2, 0x19),
        (4, 1f32.to_bits()),
        (22, 100),
        (28, 100),
        (36, 0x0101),
        (131, human_male),
        (132, human_male),
        (193, 0),
        (194, 0),
    ])
    .into_created(benilla_protocol::messages::ObjectType::Player);
    let on_foot = ActorInput {
        guid: RIDER,
        kind: EntityKind::Player,
        fields: &unmounted_fields,
        position_wow: menilla_assets::myth_to_wow(position),
        orientation: 0.,
    };
    view.begin_client_actor_entity(
        &mut engine,
        on_foot,
        crate::effects::client::Owner {
            guid: RIDER,
            allocation: 1,
        },
    )
    .unwrap();
    let ActorStatus::Ready(rider) = view
        .observe_client_actor(&mut engine, on_foot, ActorChange::Create)
        .unwrap()
    else {
        panic!("installed human rider must publish");
    };
    let actor = &view.client_actors.actors[&RIDER];
    let (entity, body_seat) = (actor.entity, actor.body_seat);
    assert!(!view.client_actor_has_mount(RIDER));
    check_settled_display_heading(&mut view, &mut engine, on_foot, body_seat);

    let eye = position + Vec3::new(4.5, 3.5, 5.5);
    let target = position + 1.5 * Vec3::Y;
    let rotation = {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        scene
            .edit_node(view.camera.node)
            .set_position_vec(eye - view.origin)
            .look_at(target - view.origin);
        scene
            .camera_mut(view.camera.node)
            .unwrap()
            .set_aa_mode(AntiAliasingMode::None);
        scene.node(view.camera.node).unwrap().transform.rotation
    };
    view.set_client_camera(&mut engine, menilla_assets::myth_to_wow(eye), rotation)
        .unwrap();

    let mut mounted_fields = unmounted_fields.clone();
    mounted_fields.merge(ObjectFields::from_pairs(&[(
        FIELD_UNIT_MOUNTDISPLAYID,
        HORSE_DISPLAY,
    )]));
    let mounted = ActorInput {
        fields: &mounted_fields,
        ..on_foot
    };
    assert_eq!(mounted.fields.unit_mount_display_id(), HORSE_DISPLAY);
    assert_eq!(
        view.observe_client_actor(
            &mut engine,
            mounted,
            ActorChange::Field {
                index: FIELD_UNIT_MOUNTDISPLAYID,
                old: 0,
                new: HORSE_DISPLAY
            },
        )
        .unwrap(),
        ActorStatus::Ready(rider)
    );
    assert!(view.client_actor_has_mount(RIDER));

    let visual = view.client_actors.actors[&RIDER]
        .mount
        .visual
        .as_ref()
        .unwrap();
    assert!(visual
        .model
        .path
        .to_ascii_lowercase()
        .contains("ridinghorse"));
    let horse = visual.root;
    let scale = visual.scale;
    let rig = visual.source.decoded.source_rig.as_ref().unwrap();
    let file = benilla_formats::m2_file_name(&visual.model.path).unwrap();
    let endpoints = SourceEndpoints::read(&chain.read(&file).unwrap(), &rig.skeleton).unwrap();
    let (bone, offset) = endpoints.attachments[&0];
    let (seat, joint, leaves) = {
        let scene = engine.scene_manager.active_scene().unwrap();
        assert_eq!(scene.node(rider).unwrap().parent(), Some(body_seat));
        assert_eq!(scene.node(horse).unwrap().parent(), Some(entity));
        let seat = scene.node(body_seat).unwrap().parent().unwrap();
        assert_eq!(scene.name(seat), Some("source-mount-seat-0"));
        let seat_node = scene.node(seat).unwrap();
        assert!(seat_node
            .transform
            .position
            .abs_diff_eq(Vec3::from_array(offset), 1e-6));
        assert!(seat_node
            .transform
            .scale
            .abs_diff_eq(Vec3::splat(scale.recip()), 1e-6));
        let joint = seat_node.parent().unwrap();
        assert_eq!(scene.name(joint), Some(format!("m2_bone_{bone}").as_str()));
        let mut pending = vec![horse];
        let mut leaves = Vec::new();
        while let Some(node) = pending.pop() {
            // The rider is now part of this tree, but the pixel control changes only horse meshes.
            if node == body_seat {
                continue;
            }
            let entry = scene.node(node).unwrap();
            pending.extend_from_slice(entry.children());
            if scene.mesh(node).is_some() && entry.visible {
                leaves.push(node);
            }
        }
        assert!(
            !leaves.is_empty(),
            "installed riding horse must have drawable meshes"
        );
        (seat, joint, leaves)
    };
    let rest = MovementState::default();
    for _ in 0..12 {
        tick(&mut view, &mut engine, mounted, rest);
    }
    assert_eq!(horse_animation(&view), Some(select::STAND));
    assert_eq!(rider_animation(&view), Some(select::MOUNT));
    let frame = view.client_mount_model_frame(&engine, entity).unwrap();
    assert_eq!(frame.model.entity, horse);
    assert_eq!(
        view.client_audio_source_position(&engine, horse),
        Some(frame.model.origin.to_array())
    );
    assert_eq!(
        view.client_audio_source_position(&engine, entity),
        view.client_actor_entity_world(&engine, entity)
            .map(|pose| pose.translation.to_array())
    );
    assert!(
        view.client_audio_source_position(&engine, body_seat)
            .is_none()
    );
    assert_eq!(frame.model.display, Some(HORSE_DISPLAY));
    assert_eq!(frame.display_scale, scale);
    assert_eq!(
        benilla_formats::load_creature_voice_catalog(&mut chain)
            .unwrap()
            .for_display(HORSE_DISPLAY)
            .unwrap()
            .footstep_class,
        10,
        "the installed horse row carries the hoofstep class"
    );

    let full = render(&mut view, &mut engine);
    for &leaf in &leaves {
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(leaf)
            .set_visible(false);
    }
    let without_horse = render(&mut view, &mut engine);
    let changed_pixels = full
        .chunks_exact(4)
        .zip(without_horse.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        changed_pixels > 8,
        "horse meshes must affect the GPU readback, changed {changed_pixels} pixels"
    );
    for leaf in leaves {
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(leaf)
            .set_visible(true);
    }

    let attachment_position = |engine: &Engine| {
        let scene = engine.scene_manager.active_scene().unwrap();
        let expected = scene
            .world_transform(joint)
            .unwrap()
            .transform_point3(Vec3::from_array(offset));
        let actual = Vec3::from(scene.world_transform(seat).unwrap().translation);
        let body = Vec3::from(scene.world_transform(body_seat).unwrap().translation);
        assert!(actual.abs_diff_eq(expected, 1e-3));
        assert!(
            body.abs_diff_eq(actual, 1e-3),
            "same rider body seat must track the live joint"
        );
        actual
    };
    let start = attachment_position(&engine);
    let forward = MovementState {
        speed: 7.,
        flags: move_flags::FORWARD,
        ..rest
    };
    let mut distance = 0f32;
    let mut hoofsteps = 0;
    for _ in 0..20 {
        tick(&mut view, &mut engine, mounted, forward);
        distance = distance.max(attachment_position(&engine).distance(start));
        let (source, audio) = view.drain_client_mount_model_audio_events(entity).unwrap();
        assert_eq!(source, horse);
        assert!(audio
            .footsteps
            .iter()
            .all(|key| key.ident == *b"$FSD" && key.world_point.is_some()));
        hoofsteps += audio.footsteps.len();
        assert!(view
            .drain_client_actor_model_audio_events(entity)
            .footsteps
            .is_empty());
        assert!(view
            .drain_client_mount_model_audio_events(entity)
            .unwrap()
            .1
            .is_empty());
    }
    assert!(
        hoofsteps > 0,
        "the installed Run keys produce mount hoofsteps"
    );
    assert_eq!(horse_animation(&view), Some(RUN));
    assert_eq!(rider_animation(&view), Some(select::MOUNT));
    assert!(
        distance > 0.02,
        "animated mount seat must carry the unchanged rider root"
    );

    check_settled_display_heading(&mut view, &mut engine, mounted, horse);
    check_installed_strafe(&mut view, &mut engine, mounted);
    for _ in 0..12 {
        tick(&mut view, &mut engine, mounted, rest);
    }
    assert_eq!(horse_animation(&view), Some(select::STAND));
    view.queue_client_mount_flourish(RIDER);
    for _ in 0..12 {
        tick(&mut view, &mut engine, mounted, rest);
        if horse_animation(&view) == Some(select::MOUNT_SPECIAL) {
            break;
        }
    }
    assert_eq!(horse_animation(&view), Some(select::MOUNT_SPECIAL));
    assert_eq!(rider_animation(&view), Some(select::MOUNT));
    for _ in 0..4 {
        tick(&mut view, &mut engine, mounted, rest);
    }
    let (source, audio) = view.drain_client_mount_model_audio_events(entity).unwrap();
    assert_eq!(source, horse);
    assert_eq!(
        audio
            .vocals
            .iter()
            .filter(|key| key.ident == *b"$FD1")
            .count(),
        1
    );

    check_installed_slope(&mut view, &mut engine, mounted, entity, horse, seat);

    let mut dismounted_fields = mounted_fields.clone();
    dismounted_fields.merge(ObjectFields::from_pairs(&[(FIELD_UNIT_MOUNTDISPLAYID, 0)]));
    let dismounted = ActorInput {
        fields: &dismounted_fields,
        ..on_foot
    };
    assert_eq!(dismounted.fields.unit_mount_display_id(), 0);
    assert_eq!(
        view.observe_client_actor(
            &mut engine,
            dismounted,
            ActorChange::Field {
                index: FIELD_UNIT_MOUNTDISPLAYID,
                old: HORSE_DISPLAY,
                new: 0
            },
        )
        .unwrap(),
        ActorStatus::Ready(rider)
    );
    for _ in 0..12 {
        tick(&mut view, &mut engine, dismounted, rest);
    }
    assert!(!view.client_actor_has_mount(RIDER));
    assert!(view.client_mount_model_frame(&engine, entity).is_none());
    assert!(view.client_audio_source_position(&engine, horse).is_none());
    assert!(view.drain_client_mount_model_audio_events(entity).is_none());
    assert_eq!(view.client_actor_root(RIDER), Some(rider));
    let scene = engine.scene_manager.active_scene().unwrap();
    assert!(scene.node(horse).is_none());
    assert!(scene.node(seat).is_none());
    assert_eq!(scene.node(body_seat).unwrap().parent(), Some(entity));
    assert_eq!(scene.node(rider).unwrap().parent(), Some(body_seat));
    assert_eq!(rider_animation(&view), Some(select::STAND));

    // A different installed horse skin starts cold. Hold its completed worker
    // result across a dismount and reacquire the same display on the same rider.
    const CHESTNUT_DISPLAY: u32 = 2405;
    let mut chestnut_fields = dismounted_fields.clone();
    chestnut_fields.merge(ObjectFields::from_pairs(&[(
        FIELD_UNIT_MOUNTDISPLAYID,
        CHESTNUT_DISPLAY,
    )]));
    let chestnut = ActorInput {
        fields: &chestnut_fields,
        ..on_foot
    };
    let mount_field = |old, new| ActorChange::Field {
        index: FIELD_UNIT_MOUNTDISPLAYID,
        old,
        new,
    };
    let take_worker_result = |view: &mut WorldView| {
        view.client_actors
            .preparation
            .as_mut()
            .unwrap()
            .receive_for_test()
    };
    view.enable_client_actor_preparation().unwrap();
    assert_eq!(
        view.observe_client_actor(&mut engine, chestnut, mount_field(0, CHESTNUT_DISPLAY))
            .unwrap(),
        ActorStatus::Ready(rider),
    );
    assert!(!view.client_actor_has_mount(RIDER));
    let late = take_worker_result(&mut view);
    assert!(
        late.result.is_ok(),
        "installed chestnut mount source: {:?}",
        late.result.as_ref().err()
    );
    let key = late.ticket.key.clone();
    assert!(!view.models.contains_key(&key));
    assert_eq!(
        view.observe_client_actor(&mut engine, dismounted, mount_field(CHESTNUT_DISPLAY, 0))
            .unwrap(),
        ActorStatus::Ready(rider),
    );
    assert_eq!(
        view.observe_client_actor(&mut engine, chestnut, mount_field(0, CHESTNUT_DISPLAY))
            .unwrap(),
        ActorStatus::Ready(rider),
    );
    assert!(!view.client_actors.accept_prepared(view.scene_handle, late));
    assert_eq!(view.client_actor_preparation_stats().stale, 1);
    assert!(!view.client_actors.decoded_cache.contains_key(&key));
    assert!(view.client_actor_pending_attachments().is_empty());
    assert!(!view.client_actor_has_mount(RIDER));

    let current = take_worker_result(&mut view);
    assert!(
        current.result.is_ok(),
        "current chestnut mount source: {:?}",
        current.result.as_ref().err()
    );
    assert_eq!(current.ticket.key, key);
    assert!(view
        .client_actors
        .accept_prepared(view.scene_handle, current));
    assert_eq!(view.client_actor_pending_attachments(), [RIDER]);
    assert!(!view.client_actor_has_mount(RIDER));
    view.finish_client_actor_frame(&mut engine, &[chestnut])
        .unwrap();
    assert!(view.client_actor_has_mount(RIDER));
    assert!(view.client_actor_pending_attachments().is_empty());
    let mounted_actor = &view.client_actors.actors[&RIDER];
    let mounted_visual = mounted_actor.mount.visual.as_ref().unwrap();
    assert_eq!(mounted_actor.mount.display, CHESTNUT_DISPLAY);
    assert_eq!(mounted_visual.key, key);
    assert_eq!(mounted_actor.root, Some(rider));
    let scene = engine.scene_manager.active_scene().unwrap();
    assert_eq!(
        scene.node(mounted_visual.root).unwrap().parent(),
        Some(entity)
    );
    assert_eq!(scene.node(rider).unwrap().parent(), Some(body_seat));
    let new_seat = scene.node(body_seat).unwrap().parent().unwrap();
    assert_eq!(scene.name(new_seat), Some("source-mount-seat-0"));
    let new_joint = scene.node(new_seat).unwrap().parent().unwrap();
    assert_eq!(
        scene.name(new_joint),
        Some(format!("m2_bone_{bone}").as_str())
    );
}
