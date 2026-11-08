use super::*;
use benilla_protocol::{EntityKind, messages::ObjectType};

fn fields(values: &[(u16, u32)]) -> ObjectFields {
    ObjectFields::from_pairs(values)
}
fn guid(high: u16, entry: u32, counter: u32) -> u64 {
    u64::from(high) << 48 | u64::from(entry) << 24 | u64::from(counter)
}
fn commands() -> (
    Sender<ClientCommand>,
    crossbeam_channel::Receiver<ClientCommand>,
) {
    crossbeam_channel::unbounded()
}
pub(super) fn creature(entry: u32, name: Option<&str>) -> SessionEvent {
    SessionEvent::CreatureName {
        entry,
        name: name.map(str::to_owned),
        subname: Some("source title".into()),
        creature_type: Some(7),
        pet_family: 1,
        rank: 3,
        type_flags: 0x2,
        pet_spell_list: 12,
        display_id: 55,
        civilian: true,
        racial_leader: true,
    }
}
pub(super) fn player(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        race: 4,
        class: 1,
        gender: 1,
    }
}
pub(super) fn hold(objects: &mut ObjectWorld, guid: u64, player: bool, entry: u32, pet: u32) {
    objects.apply(&SessionEvent::ObjectCreate {
        guid,
        kind: if player {
            EntityKind::Player
        } else {
            EntityKind::Unit
        },
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: fields(&[(2, if player { 0x19 } else { 9 }), (3, entry), (139, pet)]).into_created(
            if player {
                ObjectType::Player
            } else {
                ObjectType::Unit
            },
        ),
    });
    assert!(objects.object(guid).unwrap().is_unit());
}

#[test]
fn descriptor_keys_and_create_asks_keep_pet_companion_and_player_branches() {
    let (tx, rx) = commands();
    let mut cache = NameCache::default();
    let companion = guid(guid::HIGH_PET, 700, 1);
    let companion_fields = fields(&[(2, 9), (3, 2671), (139, 0)]);
    assert_eq!(
        cache.resolve_fields(companion, Some(&companion_fields), Ask::New(&tx)),
        None
    );
    assert!(
        rx.is_empty(),
        "a held creature reads its record; its create owns the lookup"
    );
    cache.lookup_fields(companion, &companion_fields, &tx);
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::CreatureQuery { entry: 2671, guid } if guid == companion)
    );
    cache.lookup_fields(companion, &companion_fields, &tx);
    assert!(
        rx.is_empty(),
        "a second create while pending does not re-send"
    );
    file_creature(creature(2671, Some("Companion")), &mut cache);
    assert_eq!(
        cache.resolve_fields(companion, Some(&companion_fields), Ask::Read),
        Some("Companion")
    );

    let charmed = guid(guid::HIGH_UNIT, 299, 2);
    let charmed_fields = fields(&[(2, 9), (3, 299), (139, 17)]);
    cache.lookup_fields(charmed, &charmed_fields, &tx);
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::PetNameQuery { pet_number: 17, guid } if guid == charmed)
    );
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::CreatureQuery { entry: 299, guid } if guid == charmed)
    );
    cache.insert_pet(17, "Charmed".into());
    assert_eq!(
        cache.resolve_fields(charmed, Some(&charmed_fields), Ask::New(&tx)),
        Some("Charmed")
    );
    assert!(rx.is_empty());

    cache.lookup_fields(0x42, &fields(&[(2, 0x19), (3, 999), (139, 88)]), &tx);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::NameQuery { guid: 0x42 }
    ));
    cache.lookup_fields(charmed, &fields(&[]), &tx);
    assert!(
        rx.is_empty(),
        "no source type/entry means no guessed creature query"
    );
}

#[test]
fn refused_keys_wait_between_events_and_descriptor_entry_change_is_the_real_retry() {
    let (tx, rx) = commands();
    let mut cache = NameCache::default();
    let unit = guid(guid::HIGH_UNIT, 299, 1);
    let descriptor = fields(&[(2, 9), (3, 2671)]);
    cache.lookup_fields(unit, &descriptor, &tx);
    let _ = rx.try_recv().unwrap();
    cache.insert_creature(2671, None);
    for _ in 0..3 {
        assert_eq!(
            cache.resolve_fields(unit, Some(&descriptor), Ask::New(&tx)),
            None
        );
        assert_eq!(cache.resolve_creature(2671, unit, Ask::New(&tx)), None);
    }
    assert!(rx.is_empty());
    assert_eq!(cache.resolve_creature(2671, unit, Ask::Event(&tx)), None);
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::CreatureQuery { entry: 2671, guid } if guid == unit)
    );
    assert!(cache.resolve_creature(0, unit, Ask::Event(&tx)).is_none());
    assert!(rx.is_empty(), "zero entry is never queried");
    let next_entry = fields(&[(2, 9), (3, 299)]);
    cache.lookup_fields(unit, &next_entry, &tx);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::CreatureQuery { entry: 299, .. }
    ));
}

#[test]
fn player_reply_commits_before_its_ordered_callback_debt_and_spends_waits_once() {
    let mut cache = NameCache::default();
    let mut objects = ObjectWorld::default();
    hold(&mut objects, 0x42, true, 0, 0);
    cache.wait_for_player(0x42, NameCallback::UnitName);
    cache.wait_for_player(0x42, NameCallback::CorpsePlate);
    cache.wait_for_player(0x42, NameCallback::UnitName);
    let debt = cache
        .apply_event(&player(0x42, "Brisca"), &objects)
        .unwrap();
    assert_eq!(cache.resolve_player(0x42, Ask::Read), Some("Brisca"));
    assert_eq!(cache.player_traits(0x42), Some((4, 1, 1)));
    let mut expected = vec![
        NameDebt::BattlefieldAnswered { guid: 0x42 },
        NameDebt::DialogsAnswered { guid: 0x42 },
        NameDebt::TradeAnswered { guid: 0x42 },
        NameDebt::ChatNameLanded { guid: 0x42 },
        NameDebt::AuctionNameLanded { guid: 0x42 },
    ];
    expected.extend(name_answered(0x42));
    expected.extend(name_update(0x42));
    expected.push(NameDebt::CorpsePlate);
    assert_eq!(
        debt, expected,
        "the waiter is deduped, not the source's distinct callbacks"
    );
    assert!(
        cache
            .apply_event(&player(0x42, "Updated"), &objects)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        cache.resolve_player(0x42, Ask::Read),
        Some("Updated"),
        "a duplicate cached answer still files its current record"
    );
    assert!(cache.take_player_waits(0x42).is_empty());
}

#[test]
fn player_refusal_spends_status_zero_waiters_and_invalidation_reasks_with_no_old_traits() {
    let (tx, rx) = commands();
    let objects = ObjectWorld::default();
    let mut cache = NameCache::default();
    cache.resolve_player(0x42, Ask::New(&tx));
    let _ = rx.try_recv().unwrap();
    cache.wait_for_player(0x42, NameCallback::UnitName);
    cache.wait_for_player(0x42, NameCallback::CorpsePlate);
    let debt = cache.apply_event(&player(0x42, ""), &objects).unwrap();
    assert_eq!(
        debt,
        [
            NameDebt::BattlefieldAnswered { guid: 0x42 },
            NameDebt::DialogsAnswered { guid: 0x42 },
            NameDebt::TradeAnswered { guid: 0x42 }
        ]
    );
    assert!(cache.player_answered_unknown(0x42));
    assert!(cache.take_player_waits(0x42).is_empty());
    assert_eq!(cache.player_traits(0x42), None);
    assert_eq!(cache.resolve_player(0x42, Ask::New(&tx)), None);
    assert!(rx.is_empty());
    cache.apply_event(&SessionEvent::InvalidatePlayer { guid: 0x42 }, &objects);
    cache.resolve_player(0x42, Ask::New(&tx));
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::NameQuery { guid: 0x42 }
    ));
    cache.apply_event(&player(0x42, "New"), &objects);
    assert_eq!(cache.player_traits(0x42), Some((4, 1, 1)));
    cache.apply_event(&SessionEvent::InvalidatePlayer { guid: 0x42 }, &objects);
    assert_eq!(cache.resolve_player(0x42, Ask::Read), None);
    assert_eq!(cache.player_traits(0x42), None);
}

#[test]
fn creature_and_pet_answers_notify_matching_held_units_in_guid_order_only() {
    let mut objects = ObjectWorld::default();
    let a = guid(guid::HIGH_UNIT, 299, 1);
    let b = guid(guid::HIGH_UNIT, 299, 2);
    hold(&mut objects, b, false, 299, 17);
    hold(&mut objects, a, false, 299, 17);
    let mut cache = NameCache::default();
    let debt = cache
        .apply_event(&creature(299, Some("Wolf")), &objects)
        .unwrap();
    let mut expected = Vec::new();
    for guid in [a, b] {
        expected.extend(name_answered(guid));
        expected.push(NameDebt::Signal {
            guid,
            signal: NameSignal::UnitClassificationChanged,
        });
    }
    assert_eq!(debt, expected);
    assert!(
        cache
            .apply_event(&creature(299, Some("Wolf")), &objects)
            .unwrap()
            .is_empty()
    );
    let pet = SessionEvent::PetName {
        pet_number: 17,
        name: "Rex".into(),
    };
    assert_eq!(
        cache.apply_event(&pet, &objects).unwrap(),
        [
            name_answered(a).collect::<Vec<_>>(),
            name_answered(b).collect()
        ]
        .concat()
    );
    assert!(cache.apply_event(&pet, &objects).unwrap().is_empty());
    objects.apply(&SessionEvent::ObjectsRemoved(vec![a]));
    cache.forget_pet(17);
    assert_eq!(
        cache.apply_event(&pet, &objects).unwrap(),
        name_answered(b).collect::<Vec<_>>()
    );
}

#[test]
fn file_install_has_the_same_full_record_without_live_callbacks_and_pet_rank_is_gated() {
    let mut disk = NameCache::default();
    let mut wire = NameCache::default();
    file_creature(creature(299, Some("Wolf")), &mut disk);
    wire.apply_event(&creature(299, Some("Wolf")), &ObjectWorld::default());
    assert_eq!(disk.creature_record(299), wire.creature_record(299));
    let record = disk.creature_record(299).unwrap();
    assert_eq!(record.pet_spell_list, 12);
    assert_eq!(record.display_id, 55);
    assert!(record.civilian && record.racial_leader);
    assert_eq!(gated_rank(Some(record), Some(&fields(&[(139, 0)]))), 3);
    assert_eq!(gated_rank(Some(record), Some(&fields(&[(139, 17)]))), 0);
    disk.insert_creature(299, None);
    assert_eq!(
        disk.creature_store().iter().count(),
        0,
        "a refusal has no persisted record"
    );
}

#[test]
fn unsaved_session_lifetime_and_saved_pending_are_separate_owners() {
    let (tx, rx) = commands();
    let mut cache = NameCache::default();
    cache.insert_player(0x42, "Old".into(), Some((4, 1, 1)));
    cache.insert_pet(17, "Rex".into());
    file_creature(creature(299, Some("Wolf")), &mut cache);
    cache.resolve_creature(300, 0, Ask::Event(&tx));
    let _ = rx.try_recv().unwrap();
    cache.wait_for_player(0x43, NameCallback::UnitName);
    cache.clear_world_session();
    assert_eq!(cache.resolve_player(0x42, Ask::Read), None);
    assert_eq!(cache.player_traits(0x42), None);
    assert!(cache.take_player_waits(0x43).is_empty());
    assert!(cache.creature_record(299).is_some());
    assert!(cache.creature_store().is_pending(300));
    cache.insert_player(0x42, "Connected name".into(), None);
    cache.lookup_fields(0x42, &fields(&[(2, 0x19)]), &tx);
    assert!(rx.is_empty(), "the Connected seed needs no own-name query");
    cache.insert_pet(17, "Rex".into());
    cache.clear_pending();
    assert_eq!(
        cache.resolve_player(0x42, Ask::Read),
        Some("Connected name")
    );
    assert_eq!(
        cache.resolve_fields(guid(guid::HIGH_PET, 17, 1), None, Ask::Read),
        None
    );
    assert!(
        cache.creature_store().is_pending(300),
        "the source saved owner clears its own asks"
    );
    cache.creature_store_mut().clear_pending();
    assert!(!cache.creature_store().is_pending(300));
    cache.resolve_creature(300, 0, Ask::New(&tx));
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::CreatureQuery { entry: 300, .. }
    ));
}

#[test]
fn portrait_name_callback_is_ordered_found_once_and_freed_by_store_teardown() {
    let mut names = NameCache::default();
    let objects = ObjectWorld::default();
    names.wait_for_player(0x42, NameCallback::Portrait);
    names.wait_for_player(0x42, NameCallback::Portrait);
    let debts = names.apply_event(&player(0x42, "Face"), &objects).unwrap();
    assert_eq!(
        debts
            .iter()
            .filter(|d| matches!(d, NameDebt::PortraitLanded { guid: 0x42 }))
            .count(),
        1
    );
    assert_eq!(debts.last(), Some(&NameDebt::PortraitLanded { guid: 0x42 }));
    assert!(
        names
            .apply_event(&player(0x42, "Again"), &objects)
            .unwrap()
            .is_empty()
    );
    names.wait_for_player(0x43, NameCallback::Portrait);
    assert!(
        !names
            .apply_event(&player(0x43, ""), &objects)
            .unwrap()
            .iter()
            .any(|d| matches!(d, NameDebt::PortraitLanded { .. }))
    );
    names.wait_for_player(0x44, NameCallback::Portrait);
    names.free_store_callbacks();
    assert!(
        !names
            .apply_event(&player(0x44, "Late"), &objects)
            .unwrap()
            .iter()
            .any(|d| matches!(d, NameDebt::PortraitLanded { .. }))
    );
}
