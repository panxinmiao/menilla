use super::*;
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields};

fn connected() -> SessionEvent {
    SessionEvent::Connected {
        self_guid: 7,
        name: "Nativeprobe".into(),
        billing: Default::default(),
        tutorial_flags: None,
        addon_info: None,
    }
}
fn create(guid: u64, health: u32) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x19), (22, health), (28, 100)])
            .into_created(ObjectType::Player),
    }
}
#[test]
fn entry_holds_world_packets_until_the_actual_load_and_end_flushes_in_order() {
    let mut hold = InboundHold::default();
    let mut out = Vec::new();
    hold.admit(connected(), &mut out);
    hold.admit(create(7, 90), &mut out);
    hold.admit(SessionEvent::Pong { sequence: 1 }, &mut out);
    assert_eq!(out.len(), 2);
    assert_eq!(hold.held_len(), 1);
    assert!(hold.release(true, true).is_empty());
    assert_eq!(hold.release(false, false).len(), 1);
    hold.admit(connected(), &mut Vec::new());
    hold.admit(create(7, 80), &mut Vec::new());
    let mut end = Vec::new();
    hold.admit(SessionEvent::LoggedOut, &mut end);
    assert!(matches!(
        end.as_slice(),
        [SessionEvent::ObjectCreate { .. }, SessionEvent::LoggedOut]
    ));
    assert!(!hold.holding());
}
#[test]
fn self_flag_changes_the_player_only_on_a_lookup_miss_before_its_create() {
    let mut world = ObjectWorld::default();
    world.begin(7);
    world.apply(&create(7, 100));
    world.apply(&create(8, 70));
    world.apply(&SessionEvent::ObjectUpdateEnd);
    let held = SessionEvent::ActivePlayerCreate(8);
    assert!(!ends_its_packet(&held));
    world.apply(&held);
    assert_eq!(world.self_guid(), Some(7));
    world.apply(&SessionEvent::ObjectsRemoved(vec![8]));
    assert!(world.released(8).is_some());
    world.apply(&held);
    assert_eq!(world.active_player(), Some(7));
    world.apply(&SessionEvent::ActivePlayerCreate(9));
    assert_eq!(world.self_guid(), Some(9));
    assert_eq!(world.active_player(), None);
    assert!(world.object(7).is_some());
    world.apply(&create(9, 90));
    assert_eq!(world.active_player(), Some(9));
    let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert!(notices.contains(&ObjectNotice::SelfArrival(9)));
}

#[test]
fn notify_uses_the_last_write_copy_and_release_preserves_fields_until_reactivation() {
    let mut world = ObjectWorld::default();
    world.begin(7);
    world.apply(&create(7, 100));
    let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert!(notices.contains(&ObjectNotice::SelfArrival(7)));
    assert!(!notices
        .iter()
        .any(|n| matches!(n, ObjectNotice::Field { .. })));
    world.apply(&create(8, 100));
    world.apply(&SessionEvent::ObjectUpdateEnd);
    for health in [80, 60] {
        world.apply(&SessionEvent::ObjectValues {
            guid: 8,
            fields: ObjectFields::from_pairs(&[(22, health)]),
        });
    }
    let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let edges: Vec<_> = notices
        .iter()
        .filter_map(|n| {
            if let ObjectNotice::Field { old, new, .. } = n {
                Some((*old, *new))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        edges,
        vec![(80, 60), (80, 60)],
        "each notify reads this packet's last write copy"
    );
    world.apply(&SessionEvent::ObjectsRemoved(vec![8]));
    assert!(world.object(8).is_none());
    assert_eq!(world.released(8).unwrap().fields.unit_health(), Some(60));
    world.apply(&SessionEvent::ObjectValues {
        guid: 8,
        fields: ObjectFields::from_pairs(&[(22, 50)]),
    });
    assert_eq!(world.object(8).unwrap().fields.unit_max_health(), Some(100));
    assert!(world
        .apply(&SessionEvent::ObjectUpdateEnd)
        .unwrap()
        .iter()
        .all(|n| !matches!(n, ObjectNotice::Field { bridged: true, .. })));
    world.apply(&create(8, 40));
    world.apply(&SessionEvent::ObjectUpdateEnd);
    assert_eq!(world.object(8).unwrap().fields.unit_max_health(), Some(100));
    world.apply(&SessionEvent::ObjectDestroyed(8));
    assert!(world.object(8).is_none());
    assert!(world.released(8).is_none());
}

#[test]
fn listed_guids_follow_lifetime_edges_and_keep_each_motion_snapshot_in_order() {
    let mut world = ObjectWorld::default();
    world.begin(7);
    for guid in [9, 7, 8] {
        world.apply(&create(guid, 90));
    }
    let first = world.listed_guids().clone();
    assert_eq!(first.as_ref(), [9, 7, 8]);
    world.apply(&create(8, 80));
    assert!(world.hold(9));
    world.apply(&SessionEvent::ObjectsRemoved(vec![9]));
    assert!(std::sync::Arc::ptr_eq(&first, world.listed_guids()));
    world.unhold_observed(9, &mut |w, _| {
        assert!(std::sync::Arc::ptr_eq(&first, w.listed_guids()));
    });
    assert_eq!(world.listed_guids().as_ref(), [7, 8]);
    world.apply(&SessionEvent::ObjectValues {
        guid: 9,
        fields: ObjectFields::from_pairs(&[(22, 70)]),
    });
    assert_eq!(world.listed_guids().as_ref(), [7, 8, 9]);
    world.apply(&SessionEvent::ObjectDestroyed(8));
    assert_eq!(world.listed_guids().as_ref(), [7, 9]);
    assert_eq!(first.as_ref(), [9, 7, 8]);
    world.world_load();
    assert!(world.listed_guids().is_empty());
}

#[test]
fn removal_runs_ordinary_then_first_pass_and_that_order_owns_the_reuse_fifo() {
    let six_a = 0x6000_0000_0000_0001;
    let six_b = 0x6000_0000_0000_0002;
    let eight = 0x8000_0000_0000_0001;
    let mut world = ObjectWorld::default();
    world.begin(7);
    for guid in [7, six_a, 21, eight, 22, six_b] {
        world.apply(&create(guid, 100));
        if benilla_protocol::guid::first_pass(guid) {
            world.apply(&SessionEvent::ObjectNotify {
                guid,
                block: benilla_protocol::NotifyBlock::Create(EntityKind::Player),
            });
        }
    }
    world.apply(&SessionEvent::ObjectUpdateEnd);
    let removed = world
        .apply(&SessionEvent::ObjectsRemoved(vec![
            six_a, 22, 7, eight, 21, six_b,
        ]))
        .unwrap();
    assert_eq!(
        removed,
        vec![
            ObjectNotice::Released(22),
            ObjectNotice::Released(21),
            ObjectNotice::Released(six_a),
            ObjectNotice::Released(eight),
            ObjectNotice::Released(six_b)
        ],
        "release observers see each source round in stable input order"
    );
    assert!(
        world.object(7).is_some(),
        "ordinary-pass removal skips our own player"
    );
    for (guid, oldest) in [(90, 22), (91, 21), (92, six_a)] {
        let notices = world.apply(&create(guid, 100)).unwrap();
        assert_eq!(
            notices.first(),
            Some(&ObjectNotice::Destroyed(oldest)),
            "allocation frees the actual source release order's oldest record"
        );
        assert!(world.released(oldest).is_none());
    }
    let mut unusual_self = ObjectWorld::default();
    unusual_self.begin(six_a);
    unusual_self.apply(&create(six_a, 100));
    assert_eq!(
        unusual_self
            .apply(&SessionEvent::ObjectsRemoved(vec![six_a]))
            .unwrap(),
        vec![ObjectNotice::Released(six_a)],
        "the first-pass round has no self exception"
    );
    assert!(unusual_self.object(six_a).is_none());
}
