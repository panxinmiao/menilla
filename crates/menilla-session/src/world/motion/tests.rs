use super::*;
use crate::world::ObjectNotice;
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{MoverState, ObjectFields, RelayVerb, TransportClock};

fn create(guid: u64, flags: u32) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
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
        mover: Some(MoverState {
            flags,
            pitch: 0.,
            time: 1000,
            fall_time: 0,
            jump: None,
        }),
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x19), (22, 100), (28, 100)])
            .into_created(ObjectType::Player),
    }
}
fn relay(guid: u64, time: u32, position: [f32; 3], flags: u32, verb: RelayVerb) -> SessionEvent {
    SessionEvent::UnitMove {
        guid,
        position,
        orientation: 0.,
        flags,
        pitch: 0.,
        time,
        verb,
        fall_time: 0,
        jump: None,
        transport: None,
    }
}
fn start() -> (ObjectWorld, Instant) {
    let mut w = ObjectWorld::default();
    w.begin(1);
    let now = Instant::now() + Duration::from_secs(1);
    // The source tests inject a real-time clock starting at exactly zero ms.
    // Keep that origin explicit rather than introducing sub-nanosecond f64
    // rounding into an assertion at the exact queued fire boundary.
    w.motion_origin = now;
    (w, now)
}

#[test]
fn remote_shuffle_step_is_the_actual_reconcile_increment_and_not_a_packet_snap() {
    let (mut w, t) = start();
    w.apply_at(&create(2, 0), t, None);
    w.advance_motion(t, Duration::ZERO, None);
    let mut packet = relay(2, 1500, [0.; 3], 0, RelayVerb::Heartbeat);
    if let SessionEvent::UnitMove { orientation, .. } = &mut packet {
        *orientation = 1.5;
    }
    w.apply_at(&packet, t + Duration::from_millis(10), None);
    let fire = w.live[&2]
        .motion
        .remote
        .as_ref()
        .unwrap()
        .pending
        .front()
        .unwrap()
        .fire_ms;
    assert!(
        fire > 10.,
        "the real replay chain has a future queued facing"
    );
    let halfway = Duration::from_secs_f64(fire * 0.0005);
    w.advance_motion(t + halfway, halfway, None);
    let r = w.object(2).unwrap();
    assert!((r.pose().unwrap().orientation - 0.75).abs() < 1e-5);
    assert!(
        (r.motion.facing_step().unwrap() - 0.75).abs() < 1e-5,
        "source pre-fire reconciliation applies half the queued yaw over half its window"
    );
    let fired = Duration::from_secs_f64(fire * 0.001);
    w.advance_motion(t + fired, fired - halfway, None);
    let r = w.object(2).unwrap();
    assert_eq!(r.pose().unwrap().orientation, 1.5);
    assert_eq!(
        r.motion.facing_step(),
        None,
        "firing a packet reseats raw facing before integration; it is not another shuffle step"
    );
    w.advance_motion(
        t + fired + Duration::from_millis(10),
        Duration::from_millis(10),
        None,
    );
    assert_eq!(w.object(2).unwrap().motion.facing_step(), None);
}
fn x(w: &ObjectWorld, g: u64) -> f32 {
    w.object(g).unwrap().pose().unwrap().position[0]
}
fn path(guid: u64, id: u32, points: Vec<[f32; 3]>, facing: MonsterMoveFacing) -> SessionEvent {
    SessionEvent::MonsterMove {
        guid,
        transport: None,
        start: points[0],
        spline_id: id,
        path: points,
        facing,
        stop: false,
        duration_ms: 1000,
        flying: false,
        run_mode: true,
    }
}

#[test]
fn queued_relay_fires_on_the_sender_clock_then_root_stops_the_actual_mover() {
    let (mut w, t) = start();
    w.apply_at(&create(2, move_flags::FORWARD), t, None);
    w.advance_motion(t, Duration::ZERO, None);
    w.apply_at(
        &relay(
            2,
            1500,
            [3.5, 0., 0.],
            move_flags::FORWARD,
            RelayVerb::Heartbeat,
        ),
        t + Duration::from_millis(10),
        None,
    );
    assert_eq!(
        x(&w, 2),
        0.,
        "a future packet has not applied inside its arrival callback"
    );
    assert_eq!(w.object(2).unwrap().motion.pending_moves(), 1);
    w.advance_motion(
        t + Duration::from_millis(100),
        Duration::from_millis(100),
        None,
    );
    assert!((x(&w, 2) - 0.7).abs() < 1e-5);
    w.advance_motion(
        t + Duration::from_millis(500),
        Duration::from_millis(400),
        None,
    );
    assert_eq!(
        x(&w, 2),
        3.5,
        "a newly fired packet only advances over the window after its fire-time"
    );
    w.apply_at(
        &SessionEvent::SplineMoveMode {
            guid: 2,
            mode: benilla_protocol::SplineMode::Root,
            apply: true,
        },
        t + Duration::from_millis(500),
        None,
    );
    w.advance_motion(
        t + Duration::from_millis(750),
        Duration::from_millis(250),
        None,
    );
    assert_eq!(x(&w, 2), 3.5);
    assert_eq!(
        w.object(2).unwrap().motion.flags() & move_flags::INTEGRATED,
        0
    );
}

#[test]
fn wire_skip_advances_only_the_relay_stamp_and_self_moves_remain_with_the_controller() {
    let (mut told, t) = start();
    let (mut untold, _) = start();
    untold.motion_origin = t;
    for w in [&mut told, &mut untold] {
        w.apply_at(&create(2, 0), t, None);
        w.advance_motion(t, Duration::ZERO, None);
    }
    told.apply_at(
        &SessionEvent::MoveTimeSkipped {
            guid: 2,
            lag_ms: 300,
        },
        t + Duration::from_millis(100),
        None,
    );
    for w in [&mut told, &mut untold] {
        w.apply_at(
            &relay(2, 1400, [1., 0., 0.], 0, RelayVerb::Teleport),
            t + Duration::from_millis(100),
            None,
        );
        w.advance_motion(
            t + Duration::from_millis(100),
            Duration::from_millis(100),
            None,
        );
    }
    assert_eq!(x(&told, 2), 1.);
    assert_eq!(x(&untold, 2), 0., "teleports never pre-fire reconcile");
    told.apply_at(&create(1, 0), t, None);
    assert!(told
        .apply_at(&relay(1, 0, [90.; 3], 0, RelayVerb::Teleport), t, None)
        .is_none());
    assert_eq!(
        x(&told, 1),
        0.,
        "the missing self controller is not silently replaced by a remote mover"
    );
}

#[test]
fn create_progress_joins_a_path_and_object_move_cancels_it_without_losing_descriptors() {
    let (mut w, t) = start();
    let mut event = create(2, move_flags::FORWARD);
    if let SessionEvent::ObjectCreate { spline, .. } = &mut event {
        *spline = Some(benilla_protocol::CreateSpline {
            path: vec![[0., 0., 0.], [10., 0., 0.]],
            id: 77,
            time_passed_ms: 500,
            duration_ms: 1000,
            flying: false,
            run_mode: true,
            cyclic: false,
            facing: MonsterMoveFacing::Angle(1.),
        });
    }
    w.apply_at(&event, t, None);
    w.advance_motion(t, Duration::ZERO, None);
    assert_eq!(x(&w, 2), 5.);
    w.apply_at(
        &SessionEvent::ObjectValues {
            guid: 2,
            fields: ObjectFields::from_pairs(&[(22, 75)]),
        },
        t,
        None,
    );
    w.apply_at(
        &SessionEvent::ObjectMove {
            guid: 2,
            position: [20., 0., 0.],
            orientation: 2.,
        },
        t,
        None,
    );
    w.advance_motion(t + Duration::from_millis(200), Duration::ZERO, None);
    assert_eq!(x(&w, 2), 20.);
    assert!(w.object(2).unwrap().motion.spline().is_none());
    assert_eq!(w.object(2).unwrap().fields.unit_health(), Some(75));
    w.apply_at(&SessionEvent::ObjectsRemoved(vec![2]), t, None);
    let kept = w.released(2).unwrap();
    assert!(kept.motion.remote.is_none());
    assert_eq!(kept.motion.speeds().unwrap().run, 7.);
    w.apply_at(&SessionEvent::ObjectsNear(vec![2]), t, None);
    w.advance_motion(t + Duration::from_secs(2), Duration::from_secs(1), None);
    assert_eq!(
        x(&w, 2),
        20.,
        "released state preserves the seat/speeds, not a live path/replay queue"
    );
}

#[test]
fn path_target_facing_reads_all_targets_after_they_moved_and_far_stop_uses_its_real_speed() {
    let (mut w, t) = start();
    for g in [2, 3] {
        w.apply_at(&create(g, 0), t, None);
    }
    w.apply_at(
        &path(
            2,
            1,
            vec![[0., 0., 0.], [10., 0., 0.]],
            MonsterMoveFacing::Target(3),
        ),
        t,
        None,
    );
    w.apply_at(
        &path(
            3,
            2,
            vec![[0., 0., 0.], [10., 10., 0.]],
            MonsterMoveFacing::None,
        ),
        t,
        None,
    );
    w.advance_motion(t + Duration::from_secs(1), Duration::from_secs(1), None);
    assert!(
        (w.object(2).unwrap().pose().unwrap().orientation - std::f32::consts::FRAC_PI_2).abs()
            < 1e-6
    );
    w.apply_at(
        &SessionEvent::MonsterMove {
            guid: 2,
            transport: None,
            start: [13., 0., 0.],
            spline_id: 3,
            path: vec![],
            facing: MonsterMoveFacing::None,
            stop: true,
            duration_ms: 0,
            flying: false,
            run_mode: false,
        },
        t + Duration::from_secs(1),
        None,
    );
    assert_eq!(
        w.object(2).unwrap().motion.spline().unwrap().duration,
        Duration::from_millis(107)
    );
    w.advance_motion(
        t + Duration::from_millis(1107),
        Duration::from_millis(107),
        None,
    );
    assert_eq!(x(&w, 2), 13.);
}

#[test]
fn rider_is_seated_by_the_full_deck_quaternion_and_unarmed_decks_do_not_tick_it() {
    let (mut w, t) = start();
    let q = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array();
    let mut deck = create(9, 0);
    if let SessionEvent::ObjectCreate {
        kind,
        position,
        mover,
        speeds,
        fields,
        transport_progress,
        ..
    } = &mut deck
    {
        *kind = EntityKind::GameObject;
        *position = [10., 20., 3.];
        *mover = None;
        *speeds = None;
        *fields = ObjectFields::from_pairs(&[
            (2, 0x21),
            (9, 8),
            (10, q[0].to_bits()),
            (11, q[1].to_bits()),
            (12, q[2].to_bits()),
            (13, q[3].to_bits()),
            (21, 15),
        ])
        .into_created(ObjectType::GameObject);
        *transport_progress = Some(benilla_protocol::TransportClock {
            progress_ms: 200,
            arrived: Some(t),
        });
    }
    w.apply_at(&deck, t, None);
    let mut rider = create(2, 0);
    if let SessionEvent::ObjectCreate { transport, .. } = &mut rider {
        *transport = Some(TransportPose {
            guid: 9,
            pos: benilla_protocol::wire::Vector3d {
                x: 1.,
                y: 0.,
                z: 2.,
            },
            orientation: 0.25,
        });
    }
    w.apply_at(&rider, t, None);
    let p = w.object(2).unwrap().pose().unwrap();
    assert!((p.position[0] - 10.).abs() < 1e-5);
    assert!((p.position[1] - 21.).abs() < 1e-5);
    assert_eq!(p.position[2], 5.);
    w.apply_at(
        &SessionEvent::ObjectMove {
            guid: 9,
            position: [30., 20., 3.],
            orientation: 0.,
        },
        t,
        None,
    );
    w.compose_riders();
    assert_eq!(
        w.object(2).unwrap().pose().unwrap(),
        p,
        "a create anchor alone has not armed the timetable"
    );
    w.set_transport_pose(
        9,
        ObjectPose {
            position: [30., 20., 3.],
            orientation: 0.,
            pitch: 0.,
            bank: 0.,
        },
    );
    w.compose_riders();
    assert_eq!(
        w.object(2).unwrap().pose().unwrap().position,
        [31., 20., 5.]
    );
}

fn deck_create(guid: u64, transport_type: u32, clock: Option<TransportClock>) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [10., 20., 3.],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: clock,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x21), (9, 8), (21, transport_type)])
            .into_created(ObjectType::GameObject),
    }
}

#[test]
fn a_grounded_deck_spline_traces_after_carry_and_keeps_the_local_path() {
    #[derive(Default)]
    struct DeckGround {
        probes: std::cell::RefCell<Vec<[f32; 3]>>,
        floor: std::cell::Cell<Option<f32>>,
    }
    impl MotionWorld for DeckGround {
        fn resolve(&self, step: &MotionStep) -> [f32; 3] {
            step.proposed
        }
        fn deck_ground(&self, position: [f32; 3]) -> Option<f32> {
            self.probes.borrow_mut().push(position);
            self.floor.get()
        }
    }

    let (mut world, now) = start();
    let clock = TransportClock {
        progress_ms: 0,
        arrived: Some(now),
    };
    world.apply_at(&deck_create(9, 15, Some(clock)), now, None);
    world.apply_at(&create(2, 0), now, None);
    world.apply_at(&create(3, 0), now, None);
    let mut walking = path(
        2,
        43,
        vec![[1., 0., 3.], [3., 0., 5.]],
        MonsterMoveFacing::None,
    );
    if let SessionEvent::MonsterMove { transport, .. } = &mut walking {
        *transport = Some(9);
    }
    let mut flying = walking.clone();
    if let SessionEvent::MonsterMove { guid, flying, .. } = &mut flying {
        *guid = 3;
        *flying = true;
    }
    world.apply_at(&walking, now, None);
    world.apply_at(&flying, now, None);

    let ground = DeckGround::default();
    ground.floor.set(Some(25.));
    let mut deck = ObjectPose {
        position: [100., 200., 20.],
        orientation: std::f32::consts::FRAC_PI_2,
        pitch: 0.,
        bank: 0.,
    };
    assert!(world.set_transport_pose(9, deck));
    let elapsed = Duration::from_millis(500);
    world.advance_motion(now + elapsed, elapsed, Some(&ground));
    assert_eq!(*ground.probes.borrow(), [[100., 202., 24.]]);
    let rider = world.object(2).unwrap();
    let pose = rider.pose().unwrap();
    assert_eq!(pose.position, [100., 202., 25.]);
    assert_eq!(pose.orientation, deck.orientation);
    assert_eq!(rider.motion.rider().unwrap().local_pos, [2., 0., 4.]);
    assert_eq!(world.object(3).unwrap().pose().unwrap().position[2], 24.);

    // The next frame uses the new deck pose and original local Z. A missing
    // body hit leaves the composed height at that newly evaluated seat.
    deck.position = [120., 220., 28.];
    deck.orientation = 0.;
    assert!(world.set_transport_pose(9, deck));
    ground.floor.set(None);
    let next = Duration::from_millis(750);
    world.advance_motion(now + next, next - elapsed, Some(&ground));
    assert_eq!(
        *ground.probes.borrow(),
        [[100., 202., 24.], [122.5, 220., 32.5]]
    );
    assert_eq!(
        world.object(2).unwrap().pose().unwrap().position,
        [122.5, 220., 32.5]
    );
    assert_eq!(
        world.object(2).unwrap().motion.rider().unwrap().local_pos,
        [2.5, 0., 4.5]
    );
}

#[test]
fn worldport_keeps_the_live_ship_until_a_fresh_clock_and_destination_pose() {
    let (mut world, now) = start();
    let old_clock = TransportClock {
        progress_ms: 200,
        arrived: Some(now),
    };
    world.apply_at(&create(1, 0), now, None);
    world.apply_at(&deck_create(9, 15, Some(old_clock)), now, None);
    world.apply_at(&deck_create(10, 15, Some(old_clock)), now, None);
    world.apply_at(&create(2, 0), now, None);
    world.apply_at(&SessionEvent::ObjectUpdateEnd, now, None);
    world.apply_at(&SessionEvent::ObjectsRemoved(vec![2]), now, None);
    world.claim_mover(1);
    let allocation = world.object(9).unwrap().allocation;
    let origin_pose = ObjectPose {
        position: [200., 100., 25.],
        orientation: std::f32::consts::FRAC_PI_2,
        pitch: 0.,
        bank: 0.,
    };
    let rider = TransportRider {
        transport_guid: 9,
        local_pos: [1., 0., 2.],
        local_orientation: 0.25,
    };
    assert!(world.set_transport_pose(9, origin_pose));
    assert!(world.set_transport_pose(10, origin_pose));
    let (_, origin_rotation) = world.armed_transport_frame(9).unwrap();

    assert_eq!(world.listed_guids().as_ref(), [1, 9, 10]);
    assert_eq!(
        world.world_load_retaining_transport(9, allocation).unwrap(),
        [
            ObjectNotice::Destroyed(1),
            ObjectNotice::Destroyed(10),
            ObjectNotice::Destroyed(2)
        ]
    );
    assert_eq!(world.objects().count(), 1);
    assert_eq!(world.listed_guids().as_ref(), [9]);
    assert!(world.released(2).is_none());
    assert_eq!(world.self_guid(), Some(1));
    assert_eq!(world.active_player(), None);
    assert_eq!(world.mover(), None);
    let retained = world.object(9).unwrap();
    assert_eq!(retained.allocation, allocation);
    assert_eq!(retained.pose(), Some(origin_pose));
    assert_eq!(
        retained.motion.placement_rotation(),
        Some(origin_rotation.to_array())
    );
    assert_eq!(retained.motion.anchor(), None);
    assert!(retained.motion.transport_awaiting_pose());
    assert!(world.armed_transport_frame(9).is_none());
    assert!(world.rider_world_pose(rider).is_none());
    assert!(!world.set_transport_pose(9, origin_pose));

    let arrived = now + Duration::from_millis(100);
    let now = now + Duration::from_millis(200);
    let fresh_clock = TransportClock {
        progress_ms: 900,
        arrived: Some(arrived),
    };
    world.apply_at(&deck_create(9, 15, None), now, None);
    let mut untyped = deck_create(9, 15, Some(fresh_clock));
    if let SessionEvent::ObjectCreate { fields, .. } = &mut untyped {
        *fields = ObjectFields::from_pairs(&[(2, 0x21)]).into_created(ObjectType::GameObject);
    }
    world.apply_at(&untyped, now, None);
    world.apply_at(&deck_create(9, 11, Some(fresh_clock)), now, None);
    assert_eq!(world.object(9).unwrap().motion.anchor(), None);
    let notices = world
        .apply_at(&deck_create(9, 15, Some(fresh_clock)), now, None)
        .unwrap();
    assert!(notices.is_empty(), "the reseed is the same live object");
    assert_eq!(world.object(9).unwrap().allocation, allocation);
    let fresh_anchor = TransportAnchor {
        progress_ms: 900,
        at: arrived,
    };
    assert_eq!(world.object(9).unwrap().motion.anchor(), Some(fresh_anchor));
    world.apply_at(&deck_create(9, 15, Some(old_clock)), now, None);
    assert_eq!(world.object(9).unwrap().motion.anchor(), Some(fresh_anchor));

    // A release/reactivation in the packet drain keeps the allocation, fresh
    // clock and stale-pose barrier. Its handoff cannot authorize the old pose.
    world.apply_at(&SessionEvent::ObjectsRemoved(vec![9]), now, None);
    let released = world.released(9).unwrap();
    assert!(released.motion.transport_awaiting_pose());
    assert_eq!(released.motion.anchor(), Some(fresh_anchor));
    world.apply_at(&SessionEvent::ObjectsNear(vec![9]), now, None);
    let reactivated = world.object(9).unwrap();
    assert_eq!(reactivated.allocation, allocation);
    assert!(reactivated.motion.transport_awaiting_pose());

    // A timetable sample on another map only arms the drive. It cannot
    // release the retained pose as a ride frame on the destination map.
    world.arm_transport(9);
    assert_eq!(world.object(9).unwrap().pose(), Some(origin_pose));
    assert!(world.object(9).unwrap().motion.transport_awaiting_pose());
    assert!(world.armed_transport_frame(9).is_none());
    assert!(world.rider_world_pose(rider).is_none());
    let destination_pose = ObjectPose {
        position: [400., 300., 20.],
        orientation: 0.,
        ..origin_pose
    };
    assert!(world.set_transport_pose(9, destination_pose));
    assert!(!world.object(9).unwrap().motion.transport_awaiting_pose());
    assert_eq!(world.armed_transport_frame(9).unwrap().0, destination_pose);
    assert_eq!(
        world.rider_world_pose(rider).unwrap().position,
        [401., 300., 22.]
    );
}

#[test]
fn worldport_rejects_unarmed_released_and_replaced_ship_allocations() {
    let (mut world, now) = start();
    let clock = Some(TransportClock {
        progress_ms: 0,
        arrived: Some(now),
    });
    world.apply_at(&deck_create(9, 15, clock), now, None);
    world.apply_at(&deck_create(10, 11, clock), now, None);
    let ship_allocation = world.object(9).unwrap().allocation;
    let lift_allocation = world.object(10).unwrap().allocation;
    assert!(
        world
            .world_load_retaining_transport(9, ship_allocation)
            .is_none()
    );
    world.arm_transport(9);
    world.arm_transport(10);
    assert!(
        world
            .world_load_retaining_transport(10, lift_allocation)
            .is_none()
    );
    world.apply_at(&SessionEvent::ObjectsRemoved(vec![9]), now, None);
    assert!(
        world
            .world_load_retaining_transport(9, ship_allocation)
            .is_none()
    );
    assert_eq!(world.released(9).unwrap().allocation, ship_allocation);
    world.apply_at(&SessionEvent::ObjectDestroyed(9), now, None);
    world.apply_at(&deck_create(9, 15, clock), now, None);
    world.arm_transport(9);
    assert!(
        world
            .world_load_retaining_transport(9, ship_allocation)
            .is_none()
    );
    assert_ne!(world.object(9).unwrap().allocation, ship_allocation);
    assert_eq!(world.object(10).unwrap().allocation, lift_allocation);
}

fn unit_at(guid: u64, height: f32, flags: u32) -> SessionEvent {
    let mut npc = create(guid, flags);
    if let SessionEvent::ObjectCreate {
        kind,
        position,
        fields,
        ..
    } = &mut npc
    {
        *kind = EntityKind::Unit;
        *position = [0., 0., height];
        *fields = ObjectFields::from_pairs(&[(2, 9), (22, 100), (28, 100)])
            .into_created(ObjectType::Unit);
    }
    npc
}

/// The idle fall is driven by real frame times and the collision publication.
#[test]
fn idle_create_fall_pauses_while_unready_and_lands_once_after_two_capped_ticks() {
    use std::cell::Cell;
    struct Floor {
        ready: Cell<bool>,
        swimming: Cell<bool>,
    }
    impl MotionWorld for Floor {
        fn resolve(&self, step: &MotionStep) -> [f32; 3] {
            step.proposed
        }
        fn swimming(&self, _: &GroundRequest, _: bool) -> Option<bool> {
            Some(self.swimming.get())
        }
        fn idle_floor(&self, _: &GroundRequest, next_z: f32) -> FallSurface {
            if !self.ready.get() {
                FallSurface::Unready
            } else if next_z <= 5. {
                FallSurface::Contact(5.)
            } else {
                FallSurface::Clear
            }
        }
    }
    let floor = Floor {
        ready: Cell::new(false),
        swimming: Cell::new(false),
    };
    let (mut w, t) = start();
    let npc = unit_at(2, 10., 0);
    let mut previous = 0;
    let mut tick = |w: &mut ObjectWorld, ms: u64| {
        w.advance_motion(
            t + Duration::from_millis(ms),
            Duration::from_millis(ms - previous),
            Some(&floor),
        );
        previous = ms;
        let record = w.object(2).unwrap();
        (
            record.pose().unwrap().position[2],
            record.motion.animation_motion(0, false).flags,
        )
    };
    w.apply_at(&npc, t, Some(&floor));
    assert_eq!(tick(&mut w, 0), (10., move_flags::FALLING));
    assert_eq!(tick(&mut w, 1000), (10., move_flags::FALLING));
    floor.ready.set(true);
    let (z, flags) = tick(&mut w, 2000);
    assert!((z - (10. - remote::fall_drop(0., 250, false))).abs() < 1e-4);
    assert_eq!(flags, move_flags::FALLING);
    assert_ne!(tick(&mut w, 2250).1 & move_flags::FALLING_FAR, 0);
    assert_eq!(tick(&mut w, 2500), (5., 0));
    assert_eq!(tick(&mut w, 3000), (5., 0));
    assert_eq!(
        w.take_motion_effects(),
        vec![MotionEffect::HardLanding {
            guid: 2,
            descent: 5.
        }]
    );

    // A fresh movement block re-arms the fall; entering water stops it, leaving starts anew.
    w.apply_at(
        &SessionEvent::ObjectMove {
            guid: 2,
            position: [0., 0., 15.],
            orientation: 0.,
        },
        t + Duration::from_secs(3),
        Some(&floor),
    );
    assert_eq!(tick(&mut w, 3100), (15., move_flags::FALLING));
    floor.swimming.set(true);
    assert_eq!(tick(&mut w, 3200), (15., move_flags::SWIMMING));
    floor.swimming.set(false);
    assert_eq!(tick(&mut w, 3300), (15., move_flags::FALLING));
}

#[test]
fn idle_refusals_and_ground_path_end_keep_the_authoritative_seat() {
    struct Walk;
    impl MotionWorld for Walk {
        fn resolve(&self, step: &MotionStep) -> [f32; 3] {
            step.proposed
        }
        fn idle_floor(&self, _: &GroundRequest, _: f32) -> FallSurface {
            panic!("a rooted, fixed-height, relayed, or finished walking mover must stand")
        }
        fn ground(&self, step: &GroundRequest) -> Option<f32> {
            if step.position[0] == 10. {
                assert_eq!(step.walk_from, Some([0., 0., 5.]));
            }
            Some(5.)
        }
    }
    let (mut w, t) = start();
    for (guid, flags) in [(2, move_flags::ROOT), (3, move_flags::FIXED_Z)] {
        w.apply_at(&unit_at(guid, 15., flags), t, Some(&Walk));
    }
    for (guid, z) in [(4, 7.9), (5, 8.)] {
        w.apply_at(&unit_at(guid, 5., 0), t, Some(&Walk));
        w.apply_at(
            &path(
                guid,
                1,
                vec![[0., 0., 5.], [10., 0., z]],
                MonsterMoveFacing::None,
            ),
            t,
            Some(&Walk),
        );
    }
    w.apply_at(&unit_at(6, 15., 0), t, Some(&Walk));
    w.advance_motion(t, Duration::ZERO, Some(&Walk));
    w.apply_at(
        &relay(6, 1000, [0., 0., 12.], 0, RelayVerb::Heartbeat),
        t,
        Some(&Walk),
    );
    for milliseconds in [1000, 1200] {
        w.advance_motion(
            t + Duration::from_millis(milliseconds),
            Duration::from_millis(200),
            Some(&Walk),
        );
    }
    let z = |guid| w.object(guid).unwrap().pose().unwrap().position[2];
    assert_eq!((z(2), z(3), z(4), z(5), z(6)), (15., 15., 5., 8., 12.));
}
