use super::*;
use benilla_protocol::messages::ItemInfo;
#[test]
fn quest_and_charter_divert_before_disarm_form_or_aura_toggle() {
    let it = ItemUse {
        guid: Some(44),
        start_quest: 99,
        bag_index: 255,
        slot: 15,
        entry: 77,
        spell_index: 3,
        use_spell: Some(1000),
        on_object: None,
        is_charter: true,
    };
    assert_eq!(
        item_use_route(it, |_| panic!("quest cannot scan aura"), Some(15), true),
        ItemUseRoute::QuestOffer { npc: 44, quest: 99 }
    );
    let charter = ItemUse {
        start_quest: 0,
        ..it
    };
    assert_eq!(
        item_use_route(
            charter,
            |_| panic!("charter cannot scan aura"),
            Some(15),
            true
        ),
        ItemUseRoute::ShowPetition { item: 44 }
    );
}
#[test]
fn enchant_binding_keeps_both_source_confirm_points_before_wire() {
    use bind::*;
    let d = benilla_formats::SpellDisplay {
        effects: [53, 0, 0],
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1 << 7,
        ..Default::default()
    };
    let clicked = ClickedItem {
        class: 2,
        subclass: 7,
        inventory_type: 13,
        existing_enchant: [Some(3), None],
        ..Default::default()
    };
    let new = Some(NewEnchant { id: 9, binds: true });
    assert_eq!(
        item_bind_verdict(&d, &clicked, new, false),
        ItemBind::ConfirmBind
    );
    assert_eq!(
        item_bind_verdict(&d, &clicked, new, true),
        ItemBind::ConfirmReplace {
            existing: 3,
            new: 9
        }
    );
    let charter = ClickedItem {
        class: 0,
        record_flags: benilla_protocol::messages::ITEM_FLAG_CHARTER,
        ..clicked
    };
    assert_eq!(
        item_bind_verdict(&d, &charter, new, false),
        ItemBind::Ignore,
        "charter flag returns before even the mismatch refusal"
    );
}
pub(crate) fn info(name: &str) -> ItemInfo {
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
