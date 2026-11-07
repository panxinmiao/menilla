//! Observable merchant contracts over real packet rows, descriptor storage and source tables.
use super::super::{
    casting_inventory::CastingInventory, inventory, names::NameCache, reputations::Reputations,
};
use super::*;
use benilla_protocol::{messages::ObjectType, EntityKind, ItemInfo, ObjectFields, SessionEvent};
use benilla_ui::script::MerchantCall;
use menilla_session::{world::ObjectWorld, ClientCommand};
fn row(slot: u32, entry: u32) -> VendorItem {
    VendorItem {
        slot,
        entry,
        display_id: 1,
        current_count: 9,
        price: 25,
        max_durability: 0,
        buy_count: 1,
    }
}
fn create(objects: &mut ObjectWorld, guid: u64, kind: ObjectType, pairs: &[(u16, u32)]) {
    if matches!(kind, ObjectType::Item | ObjectType::Container) {
        objects.apply(&SessionEvent::ItemCreate {
            guid,
            container: kind == ObjectType::Container,
            fields: ObjectFields::from_pairs(pairs).into_created(kind),
        });
    } else {
        objects.apply(&SessionEvent::ObjectCreate {
            guid,
            kind: if kind == ObjectType::Player {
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
            fields: ObjectFields::from_pairs(pairs).into_created(kind),
        });
    }
}
#[test]
fn call_packets_keep_wire_row_and_container_domains_and_never_modify_money_or_stock() {
    let mut open = MerchantOpen::default();
    open.open(7, vec![row(3, 159)]);
    let p = ObjectFields::from_pairs(&[(2, 0x19), (1176, 1000), (524, 12), (612, 99)]);
    assert!(matches!(
        calls::step(
            &open,
            Some((1, &p)),
            MerchantCall::Buy {
                row: 1,
                quantity: 999
            }
        ),
        calls::Step::Send(ClientCommand::BuyItem {
            vendor: 7,
            entry: 159,
            count: 255
        })
    ));
    assert!(matches!(
        calls::step(
            &open,
            Some((1, &p)),
            MerchantCall::BuyInSlot {
                bag: 1,
                slot: 2,
                entry: 159
            }
        ),
        calls::Step::Send(ClientCommand::BuyItemInSlot {
            vendor: 7,
            bag_guid: 12,
            bag_slot: 1,
            count: 1,
            ..
        })
    ));
    assert!(matches!(
        calls::step(
            &open,
            Some((1, &p)),
            MerchantCall::BuyInSlot {
                bag: 0,
                slot: 1,
                entry: 159
            }
        ),
        calls::Step::Send(ClientCommand::BuyItemInSlot {
            bag_guid: 1,
            bag_slot: 23,
            ..
        })
    ));
    assert!(matches!(
        calls::step(
            &open,
            Some((1, &p)),
            MerchantCall::BuyIntoBag {
                bag_guid: None,
                entry: 159
            }
        ),
        calls::Step::Send(ClientCommand::BuyItemInSlot {
            bag_guid: 1,
            bag_slot: 255,
            count: 1,
            ..
        })
    ));
    assert_eq!(open.items[0].current_count, 9);
    assert_eq!(p.player_money(), Some(1000));
    open.clear();
    assert!(matches!(
        calls::step(
            &open,
            None,
            MerchantCall::Buy {
                row: 1,
                quantity: 1
            }
        ),
        calls::Step::None
    ));
    assert!(matches!(
        calls::step(
            &open,
            None,
            MerchantCall::Sell {
                item_guid: 12,
                count: 2
            }
        ),
        calls::Step::Send(ClientCommand::SellItem {
            vendor: 0,
            item_guid: 12,
            count: 2
        })
    ));
}
#[test]
fn buyback_reads_price_and_timestamp_order_without_a_vendor_gate() {
    let p = ObjectFields::from_pairs(&[
        (624, 10),
        (626, 11),
        (628, 12),
        (1226, 20),
        (1227, 30),
        (1228, 0),
        (1238, 99),
        (1239, 5),
        (1240, 1),
    ]);
    assert_eq!(buyback_order(&p), [1, 0]);
    let mut open = MerchantOpen::default();
    open.vendor = Some(7);
    assert!(matches!(
        calls::step(&open, Some((1, &p)), MerchantCall::Buyback(1)),
        calls::Step::Send(ClientCommand::BuybackItem {
            vendor: 7,
            slot: 70
        })
    ));
    assert!(matches!(
        calls::step(&open, Some((1, &p)), MerchantCall::Buyback(2)),
        calls::Step::Send(ClientCommand::BuybackItem { slot: 69, .. })
    ));
    assert!(matches!(
        calls::step(&open, Some((1, &p)), MerchantCall::Buyback(3)),
        calls::Step::None
    ));
}
#[test]
fn source_resets_and_wire_answers_preserve_the_last_list_across_a_close() {
    let mut open = MerchantOpen::default();
    open.open(7, vec![row(3, 159), row(4, 159)]);
    open.pending = 2;
    open.clear();
    let n = open
        .event(&SessionEvent::VendorBuyResult {
            vendor: 7,
            slot: 3,
            new_count: 4,
            purchase_count: 2,
        })
        .unwrap();
    assert_eq!(open.items[0].current_count, 4);
    assert!(matches!(
        n.as_slice(),
        [net::Notice::Bought {
            entry: 159,
            count: 2
        }]
    ));
    let n = open
        .event(&SessionEvent::VendorBuyFailed {
            vendor: 7,
            item_entry: 159,
            reason: buy_result::ITEM_ALREADY_SOLD,
        })
        .unwrap();
    assert_eq!(
        open.items
            .iter()
            .map(|r| r.current_count)
            .collect::<Vec<_>>(),
        [0, 0]
    );
    assert!(matches!(
        n.as_slice(),
        [net::Notice::Line("ERR_VENDOR_SOLD_OUT")]
    ));
    open.vendor = Some(7);
    open.owe_world_reset();
    open.settle_world_reset();
    assert_eq!(open.listed, Some(7));
    assert!(open.items.is_empty());
    assert_eq!(open.pending, 2);
    open.open(8, vec![row(5, 25)]);
    assert_eq!(open.pending, 0);
    open.settle_world_reset();
    assert_eq!(open.vendor, Some(8));
}
#[test]
fn selling_success_keeps_locks_and_failures_owe_message_before_unlock_even_unknown_codes() {
    let mut open = MerchantOpen::default();
    let sale = |reason| SessionEvent::VendorSellFailed {
        vendor: 7,
        item_guid: 10,
        reason,
    };
    assert!(open.event(&sale(0)).unwrap().is_empty());
    assert!(matches!(
        open.event(&sale(1)).unwrap().as_slice(),
        [
            net::Notice::Line("ERR_ITEM_NOT_FOUND"),
            net::Notice::Unlock(10)
        ]
    ));
    assert!(matches!(
        open.event(&sale(5)).unwrap().as_slice(),
        [net::Notice::Unlock(10)]
    ));
}
#[test]
fn buyback_watch_uses_unchanged_first_visit_and_ignores_the_separate_guid_grid() {
    let mut objects = ObjectWorld::default();
    objects.begin(1);
    create(&mut objects, 1, ObjectType::Player, &[(2, 0x19)]);
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    objects.apply(&SessionEvent::ObjectValues {
        guid: 1,
        fields: ObjectFields::from_pairs(&[(1226, 0), (1227, 30)]),
    });
    let notes = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let placed: Vec<_> = notes
        .iter()
        .filter_map(|n| net::field_notice(n, &objects))
        .collect();
    assert_eq!(placed.len(), 1);
    assert_eq!((placed[0].range, placed[0].object), (1226, true));
    objects.apply(&SessionEvent::ObjectValues {
        guid: 1,
        fields: ObjectFields::from_pairs(&[(624, 10)]),
    });
    let notes = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert!(notes
        .iter()
        .all(|n| net::field_notice(n, &objects).is_none()));
}
#[test]
fn repair_total_includes_carried_items_but_purse_test_for_all_sends_uses_worn_only() {
    let mut objects = ObjectWorld::default();
    objects.begin(1);
    create(
        &mut objects,
        1,
        ObjectType::Player,
        &[
            (2, 0x19),
            (486, 10),
            (524, 20),
            (532, 11),
            (1223, 0),
            (195, 8 << 24),
            (1176, 36),
        ],
    );
    create(
        &mut objects,
        7,
        ObjectType::Unit,
        &[(2, 9), (46, 0x1000), (147, NPC_FLAG_REPAIR)],
    );
    for (guid, cur, max) in [(10, 60, 100), (11, 20, 100), (12, 40, 100)] {
        create(
            &mut objects,
            guid,
            ObjectType::Item,
            &[(2, 3), (3, 100), (46, cur), (47, max)],
        );
    }
    create(
        &mut objects,
        20,
        ObjectType::Container,
        &[(2, 7), (3, 100), (46, 0), (47, 1000), (48, 1), (50, 12)],
    );
    objects.apply(&SessionEvent::ObjectUpdateEnd);
    let mut items = CastingInventory::default();
    let mut template = info("Sword");
    template.item_level = 20;
    template.class = 2;
    template.subclass = 7;
    template.quality = 1;
    items.event(&SessionEvent::ItemTemplate {
        entry: 100,
        info: Some(Box::new(template)),
    });
    let mut costs = vec![0; 29];
    costs[7] = 1;
    let tables = Tables {
        repairs: Some(benilla_formats::DurabilityTables::from_rows(
            [(20, costs)],
            [1.; 4],
        )),
    };
    let mut open = MerchantOpen::default();
    open.open(7, vec![]);
    let names = NameCache::default();
    let reps = Reputations::default();
    let r = read(&objects, &open, &items, &tables, &names, &reps);
    assert_eq!(r.own_repair_cost(10), 40);
    assert_eq!(r.repair_all(), Some((162, true)));
    assert!(
        !r.repair_refuses([10]),
        "equal purse passes worn-only36, independent of carried162"
    );
    objects.apply(&SessionEvent::ObjectValues {
        guid: 1,
        fields: ObjectFields::from_pairs(&[(1176, 35)]),
    });
    assert!(read(&objects, &open, &items, &tables, &names, &reps).repair_refuses([10]));
    assert_eq!(
        prices::price_discount(5, 0x1000, 6).to_bits(),
        0x3fc3_3333_3800_0000
    );
}
fn read<'a>(
    objects: &'a ObjectWorld,
    open: &'a MerchantOpen,
    items: &'a Items,
    tables: &'a Tables,
    names: &'a NameCache,
    reps: &'a Reputations,
) -> live::MerchantReads<'a> {
    live::MerchantReads {
        open,
        objects,
        items,
        icons: None,
        tables,
        rolls: inventory::items::RollCatalogs::default(),
        relations: super::super::relations::LiveRelations {
            objects,
            names,
            factions: None,
            reputations: reps,
            roster: None,
            self_guid: Some(1),
        },
    }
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
