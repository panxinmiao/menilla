use super::*;
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, MoveSpeeds, ObjectFields};
use crossbeam_channel::Receiver;

fn object() -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: 1,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: Some(MoveSpeeds {
            walk: 2.5,
            run: 7.,
            run_back: 4.5,
            swim: 4.722222,
            swim_back: 2.5,
            turn_rate: std::f32::consts::PI,
        }),
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (34, 1),
            (36, 0x0101),
            (46, 8),
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    }
}
pub(super) fn setup() -> (
    SelfController,
    ObjectWorld,
    Sender<ClientCommand>,
    Receiver<ClientCommand>,
) {
    let mut c = SelfController::default();
    c.self_guid = Some(1);
    let mut world = ObjectWorld::default();
    world.begin(1);
    world.apply(&object());
    world.claim_mover(1);
    let (tx, rx) = crossbeam_channel::unbounded();
    (c, world, tx, rx)
}
fn loaded() -> WorldLoadFacts {
    let (x, y) = benilla_formats::world_to_tile(0., 0.);
    WorldLoadFacts {
        focus_tile: Some((x as i32, y as i32)),
        focus_resident: true,
        presentable: true,
        counters: [1, 1, 0, 0, 0, 0],
    }
}
fn frame(
    c: &mut SelfController,
    w: &mut ObjectWorld,
    world: Option<&BodyMotionWorld>,
    tx: &Sender<ClientCommand>,
    now: f32,
    load: Option<WorldLoadFacts>,
) -> ControlOutput {
    c.frame(
        w,
        world,
        tx,
        ControlClock {
            now_secs: now,
            delta: Duration::from_millis(16),
        },
        MouseHandoff::default(),
        false,
        load,
    )
}

fn auto_move_target(world: &mut ObjectWorld, position: [f32; 3]) -> ObjectRef {
    let mut event = object();
    if let SessionEvent::ObjectCreate {
        guid, position: at, ..
    } = &mut event
    {
        *guid = 2;
        *at = position;
    }
    world.apply(&event);
    ObjectRef::of(2, world.object(2).unwrap())
}

#[test]
fn native_auto_follow_releases_at_the_band_and_only_ends_on_the_manual_press() {
    let (mut c, mut w, tx, rx) = setup();
    let world = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
    let target = auto_move_target(&mut w, [12., 0., 0.]);
    let start = 1.;
    frame(&mut c, &mut w, Some(&world), &tx, start, Some(loaded()));
    frame(
        &mut c,
        &mut w,
        Some(&world),
        &tx,
        start + 0.02,
        Some(loaded()),
    );
    rx.try_iter().for_each(drop);
    c.arm_follow(target);
    for tick in 2..135 {
        let out = frame(
            &mut c,
            &mut w,
            Some(&world),
            &tx,
            start + tick as f32 * 0.016,
            Some(loaded()),
        );
        assert!(!out.effects.contains(&ControlEffect::AutoFollowEnd));
    }
    let at = w.object(1).unwrap().pose().unwrap().position[0];
    assert!((9. ..9.3).contains(&at), "follow arrived at x={at}");
    assert_eq!(c.wire.move_flags & f::FORWARD, 0);
    assert!(c.auto_move.is_some());
    assert!(!c
        .input(BindingInput::Stop(HeldInput::MoveForward), &w, &tx)
        .effects
        .contains(&ControlEffect::AutoFollowEnd));
    assert!(c
        .input(BindingInput::Start(HeldInput::TurnLeft), &w, &tx)
        .effects
        .contains(&ControlEffect::AutoFollowEnd));
    assert!(!c
        .input(BindingInput::Start(HeldInput::TurnLeft), &w, &tx)
        .effects
        .contains(&ControlEffect::AutoFollowEnd));
}

#[test]
fn native_object_approach_moves_to_the_live_allocation_and_dispatches_once() {
    let (mut c, mut w, tx, _) = setup();
    let world = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
    let target = auto_move_target(&mut w, [11., 0., 0.]);
    frame(&mut c, &mut w, Some(&world), &tx, 1., Some(loaded()));
    frame(&mut c, &mut w, Some(&world), &tx, 1.02, Some(loaded()));
    assert!(c.arm_object_approach(&w, &tx, target, ApproachVerb::Talk, TALK_STOP));
    let arrived = |out: &ControlOutput| {
        out.effects.contains(&ControlEffect::ApproachArrived {
            guid: target.guid,
            allocation: target.allocation,
            verb: ApproachVerb::Talk,
        })
    };
    let mut arrivals = 0;
    for tick in 2..130 {
        let out = frame(
            &mut c,
            &mut w,
            Some(&world),
            &tx,
            1. + tick as f32 * 0.016,
            Some(loaded()),
        );
        arrivals += usize::from(arrived(&out));
    }
    assert_eq!(arrivals, 1);
    let at = w.object(1).unwrap().pose().unwrap().position[0];
    assert!((8.2..8.5).contains(&at), "NPC approach arrived at x={at}");
    assert!(c.arm_object_approach(&w, &tx, target, ApproachVerb::Talk, TALK_STOP));
    w.apply(&SessionEvent::ObjectDestroyed(target.guid));
    let replacement = auto_move_target(&mut w, [at + 1., 0., 0.]);
    assert_ne!(replacement, target);
    let out = frame(&mut c, &mut w, Some(&world), &tx, 3.1, Some(loaded()));
    assert!(!arrived(&out) && c.auto_move.is_none());
    assert!(!out
        .effects
        .iter()
        .any(|effect| matches!(effect, ControlEffect::ApproachArrived { .. })));
}

fn deck_create() -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: 9,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [1., 1., 0.],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: Some(benilla_protocol::TransportClock {
            progress_ms: 200,
            arrived: None,
        }),
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x21), (9, 8), (21, 15)])
            .into_created(ObjectType::GameObject),
    }
}

fn player_create_on_deck() -> SessionEvent {
    let mut create = object();
    if let SessionEvent::ObjectCreate { transport, .. } = &mut create {
        *transport = Some(wire::transport_pose(9, [2., 0., 0.], 0.4, 0.));
    }
    create
}

fn setup_seated() -> (
    SelfController,
    ObjectWorld,
    Sender<ClientCommand>,
    Receiver<ClientCommand>,
) {
    let (c, mut w, tx, rx) = setup();
    w.apply(&SessionEvent::ObjectDestroyed(1));
    w.apply(&deck_create());
    w.apply(&player_create_on_deck());
    w.claim_mover(1);
    (c, w, tx, rx)
}

fn place_deck(objects: &mut ObjectWorld, position: [f32; 3], yaw: f32, pitch: f32) {
    let pose = ObjectPose {
        position,
        orientation: yaw,
        pitch: 0.,
        bank: 0.,
    };
    let rotation = Quat::from_rotation_z(yaw) * Quat::from_rotation_y(pitch);
    assert!(objects.set_transport_pose_with_rotation(9, pose, rotation.to_array()));
}

struct DeckContactsFixture {
    deck_support: Option<u64>,
    inside: bool,
    volume_test: std::cell::Cell<Option<(u64, [f32; 3])>>,
}
impl DeckContacts for DeckContactsFixture {
    fn supporting_transport(&self, support: u64) -> Option<u64> {
        (self.deck_support == Some(support)).then_some(9)
    }

    fn transport_contains(&self, guid: u64, position_wow: [f32; 3]) -> bool {
        self.volume_test.set(Some((guid, position_wow)));
        self.inside
    }
}

#[test]
fn real_ground_contact_boards_and_the_deck_volume_only_controls_grounded_departure() {
    let (mut c, mut w, tx, rx) = setup();
    w.apply(&deck_create());
    place_deck(&mut w, [1., 1., 0.], 0., 0.);
    let mut floor = menilla_movement::BodyGeometry::flat_floor(64.);
    floor.meshes[0].source_id = 77;
    let body = BodyMotionWorld::test_geometry(floor);
    let mut deck_contacts = DeckContactsFixture {
        deck_support: Some(77),
        inside: true,
        volume_test: Default::default(),
    };
    let mut now = 1.;
    let mut tick = |c: &mut SelfController, w: &mut ObjectWorld, contacts: &DeckContactsFixture| {
        now += 0.016;
        c.frame_with_deck_contacts(
            w,
            Some(&body),
            &tx,
            ControlClock {
                now_secs: now,
                delta: Duration::from_millis(16),
            },
            MouseHandoff::default(),
            false,
            Some(loaded()),
            Some(contacts),
            &mut |_, _| {},
        );
    };

    tick(&mut c, &mut w, &deck_contacts);
    assert!(c.settling());
    assert!(c.ride.is_none(), "a held mover has no resolved support yet");

    deck_contacts.deck_support = Some(78);
    tick(&mut c, &mut w, &deck_contacts);
    assert!(!c.settling());
    assert!(c.ride.is_none());
    assert!(deck_contacts.volume_test.get().is_none());

    deck_contacts.deck_support = Some(77);
    deck_contacts.inside = false;
    tick(&mut c, &mut w, &deck_contacts);
    let seat = w.object(1).unwrap().motion.rider().unwrap();
    assert!(WowVec3::from_array(seat.local_pos).distance(WowVec3::new(-1., -1., 0.)) < 1e-4);
    assert!(deck_contacts.volume_test.get().is_none());
    assert!(rx.try_iter().any(|packet| matches!(packet,
        ClientCommand::Move { flags, transport: Some(tail), .. }
            if flags & f::ON_TRANSPORT != 0 && TransportRider::from(&tail) == seat
    )));

    deck_contacts.deck_support = None;
    deck_contacts.inside = true;
    tick(&mut c, &mut w, &deck_contacts);
    let feet = w.object(1).unwrap().pose().unwrap().position;
    assert_eq!(deck_contacts.volume_test.get(), Some((9, feet)));
    assert_eq!(c.ride, Some(seat));

    c.input(BindingInput::Fire(FiredInput::Jump), &w, &tx);
    tick(&mut c, &mut w, &deck_contacts);
    assert!(c.mover.airborne_since.is_some());
    assert!(c.ride.is_some());

    deck_contacts.inside = false;
    deck_contacts.volume_test.set(None);
    tick(&mut c, &mut w, &deck_contacts);
    assert!(c.mover.airborne_since.is_some());
    assert!(c.ride.is_some());
    assert!(deck_contacts.volume_test.get().is_none());

    for _ in 0..180 {
        tick(&mut c, &mut w, &deck_contacts);
        if c.ride.is_none() {
            break;
        }
    }
    assert!(c.mover.airborne_since.is_none());
    assert!(c.ride.is_none());
    assert!(w.object(1).unwrap().motion.rider().is_none());
    assert!(rx.try_iter().any(|packet| matches!(packet,
        ClientCommand::Move { kind: menilla_session::MoveKind::FallLand, flags, transport: None, .. }
            if flags & f::ON_TRANSPORT == 0
    )));
}

#[test]
fn server_seated_body_carries_with_full_deck_rotation_and_wrapped_camera_turn() {
    use std::f32::consts::{FRAC_PI_2, PI};

    let (mut c, mut w, tx, _) = setup_seated();
    place_deck(&mut w, [10., 20., 30.], PI - 0.1, FRAC_PI_2);
    let first = frame(&mut c, &mut w, None, &tx, 1., None);
    let before = w.object(1).unwrap().pose().unwrap();
    assert!(WowVec3::from_array(before.position).distance(WowVec3::new(10., 20., 28.)) < 1e-5);
    assert!(first.effects.iter().any(|effect| matches!(
        effect,
        ControlEffect::CameraSeat { facing, .. } if (*facing - (PI + 0.3)).abs() < 1e-5
    )));
    c.mover.fall_start_y = before.position[2] + 2.;

    place_deck(&mut w, [11., 22., 35.], -PI + 0.1, FRAC_PI_2);
    let second = frame(&mut c, &mut w, None, &tx, 2., None);
    let after = w.object(1).unwrap().pose().unwrap();
    assert!(WowVec3::from_array(after.position).distance(WowVec3::new(11., 22., 33.)) < 1e-5);
    assert!((c.mover.fall_start_y - after.position[2] - 2.).abs() < 1e-5);
    assert!(second.effects.iter().any(|effect| matches!(
        effect,
        ControlEffect::CameraTurn { delta } if (*delta - 0.2).abs() < 1e-5
    )));
    assert!(!second
        .effects
        .iter()
        .any(|effect| matches!(effect, ControlEffect::UnboundTransport { .. })));
}

#[test]
fn deck_relative_movement_tail_tracks_mover_and_clears_on_teleport() {
    let (mut c, mut w, tx, rx) = setup_seated();
    place_deck(&mut w, [1., 1., 0.], std::f32::consts::FRAC_PI_2, 0.);
    frame(&mut c, &mut w, None, &tx, 1., None);
    let before = w.object(1).unwrap().pose().unwrap();
    let (x, y) = benilla_formats::world_to_tile(before.position[0], before.position[1]);
    let mut load = loaded();
    load.focus_tile = Some((x as i32, y as i32));
    c.input(BindingInput::Start(HeldInput::MoveForward), &w, &tx);
    let body = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
    let report = c.frame(
        &mut w,
        Some(&body),
        &tx,
        ControlClock {
            now_secs: 1.016,
            delta: Duration::from_millis(16),
        },
        MouseHandoff {
            facing: Some(1.2),
            ..Default::default()
        },
        false,
        Some(load),
    );
    assert!(report.committed);
    let record = w.object(1).unwrap();
    let pose = record.pose().unwrap();
    let rider = record.motion.rider().unwrap();
    assert_eq!(c.ride, Some(rider));
    assert_ne!(rider.local_pos, [2., 0., 0.]);
    assert!(
        (rider.local_orientation
            - (1.2 - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU))
        .abs()
            < 1e-5
    );
    assert!(rx.try_iter().any(|command| matches!(
        command,
        ClientCommand::Move { flags, pos, transport: Some(tail), .. }
            if flags & f::ON_TRANSPORT != 0 && pos == pose.position
                && TransportRider::from(&tail) == rider
    )));

    c.observe(&SessionEvent::Teleport {
        guid: 1,
        counter: 42,
        position: [0., 0., 6.],
        orientation: 0.,
    });
    frame(&mut c, &mut w, None, &tx, 2., None);
    assert!(c.ride.is_none());
    assert!(w.object(1).unwrap().motion.rider().is_none());
    assert_eq!(w.object(1).unwrap().pose().unwrap().position, [0., 0., 6.]);
}

#[test]
fn held_declared_seat_reanchors_from_relay_and_drops_when_the_deck_allocation_changes() {
    let (mut c, mut w, tx, _) = setup_seated();
    let provisional = w.object(1).unwrap().pose().unwrap();
    frame(&mut c, &mut w, None, &tx, 1., None);
    assert_eq!(w.object(1).unwrap().pose().unwrap(), provisional);
    assert!(c.ride.is_some());
    assert!(c.ride_yaw.is_none());

    place_deck(&mut w, [10., 20., 30.], 0., 0.);
    c.observe(&SessionEvent::UnitMove {
        guid: 1,
        position: [10_000.; 3],
        orientation: 0.7,
        flags: f::ON_TRANSPORT,
        pitch: 0.,
        time: 1_016,
        verb: benilla_protocol::RelayVerb::Teleport,
        fall_time: 0,
        jump: None,
        transport: Some(wire::transport_pose(9, [3., 0., 2.], 0.7, 0.)),
    });
    frame(&mut c, &mut w, None, &tx, 1.016, None);
    let corrected = w.object(1).unwrap().pose().unwrap();
    assert!(!c.world_reload);
    assert_eq!(corrected.position, [13., 20., 32.]);

    let allocation = w.object(9).unwrap().allocation;
    w.apply(&SessionEvent::ObjectDestroyed(9));
    w.apply(&deck_create());
    assert_ne!(w.object(9).unwrap().allocation, allocation);
    place_deck(&mut w, [40., 50., 60.], 0., 0.);
    frame(&mut c, &mut w, None, &tx, 1.032, None);
    assert!(c.ride.is_none());
    assert!(w.object(1).unwrap().motion.rider().is_none());
    assert_eq!(w.object(1).unwrap().pose().unwrap(), corrected);
}

#[test]
fn physical_falls_report_one_landing_independently_of_the_dust_threshold() {
    // The source body owner emits every landing, including a short drop. The
    // audio/visual consumers independently decide whether the descent is hard.
    for height in [1., 20.] {
        let (mut c, mut w, tx, rx) = setup();
        let mut pose = w.object(1).unwrap().pose().unwrap();
        pose.position[2] = height;
        assert!(w.relocate(1, pose));
        let world = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
        let mut landings = Vec::new();
        for i in 0..300 {
            landings.extend(
                frame(
                    &mut c,
                    &mut w,
                    Some(&world),
                    &tx,
                    i as f32 * 0.016,
                    Some(loaded()),
                )
                .hard_landings,
            );
        }
        assert_eq!(landings.len(), 1, "one physical arc at {height} yd");
        assert_eq!(landings[0].0, 1);
        assert!(
            (landings[0].1 - height).abs() < 0.05,
            "descent comes from this arc's launch and final floor"
        );
        assert!(w.object(1).unwrap().pose().unwrap().position[2].abs() < 0.05);
        assert_eq!(
            rx.try_iter()
                .filter(|c| matches!(
                    c,
                    ClientCommand::Move {
                        kind: menilla_session::MoveKind::FallLand,
                        ..
                    }
                ))
                .count(),
            1
        );
    }
}

#[test]
fn worldport_ack_waits_for_matching_real_load_but_never_for_a_new_self_create() {
    let (mut c, mut w, tx, rx) = setup();
    c.active = true;
    w.world_load();
    c.world_loaded(WorldDestination {
        map_id: 0,
        position: [0.; 3],
        orientation: 0.,
        needs_ack: true,
        transport_entry: None,
    });
    frame(&mut c, &mut w, None, &tx, 1., None);
    assert!(rx.is_empty());
    assert!(c.settling());
    assert!(w.active_player().is_none());
    let mut wrong = loaded();
    wrong.focus_tile = Some((0, 0));
    frame(&mut c, &mut w, None, &tx, 2., Some(wrong));
    assert!(
        rx.is_empty(),
        "another tile cannot release this destination"
    );
    frame(&mut c, &mut w, None, &tx, 3., Some(loaded()));
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::WorldportAck
    ));
    assert!(rx.is_empty());
    assert!(!c.settling());
    assert!(
        w.object(1).is_none(),
        "the server's post-ACK self-create has not arrived"
    );
    frame(&mut c, &mut w, None, &tx, 4., Some(loaded()));
    assert!(rx.is_empty(), "the ACK is owed exactly once");
    c.world_loaded(WorldDestination {
        map_id: 1,
        position: [7., 8., 9.],
        orientation: 0.,
        needs_ack: true,
        transport_entry: Some(123),
    });
    let report = frame(&mut c, &mut w, None, &tx, 5., Some(loaded()));
    assert!(report.effects.iter().any(|e| matches!(
        e,
        ControlEffect::UnboundTransportEntry {
            entry: 123,
            guid: None
        }
    )));
    assert!(
        !report
            .effects
            .iter()
            .any(|e| matches!(e, ControlEffect::WorldFocus { .. })),
        "deck-local coordinates are not a world focus"
    );
    frame(&mut c, &mut w, None, &tx, 20., Some(loaded()));
    assert!(
        rx.is_empty(),
        "a missing boat owner is never bypassed by the settle timeout"
    );
}

#[test]
fn original_binding_calls_move_the_physical_body_and_the_same_wire_without_duplicate_starts() {
    let (mut c, mut w, tx, rx) = setup();
    let world = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
    frame(&mut c, &mut w, Some(&world), &tx, 0., Some(loaded()));
    frame(&mut c, &mut w, Some(&world), &tx, 0.016, Some(loaded()));
    let _ = rx.try_iter().collect::<Vec<_>>();
    let input = c.input(BindingInput::Start(HeldInput::MoveForward), &w, &tx);
    assert!(input.handled);
    assert!(c.held(HeldInput::MoveForward));
    assert_eq!(c.command_word() & 0x30, 0x10);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::Move {
            kind: menilla_session::MoveKind::StartForward,
            ..
        }
    ));
    let before = w.object(1).unwrap().pose().unwrap().position[0];
    let result = frame(&mut c, &mut w, Some(&world), &tx, 0.032, Some(loaded()));
    assert!(result.committed);
    let at = w.object(1).unwrap().pose().unwrap().position[0];
    assert!(
        (at - before - 7. * 0.016).abs() < 0.01,
        "actual swept controller moves in source yards, {before}->{at}"
    );
    assert!(
        !rx.try_iter().any(|c| matches!(
            c,
            ClientCommand::Move {
                kind: menilla_session::MoveKind::StartForward,
                ..
            }
        )),
        "press already emitted the start before frame integration"
    );
    c.input(BindingInput::Start(HeldInput::MoveBackward), &w, &tx);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::Move {
            kind: menilla_session::MoveKind::Stop,
            ..
        }
    ));
    frame(&mut c, &mut w, Some(&world), &tx, 0.048, Some(loaded()));
    assert!(
        (w.object(1).unwrap().pose().unwrap().position[0] - at).abs() < 0.01,
        "opposed commands net to no displacement"
    );
}

#[test]
fn held_command_order_mouse_handoff_and_jump_edges_keep_the_source_lifetimes() {
    let (mut c, mut w, tx, rx) = setup();
    c.active = true;
    c.input(BindingInput::Start(HeldInput::MoveBackward), &w, &tx);
    c.input(BindingInput::Fire(FiredInput::ToggleAutoRun), &w, &tx);
    assert!(c.autorun());
    assert_eq!(
        c.commands(true, true).0 & f::ANY_MOVE,
        0,
        "S then autorun retains both cancelling totals"
    );
    c.input(BindingInput::Start(HeldInput::MoveForward), &w, &tx);
    assert!(!c.autorun());
    c.input(BindingInput::Start(HeldInput::TurnOrAction), &w, &tx);
    assert!(!c.take_both_button_handoff());
    c.input(
        BindingInput::Start(HeldInput::CameraOrSelectOrMove),
        &w,
        &tx,
    );
    assert!(c.take_both_button_handoff());
    assert!(!c.take_both_button_handoff());
    assert_eq!(c.command_word() & 3, 3);
    c.input(BindingInput::Fire(FiredInput::Jump), &w, &tx);
    frame(&mut c, &mut w, None, &tx, 1., None);
    assert!(
        !c.inputs.jump,
        "a world-less frame spends its jump edge rather than replaying after load"
    );
    let _ = rx.try_iter().collect::<Vec<_>>();
    c.set_unattended(true);
    c.reset();
    assert!(
        c.unattended,
        "run policy outlives per-character mover state"
    );
}

fn ride_world() -> BodyMotionWorld {
    use menilla_movement::BodyShape;
    use myth::prelude::Vec3;
    use std::sync::Arc;
    let mut geometry = menilla_movement::BodyGeometry::flat_floor(64.);
    let BodyShape::Triangles(triangles) = &mut geometry.meshes[0].shape else {
        unreachable!()
    };
    for triangle in Arc::make_mut(triangles).iter_mut() {
        for point in triangle {
            point[1] = 7.5;
        }
    }
    let hulls: Vec<_> = triangles
        .iter()
        .map(|tri| tri.map(Vec3::from_array))
        .collect();
    let mut world = BodyMotionWorld::test_geometry(geometry);
    world.ground = Some(Arc::new(super::super::SourceGroundQuery::with_body_hulls(
        Arc::new(benilla_formats::environment::RegionEnvironment::default()),
        &hulls,
    )));
    world
}

fn path(id: u32, flying: bool) -> SessionEvent {
    SessionEvent::MonsterMove {
        guid: 1,
        transport: None,
        start: [0., 0., 9.4],
        spline_id: id,
        path: vec![[0., 0., 9.4], [7., 0., 9.4]],
        facing: benilla_protocol::MonsterMoveFacing::None,
        stop: false,
        duration_ms: 1000,
        flying,
        run_mode: true,
    }
}

#[test]
fn self_ride_and_its_ack_use_the_real_body_ray_floor_and_keep_one_canonical_pose() {
    let (mut c, mut w, tx, rx) = setup();
    let world = ride_world();
    c.active = true;
    let start = std::time::Instant::now();
    w.apply_at(&path(77, false), start, None);
    w.advance_motion(start, Duration::ZERO, None);
    frame(&mut c, &mut w, Some(&world), &tx, 0., Some(loaded()));
    assert!(c.server_riding);
    assert!((w.object(1).unwrap().pose().unwrap().position[2] - 7.5).abs() < 1e-4);
    assert!(!rx
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MoveSplineDone { .. })));
    c.walking = true; // a keybind toggle during the ride survives subsequent samples
    w.advance_motion(
        start + Duration::from_millis(500),
        Duration::from_millis(500),
        None,
    );
    frame(&mut c, &mut w, Some(&world), &tx, 0.5, Some(loaded()));
    assert!(
        c.walking,
        "the source run-mode latch is authored on ride engage only"
    );
    w.advance_motion(
        start + Duration::from_secs(1),
        Duration::from_millis(500),
        None,
    );
    frame(&mut c, &mut w, Some(&world), &tx, 1., Some(loaded()));
    let acknowledgements: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::MoveSplineDone { spline_id, pos, .. } => Some((spline_id, pos)),
            _ => None,
        })
        .collect();
    assert_eq!(acknowledgements, [(77, [7., 0., 7.5])]);
    let current = w.object(1).unwrap().pose().unwrap().position;
    assert!((current[0] - 7.).abs() < 1e-4 && (current[2] - 7.5).abs() < 1e-3);
    assert!(!c.server_riding);
    assert!(w.object(1).unwrap().motion.spline().is_none());
}

#[test]
fn self_ride_keeps_wire_altitude_for_flight_swim_and_missing_ground() {
    for (flying, swimming, has_ground) in [
        (true, false, true),
        (false, true, true),
        (false, false, false),
    ] {
        let (mut c, mut w, tx, rx) = setup();
        c.active = true;
        c.mover.swimming = swimming;
        let world = if has_ground {
            ride_world()
        } else {
            BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::default())
        };
        let start = std::time::Instant::now();
        w.apply_at(&path(77, flying), start, None);
        w.advance_motion(start, Duration::ZERO, None);
        frame(&mut c, &mut w, Some(&world), &tx, 0., Some(loaded()));
        assert_eq!(w.object(1).unwrap().pose().unwrap().position[2], 9.4);
        assert!(c.server_riding);
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::MoveSplineDone { .. })));
    }
}

#[test]
fn teleport_aborts_the_current_ride_and_never_acknowledges_its_stale_endpoint() {
    let (mut c, mut w, tx, rx) = setup();
    c.active = true;
    let start = std::time::Instant::now();
    w.apply_at(&path(77, false), start, None);
    w.advance_motion(start, Duration::ZERO, None);
    frame(&mut c, &mut w, None, &tx, 0., None);
    assert!(c.server_riding);
    c.observe(&SessionEvent::Teleport {
        guid: 1,
        counter: 9,
        position: [30., 0., 4.],
        orientation: 0.5,
    });
    frame(&mut c, &mut w, None, &tx, 0.1, None);
    assert_eq!(w.object(1).unwrap().pose().unwrap().position, [30., 0., 4.]);
    assert!(w.object(1).unwrap().motion.spline().is_none());
    assert!(!c.server_riding);
    w.advance_motion(start + Duration::from_secs(2), Duration::from_secs(2), None);
    frame(&mut c, &mut w, None, &tx, 2., None);
    let commands: Vec<_> = rx.try_iter().collect();
    assert_eq!(
        commands
            .iter()
            .filter(|c| matches!(c, ClientCommand::TeleportAck { counter: 9, .. }))
            .count(),
        1
    );
    assert!(!commands
        .iter()
        .any(|c| matches!(c, ClientCommand::MoveSplineDone { .. })));
    assert_eq!(w.object(1).unwrap().pose().unwrap().position, [30., 0., 4.]);

    // The abort latch can also arrive after the frame captured a live path. It
    // must invalidate that borrowed work as well as the canonical path owner.
    w.apply_at(&path(78, false), start + Duration::from_secs(3), None);
    w.advance_motion(start + Duration::from_secs(3), Duration::ZERO, None);
    c.server_riding = true;
    c.ride_abort = true;
    frame(&mut c, &mut w, None, &tx, 3., None);
    assert!(!c.server_riding);
    assert!(w.object(1).unwrap().motion.spline().is_none());
    assert!(!rx
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MoveSplineDone { .. })));
}

#[test]
fn post_stream_settle_acknowledges_this_publication_without_another_physics_step() {
    let (mut c, mut w, tx, rx) = setup();
    c.active = true;
    c.set_post_stream_settle(true);
    c.ride = Some(TransportRider {
        transport_guid: 123,
        local_pos: [1., 2., 3.],
        local_orientation: 0.5,
    });
    w.world_load();
    c.world_loaded(WorldDestination {
        map_id: 0,
        position: [0.; 3],
        orientation: 0.,
        needs_ack: true,
        transport_entry: None,
    });
    let mut pending = loaded();
    pending.focus_resident = false;
    pending.presentable = false;
    pending.counters = [0, 1, 1, 0, 0, 0];
    frame(&mut c, &mut w, None, &tx, 1., Some(pending));
    assert!(
        c.ride.is_none(),
        "a world-pose port drops the old deck seat before its next movement report"
    );
    assert!(c.settling());
    assert!(!c.settle_after_stream(&w, 1., pending, &tx));
    assert!(rx.is_empty());
    // This frame's stream completes; do not wait for a second input frame or
    // for the self-create which the server sends only after the acknowledgement.
    assert!(c.settle_after_stream(&w, 1., loaded(), &tx));
    assert!(w.object(1).is_none());
    assert!(!c.settling());
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::WorldportAck
    ));
    assert!(!c.settle_after_stream(&w, 1., loaded(), &tx));
    assert!(
        rx.is_empty(),
        "post-stream settlement emits the ACK only once"
    );

    w.apply(&object());
    w.claim_mover(1);
    let world = BodyMotionWorld::test_geometry(menilla_movement::BodyGeometry::flat_floor(64.));
    c.hold(1., false);
    c.input(BindingInput::Start(HeldInput::MoveForward), &w, &tx);
    let before = w.object(1).unwrap().pose().unwrap();
    frame(&mut c, &mut w, Some(&world), &tx, 1.016, Some(loaded()));
    assert!(
        c.settling(),
        "frame does not consume even ready pre-stream facts in native mode"
    );
    assert_eq!(w.object(1).unwrap().pose().unwrap(), before);
    assert!(c.settle_after_stream(&w, 1.016, loaded(), &tx));
    assert_eq!(
        w.object(1).unwrap().pose().unwrap(),
        before,
        "the stream release cannot integrate held movement"
    );
    assert!(
        rx.is_empty(),
        "no movement packet is emitted by the settle-only API"
    );
    frame(&mut c, &mut w, Some(&world), &tx, 1.032, Some(loaded()));
    let after = w.object(1).unwrap().pose().unwrap();
    assert!((after.position[0] - before.position[0] - 7. * 0.016).abs() < 0.01);
    c.reset();
    assert!(
        c.post_stream_settle,
        "host scheduling policy survives a session reset"
    );
}

#[test]
fn native_surface_swimmer_levels_after_pitch_key_release_and_obeys_camera_dive() {
    use benilla_formats::{
        environment::{AdtLiquid, RegionEnvironment},
        LiquidKind, LiquidMesh,
    };
    use menilla_world::runtime::camera::{CameraRig, CameraSubject, EmptyCollision};

    let source = RegionEnvironment {
        adt_liquids: vec![AdtLiquid {
            source_path: "surface-swim.adt".into(),
            mesh: LiquidMesh {
                grid: [2, 2],
                wet: vec![true],
                shared: vec![false],
                positions: vec![[-4., -4., 2.], [4., -4., 2.], [-4., 4., 2.], [4., 4., 2.]],
                uvs: vec![[0.; 2]; 4],
                depths: vec![1.; 4],
                indices: vec![0, 1, 2, 2, 1, 3],
                sound_nibble: 0,
                material_id: None,
                kind: LiquidKind::Still,
            },
        }],
        ..Default::default()
    };
    let mut geometry = menilla_movement::BodyGeometry::flat_floor(64.);
    geometry.liquids = menilla_movement::liquid_world::LiquidWorld::prepare(&source, [0.; 3]);
    let world = BodyMotionWorld::test_geometry(geometry);
    let (mut c, mut w, tx, _) = setup();
    let mut camera = CameraRig::default();
    camera.update_subject(
        CameraSubject {
            feet: Default::default(),
            pivot_height: Some(2.),
            movement: Default::default(),
            nearclip: 0.1,
            surface_y: Some(2.),
        },
        0.016,
        &EmptyCollision,
    );
    let mut time = 1.;
    let mut run = |c: &mut SelfController, w: &mut ObjectWorld, camera: &CameraRig| {
        time += 0.016;
        c.frame(
            w,
            Some(&world),
            &tx,
            ControlClock {
                now_secs: time,
                delta: Duration::from_millis(16),
            },
            MouseHandoff {
                camera: Some(camera.swim_pitch()),
                ..Default::default()
            },
            false,
            Some(loaded()),
        );
    };
    run(&mut c, &mut w, &camera);
    run(&mut c, &mut w, &camera);
    assert!(c.mover.swimming);
    c.mover.mover_pitch = -0.5;
    c.input(BindingInput::Start(HeldInput::PitchDown), &w, &tx);
    run(&mut c, &mut w, &camera);
    assert!(c.mover.mover_pitch < -0.5);
    c.input(BindingInput::Stop(HeldInput::PitchDown), &w, &tx);
    camera.sync_cvars(&|key| (key == "cameraDive").then(|| "0".into()));
    run(&mut c, &mut w, &camera);
    assert!(c.mover.mover_pitch < -0.5);
    camera.sync_cvars(&|key| (key == "cameraDive").then(|| "1".into()));
    run(&mut c, &mut w, &camera);
    assert_eq!(c.mover.mover_pitch, 0.);
}
