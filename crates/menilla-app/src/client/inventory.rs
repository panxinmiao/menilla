//! Pinned631 bag/equipment owners over canonical descriptor inventory.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::casting_inventory::walk::ItemObjects;
use benilla_protocol::{
    messages::{BAG_PLAYER_INVENTORY, SLOT_BAG_FIRST, SLOT_PACK_FIRST},
    ObjectFields,
};
use benilla_ui::script::EQUIPMENT_BAG;
use std::collections::{HashMap, HashSet};
pub(crate) mod bags;
pub(crate) mod bind;
pub(crate) mod item_names;
pub(crate) mod items;
pub(crate) mod live;
pub(crate) mod records;
pub(crate) mod slots;
pub(crate) mod worn;
use super::casting_inventory::CastingInventory as Items;
pub(crate) use super::casting_inventory::{count_of, stack_counts, InventoryScope};
use super::query_cache::Ask;
pub(crate) mod equip_error;
pub(crate) mod lock_openers;
pub(crate) mod moves;
pub(crate) mod net;
pub(crate) mod requirements;
pub(crate) mod watch;
pub(crate) use net::{Notice, Placed};
#[cfg(test)]
mod tests;
#[derive(Default)]
pub(crate) struct Inventory {
    pub(crate) item_names: item_names::ItemNames,
    pub(crate) home_bind: Option<u32>,
    pub(crate) pending_equips: bind::PendingEquips,
    pub(crate) proficiencies: HashMap<u32, u32>,
    pub(crate) countdowns: HashMap<u64, items::Countdowns>,
    pub(crate) pending_enchant_times: Vec<(u64, u32, u32)>,
    pub(crate) suffix_template: Option<String>,
    pub(crate) bags: watch::BagCache,
    pub(crate) locks: HashSet<u64>,
    pub(crate) held_cursor: benilla_ui::script::HeldCursor,
}
impl Inventory {
    pub(crate) fn capture_vm_locks(&mut self, script: &benilla_ui::script::UiScript) {
        self.locks = script.item_locks().into_iter().collect();
        self.held_cursor = script.held_cursor();
    }
    pub(crate) fn locked(&self, guid: u64) -> bool {
        self.locks.contains(&guid)
    }
}
pub(crate) struct HeldObjects<'a> {
    pub(crate) objects: &'a menilla_session::world::ObjectWorld,
    pub(crate) inventory: &'a Inventory,
}
impl ItemObjects for HeldObjects<'_> {
    fn object(&self, guid: u64) -> Option<&ObjectFields> {
        self.objects.object(guid).map(|o| &o.fields)
    }
    fn countdowns(&self, guid: u64) -> Option<&items::Countdowns> {
        self.inventory.countdowns.get(&guid)
    }
}
#[derive(Default)]
pub(crate) struct Tables {
    pub(crate) enchants: Option<benilla_formats::EnchantCatalog>,
    pub(crate) random: Option<benilla_formats::RandomPropertyCatalog>,
    pub(crate) classes: Option<benilla_formats::ItemClassCatalog>,
    pub(crate) sets: Option<benilla_formats::ItemSetCatalog>,
    pub(crate) locks: Option<benilla_formats::LockCatalog>,
    pub(crate) lock_types: Option<benilla_formats::LockTypeCatalog>,
    pub(crate) bag_families: Option<benilla_formats::ItemBagFamilyCatalog>,
    pub(crate) areas: Option<benilla_formats::QuestHeaderNames>,
    pub(crate) maps: Option<benilla_formats::MapCatalog>,
}
impl Tables {
    pub(crate) fn load(chain: &mut benilla_formats::Chain) -> Self {
        fn optional<T>(r: anyhow::Result<T>, name: &str) -> Option<T> {
            r.map_err(|e| log::warn!("inventory: {name} unavailable: {e:#}"))
                .ok()
        }
        Self {
            enchants: optional(
                benilla_formats::load_enchant_catalog(chain),
                "SpellItemEnchantment.dbc",
            ),
            random: optional(
                benilla_formats::load_random_property_catalog(chain),
                "ItemRandomProperties.dbc",
            ),
            classes: optional(benilla_formats::load_item_classes(chain), "ItemClass.dbc"),
            sets: optional(benilla_formats::load_item_sets(chain), "ItemSet.dbc"),
            locks: optional(benilla_formats::load_lock_catalog(chain), "Lock.dbc"),
            lock_types: optional(
                benilla_formats::load_lock_type_catalog(chain),
                "LockType.dbc",
            ),
            bag_families: optional(
                benilla_formats::load_item_bag_families(chain),
                "ItemBagFamily.dbc",
            ),
            areas: optional(
                benilla_formats::load_quest_header_names(chain),
                "AreaTable.dbc",
            ),
            maps: optional(benilla_formats::load_map_catalog(chain), "Map.dbc"),
        }
    }
}
/// The backpack's capacity (`PLAYER_FIELD_PACK_SLOT_1..`).
pub(crate) const PACK_SLOTS: u8 = 16;
/// Worn equipment, `INV_SLOT` 0..18 (head through tabard): the first region of the walker
/// `0x622420`.
pub(crate) const EQUIPMENT_SLOTS: u8 = 19;
/// The first equipped-bag inventory slot (`INV_SLOT` 19..22 hold bags 1..4).
pub(crate) const BAG_SLOT_FIRST: u8 = 19;
/// Equipped bag count (live-API bag ids 1..=4).
pub(crate) const BAGS: u8 = 4;
/// The bank's 24 generic slots, wire 39..62, streamed at login like the backpack.
pub(crate) const BANK_SLOTS: u8 = 24;
/// The first bank generic slot in the player array (vmangos `BANK_SLOT_ITEM_START`).
pub(crate) const BANK_SLOT_FIRST: u8 = 39;
/// The first bank-bag slot (vmangos `BANK_SLOT_BAG_START`); as with an equipped bag, a bank bag's
/// slot number is its wire bag byte.
pub(crate) const BANK_BAG_SLOT_FIRST: u8 = 63;
/// Bank bag count (live-API bag ids [`BANK_BAG_ID_FIRST`]..=10).
pub(crate) const BANK_BAGS: u8 = 6;
/// `BANK_CONTAINER` (`BankFrame.lua:1`).
pub(crate) const BANK_CONTAINER: i64 = -1;
/// Bank bags are containers 5..=10 (`NUM_BAG_SLOTS + 1..`).
pub(crate) const BANK_BAG_ID_FIRST: i64 = 5;
/// `KEYRING_CONTAINER` (`MainMenuBarBagButtons.lua:1`).
pub(crate) const KEYRING_CONTAINER: i64 = -2;
/// The first keyring slot in the player array (vmangos `KEYRING_SLOT_START`).
pub(crate) const KEYRING_SLOT_FIRST: u8 = 81;
/// Addressable keyring positions, 81..96 (vmangos `KEYRING_SLOT_END` 97): the descriptor array is
/// 32 wide, but the server uses 16. The usable count is [`keyring_size`].
pub(crate) const KEYRING_SLOTS: u8 = 16;
/// `BAG_FAMILY_KEYS`: what the server routes into the keyring (`Player::_CanStoreItem`) and the
/// reference's `HasKey` searches for.
pub(crate) const BAG_FAMILY_KEYS: u32 = 9;

/// Keyring slots usable at `level`, the ladder `GetKeyRingSize` (`ContainerFrame.lua:773`) and the
/// server's `Player::GetMaxKeyringSize` (`Player.h:985`) share: 4 below 40, 8 at 40, 12 at 50,
/// 16 above 60. The feed sizes the keyring container with it.
pub(crate) fn keyring_size(level: u32) -> u32 {
    match level {
        61.. => 16,
        50..=60 => 12,
        40..=49 => 8,
        _ => 4,
    }
}

pub(crate) fn wire_pos(bag: i64, slot1: u32) -> Option<(u8, u8)> {
    let slot0 = u8::try_from(slot1.checked_sub(1)?).ok()?;
    match bag {
        0 if slot0 < PACK_SLOTS => Some((BAG_PLAYER_INVENTORY, SLOT_PACK_FIRST + slot0)),
        1..=4 if slot0 < 36 => Some((SLOT_BAG_FIRST + (bag as u8 - 1), slot0)),
        BANK_CONTAINER if slot0 < BANK_SLOTS => {
            Some((BAG_PLAYER_INVENTORY, BANK_SLOT_FIRST + slot0))
        }
        5..=10 if slot0 < 36 => {
            Some((BANK_BAG_SLOT_FIRST + (bag - BANK_BAG_ID_FIRST) as u8, slot0))
        }
        KEYRING_CONTAINER if slot0 < KEYRING_SLOTS => {
            Some((BAG_PLAYER_INVENTORY, KEYRING_SLOT_FIRST + slot0))
        }
        EQUIPMENT_BAG if (1..=23).contains(&slot1) || (64..=69).contains(&slot1) => {
            Some((BAG_PLAYER_INVENTORY, slot0))
        }
        _ => None,
    }
}

pub(crate) fn slot_guid(
    store: &ObjectFields,
    bag: i64,
    slot0: u8,
    objects: &(impl ItemObjects + ?Sized),
) -> Option<u64> {
    match bag {
        0 => store.player_pack_slot(slot0).filter(|g| *g != 0),
        1..=4 => {
            let bag_guid = store
                .player_inv_slot(BAG_SLOT_FIRST + bag as u8 - 1)
                .filter(|g| *g != 0)?;
            objects
                .object(bag_guid)?
                .container_slot(slot0)
                .filter(|g| *g != 0)
        }
        BANK_CONTAINER => store.player_bank_slot(slot0).filter(|g| *g != 0),
        KEYRING_CONTAINER => store.player_keyring_slot(slot0).filter(|g| *g != 0),
        5..=10 => {
            let bag_guid = store
                .player_bank_bag_slot((bag - BANK_BAG_ID_FIRST) as u8)
                .filter(|g| *g != 0)?;
            objects
                .object(bag_guid)?
                .container_slot(slot0)
                .filter(|g| *g != 0)
        }
        // The doll: the bank-bag buttons (wire 63..68) read their own array, since the INV
        // array's accessor caps at 23.
        EQUIPMENT_BAG
            if (BANK_BAG_SLOT_FIRST..BANK_BAG_SLOT_FIRST + BANK_BAGS).contains(&slot0) =>
        {
            store
                .player_bank_bag_slot(slot0 - BANK_BAG_SLOT_FIRST)
                .filter(|g| *g != 0)
        }
        EQUIPMENT_BAG => store.player_inv_slot(slot0).filter(|g| *g != 0),
        _ => None,
    }
}

pub(crate) fn find_equip_slot(inventory_type: u32, has_relic_slot: bool) -> Vec<u8> {
    // Live-API ids: wire `EQUIPMENT_SLOT_*` + 1. `AmmoSlot` is 0 (`GetInventorySlotInfo`), loaded
    // by entry with `CMSG_SET_AMMO`.
    const AMMO: u8 = 0;
    const HEAD: u8 = 1;
    const NECK: u8 = 2;
    const SHOULDERS: u8 = 3;
    const BODY: u8 = 4; // the shirt slot (EQUIPMENT_SLOT_BODY)
    const CHEST: u8 = 5;
    const WAIST: u8 = 6;
    const LEGS: u8 = 7;
    const FEET: u8 = 8;
    const WRISTS: u8 = 9;
    const HANDS: u8 = 10;
    const FINGER1: u8 = 11;
    const FINGER2: u8 = 12;
    const TRINKET1: u8 = 13;
    const TRINKET2: u8 = 14;
    const BACK: u8 = 15;
    const MAINHAND: u8 = 16;
    const OFFHAND: u8 = 17;
    const RANGED: u8 = 18;
    const TABARD: u8 = 19;
    const BAG0: u8 = 20;
    const BAG1: u8 = 21;
    const BAG2: u8 = 22;
    const BAG3: u8 = 23;

    match inventory_type {
        1 => vec![HEAD],                // INVTYPE_HEAD
        2 => vec![NECK],                // INVTYPE_NECK
        3 => vec![SHOULDERS],           // INVTYPE_SHOULDERS
        4 => vec![BODY],                // INVTYPE_BODY (the shirt)
        5 | 20 => vec![CHEST],          // INVTYPE_CHEST / INVTYPE_ROBE (same slot)
        6 => vec![WAIST],               // INVTYPE_WAIST
        7 => vec![LEGS],                // INVTYPE_LEGS
        8 => vec![FEET],                // INVTYPE_FEET
        9 => vec![WRISTS],              // INVTYPE_WRISTS
        10 => vec![HANDS],              // INVTYPE_HANDS
        11 => vec![FINGER1, FINGER2],   // INVTYPE_FINGER
        12 => vec![TRINKET1, TRINKET2], // INVTYPE_TRINKET
        13 => vec![MAINHAND, OFFHAND],  // INVTYPE_WEAPON (no dual-wield test)
        14 => vec![OFFHAND],            // INVTYPE_SHIELD
        // The RANGED slot is the relic slot for Paladin, Shaman and Druid (`ChrClasses.dbc` field
        // 16): `IsValidForSlot`'s slot `0x11` leg takes it iff `(InventoryType == 28) ==
        // hasRelicSlot`, so the ranged types and RELIC exclude each other.
        15 if !has_relic_slot => vec![RANGED], // INVTYPE_RANGED
        16 => vec![BACK],                      // INVTYPE_CLOAK
        17 => vec![MAINHAND],                  // INVTYPE_2HWEAPON
        18 => vec![BAG0, BAG1, BAG2, BAG3],    // INVTYPE_BAG
        19 => vec![TABARD],                    // INVTYPE_TABARD
        21 => vec![MAINHAND],                  // INVTYPE_WEAPONMAINHAND
        22 => vec![OFFHAND],                   // INVTYPE_WEAPONOFFHAND
        23 => vec![OFFHAND],                   // INVTYPE_HOLDABLE
        24 => vec![AMMO],                      // INVTYPE_AMMO
        25 | 26 if !has_relic_slot => vec![RANGED], // INVTYPE_THROWN / INVTYPE_RANGEDRIGHT
        28 if has_relic_slot => vec![RANGED],  // INVTYPE_RELIC, the same slot
        // NON_EQUIP (0), QUIVER (27), a RANGED-slot type on the wrong side of the relic test, and
        // anything past MAX_INVTYPE (29): not equippable.
        _ => Vec::new(),
    }
}

pub(crate) fn object_link_numbers(
    fields: &ObjectFields,
    template: Option<&benilla_protocol::messages::ItemInfo>,
) -> (u32, u32, u32) {
    // No record reads flags 0 (`0x5da2a0`): no charter.
    let charter =
        template.is_some_and(|t| t.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0);
    let wrapped =
        fields.item_flags().unwrap_or(0) & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED != 0;
    if wrapped {
        return (0, 0, 0);
    }
    let enchant = if charter {
        0
    } else {
        fields.item_enchant(0).unwrap_or(0) as u32
    };
    (
        enchant,
        fields.item_random_properties_id(),
        fields.item_property_seed(),
    )
}

pub(crate) fn quality_color(quality: u32) -> &'static str {
    match quality {
        0 => "ff9d9d9d",
        2 => "ff1eff00",
        3 => "ff0070dd",
        4 => "ffa335ee",
        5 => "ffff8000",
        6 => "ffe6cc80",
        _ => "ffffffff",
    }
}

pub(crate) fn item_link_full(
    item_id: u32,
    enchant_id: u32,
    random_property_id: u32,
    suffix_factor: u32,
    name: &str,
    quality: u32,
) -> String {
    let [item_id, enchant_id, random_property_id, suffix_factor] =
        [item_id, enchant_id, random_property_id, suffix_factor].map(|n| n as i32);
    format!(
        "|c{}|Hitem:{item_id}:{enchant_id}:{random_property_id}:{suffix_factor}|h[{name}]|h|r",
        quality_color(quality)
    )
}

pub(crate) fn has_key(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    items: &super::casting_inventory::CastingInventory,
) -> bool {
    // Every guid mode `0x4f` reaches, in the walker's order: each bag's contents follow its slot.
    fn contents(bag_guid: u64, objects: &(impl ItemObjects + ?Sized), out: &mut Vec<u64>) {
        let Some(f) = objects.object(bag_guid) else {
            return;
        };
        let n = f.container_num_slots().unwrap_or(0).min(36) as u8;
        out.extend((0..n).map(|j| f.container_slot(j).unwrap_or(0)));
    }
    let mut guids = Vec::new();
    for i in 0..EQUIPMENT_SLOTS {
        guids.push(store.player_inv_slot(i).unwrap_or(0));
    }
    for bag in 0..BAGS {
        let bag_guid = store.player_inv_slot(BAG_SLOT_FIRST + bag).unwrap_or(0);
        guids.push(bag_guid);
        contents(bag_guid, objects, &mut guids);
    }
    for i in 0..PACK_SLOTS {
        guids.push(store.player_pack_slot(i).unwrap_or(0));
    }
    for i in 0..BANK_SLOTS {
        guids.push(store.player_bank_slot(i).unwrap_or(0));
    }
    for bag in 0..BANK_BAGS {
        let bag_guid = store.player_bank_bag_slot(bag).unwrap_or(0);
        guids.push(bag_guid);
        contents(bag_guid, objects, &mut guids);
    }
    for i in 0..KEYRING_SLOTS {
        guids.push(store.player_keyring_slot(i).unwrap_or(0));
    }
    guids.into_iter().any(|guid| {
        if guid == 0 {
            return false;
        }
        let Some(entry) = objects.object(guid).and_then(|f| f.object_entry()) else {
            return false;
        };
        // The bag family getter only reads (`0x5da08d`).
        items
            .template(entry, guid, Ask::Read)
            .is_some_and(|t| t.bag_family == BAG_FAMILY_KEYS)
    })
}
