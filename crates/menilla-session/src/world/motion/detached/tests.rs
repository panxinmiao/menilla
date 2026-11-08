use super::*;
use benilla_protocol::{MoverState, ObjectFields, RelayVerb, messages::ObjectType};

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
fn pair(flags: u32) -> (ObjectWorld, ObjectWorld, Instant) {
    let now = Instant::now();
    let make = || {
        let mut world = ObjectWorld::default();
        world.begin(1);
        world.motion_origin = now;
        world.apply_at(&create(2, flags), now, None);
        world.apply_at(&SessionEvent::ObjectUpdateEnd, now, None);
        world
    };
    (make(), make(), now)
}
fn release(world: &mut ObjectWorld, now: Instant) -> MotionHandoff {
    world.apply_at(&SessionEvent::ObjectsRemoved(vec![2]), now, None);
    let mut handoffs = world.take_deactivated_motion();
    assert_eq!(handoffs.len(), 1);
    handoffs.remove(0)
}
#[test]
fn live_and_retired_remote_components_use_the_same_clock_step_and_real_host_pose() {
    let (mut live, mut released, now) = pair(move_flags::FORWARD);
    let mut handoff = release(&mut released, now);
    assert!(released.object(2).is_none());
    assert_eq!(released.released(2).unwrap().motion.speed(), 0.);
    let dt = Duration::from_millis(100);
    live.advance_motion(now + dt, dt, None);
    let retired = handoff
        .motion
        .advance(handoff.pose, now + dt, dt, None, &|_| None, &|_| None);
    assert_eq!(retired.pose, live.object(2).unwrap().pose().unwrap());
    assert_eq!(
        retired.animation,
        live.object(2).unwrap().animation_motion()
    );
    assert!(retired.pose.position[0] > 0.);
    // The scene transform is the position owner. A host relocation cannot be
    // overwritten by a hidden pose cached in the moved motion component.
    let mut relocated = retired.pose;
    relocated.position[0] += 40.;
    live.relocate(2, relocated);
    live.advance_motion(now + dt + dt, dt, None);
    let retired = handoff
        .motion
        .advance(relocated, now + dt + dt, dt, None, &|_| None, &|_| None);
    assert_eq!(retired.pose, live.object(2).unwrap().pose().unwrap());
    assert!(retired.pose.position[0] > 40.);
}
#[test]
fn reactivated_same_allocation_has_fresh_motion_while_original_entity_keeps_its_store_and_path() {
    let (mut live, mut released, now) = pair(0);
    let path = SessionEvent::MonsterMove {
        guid: 2,
        transport: None,
        start: [0.; 3],
        spline_id: 7,
        path: vec![[0.; 3], [10., 0., 0.]],
        facing: MonsterMoveFacing::Angle(1.),
        stop: false,
        duration_ms: 1000,
        flying: false,
        run_mode: true,
    };
    live.apply_at(&path, now, None);
    released.apply_at(&path, now, None);
    let allocation = released.object(2).unwrap().allocation;
    let mut handoff = release(&mut released, now);
    released.apply_at(&SessionEvent::ObjectsNear(vec![2]), now, None);
    released.apply_at(
        &SessionEvent::ObjectMove {
            guid: 2,
            position: [100., 0., 0.],
            orientation: 2.,
        },
        now,
        None,
    );
    released.apply_at(
        &SessionEvent::ObjectValues {
            guid: 2,
            fields: ObjectFields::from_pairs(&[(22, 7)]),
        },
        now,
        None,
    );
    assert_eq!(released.object(2).unwrap().allocation, allocation);
    assert!(released.object(2).unwrap().motion.spline().is_none());
    assert_eq!(handoff.fields.unit_health(), Some(100));
    assert_eq!(released.object(2).unwrap().fields.unit_health(), Some(7));
    let dt = Duration::from_millis(500);
    live.advance_motion(now + dt, dt, None);
    let retired = handoff
        .motion
        .advance(handoff.pose, now + dt, dt, None, &|_| None, &|_| None);
    assert_eq!(retired.pose, live.object(2).unwrap().pose().unwrap());
    assert_eq!(
        retired.animation,
        live.object(2).unwrap().animation_motion()
    );
    assert_eq!(
        released.object(2).unwrap().pose().unwrap().position,
        [100., 0., 0.]
    );
}
#[test]
fn queued_relay_reconciliation_and_firing_keep_the_original_epoch_after_retirement() {
    let (mut live, mut released, now) = pair(0);
    let packet = SessionEvent::UnitMove {
        guid: 2,
        position: [10., 0., 0.],
        orientation: 1.5,
        flags: move_flags::FORWARD,
        pitch: 0.,
        time: 1500,
        verb: RelayVerb::Heartbeat,
        fall_time: 0,
        jump: None,
        transport: None,
    };
    for world in [&mut live, &mut released] {
        world.advance_motion(now, Duration::ZERO, None);
        world.apply_at(&packet, now + Duration::from_millis(10), None);
        assert!(world.object(2).unwrap().motion.pending_moves() > 0);
    }
    let mut handoff = release(&mut released, now + Duration::from_millis(10));
    assert_eq!(released.released(2).unwrap().motion.pending_moves(), 0);
    let fire = handoff
        .motion
        .component
        .remote
        .as_ref()
        .unwrap()
        .pending
        .front()
        .unwrap()
        .fire_ms;
    let first = Duration::from_secs_f64(fire * 0.0005);
    live.advance_motion(now + first, first, None);
    let mut sample =
        handoff
            .motion
            .advance(handoff.pose, now + first, first, None, &|_| None, &|_| None);
    assert_eq!(sample.pose, live.object(2).unwrap().pose().unwrap());
    let second = Duration::from_secs_f64(fire * 0.001);
    live.advance_motion(now + second, second - first, None);
    sample = handoff.motion.advance(
        sample.pose,
        now + second,
        second - first,
        None,
        &|_| None,
        &|_| None,
    );
    assert_eq!(sample.pose, live.object(2).unwrap().pose().unwrap());
    assert_eq!(sample.animation, live.object(2).unwrap().animation_motion());
}
#[test]
fn destroying_live_objects_hands_off_once_but_freeing_kept_data_does_not_recreate_the_old_entity() {
    let (_, mut world, now) = pair(move_flags::FORWARD);
    world.apply_at(&SessionEvent::ObjectDestroyed(2), now, None);
    assert_eq!(world.take_deactivated_motion().len(), 1);
    assert!(world.take_deactivated_motion().is_empty());
    world.apply_at(&create(2, 0), now, None);
    let _ = release(&mut world, now);
    world.apply_at(&SessionEvent::ObjectDestroyed(2), now, None);
    assert!(
        world.take_deactivated_motion().is_empty(),
        "the old detached Entity is already independent of the released descriptor FIFO"
    );
    world.world_load();
    assert!(world.take_deactivated_motion().is_empty());
}
#[test]
fn retired_spline_final_facing_reads_the_shared_path_rung_before_live_remote_extrapolation() {
    let (mut control, mut released, now) = pair(0);
    let mut target = create(3, move_flags::FORWARD);
    if let SessionEvent::ObjectCreate {
        position,
        orientation,
        ..
    } = &mut target
    {
        *position = [10., -1., 0.];
        *orientation = std::f32::consts::FRAC_PI_2;
    }
    let path = SessionEvent::MonsterMove {
        guid: 2,
        transport: None,
        start: [0.; 3],
        spline_id: 8,
        path: vec![[0.; 3], [10., 0., 0.]],
        facing: MonsterMoveFacing::Target(3),
        stop: false,
        duration_ms: 1000,
        flying: false,
        run_mode: true,
    };
    for world in [&mut control, &mut released] {
        world.apply_at(&target, now, None);
        world.apply_at(&path, now, None);
    }
    let mut handoff = release(&mut released, now);
    let dt = Duration::from_secs(1);
    let control_frame = control.begin_motion_frame(now + dt);
    let released_frame = released.begin_motion_frame(now + dt);
    let retired = handoff.motion.advance(
        handoff.pose,
        now + dt,
        dt,
        None,
        &|guid| released.object(guid)?.pose().map(|p| p.position),
        &|_| None,
    );
    assert_eq!(
        retired.pose.orientation,
        control.object(2).unwrap().pose().unwrap().orientation
    );
    assert!(
        retired.pose.orientation.sin() < -0.99,
        "target is below the spline endpoint at the path rung"
    );
    control.finish_motion_frame(control_frame, dt, None);
    released.finish_motion_frame(released_frame, dt, None);
    assert!(released.object(3).unwrap().pose().unwrap().position[1] > 0.);
    assert_eq!(retired.pose, control.object(2).unwrap().pose().unwrap());
}
