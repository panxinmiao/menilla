//! CPU regressions exercising source rules with canonical descriptor facts.
use super::*;
use benilla_protocol::{messages::ObjectType, ItemInfo, SessionEvent};
use benilla_ui::script::{ContainerMove, ItemRead};
use menilla_session::{world::ObjectWorld, ClientCommand};
fn item(objects: &mut ObjectWorld, guid: u64, entry: u32, stack: u32, more: &[(u16, u32)]) {
    let mut pairs = vec![(2, 3), (3, entry), (14, stack)];
    pairs.extend_from_slice(more);
    objects
        .apply(&SessionEvent::ItemCreate {
            guid,
            container: false,
            fields: ObjectFields::from_pairs(&pairs).into_created(ObjectType::Item),
        })
        .unwrap();
}
#[test]
fn moves_use_real_wire_domains_and_never_change_authoritative_slots() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mv = |src_bag, src_slot, dst_bag, dst_slot, count| ContainerMove {
        src_bag,
        src_slot,
        dst_bag,
        dst_slot,
        count,
    };
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 3, &[]);
    let player = ObjectFields::from_pairs(&[(2, 0x19), (532, 10)]);
    moves::send_container_move(&tx, mv(0, 1, 0, 2, None));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::SwapInvItem {
            src_slot: 23,
            dst_slot: 24
        })
    ));
    assert_eq!(slot_guid(&player, 0, 0, &objects), Some(10));
    moves::send_container_move(&tx, mv(0, 1, 2, 3, None));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::SwapItem {
            dst_bag: 20,
            dst_slot: 2,
            src_bag: 255,
            src_slot: 23
        })
    ));
    moves::send_container_move(&tx, mv(-2, 1, -1, 2, Some(1000)));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::SplitItem {
            src_bag: 255,
            src_slot: 81,
            dst_bag: 255,
            dst_slot: 40,
            count: 255
        })
    ));
    moves::send_container_move(&tx, mv(0, 0, 0, 1, None));
    assert!(rx.try_recv().is_err());
    assert_eq!(
        objects.object(10).unwrap().fields.item_stack_count(),
        Some(3)
    );
}
#[test]
fn live_item_reads_cache_and_current_descriptor_without_optimistic_equipment() {
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 3, &[(46, 4), (47, 20)]);
    let mut cache = super::super::casting_inventory::CastingInventory::default();
    let read = |objects: &ObjectWorld,
                cache: &super::super::casting_inventory::CastingInventory| {
        let r = live::LiveItem::object(
            &objects.object(10).unwrap().fields,
            10,
            cache,
            None,
            items::RollCatalogs {
                props: None,
                enchants: None,
                suffix_template: None,
            },
        );
        (
            r.cached(),
            r.name(),
            r.stack_count(),
            r.durability(),
            r.texture(),
        )
    };
    assert_eq!(
        read(&objects, &cache),
        (false, None, Some(3), Some((4, 20)), None)
    );
    cache.event(&SessionEvent::ItemTemplate {
        entry: 100,
        info: Some(Box::new(info("Copper Bar"))),
    });
    assert_eq!(
        read(&objects, &cache),
        (
            true,
            Some("Copper Bar".into()),
            Some(3),
            Some((4, 20)),
            None
        )
    );
    objects.apply(&SessionEvent::ObjectValues {
        guid: 10,
        fields: ObjectFields::from_pairs(&[(14, 7), (46, 1)]),
    });
    assert_eq!(read(&objects, &cache).2, Some(7));
    assert_eq!(read(&objects, &cache).3, Some((1, 20)));
    cache.event(&SessionEvent::ItemTemplate {
        entry: 100,
        info: None,
    });
    assert!(!read(&objects, &cache).0);
}
#[test]
fn pending_equips_keep_coordinates_and_reuse_first_free_question_slot() {
    use bind::{PendingEquip as P, PendingEquips};
    let mv = ContainerMove {
        src_bag: 0,
        src_slot: 1,
        dst_bag: -3,
        dst_slot: 16,
        count: None,
    };
    let mut q = PendingEquips::default();
    let i = q.add(P::swap(&mv, Some(100)));
    let j = q.add(P::AutoEquip {
        bag: 1,
        slot: 2,
        guid: 10,
    });
    assert_eq!((i, j, q.live()), (0, 1, 2));
    assert_eq!(q.parked_on(100), vec![(0, mv.clone())]);
    assert_eq!(
        q.take(1),
        Some(P::AutoEquip {
            bag: 1,
            slot: 2,
            guid: 10
        })
    );
    assert_eq!(q.add(P::swap(&mv, None)), 1);
    assert_eq!(q.parked_on(100), vec![(0, mv.clone())]);
    assert_eq!(q.take(99), None);
    assert_eq!(q.live(), 2);
}
#[test]
fn native_notify_unchanged_first_word_dispatches_enchant_watcher_once() {
    use watch::{BagCache, ItemNotice, List, Notified, Watch};
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 1, &[(6, 1), (22, 7), (23, 1)]);
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    objects.apply(&SessionEvent::ObjectValues {
        guid: 10,
        fields: ObjectFields::from_pairs(&[(22, 7), (23, 2)]),
    });
    let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let me = ObjectFields::from_pairs(&[(2, 0x19)]);
    let cache = super::super::casting_inventory::CastingInventory::default();
    let source = Watch {
        me: Some(1),
        lookup: |g| {
            if g == 1 {
                Some(&me)
            } else {
                objects.object(g).map(|o| &o.fields)
            }
        },
        items: &cache,
    };
    let mut bags = BagCache::default();
    let mut cache_ref = &mut bags;
    let mut runs = vec![];
    for n in &notices {
        if let menilla_session::world::ObjectNotice::Field { index, notify, .. }
        | menilla_session::world::ObjectNotice::FieldVisit { index, notify, .. } = n
        {
            runs.extend(source.placed_values(
                10,
                ObjectType::Item,
                &objects.object(10).unwrap().fields,
                &Notified {
                    first: &|r| notify.first_changed_visit(r),
                    edge: &|i| notify.edge(i),
                    visit: *index,
                },
                &mut cache_ref,
            ));
        }
    }
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, (22, 22, List::Type));
    assert_eq!(
        runs[0].1.notice,
        Some(ItemNotice::Enchantment {
            guid: 10,
            entry: 100
        })
    );
    assert!(runs[0].1.alerts);
}
#[test]
fn timers_are_signed_packet_cells_and_never_descriptor_duration() {
    let mut c = items::Countdowns::default();
    assert_eq!(c.enchant_deadline_ms(1), None);
    assert!(c.set_enchant(1, 60));
    assert!(c
        .enchant_deadline_ms(1)
        .is_some_and(|ms| ms > 0 && ms <= 60000));
    assert!(c.set_enchant(1, 0x80000001));
    assert_eq!(c.enchant_deadline_ms(1), None);
    c.set_lifetime(0xffff_ffff);
    assert_eq!(c.lifetime_remaining_ms(), None);
    assert!(!c.set_enchant(7, 60));
}
#[test]
fn item_set_names_use_name_queries_and_refusals_can_be_asked_again() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut names = item_names::ItemNames::default();
    assert_eq!(names.name(100, super::super::query_cache::Ask::Read), None);
    assert!(rx.try_recv().is_err());
    for _ in 0..2 {
        assert_eq!(
            names.name(100, super::super::query_cache::Ask::Event(&tx)),
            None
        );
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::ItemNameQuery {
            entry: 100,
            guid: 0
        })
    ));
    assert!(rx.try_recv().is_err());
    names.file(100, None);
    assert_eq!(
        names.name(100, super::super::query_cache::Ask::New(&tx)),
        None
    );
    assert!(rx.try_recv().is_err());
    names.name(100, super::super::query_cache::Ask::Event(&tx));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::ItemNameQuery {
            entry: 100,
            guid: 0
        })
    ));
    names.file(100, Some("Set member".into()));
    assert_eq!(
        names.name(100, super::super::query_cache::Ask::Read),
        Some("Set member")
    );
}
#[test]
fn real_item_create_type_mask_asks_template_once_and_queues_actual_setup() {
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 1, &[]);
    let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let cache = super::super::casting_inventory::CastingInventory::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut inventory = Inventory::default();
    assert!(objects.object(10).unwrap().fields.is_item());
    // object_type() is a world-family helper: its Object answer must not drop an ItemCreate.
    assert_eq!(
        objects.object(10).unwrap().fields.object_type(),
        Some(ObjectType::Object)
    );
    for n in &notices {
        cache.notice(n, &objects, &tx);
        inventory.object_notice(n, &objects, &cache, &tx);
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::ItemQuery {
            entry: 100,
            guid: 10
        })
    ));
    assert!(rx.is_empty());
    assert!(cache.is_pending(100));
    assert!(inventory.countdowns.contains_key(&10));
}
fn info(name: &str) -> ItemInfo {
    ItemInfo {
        class: 0,
        subclass: 0,
        name: name.into(),
        display_info_id: 1,
        quality: 1,
        flags: 0,
        buy_price: 0,
        sell_price: 0,
        inventory_type: 0,
        allowable_class: -1,
        allowable_race: -1,
        item_level: 0,
        required_level: 0,
        required_skill: 0,
        required_skill_rank: 0,
        required_spell: 0,
        required_honor_rank: 0,
        required_city_rank: 0,
        required_rep_faction: 0,
        required_rep_rank: 0,
        max_count: 0,
        stackable: 1,
        container_slots: 0,
        stats: Vec::new(),
        damages: Vec::new(),
        dmg_min: 0.0,
        dmg_max: 0.0,
        dmg_type: 0,
        armor: 0,
        resistances: [0; 6],
        delay_ms: 0,
        ammo_type: 0,
        ranged_mod_range: 0.0,
        spells: Vec::new(),
        spell_charges_0: 0,
        use_spell: None,
        bonding: 0,
        description: String::new(),
        page_text: 0,
        language_id: 0,
        page_material: 0,
        start_quest: 0,
        lock_id: 0,
        material: 0,
        sheath: 0,
        random_property: 0,
        block: 0,
        item_set: 0,
        max_durability: 0,
        area: 0,
        map: 0,
        bag_family: 0,
    }
}
