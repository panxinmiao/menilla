use super::*;
use benilla_protocol::messages::ObjectType;
fn item(
    objects: &mut ObjectWorld,
    guid: u64,
    entry: u32,
    stack: u32,
    more: &[(u16, u32)],
    container: bool,
) {
    let mut fields = vec![(2, if container { 7 } else { 3 }), (3, entry), (14, stack)];
    fields.extend_from_slice(more);
    objects
        .apply(&SessionEvent::ItemCreate {
            guid,
            container,
            fields: ObjectFields::from_pairs(&fields).into_created(if container {
                ObjectType::Container
            } else {
                ObjectType::Item
            }),
        })
        .unwrap();
}
fn template(items: &mut CastingInventory, entry: u32, record: ItemInfo) {
    assert!(items.event(&SessionEvent::ItemTemplate {
        entry,
        info: Some(Box::new(record))
    }));
}

#[test]
fn raw_walk_counts_equipment_bag_contents_backpack_and_keyring_but_not_bank_or_broken() {
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 2, &[], false);
    item(
        &mut objects,
        11,
        200,
        1,
        &[(48, 2), (50, 12), (52, 13)],
        true,
    );
    item(&mut objects, 12, 100, 3, &[], false);
    item(&mut objects, 13, 100, 30, &[(21, 0x10)], false);
    item(&mut objects, 14, 100, 4, &[], false);
    item(&mut objects, 15, 100, 100, &[], false);
    item(&mut objects, 16, 100, 5, &[], false);
    let player = ObjectFields::from_pairs(&[
        (2, 0x19),
        (486, 10),
        (524, 11),
        (532, 14),
        (564, 15),
        (648, 16),
    ]);
    assert_eq!(
        count_of(&player, &objects, 100, InventoryScope::DEFAULT),
        14
    );
    assert_eq!(stack_counts(&player, &objects).get(&100), Some(&14));
    assert_eq!(
        count_of(&player, &objects, 100, InventoryScope::QUEST_ITEMS),
        114
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid: 11,
            fields: ObjectFields::from_pairs(&[(46, 0), (47, 10)]),
        })
        .unwrap();
    assert_eq!(
        count_of(&player, &objects, 100, InventoryScope::DEFAULT),
        11,
        "broken bag is not entered"
    );
}

#[test]
fn equipped_find_uses_instance_presence_and_shared_whole_gate_not_stack_count() {
    use super::walk::{find_item, ItemSearch};
    let search = ItemSearch {
        equipment_only: true,
        ..Default::default()
    };
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 100, 0, &[], false);
    item(&mut objects, 11, 100, 5, &[], false);
    let player = ObjectFields::from_pairs(&[(2, 0x19), (486, 10), (532, 11)]);
    assert_eq!(
        count_of(&player, &objects, 100, InventoryScope::EQUIPMENT_ONLY),
        0
    );
    assert_eq!(
        find_item(&player, &objects, 100, search).map(|p| p.2),
        Some(10)
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid: 10,
            fields: ObjectFields::from_pairs(&[(46, 0), (47, 10)]),
        })
        .unwrap();
    assert!(
        find_item(&player, &objects, 100, search).is_none(),
        "the backpack's whole copy is outside equipment-only scope"
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid: 10,
            fields: ObjectFields::from_pairs(&[(21, 8)]),
        })
        .unwrap();
    assert_eq!(
        find_item(&player, &objects, 100, search).map(|p| p.2),
        Some(10),
        "wrapped items bypass the durability gate"
    );
}

#[test]
fn no_requirement_passes_and_missing_tool_precedes_missing_reagent() {
    let items = CastingInventory::default();
    let objects = ObjectWorld::default();
    let player = ObjectFields::from_pairs(&[(2, 0x19)]);
    let ordinary = SpellDisplay::default();
    assert_eq!(
        items.reagent_totem_refusal(&ordinary, Some(&player), &objects),
        None
    );
    assert_eq!(
        items.equipped_failure(&ordinary, Some(&player), &objects, None),
        None
    );
    let mut required = ordinary;
    required.totems[0] = 7005;
    required.reagents[0] = (17056, 3);
    assert_eq!(
        items.reagent_totem_refusal(&required, Some(&player), &objects),
        Some((0x78, 7005))
    );
    let mut objects = objects;
    item(&mut objects, 10, 7005, 1, &[], false);
    let player = ObjectFields::from_pairs(&[(2, 0x19), (532, 10)]);
    assert_eq!(
        items.reagent_totem_refusal(&required, Some(&player), &objects),
        Some((0x5c, 17056))
    );
}

#[test]
fn equipment_unknown_template_passes_then_cached_mismatch_or_broken_weapon_refuses() {
    let mut items = CastingInventory::default();
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 500, 1, &[], false);
    let player = ObjectFields::from_pairs(&[(2, 0x19), (516, 10)]);
    let d = SpellDisplay {
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << 7,
        attributes_ex3: 0x400,
        ..Default::default()
    };
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        None,
        "unresolved template benefits the doubt"
    );
    let mut record = info("Sword");
    record.class = 2;
    record.subclass = 8;
    template(&mut items, 500, record.clone());
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        Some((0x1a, None))
    );
    record.subclass = 7;
    template(&mut items, 500, record);
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        None
    );
    objects
        .apply(&SessionEvent::ObjectValues {
            guid: 10,
            fields: ObjectFields::from_pairs(&[(46, 0), (47, 20)]),
        })
        .unwrap();
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        Some((0x1a, None))
    );
}

#[test]
fn ranged_weapon_requires_actual_carried_matching_ammo_and_disarm_hides_only_a_hand() {
    let mut items = CastingInventory::default();
    let mut objects = ObjectWorld::default();
    item(&mut objects, 10, 500, 1, &[], false);
    item(&mut objects, 11, 600, 4, &[], false);
    let mut weapon = info("Bow");
    weapon.class = 2;
    weapon.subclass = 2;
    weapon.ammo_type = 2;
    template(&mut items, 500, weapon);
    let mut ammo = info("Arrow");
    ammo.class = 6;
    ammo.subclass = 2;
    template(&mut items, 600, ammo);
    let d = SpellDisplay {
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << 2,
        ..Default::default()
    };
    let player = ObjectFields::from_pairs(&[(2, 0x19), (520, 10), (1223, 600)]);
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        Some((0x2f, Some(2)))
    );
    let player = ObjectFields::from_pairs(&[
        (2, 0x19),
        (520, 10),
        (1223, 600),
        (532, 11),
        (46, 0x0020_0000),
    ]);
    assert_eq!(
        items.equipped_failure(&d, Some(&player), &objects, None),
        None,
        "ranged slot is not hidden by disarm"
    );
}

#[test]
fn actual_template_cache_asks_once_and_refusal_does_not_become_a_record() {
    let mut items = CastingInventory::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    assert!(items.template(500, 10, Ask::Event(&tx)).is_none());
    assert!(items.template(500, 11, Ask::Event(&tx)).is_none());
    assert_eq!(rx.try_iter().count(), 1);
    items.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: None,
    });
    assert!(items.template(500, 10, Ask::Read).is_none());
    assert!(rx.is_empty());
    assert!(items.template(500, 10, Ask::Event(&tx)).is_none());
    assert_eq!(rx.try_iter().count(), 1);
    template(&mut items, 500, info("Actual answer"));
    assert_eq!(
        items.template(500, 10, Ask::Read).unwrap().name,
        "Actual answer"
    );
}

#[test]
fn template_landing_keeps_callback_registration_order_and_refusal_status() {
    let mut items = CastingInventory::default();
    let (tx, _rx) = crossbeam_channel::unbounded();
    items.template(500, 0, Ask::Event(&tx));
    let failure = InventoryWait::CastFailure {
        spell: 133,
        reason: 0x5c,
    };
    items.wait_for(500, failure);
    items.wait_once(500, InventoryWait::ActionSlots);
    items.wait_once(500, InventoryWait::ActionSlots);
    items.wait_for(500, failure);
    items.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: None,
    });
    let landed = items.take_landed();
    assert_eq!(
        landed.iter().map(|l| l.callback).collect::<Vec<_>>(),
        [failure, InventoryWait::ActionSlots, failure]
    );
    assert!(landed.iter().all(|l| l.entry == 500 && !l.known));
    assert!(
        items.template(500, 0, Ask::Read).is_none(),
        "status zero does not fabricate the record needed to show a failure line"
    );
    assert!(items.take_landed().is_empty());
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

#[test]
fn refusal_callback_reentry_reaches_new_tail_but_last_link_discards_new_waits() {
    let mut cache = CastingInventory::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    cache.template(500, 0, Ask::Event(&tx));
    cache.wait_for(500, InventoryWait::Swap);
    cache.wait_once(500, InventoryWait::ActionSlots);
    rx.try_iter().for_each(drop);
    cache.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: None,
    });
    let landed = cache.take_landed();
    cache.begin_refusal_walk(500, landed.into_iter().map(|a| a.callback).collect());
    assert_eq!(cache.next_refusal_step(), Some(InventoryWait::Swap));
    // A listener of a callback whose already-read link names a next registers another use.
    assert!(cache.template(500, 0, Ask::Event(&tx)).is_none());
    cache.wait_for(500, InventoryWait::AutoEquip);
    cache.wait_once(500, InventoryWait::ActionSlots);
    assert!(rx.is_empty(), "the dying node is found; no fresh query");
    assert_eq!(cache.next_refusal_step(), Some(InventoryWait::ActionSlots));
    assert_eq!(cache.next_refusal_step(), Some(InventoryWait::AutoEquip));
    cache.template(500, 0, Ask::Event(&tx));
    cache.wait_for(500, InventoryWait::Tooltip);
    assert_eq!(cache.next_refusal_step(), None);
    assert!(rx.is_empty());
    cache.end_refusal_walk();
    // Destruction freed the unreachable registration; a later event can ask again.
    cache.template(500, 0, Ask::Event(&tx));
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::ItemQuery {
            entry: 500,
            guid: 0
        })
    ));
    cache.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: Some(Box::new(info("Arrived"))),
    });
    assert!(cache.take_landed().is_empty());
}
#[test]
fn callback_teardown_retains_engine_work_and_drops_window_waiters() {
    let mut cache = CastingInventory::default();
    let (tx, _) = crossbeam_channel::unbounded();
    cache.template(500, 0, Ask::Event(&tx));
    for cb in [
        InventoryWait::Tooltip,
        InventoryWait::SetUp(10),
        InventoryWait::Swap,
        InventoryWait::Ammo,
        InventoryWait::AutoEquip,
        InventoryWait::ItemCooldown,
    ] {
        cache.wait_for(500, cb);
    }
    cache.free_store_callbacks();
    cache.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: None,
    });
    assert_eq!(
        cache
            .take_landed()
            .into_iter()
            .map(|a| a.callback)
            .collect::<Vec<_>>(),
        [
            InventoryWait::SetUp(10),
            InventoryWait::Swap,
            InventoryWait::AutoEquip,
            InventoryWait::ItemCooldown
        ]
    );
}

#[test]
fn session_end_drops_engine_callbacks_but_keeps_real_valid_records() {
    let mut cache = CastingInventory::default();
    template(&mut cache, 600, info("Preserved"));
    let (tx, _rx) = crossbeam_channel::unbounded();
    cache.template(500, 10, Ask::Event(&tx));
    cache.wait_for(500, InventoryWait::SetUp(10));
    cache.wait_for(500, InventoryWait::ItemCooldown);
    cache.clear_session();
    assert_eq!(cache.template(600, 0, Ask::Read).unwrap().name, "Preserved");
    cache.event(&SessionEvent::ItemTemplate {
        entry: 500,
        info: Some(Box::new(info("Late"))),
    });
    assert!(cache.take_landed().is_empty());
}
