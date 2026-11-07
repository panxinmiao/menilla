//! Pinned631 inventory refusal key/fill facts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use super::{BAGS, BAG_SLOT_FIRST, BANK_BAGS, BANK_BAG_SLOT_FIRST};
use benilla_protocol::ObjectFields;
use menilla_session::world::ObjectWorld;
/// One inventory refusal off the wire, with the fills of the only two reasons that format one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EquipError {
    /// The wire `InventoryResult`.
    pub reason: u8,
    /// Reason 1's `%d`, the packet's `requiredLevel`.
    pub required_level: Option<u32>,
    /// Reason 16's `%s`: the destination bag's `BagFamily` name, read inside the handler as its
    /// `0x5ede00` reads the bag (`0x5e3a1e`), or `None` for the generic line.
    pub bag_family: Option<String>,
    /// The item guids a refused inventory operation unlocks after its line (`0x5e3ac0`,
    /// `0x5e3ad3`); none for a mail refusal.
    pub unlocks: [u64; 2],
}

pub(crate) fn bag_family_name(
    player: Option<&ObjectFields>,
    bag_slot: u8,
    objects: &ObjectWorld,
    items: &CastingInventory,
    families: Option<&benilla_formats::ItemBagFamilyCatalog>,
) -> Option<String> {
    let store = player?;
    let families = families?;
    let guid = match bag_slot {
        s if (BAG_SLOT_FIRST..BAG_SLOT_FIRST + BAGS).contains(&s) => store.player_inv_slot(s),
        s if (BANK_BAG_SLOT_FIRST..BANK_BAG_SLOT_FIRST + BANK_BAGS).contains(&s) => {
            store.player_bank_bag_slot(s - BANK_BAG_SLOT_FIRST)
        }
        // 255, the player's own array, names no bag.
        _ => None,
    }
    .filter(|&g| g != 0)?;
    let entry = objects
        .object(guid)?
        .fields
        .object_entry()
        .filter(|&e| e != 0)?;
    // Only read (`0x5da08d`).
    let family = items.template(entry, guid, Ask::Read)?.bag_family;
    families.name(family).map(str::to_string)
}

pub(crate) fn inventory_result_key(result: u32) -> Option<&'static str> {
    match result {
        0 => None,
        r if r > 66 => Some("ERR_BAG_FULL"),
        r => Some(equip_error_key(r as u8)),
    }
}

pub(crate) fn equip_error_key(reason: u8) -> &'static str {
    match reason {
        1 => "ERR_CANT_EQUIP_LEVEL_I",
        2 => "ERR_CANT_EQUIP_SKILL",
        3 => "ERR_WRONG_SLOT",
        // BAG_FULL and its BAG_FULL3/4/6 aliases; 51 is not one.
        4 | 53 | 56 | 62 => "ERR_BAG_FULL",
        5 => "ERR_BAG_IN_BAG",
        6 => "ERR_TRADE_EQUIPPED_BAG",
        7 => "ERR_AMMO_ONLY",
        8 => "ERR_PROFICIENCY_NEEDED",
        9 | 12 | 18 => "ERR_NO_SLOT_AVAILABLE",
        10 | 11 => "ERR_CANT_EQUIP_EVER",
        13 => "ERR_2HANDED_EQUIPPED",
        14 => "ERR_2HSKILLNOTFOUND",
        15 | 16 => "ERR_WRONG_BAG_TYPE",
        17 => "ERR_ITEM_MAX_COUNT",
        19 | 55 => "ERR_CANT_STACK",
        20 => "ERR_NOT_EQUIPPABLE",
        21 => "ERR_CANT_SWAP",
        22 => "ERR_SLOT_EMPTY",
        23 | 54 => "ERR_ITEM_NOT_FOUND",
        24 => "ERR_DROP_BOUND_ITEM",
        25 => "ERR_OUT_OF_RANGE",
        26 => "ERR_TOO_FEW_TO_SPLIT",
        27 => "ERR_SPLIT_FAILED",
        28 => "ERR_SPELL_FAILED_REAGENTS_GENERIC",
        29 => "ERR_NOT_ENOUGH_MONEY",
        30 => "ERR_NOT_A_BAG",
        31 => "ERR_DESTROY_NONEMPTY_BAG",
        32 => "ERR_NOT_OWNER",
        33 => "ERR_ONLY_ONE_QUIVER",
        34 => "ERR_NO_BANK_SLOT",
        35 => "ERR_NO_BANK_HERE",
        36 => "ERR_ITEM_LOCKED",
        37 => "ERR_GENERIC_STUNNED",
        38 => "ERR_PLAYER_DEAD",
        39 => "ERR_CLIENT_LOCKED_OUT",
        40 => "ERR_INTERNAL_BAG_ERROR",
        // ERR_ONLY_ONE_BOLT's 1.12 string also says "quiver".
        41 => "ERR_ONLY_ONE_BOLT",
        42 => "ERR_ONLY_ONE_AMMO",
        43 => "ERR_CANT_WRAP_STACKABLE",
        44 => "ERR_CANT_WRAP_EQUIPPED",
        45 => "ERR_CANT_WRAP_WRAPPED",
        46 => "ERR_CANT_WRAP_BOUND",
        47 => "ERR_CANT_WRAP_UNIQUE",
        48 => "ERR_CANT_WRAP_BAGS",
        49 => "ERR_LOOT_GONE",
        50 => "ERR_INV_FULL",
        // EQUIP_ERR_BANK_FULL: the reference sets errorId 1 (`0x622661`), `ERR_BANK_FULL` (init
        // `0x484cda`, key `0x842180`), though vmangos tags it `ERR_BAG_FULL`.
        51 => "ERR_BANK_FULL",
        52 | 57 => "ERR_VENDOR_SOLD_OUT",
        58 => "ERR_OBJECT_IS_BUSY",
        // EQUIP_ERR_NONE, the lock-clear sentinel: a real key with no 1.12 string.
        59 => "ERR_CANT_BE_DISENCHANTED",
        60 => "ERR_NOT_IN_COMBAT",
        61 => "ERR_NOT_WHILE_DISARMED",
        63 => "ERR_CANT_EQUIP_RANK",
        64 => "ERR_CANT_EQUIP_REPUTATION",
        65 => "ERR_TOO_MANY_SPECIAL_BAGS",
        66 => "ERR_LOOT_CANT_LOOT_THAT_NOW",
        // The reference's default past 66 (`0x62278d`): errorId 9, `ERR_BAG_FULL`.
        _ => "ERR_BAG_FULL",
    }
}
