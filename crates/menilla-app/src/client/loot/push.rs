//! Source OnItemPush strings and ordered tutorial predicates.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::tutorial::id;
use super::PendingReceive;
const HEARTHSTONE: u32 = 6948;
const INVTYPE_RANGED: u32 = 15;
const CLASS_HUNTER: u8 = 3;
const INVENTORY_SLOT_MASK: [u32; 29] = [
    0, 0x1, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40, 0x80, 0x100, 0x200, 0xc00, 0x3000, 0x18000, 0x10000,
    0x20000, 0x4000, 0x8000, 0x780000, 0x40000, 0x10, 0x8000, 0x10000, 0x10000, 0, 0x20000,
    0x20000, 0, 0x20000,
];
pub(super) fn receive_line(
    r: &PendingReceive,
    name: &str,
    quality: u32,
    owner_name: Option<&str>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    use benilla_ui::strings::{fill, Arg};
    let multiple = r.count as i32 > 1;
    let key = match (owner_name.is_some(), r.created, r.from_npc, multiple) {
        (false, true, _, false) => "LOOT_ITEM_CREATED_SELF",
        (false, true, _, true) => "LOOT_ITEM_CREATED_SELF_MULTIPLE",
        (false, false, true, false) => "LOOT_ITEM_PUSHED_SELF",
        (false, false, true, true) => "LOOT_ITEM_PUSHED_SELF_MULTIPLE",
        (false, false, false, false) => "LOOT_ITEM_SELF",
        (false, false, false, true) => "LOOT_ITEM_SELF_MULTIPLE",
        (true, true, _, false) => "CREATED_ITEM",
        (true, true, _, true) => "CREATED_ITEM_MULTIPLE",
        (true, false, _, false) => "LOOT_ITEM",
        (true, false, _, true) => "LOOT_ITEM_MULTIPLE",
    };
    let link = super::super::inventory::item_link_full(
        r.entry,
        0,
        r.random_property_id,
        r.suffix_factor,
        name,
        quality,
    );
    let count = Arg::D(i64::from(r.count as i32));
    let args = match owner_name {
        Some(owner) => vec![Arg::S(owner), Arg::S(&link), count],
        None => vec![Arg::S(&link), count],
    };
    let text = fill(&get(key)?, &args);
    (!text.is_empty()).then_some(text)
}

pub(super) fn item_tutorials(
    entry: u32,
    keyring: bool,
    info: &benilla_protocol::messages::ItemInfo,
    class: Option<u8>,
) -> Vec<u32> {
    // A spell in any of the five blocks with trigger 0, ON_USE (`0x491d00`-`0x491d0a`).
    let on_use = info.spells.iter().any(|s| s.trigger == 0);
    // A set bit among the first 23 of the type's slot mask (`0x491d23`-`0x491d3f`).
    let equippable = INVENTORY_SLOT_MASK
        .get(info.inventory_type as usize)
        .is_some_and(|m| m & 0x7f_ffff != 0);
    [
        (true, id::BACKPACK),
        (on_use, id::USING_ITEMS),
        (equippable, id::EQUIPPABLE_ITEMS),
        // Class 1, Container (`0x491d4f cmp [esi],1`).
        (info.class == 1, id::BAGS),
        // Bag 255, slots 0x51 to 0x70 (`0x491d60`-`0x491d73`).
        (keyring, id::KEYRINGS),
        (entry == HEARTHSTONE, id::HEARTHSTONES),
        (
            info.inventory_type == INVTYPE_RANGED && class != Some(CLASS_HUNTER),
            id::RANGED_WEAPONS,
        ),
    ]
    .into_iter()
    .filter_map(|(owed, id)| owed.then_some(id))
    .collect()
}
