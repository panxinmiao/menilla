//! Pinned631 raw descriptor inventory walker used by cast requirements.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::{
    ObjectFields,
    messages::{BAG_PLAYER_INVENTORY, SLOT_PACK_FIRST},
};
use menilla_session::world::ObjectWorld;
const EQUIPMENT_SLOTS: u8 = 19;
const BAG_SLOT_FIRST: u8 = 19;
const BAGS: u8 = 4;
const PACK_SLOTS: u8 = 16;
const BANK_SLOTS: u8 = 24;
const BANK_SLOT_FIRST: u8 = 39;
const BANK_BAGS: u8 = 6;
const BANK_BAG_SLOT_FIRST: u8 = 63;
const KEYRING_SLOTS: u8 = 16;
const KEYRING_SLOT_FIRST: u8 = 81;
/// The walker's section mask (`0x622420`'s `ebx`) over the player's 113-guid slot array. A
/// container in an enabled section is always recursed into: sections gate only at the player's
/// root, and no caller sets the recursion bit `0x10`. Buyback (69-80) has no bit and is never
/// walked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct InventoryScope {
    /// `0x01`: worn equipment, slots 0-18.
    equipment: bool,
    /// `0x02`: the four equipped bag slots 19-22, and their contents.
    bags: bool,
    /// `0x04`: the backpack, slots 23-38.
    backpack: bool,
    /// `0x08`: bank items (39-62) and the six bank-bag slots (63-68) with their contents.
    bank: bool,
    /// `0x40`: the keyring band.
    keyring: bool,
}

impl InventoryScope {
    /// `0x47`, what mask 0 becomes: `0x622420` ORs it in at the local player's root
    /// (`0x622434`-`0x622439`; the `CGPlayer_C` ctor sets that flag, `0x5dd44d`). No bank.
    pub(crate) const DEFAULT: Self = Self {
        equipment: true,
        bags: true,
        backpack: true,
        bank: false,
        keyring: true,
    };
    /// `0x01`: the equip-vs-use fork's first stage, "is a copy already worn?" (`0x4e5fe7`).
    pub(crate) const EQUIPMENT_ONLY: Self = Self {
        equipment: true,
        bags: false,
        backpack: false,
        bank: false,
        keyring: false,
    };
    /// `0x4F`: [`Self::DEFAULT`] plus the bank, what mask `8` becomes. The quest surfaces pass it
    /// to `0x622130`: `GetQuestLogLeaderBoard` (`0x4e0579`, `0x4e0592`), the ADD_ITEM toast
    /// (`0x5dd0f5`), the turn-in predicate (`0x4df778`) and `GetAbandonQuestItems` (`0x4dfc8a`);
    /// `PlaceAuctionBid`'s unique check passes `0x4f` itself (`0x4cf892`).
    pub(crate) const QUEST_ITEMS: Self = Self {
        bank: true,
        ..Self::DEFAULT
    };
}

/// The walker's per-item gate (`0x6224f4`-`0x622513`): `ITEM_FIELD_FLAGS` (field 21) bit `0x8`
/// (wrapped) exempts an item from the durability test; otherwise a maximum above 0
/// (`+0xa4`, field 47) with durability 0 (`+0xa0`, field 46) is broken and skipped; bit `0x10`
/// skips it either way.
fn item_is_whole(fields: &ObjectFields) -> bool {
    let flags = fields.item_flags().unwrap_or(0);
    let broken = flags & 0x8 == 0
        && fields.item_max_durability().unwrap_or(0) > 0
        && fields.item_durability().unwrap_or(0) == 0;
    !broken && flags & 0x10 == 0
}

/// The item objects an inventory walk finds by guid, as `0x468460` does: the live ones
/// ([`Objects`]), or each as of the drain's place
/// ([`crate::ui_unit::views::ViewStores::item_objects`]).
pub(crate) trait ItemObjects {
    /// The object held under `guid`, `None` for none.
    fn object(&self, guid: u64) -> Option<&ObjectFields>;
    fn countdowns(&self, _guid: u64) -> Option<&crate::client::inventory::items::Countdowns> {
        None
    }
}
impl ItemObjects for ObjectWorld {
    fn object(&self, guid: u64) -> Option<&ObjectFields> {
        ObjectWorld::object(self, guid).map(|o| &o.fields)
    }
}

/// The reference's inventory walk (`0x622420`): one ascending pass over the player's slot array,
/// recursing into each container as it is passed, `scope` gating the sections. `visit` gets the
/// wire `(bag_index, slot)` and the guid, and returns `Some` to stop. The order is the reference's
/// and load-bearing: equipment 0-18, each bag slot 19-22 then its contents, backpack 23-38, bank
/// 39-62, each bank bag 63-68 then its contents, keyring.
fn walk_inventory<T>(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    scope: InventoryScope,
    mut raw: impl FnMut(u8, u8, u64) -> Option<T>,
) -> Option<T> {
    // The walker passes an item to its callback only when it is whole (`0x6224f4`-`0x622513`):
    // an unwrapped item with durability 0 of a nonzero maximum is broken and skipped, and so is
    // one with flags bit `0x10`. Skipped, a container is not entered either (`0x622576`). The
    // reference also skips a released object (`0x6224e1`, `0x614ea0`); a released item is no
    // object here, so the lookups below already find none. An item whose object is not held is
    // still visited, for the callers that judge it themselves.
    let whole = |guid: u64| objects.object(guid).is_none_or(item_is_whole);
    let mut visit = |bag: u8, slot: u8, guid: u64| {
        if whole(guid) {
            raw(bag, slot, guid)
        } else {
            None
        }
    };
    // A container's contents, addressed by its player-array slot as the wire bag byte.
    let contents =
        |bag_slot: u8, bag_guid: u64, visit: &mut dyn FnMut(u8, u8, u64) -> Option<T>| {
            let bag_fields = objects.object(bag_guid)?;
            let num_slots = bag_fields.container_num_slots().unwrap_or(0).min(36) as u8;
            (0..num_slots).find_map(|j| {
                let guid = bag_fields.container_slot(j).unwrap_or(0);
                (guid != 0).then(|| visit(bag_slot, j, guid)).flatten()
            })
        };

    if scope.equipment {
        for i in 0..EQUIPMENT_SLOTS {
            let guid = store.player_inv_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    if scope.bags {
        for bag in 0..BAGS {
            let bag_slot = BAG_SLOT_FIRST + bag;
            let bag_guid = store.player_inv_slot(bag_slot).unwrap_or(0);
            if bag_guid == 0 {
                continue;
            }
            if !whole(bag_guid) {
                continue;
            }
            // The bag object is a candidate itself, before its contents.
            if let Some(hit) = visit(BAG_PLAYER_INVENTORY, bag_slot, bag_guid) {
                return Some(hit);
            }
            if let Some(hit) = contents(bag_slot, bag_guid, &mut visit) {
                return Some(hit);
            }
        }
    }
    if scope.backpack {
        for i in 0..PACK_SLOTS {
            let guid = store.player_pack_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, SLOT_PACK_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    if scope.bank {
        for i in 0..BANK_SLOTS {
            let guid = store.player_bank_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, BANK_SLOT_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
        for bag in 0..BANK_BAGS {
            let bag_slot = BANK_BAG_SLOT_FIRST + bag;
            let bag_guid = store.player_bank_bag_slot(bag).unwrap_or(0);
            if bag_guid == 0 || !whole(bag_guid) {
                continue;
            }
            if let Some(hit) = visit(BAG_PLAYER_INVENTORY, bag_slot, bag_guid) {
                return Some(hit);
            }
            if let Some(hit) = contents(bag_slot, bag_guid, &mut visit) {
                return Some(hit);
            }
        }
    }
    if scope.keyring {
        // The addressable 16; the reference walks all 32, but the rest are always empty.
        for i in 0..KEYRING_SLOTS {
            let guid = store.player_keyring_slot(i).unwrap_or(0);
            if guid != 0 {
                if let Some(hit) = visit(BAG_PLAYER_INVENTORY, KEYRING_SLOT_FIRST + i, guid) {
                    return Some(hit);
                }
            }
        }
    }
    None
}

/// HasSoulstone's read-only carried walk, using the same default mask/order and
/// whole-item gates as every other source inventory walker.
pub(crate) fn collect_inventory(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
) -> Vec<(u8, u8, u64)> {
    let mut slots = Vec::new();
    walk_inventory::<()>(
        store,
        objects,
        InventoryScope::DEFAULT,
        |bag, slot, guid| {
            slots.push((bag, slot, guid));
            None
        },
    );
    slots
}

/// How many of `entry` the player holds within `scope`, summing each copy's
/// `ITEM_FIELD_STACK_COUNT`: the reference's `0x622130(itemId, mask)`, whose per-item predicate
/// `0x622160` tests `OBJECT_FIELD_ENTRY` (`0x622166`) and adds `[+0x20]` (`0x622177`). A quest
/// objective counts banked copies ([`InventoryScope::QUEST_ITEMS`]); the reagent, craft and
/// tradeskill counts pass mask 0 ([`InventoryScope::DEFAULT`]: `0x6e405f`, `0x4f62cc`, `0x4fccfc`,
/// `0x4f76b2`, `0x4ff7a2`).
pub(crate) fn count_of(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    entry: u32,
    scope: InventoryScope,
) -> u32 {
    sum_of(store, objects, entry, scope, |fields| {
        fields.item_stack_count().unwrap_or(1)
    })
}

/// The source find-item modes; neither a worn predicate nor a normal find
/// requires a positive stack count.
#[derive(Clone, Copy, Default)]
pub(crate) struct ItemSearch {
    pub(crate) equipment_only: bool,
    pub(crate) live_charges_only: bool,
}
pub(crate) fn find_item(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    entry: u32,
    search: ItemSearch,
) -> Option<(u8, u8, u64)> {
    let scope = if search.equipment_only {
        InventoryScope::EQUIPMENT_ONLY
    } else {
        InventoryScope::DEFAULT
    };
    walk_inventory(store, objects, scope, |bag, slot, guid| {
        let fields = objects.object(guid)?;
        if fields.object_entry() != Some(entry) {
            return None;
        }
        if search.live_charges_only
            && fields.container_num_slots().is_none_or(|n| n == 0)
            && fields.item_spell_charges(0).is_some_and(|n| n == 0)
        {
            return None;
        }
        Some((bag, slot, guid))
    })
}

/// The sum of `weight` over every copy of `entry` within `scope`; a dword add, so it wraps.
fn sum_of(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    entry: u32,
    scope: InventoryScope,
    weight: impl Fn(&ObjectFields) -> u32,
) -> u32 {
    let mut total = 0u32;
    walk_inventory::<()>(store, objects, scope, |_, _, guid| {
        if let Some(fields) = objects.object(guid) {
            if fields.object_entry() == Some(entry) {
                total = total.wrapping_add(weight(fields));
            }
        }
        None
    });
    total
}

/// An action slot's item count, `0x4e6d20(entry)`: with the entry's template cached and its first
/// spell's charges (`template+0x144`) neither 0 nor -1, the sum of each copy's absolute
/// `ITEM_FIELD_SPELL_CHARGES[0]` (`0x4e6d9c` into `0x622180`, `0x6221c7`-`0x6221d0`), else the
/// stack counts (`0x4e6db6` into `0x622130`). Both walk mask 0 ([`InventoryScope::DEFAULT`]), so a
/// worn copy and the keyring count; a template that has not answered takes the stack branch
/// (`0x55ba30` returns null, `0x4e6d7f`).
pub(crate) fn action_count(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
    entry: u32,
    template: Option<&benilla_protocol::ItemInfo>,
) -> u32 {
    if template.is_some_and(benilla_protocol::ItemInfo::has_finite_charges) {
        sum_of(store, objects, entry, InventoryScope::DEFAULT, |fields| {
            fields.item_spell_charges(0).unwrap_or(0).unsigned_abs()
        })
    } else {
        count_of(store, objects, entry, InventoryScope::DEFAULT)
    }
}

/// Every entry's stack count in one walk at mask 0 ([`InventoryScope::DEFAULT`]): [`count_of`] for
/// a caller asking about many entries in a frame.
pub(crate) fn stack_counts(
    store: &ObjectFields,
    objects: &(impl ItemObjects + ?Sized),
) -> std::collections::HashMap<u32, u32> {
    let mut counts = std::collections::HashMap::new();
    walk_inventory::<()>(store, objects, InventoryScope::DEFAULT, |_, _, guid| {
        if let Some(fields) = objects.object(guid) {
            if let Some(entry) = fields.object_entry() {
                let n = counts.entry(entry).or_insert(0u32);
                *n = n.wrapping_add(fields.item_stack_count().unwrap_or(1));
            }
        }
        None
    });
    counts
}
