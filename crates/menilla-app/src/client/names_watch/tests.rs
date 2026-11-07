use super::*;
use benilla_protocol::{guid, EntityKind, SessionEvent};
use crossbeam_channel::Receiver;

fn catalog() -> CreatureCatalog {
    CreatureCatalog::from_record_rows(
        &[(10, 1, 0, 0), (11, 2, 0, 0), (12, 1, 0, 0)],
        &[(1, 0), (2, 0)],
        &[],
    )
}

fn create(guid: u64, display: u32, pet: u32) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Unit,
        display_id: Some(display),
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 9), (3, 299), (22, 1), (131, display), (139, pet)])
            .into_created(ObjectType::Unit),
    }
}

fn step(
    world: &mut ObjectWorld,
    watch: &mut NamesWatch,
    names: &NameCache,
    cat: &CreatureCatalog,
    commands: &Sender<ClientCommand>,
    event: SessionEvent,
) -> (Vec<ObjectNotice>, Vec<NameDebt>) {
    let notices = world.apply(&event).unwrap();
    let debt = notices
        .iter()
        .flat_map(|notice| watch.notice(notice, world, names, Some(cat), commands))
        .collect();
    (notices, debt)
}

fn assert_creature_query(rx: &Receiver<ClientCommand>, entry: u32, owner: u64) {
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::CreatureQuery { entry: e, guid }
        if e == entry && guid == owner)
    );
    assert!(rx.is_empty());
}

fn creature_record() -> super::super::names::CreatureRecord {
    super::super::names::CreatureRecord {
        name: "Cached creature".into(),
        subname: None,
        creature_type: 7,
        pet_family: 0,
        rank: 0,
        type_flags: 0,
        pet_spell_list: 0,
        civilian: false,
        racial_leader: false,
        display_id: 10,
    }
}

#[test]
fn real_pet_create_latches_fallback_records_then_asks_pet_before_creature() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut world = ObjectWorld::default();
    let mut watch = NamesWatch::default();
    let names = NameCache::default();
    let cat = catalog();
    let owner = u64::from(guid::HIGH_PET) << 48 | 17 << 24 | 1;
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 999, 17),
    );
    assert!(rx.is_empty(), "allocation is not the source create hook");
    let (notices, debt) = step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_eq!(notices, [ObjectNotice::CreateHook(owner)]);
    assert!(debt.is_empty());
    assert_eq!(watch.held.get(&owner), Some(&Some(10)));
    assert!(
        matches!(rx.try_recv().unwrap(), ClientCommand::PetNameQuery { pet_number: 17, guid }
        if guid == owner)
    );
    assert_creature_query(&rx, 299, owner);
    let other = u64::from(guid::HIGH_UNIT) << 48 | 555 << 24 | 2;
    let mut no_mask = create(other, 11, 0);
    if let SessionEvent::ObjectCreate { fields, .. } = &mut no_mask {
        *fields = ObjectFields::from_pairs(&[(3, 555), (131, 11)]).into_created(ObjectType::Unit);
    }
    step(&mut world, &mut watch, &names, &cat, &tx, no_mask);
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_eq!(watch.held.get(&other), Some(&Some(11)));
    assert!(
        rx.is_empty(),
        "source create kind latches records; an absent type mask still cannot ask"
    );
}

#[test]
fn refused_record_stays_quiet_across_release_and_same_records_reactivation() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut world = ObjectWorld::default();
    let mut watch = NamesWatch::default();
    let mut names = NameCache::default();
    let cat = catalog();
    let owner = u64::from(guid::HIGH_UNIT) << 48 | 299 << 24 | 1;
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 10, 0),
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_creature_query(&rx, 299, owner);
    names.insert_creature(299, None);
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectsRemoved(vec![owner]),
    );
    assert_eq!(watch.held.get(&owner), Some(&Some(10)));
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 12, 0),
    );
    let (notices, debt) = step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert!(notices.contains(&ObjectNotice::DisplayWatch(owner)));
    assert_eq!(notices.last(), Some(&ObjectNotice::ReactivatedEnd(owner)));
    assert!(debt.is_empty());
    assert!(
        rx.is_empty(),
        "another display id with identical records is not a rebuild"
    );
    assert_eq!(watch.held.get(&owner), Some(&Some(10)));
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectValues {
            guid: owner,
            fields: ObjectFields::from_pairs(&[(131, 11)]),
        },
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_eq!(watch.held.get(&owner), Some(&Some(11)));
    assert_creature_query(&rx, 299, owner);
    names.insert_creature(299, None);
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectDestroyed(owner),
    );
    assert!(!watch.held.contains_key(&owner));
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 10, 0),
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_creature_query(&rx, 299, owner);
    watch.clear();
    assert!(watch.held.is_empty());
}

#[test]
fn display_preflight_precedes_cached_entry_debt_even_before_bridge_returns() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut world = ObjectWorld::default();
    let mut watch = NamesWatch::default();
    let mut names = NameCache::default();
    let cat = catalog();
    let owner = u64::from(guid::HIGH_UNIT) << 48 | 299 << 24 | 1;
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 10, 0),
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert_creature_query(&rx, 299, owner);
    names.insert_creature(300, Some(creature_record()));
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectsRemoved(vec![owner]),
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectValues {
            guid: owner,
            fields: ObjectFields::from_pairs(&[(3, 300), (131, 11)]),
        },
    );
    let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert_eq!(notices.first(), Some(&ObjectNotice::DisplayWatch(owner)));
    let mut debt = Vec::new();
    for notice in &notices {
        let landed = watch.notice(notice, &world, &names, Some(&cat), &tx);
        if matches!(
            notice,
            ObjectNotice::Field {
                index: 3,
                bridged: false,
                ..
            }
        ) {
            assert_eq!(watch.held.get(&owner), Some(&Some(11)));
            assert_eq!(landed, name_update(owner));
        }
        debt.extend(landed);
    }
    assert_eq!(debt, name_update(owner));
    assert!(debt.iter().all(|debt| debt.is_notice()));
    assert!(
        rx.is_empty(),
        "both preflight and entry lookup hit the cached record"
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectValues {
            guid: owner,
            fields: ObjectFields::from_pairs(&[(3, 301)]),
        },
    );
    let (_, debt) = step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    assert!(debt.is_empty(), "an entry miss waits for its answer");
    assert_creature_query(&rx, 301, owner);
}

#[test]
fn fx_display_receipt_borrows_the_one_records_latch_instead_of_every_raw_display_change() {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut world = ObjectWorld::default();
    let mut watch = NamesWatch::default();
    let names = NameCache::default();
    let cat = catalog();
    let owner = u64::from(guid::HIGH_UNIT) << 48 | 299 << 24 | 1;
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        create(owner, 10, 0),
    );
    step(
        &mut world,
        &mut watch,
        &names,
        &cat,
        &tx,
        SessionEvent::ObjectUpdateEnd,
    );
    let allocation = world.object(owner).unwrap().allocation;
    for (display, changed) in [(12, false), (11, true)] {
        world
            .apply(&SessionEvent::ObjectValues {
                guid: owner,
                fields: ObjectFields::from_pairs(&[(131, display)]),
            })
            .unwrap();
        let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let display_watch = notices
            .iter()
            .find(|n| matches!(n,ObjectNotice::DisplayWatch(g) if *g==owner))
            .expect("actual source display preflight");
        let debt = super::super::spell_fx_receipts::display_notice(
            display_watch,
            &world,
            &watch,
            Some(&cat),
        );
        assert_eq!(debt.is_some(), changed);
        if let Some(super::super::combat_presentation::PresentationDebt::RebuildFx {
            unit,
            allocation: a,
            ..
        }) = debt
        {
            assert_eq!((unit, a), (owner, allocation));
        }
        for raw in notices
            .iter()
            .filter(|n| matches!(n, ObjectNotice::Field { index: 131, .. }))
        {
            assert!(
                super::super::spell_fx_receipts::display_notice(raw, &world, &watch, Some(&cat))
                    .is_none(),
                "raw display id is not the source records rebuild gate"
            );
        }
        watch.notice(display_watch, &world, &names, Some(&cat), &tx);
        assert!(
            super::super::spell_fx_receipts::display_notice(
                display_watch,
                &world,
                &watch,
                Some(&cat)
            )
            .is_none(),
            "the one latch has committed, no second FX records owner"
        );
    }
}
