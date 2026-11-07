//! Exact source 0x495d60 item/enchant gate. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
/// The clicked item as `0x495d60` reads it: template type fields, the rest off the item object.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClickedItem {
    /// Template Class, SubClass and InventoryType (`0x5d9f30`, `0x5d9f90`, `0x5d9ff0`, through the
    /// item cache `0x55ba30`), each 0 while the record is not cached.
    pub(crate) class: u32,
    pub(crate) subclass: u32,
    pub(crate) inventory_type: u32,
    /// `0x5da2c0`: `ITEM_FIELD_FLAGS & 1` (soulbound), or any of the seven enchantment slots names
    /// a row that [`benilla_formats::EnchantCatalog::binds_the_item`].
    pub(crate) already_bound: bool,
    /// `ITEM_FIELD_ENCHANTMENT` PERM (0) and TEMP (1); `None` for empty, a negative id, or an id
    /// with no `SpellItemEnchantment` row.
    pub(crate) existing_enchant: [Option<u32>; 2],
    /// The record's flags (`0x5da2a0`, through the item's `+0x110` vtable at `0x495e05`), 0 while
    /// the record is not cached.
    pub(crate) record_flags: u32,
}

/// The enchant the cast would apply, `SpellItemEnchantment[EffectMiscValue]`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NewEnchant {
    pub(crate) id: u32,
    /// `Flags & 1`.
    pub(crate) binds: bool,
}

/// `0x495d60`'s verdict. Every exit but `Bind` returns before `BindTarget`, so the word and the
/// cursor survive both popups; a refusal's report cancels the cursor's spell (`0x6e2218`), which
/// drops it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemBind {
    /// `BindTarget 0x6e5b40`: bind the item and send.
    Bind,
    /// The silent exit (`0x49605d`): no bind, no popup, no report, the mode kept.
    Ignore,
    /// `0x6e1a00(spell, 0x0a)`, no packet: the line, `SPELLCAST_FAILED`, and the cursor down.
    Refuse(u8),
    /// Park the guid and fire `BIND_ENCHANT` (event 402, no args); its Yes, `BindEnchant
    /// 0x48d2e0`, re-runs the gate confirmed.
    ConfirmBind,
    /// Park the guid and fire `REPLACE_ENCHANT` (event 403, old name then new); its Yes,
    /// `ReplaceEnchant 0x48d300`, skips the gate and binds.
    ConfirmReplace { existing: u32, new: u32 },
}

/// `0x495d60`, run at the click, for an `ENCHANT_ITEM` (53) or `ENCHANT_ITEM_TEMPORARY` (54)
/// effect, in this order:
///
/// 0. The record flag: an item whose record has `0x2000` (vmangos `ITEM_FLAG_CHARTER`) is
///    [`ItemBind::Ignore`] (`0x495e07`, `0x495e0a`).
/// 1. The equip gate: with a nonzero `EquippedItemSubClassMask` the class must match and the
///    subclass bit be set; with a nonzero `EquippedItemInventoryTypeMask` the InventoryType bit
///    must be set. A miss is [`ItemBind::Refuse`], "Invalid target", no packet.
/// 2. The bind confirm: the new enchant's row binds, the item is not
///    [`ClickedItem::already_bound`], the confirmed flag is clear and the InventoryType is nonzero.
/// 3. The replace confirm: the slot is PERM for 53 and TEMP for 54, and both it and the new
///    enchant name a row. It ignores the confirmed flag, so the bind popup's Yes can raise it next.
///
/// A spell with no enchant effect (Disenchant, the `0x4000` lockbox openers) binds outright.
/// The reference walks all three effect slots; [`benilla_formats::SpellDisplay`] carries only
/// slot 0, and a formats test fails if any item-target row puts its enchant in slot 1 or 2.
pub(crate) fn item_bind_verdict(
    def: &benilla_formats::SpellDisplay,
    item: &ClickedItem,
    new: Option<NewEnchant>,
    confirmed: bool,
) -> ItemBind {
    let perm = def.effects[0] == benilla_formats::SPELL_EFFECT_ENCHANT_ITEM;
    if !perm && def.effects[0] != benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY {
        return ItemBind::Bind;
    }
    if item.record_flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0 {
        return ItemBind::Ignore;
    }
    if def.equipped_item_subclass_mask != 0 {
        let class_ok = i64::from(item.class) == i64::from(def.equipped_item_class);
        let sub_ok =
            item.subclass < 32 && def.equipped_item_subclass_mask & (1u32 << item.subclass) != 0;
        if !(class_ok && sub_ok) {
            return ItemBind::Refuse(0x0a);
        }
    }
    if def.equipped_item_inventory_type_mask != 0
        && !(item.inventory_type < 32
            && def.equipped_item_inventory_type_mask & (1u32 << item.inventory_type) != 0)
    {
        return ItemBind::Refuse(0x0a);
    }
    if let Some(new) = new {
        if new.binds && !item.already_bound && !confirmed && item.inventory_type != 0 {
            return ItemBind::ConfirmBind;
        }
        if let Some(existing) = item.existing_enchant[usize::from(!perm)] {
            return ItemBind::ConfirmReplace {
                existing,
                new: new.id,
            };
        }
    }
    ItemBind::Bind
}
