use super::*;
use crate::client::{names::NameCache, reputations::Reputations};
use benilla_protocol::{messages::ObjectType, SessionEvent};

const ME: u64 = 0x42;
const NPC: u64 = 0xf130000000000001;
const GO: u64 = 0xf110000000000002;

fn create(guid: u64, kind: EntityKind, values: &[(u16, u32)]) -> SessionEvent {
    let ty = match kind {
        EntityKind::Player => ObjectType::Player,
        EntityKind::Unit => ObjectType::Unit,
        _ => ObjectType::GameObject,
    };
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(values).into_created(ty),
    }
}
fn apply(objects: &mut ObjectWorld, queries: &mut Queries, event: SessionEvent) {
    for notice in objects.apply(&event).unwrap_or_default() {
        queries.notice(&notice);
    }
    if !matches!(event, SessionEvent::ObjectUpdateEnd) {
        for notice in objects
            .apply(&SessionEvent::ObjectUpdateEnd)
            .unwrap_or_default()
        {
            queries.notice(&notice);
        }
    }
}
fn step(
    objects: &ObjectWorld,
    queries: &mut Queries,
    statuses: &mut QuestStatuses,
    epoch: u32,
) -> Vec<QueryEffect> {
    let names = NameCache::default();
    let reputations = Reputations::default();
    let relations = LiveRelations {
        objects,
        names: &names,
        factions: None,
        reputations: &reputations,
        roster: None,
        self_guid: Some(ME),
    };
    queries.update(objects, &relations, statuses, epoch, 0, false)
}
fn asks(effects: &[QueryEffect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            QueryEffect::Send(ClientCommand::QuestgiverStatusQuery { npc }) => Some(*npc),
            _ => None,
        })
        .collect()
}
fn taxi_asks(effects: &[QueryEffect]) -> Vec<u64> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            QueryEffect::Send(ClientCommand::TaxiNodeStatusQuery { guid }) => Some(*guid),
            _ => None,
        })
        .collect()
}
fn setup() -> (ObjectWorld, Queries, QuestStatuses) {
    let mut objects = ObjectWorld::default();
    objects.begin(ME);
    let mut queries = Queries::default();
    apply(
        &mut objects,
        &mut queries,
        create(ME, EntityKind::Player, &[(2, 0x19), (22, 100), (34, 5)]),
    );
    (objects, queries, QuestStatuses::default())
}

#[test]
fn npc_first_ask_static_silence_and_packet_epoch_preserve_the_answer_until_rekey() {
    let (mut objects, mut queries, mut statuses) = setup();
    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9), (147, 2)]),
    );
    let first = step(&objects, &mut queries, &mut statuses, 0);
    assert!(matches!(
        first.first(),
        Some(QueryEffect::ClearFlightMaster { guid: NPC })
    ));
    assert_eq!(asks(&first), [NPC]);
    statuses.event(&SessionEvent::QuestGiverStatus {
        npc: NPC,
        status: 5,
    });
    assert!(step(&objects, &mut queries, &mut statuses, 0).is_empty());
    assert_eq!(asks(&step(&objects, &mut queries, &mut statuses, 1)), [NPC]);
    assert_eq!(
        statuses.status(NPC),
        Some(5),
        "light sweep does not tear down a friendly answer"
    );
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectValues {
            guid: NPC,
            fields: ObjectFields::from_pairs(&[(147, 0)]),
        },
    );
    assert!(asks(&step(&objects, &mut queries, &mut statuses, 1)).is_empty());
    assert_eq!(
        statuses.status(NPC),
        None,
        "service flag drop tears down before re-gating"
    );
}

#[test]
fn a_new_allocation_with_the_same_guid_is_a_create_even_with_identical_service_bits() {
    let (mut objects, mut queries, mut statuses) = setup();
    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9), (147, 2)]),
    );
    assert_eq!(asks(&step(&objects, &mut queries, &mut statuses, 0)), [NPC]);
    let allocation = objects.object(NPC).unwrap().allocation;
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectDestroyed(NPC),
    );
    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9), (147, 2)]),
    );
    assert_ne!(objects.object(NPC).unwrap().allocation, allocation);
    assert_eq!(asks(&step(&objects, &mut queries, &mut statuses, 0)), [NPC]);
}

#[test]
fn taxi_status_packets_require_a_live_flight_master_and_do_not_follow_a_reused_guid() {
    let (mut objects, mut queries, mut quest) = setup();
    let answer = SessionEvent::TaxiNodeStatus {
        guid: NPC,
        known: false,
    };
    assert!(queries.flight_status_event(&objects, &answer));
    assert!(queries.flight_masters.is_empty());

    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9)]),
    );
    assert!(queries.flight_status_event(&objects, &answer));
    assert!(queries.flight_masters.is_empty());
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectValues {
            guid: NPC,
            fields: ObjectFields::from_pairs(&[(147, 8)]),
        },
    );
    assert_eq!(
        taxi_asks(&step(&objects, &mut queries, &mut quest, 0)),
        [NPC]
    );
    assert!(queries.flight_status_event(&objects, &answer));
    let recorded = &queries.flight_masters[&NPC];
    assert!(!recorded.known);
    let old = recorded.allocation;

    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectDestroyed(NPC),
    );
    assert!(queries.flight_status_event(&objects, &answer));
    assert!(queries.flight_masters.is_empty());
    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9), (147, 8)]),
    );
    assert_ne!(objects.object(NPC).unwrap().allocation, old);
    assert_eq!(
        taxi_asks(&step(&objects, &mut queries, &mut quest, 0)),
        [NPC]
    );
    assert!(queries.flight_masters.is_empty());
}

#[test]
fn a_gameobject_is_asked_only_during_a_sweep_and_its_answer_never_becomes_a_marker() {
    let (mut objects, mut queries, mut statuses) = setup();
    step(&objects, &mut queries, &mut statuses, 0);
    apply(
        &mut objects,
        &mut queries,
        create(GO, EntityKind::GameObject, &[(2, 0x21), (9, 4)]),
    );
    assert!(asks(&step(&objects, &mut queries, &mut statuses, 0)).is_empty());
    assert_eq!(asks(&step(&objects, &mut queries, &mut statuses, 1)), [GO]);
    statuses.event(&SessionEvent::QuestGiverStatus { npc: GO, status: 5 });
    assert_eq!(
        statuses.status(GO),
        None,
        "source typemask-8 answer handler rejects GO"
    );
}

#[test]
fn light_sweeps_never_reask_taxi_but_revive_does_and_health_damage_alone_does_not_sweep() {
    let (mut objects, mut queries, mut statuses) = setup();
    apply(
        &mut objects,
        &mut queries,
        create(NPC, EntityKind::Unit, &[(2, 9), (147, 0xa)]),
    );
    let first = step(&objects, &mut queries, &mut statuses, 0);
    assert_eq!(taxi_asks(&first), [NPC]);
    assert!(taxi_asks(&step(&objects, &mut queries, &mut statuses, 1)).is_empty());
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(22, 90)]),
        },
    );
    assert!(step(&objects, &mut queries, &mut statuses, 1).is_empty());
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(22, 0)]),
        },
    );
    let names = NameCache::default();
    let reputations = Reputations::default();
    let relations = LiveRelations {
        objects: &objects,
        names: &names,
        factions: None,
        reputations: &reputations,
        roster: None,
        self_guid: Some(ME),
    };
    let death = queries.sweep_now(&objects, &relations, &mut statuses);
    assert_eq!(asks(&death), [NPC]);
    assert!(taxi_asks(&death).is_empty());
    step(&objects, &mut queries, &mut statuses, 1);
    apply(
        &mut objects,
        &mut queries,
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(22, 100)]),
        },
    );
    let revived = step(&objects, &mut queries, &mut statuses, 1);
    assert_eq!(taxi_asks(&revived), [NPC]);
    assert!(matches!(
        revived.first(),
        Some(QueryEffect::ClearFlightMaster { guid: NPC })
    ));
}

#[test]
fn status_pruning_runs_without_self_and_session_clear_does_not_rewind_reask_epoch() {
    let (mut objects, mut queries, mut statuses) = setup();
    statuses.event(&SessionEvent::QuestGiverStatus {
        npc: NPC,
        status: 5,
    });
    statuses.bump_reask();
    objects.clear();
    assert!(step(&objects, &mut queries, &mut statuses, 0).is_empty());
    assert_eq!(statuses.status(NPC), None);
    statuses.clear_session();
    assert_eq!(statuses.reask_epoch(), 1);
}
