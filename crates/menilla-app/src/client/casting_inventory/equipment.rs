//! Pinned631 equipped-item and ammunition requirement rungs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{disarmed_equipment_slot, CastingInventory};
use crate::client::query_cache::Ask;
use benilla_formats::SpellDisplay;
use benilla_protocol::ObjectFields;
use menilla_session::world::ObjectWorld;
const EQUIPMENT_SLOTS: u8 = 23;
/// `AttributesEx3`'s hand restrictions, the source of the search's slot mask (`0x5f0c50`'s
/// callers): `0x400` main hand only (mask `0x8000`), `0x1000000` off hand only (mask `0x10000`).
const ATTR_EX3_MAIN_HAND_ONLY: u32 = 0x0000_0400;
const ATTR_EX3_OFF_HAND_ONLY: u32 = 0x0100_0000;

/// `ITEM_FLAG_DEPRECATED` (vmangos `ItemPrototype.h`): a worn item carrying it never satisfies
/// the search.
const ITEM_FLAG_DEPRECATED: u32 = 0x0000_0010;

/// `TARGET_FLAG_ITEM` (`Targets`, column 13): the `EquippedItem*` columns describe the clicked
/// item, not the caster's gear, so the search passes (`0x6e40e0`).
const TARGET_FLAG_ITEM: u32 = 0x0000_0010;

/// The search's slot mask from `AttributesEx3` (`0x6e4136`..`0x6e4153`): bit 10 index 15 alone,
/// else bit 24 index 16 alone, else every slot.
fn hand_mask(d: &SpellDisplay) -> u32 {
    if d.attributes_ex3 & ATTR_EX3_MAIN_HAND_ONLY != 0 {
        1 << 15
    } else if d.attributes_ex3 & ATTR_EX3_OFF_HAND_ONLY != 0 {
        1 << 16
    } else {
        u32::MAX
    }
}

/// Whether the equipped-item search runs at all for `d`: the reference's short-circuits to "fits"
/// (`0x6e40e0` at `6e4103`..`6e4130`) are `EquippedItemClass < 0`, a zero subclass mask (no item
/// required, not a wildcard), and an item-targeting spell (`0x495d60` checks those).
fn needs_equipped_item(d: &SpellDisplay) -> bool {
    d.equipped_item_class >= 0
        && d.equipped_item_subclass_mask != 0
        && d.targets & TARGET_FLAG_ITEM == 0
}

/// Leg 4 (`0x6e40e0`), shared with the tooltip's requirement line and the cast ladder's rung 7:
/// does a worn item match `EquippedItemClass` and `EquippedItemSubClassMask`? The templates are
/// only read (`0x6e428f`): one that has not streamed counts as a match.
pub(crate) fn equipped_item_fits(
    d: &SpellDisplay,
    store: &ObjectFields,
    objects: &ObjectWorld,
    items: &CastingInventory,
) -> bool {
    if !needs_equipped_item(d) {
        return true;
    }
    first_fitting_item(d, store, objects, items).is_some()
}

/// `FindEquippedItemForSpell 0x5f0c50`: the first worn item, in slot order, that fits `d`'s
/// requirement once the disarm ladder has hidden its hand.
fn first_fitting_item(
    d: &SpellDisplay,
    store: &ObjectFields,
    objects: &ObjectWorld,
    items: &CastingInventory,
) -> Option<u64> {
    let mut mask = hand_mask(d);
    if let Some(hidden) = disarmed_equipment_slot(store, objects, items) {
        mask &= !(1u32 << hidden);
    }
    first_fitting_slot(
        store,
        mask,
        d.equipped_item_class as u32,
        d.equipped_item_subclass_mask,
        |guid| worn_item_cached(guid, objects, items),
    )
}

/// The ammo leg of `0x6e40e0` (`0x6e41f6`-`0x6e4373`). Its two callers both pass the ammo flag:
/// the cast request (`0x6e4dff`) and the usable walk (`0x6e3e67`); the spell tooltip calls the
/// worn-item search `0x5f0c50` alone (`0x52ef73`). `Some(ammo type)` refuses, `0x2f`
/// `SPELL_FAILED_NEED_AMMO` with the type as its argument (`0x6e434d`, `0x6e4372`).
/// `subclass_flags` is `ItemSubClass.dbc`'s `Flags` for a class and subclass, 0 for no row;
/// `held` is the inventory walk's count of an entry at mask 0 (`0x622420`).
pub(crate) fn ammo_refusal(
    d: &SpellDisplay,
    store: &ObjectFields,
    objects: &ObjectWorld,
    items: &CastingInventory,
    subclass_flags: &dyn Fn(u32, u32) -> u32,
    held: &dyn Fn(u32) -> u32,
) -> Option<u32> {
    /// `ItemSubClass.dbc` `Flags & 0x10` (`0x6e4264`): a weapon that fires no ammo, in 5875 the
    /// Thrown row (2, 16) alone.
    const SUBCLASS_NO_AMMO: u32 = 0x10;
    /// `ITEM_CLASS_PROJECTILE`, the class the carried walk's callback takes (`0x6e43ab`).
    const CLASS_PROJECTILE: u32 = 6;
    if !needs_equipped_item(d) {
        return None;
    }
    let weapon = first_fitting_item(d, store, objects, items)?;
    // No record yet passes (`0x6e4296`), as no ammo type does (`0x6e42a7`).
    let template = items.template(objects.object(weapon)?.fields.object_entry()?, 0, Ask::Read)?;
    if subclass_flags(template.class, template.subclass) & SUBCLASS_NO_AMMO != 0 {
        return None;
    }
    let ammo_type = template.ammo_type;
    if ammo_type == 0 {
        return None;
    }
    // `PLAYER_AMMO_ID` (`[+0xe68]+0x102c`), then a carried projectile of that entry and the
    // weapon's ammo type (`0x6e4331`, `0x6e43a0`).
    let ammo_id = store.player_ammo_id().unwrap_or(0);
    let carried = ammo_id != 0
        && items
            .template(ammo_id, 0, Ask::Read)
            .is_some_and(|t| t.class == CLASS_PROJECTILE && t.subclass == ammo_type)
        && held(ammo_id) > 0;
    (!carried).then_some(ammo_type)
}

/// The worn item `guid` names from the cached records alone: `None` while its object or its
/// template has not streamed.
fn worn_item_cached(
    guid: u64,
    objects: &ObjectWorld,
    items: &CastingInventory,
) -> Option<WornItem> {
    let obj = objects.object(guid)?;
    let t = items.template(obj.fields.object_entry()?, 0, Ask::Read)?;
    Some(WornItem {
        class: t.class,
        subclass: t.subclass,
        flags: t.flags,
        durability: obj.fields.item_durability(),
        max_durability: obj.fields.item_max_durability(),
    })
}

/// What the equipped-item search learns of one equipment slot, and all it can: the feed compares
/// these frame to frame, so a view built on the search is rebuilt when a slot's answer can move,
/// and not on a durability tick that leaves an item unbroken.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum SlotItem {
    /// No guid: the search passes over the slot.
    Empty,
    /// A guid whose item object or template has not streamed: the search gives the benefit of the
    /// doubt.
    Unresolved,
    Item {
        class: u32,
        subclass: u32,
        /// `ITEM_FLAG_DEPRECATED`.
        deprecated: bool,
        /// `MaxDurability > 0 && Durability == 0`.
        broken: bool,
    },
}

impl SlotItem {
    fn of(guid: u64, worn: impl FnOnce(u64) -> Option<WornItem>) -> SlotItem {
        if guid == 0 {
            return SlotItem::Empty;
        }
        let Some(it) = worn(guid) else {
            return SlotItem::Unresolved;
        };
        SlotItem::Item {
            class: it.class,
            subclass: it.subclass,
            deprecated: it.flags & ITEM_FLAG_DEPRECATED != 0,
            broken: it.max_durability.is_some_and(|m| m > 0) && it.durability == Some(0),
        }
    }

    /// The search's verdict on the slot for a requirement.
    fn fits(self, class: u32, subclass_mask: u32) -> bool {
        match self {
            SlotItem::Empty => false,
            SlotItem::Unresolved => true, // unresolved template: benefit of the doubt
            // The reference's two rejects before the class match: deprecated, and broken.
            SlotItem::Item {
                deprecated: true, ..
            }
            | SlotItem::Item { broken: true, .. } => false,
            SlotItem::Item {
                class: c,
                subclass: sub,
                ..
            } => c == class && subclass_mask & (1 << sub) != 0,
        }
    }
}

/// The equipped-item refusal reason, keyed on `AttributesEx3` alone (`0x6e40e0` at
/// `6e416e`..`6e4180`): main-hand-only `0x1a`, off-hand-only `0x1b`, else `0x19`. All three render
/// "Must have a %s equipped" with the item subclass name.
pub(crate) fn equipped_item_reason(d: &SpellDisplay) -> u8 {
    if d.attributes_ex3 & ATTR_EX3_MAIN_HAND_ONLY != 0 {
        0x1a
    } else if d.attributes_ex3 & ATTR_EX3_OFF_HAND_ONLY != 0 {
        0x1b
    } else {
        0x19
    }
}

/// One worn item, as the equipped-item search reads it.
pub(crate) struct WornItem {
    pub(crate) class: u32,
    pub(crate) subclass: u32,
    /// The template flags.
    pub(crate) flags: u32,
    /// The instance durability pair (`[item+0x114]+0xa0`/`+0xa4`), not the template's.
    pub(crate) durability: Option<u32>,
    pub(crate) max_durability: Option<u32>,
}

/// The search body over a caller-supplied resolver, the guid of the first slot that fits; `None`
/// from the resolver (template not landed) counts as a match.
fn first_fitting_slot(
    store: &ObjectFields,
    mask: u32,
    class: u32,
    subclass_mask: u32,
    mut worn: impl FnMut(u64) -> Option<WornItem>,
) -> Option<u64> {
    (0..EQUIPMENT_SLOTS)
        .filter(|slot| mask & (1u32 << slot) != 0)
        .map(|slot| store.player_inv_slot(slot).unwrap_or(0))
        .find(|&guid| SlotItem::of(guid, &mut worn).fits(class, subclass_mask))
}
