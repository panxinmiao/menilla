//! Pinned631 CGItem::Use and item-target gates over the canonical inventory.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::ObjectFields;
pub(crate) mod bind;
#[cfg(test)]
pub(crate) mod tests;
const PLAYER_ARRAY: u8 = benilla_protocol::messages::BAG_PLAYER_INVENTORY;
#[derive(Default)]
pub(crate) struct ItemUseState {
    /// Source pending-use single cell, retained until the first confirmation.
    pub pending_bind: Option<ItemUse>,
    /// Enchant popup's item guid; the reference never clears this cell.
    pub enchant_confirm: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ItemUse {
    /// The live instance's guid; `None` falls through to a plain use.
    pub(crate) guid: Option<u64>,
    /// Template `StartQuest`: non-zero diverts to the quest offer, ahead of the cast tail.
    pub(crate) start_quest: u32,
    /// The wire position (`255` = the player array).
    pub(crate) bag_index: u8,
    /// The wire slot, 0-based.
    pub(crate) slot: u8,
    /// The template entry: the cooldown store keys item records on `(use_spell, entry)` (the
    /// client's `[eax+8]==spellId && [eax+0xc]==itemID`).
    pub(crate) entry: u32,
    /// The template spell block ordinal the server should cast.
    pub(crate) spell_index: u8,
    /// The ON_USE spell, `0x5d8c80`'s answer: the first block with `SpellId != 0` and
    /// `SpellTrigger == 0`.
    pub(crate) use_spell: Option<u32>,
    /// The GameObject a key is used on, `CGItem::Use`'s target argument.
    pub(crate) on_object: Option<u64>,
    /// The template's `ITEM_FLAG_CHARTER` (`0x2000`), a signable petition.
    pub(crate) is_charter: bool,
}

/// What using an item sends: the reference's `CGItem::Use` (`0x5d8d00`), the one fork behind the
/// bag click (`0x4fa430`), the doll click (`0x4c7af0`) and the action bar (`0x4e607b`).
///
/// A non-zero `StartQuest` sends `CMSG_QUESTGIVER_QUERY_QUEST` with the item's own guid (`0x5d8dcc`
/// → `0x5eab80`), and the server answers with the quest details, the item as giver. Never
/// `CMSG_USE_ITEM`: vmangos `HandleUseItemOpcode` refuses an item with no on-use spell as
/// `EQUIP_ERR_ITEM_NOT_FOUND`, and no quest starter has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemUseRoute {
    /// Rung 3 (`0x5d8dd2`): offer the quest and return, before the cast tail (`0x5d9249`).
    QuestOffer { npc: u64, quest: u32 },
    /// The toggle-cancel arm (`0x5d9234`-`0x5d9246`): the ON_USE spell is live as a cancelable
    /// active-icon aura, so the click sends `CMSG_CANCEL_AURA` and casts nothing; a mount item
    /// clicked while mounted dismounts.
    ToggleCancel(u32),
    /// The cast tail (`0x5d9249`-`0x5d9258` → `0x6e5a90` → `TryCast`): the whole ladder.
    Cast(u32),
    /// No use spell (`0x5d8c00` finds none): the silent return (`0x5d8fc1` → `0x5d9275`), past the
    /// quest and charter arms and ahead of the equip, disarm, form and bind tests.
    Nothing,
    /// The charter arm, rung 9 (`0x5d8f95`, template `Flags & 0x2000`): `0x5eef40`, whose sole
    /// caller is `0x5d8fa6`, sends `CMSG_PETITION_SHOW_SIGNATURES` (`0x1BE`), one `u64` guid,
    /// instead of `CMSG_USE_ITEM`. It comes after the readable and `CMSG_OPEN_ITEM` rungs.
    ShowPetition { item: u64 },
    /// Rung 15 of 20: using the weapon a disarm took raises `ERR_CANT_USE_DISARMED` (`0x16b`,
    /// `0x5d926d`) locally and sends nothing. Only the worn hand the disarm hides (slot 15 or 16)
    /// is refused, and the rung sits above the bind confirm (`0x5d91d6`) and the cast tail.
    CantUseDisarmed,
    /// Rung 16: a shapeshifted player whose form row bars the item is refused
    /// `ERR_NO_ITEMS_WHILE_SHAPESHIFTED` (`0x15e`, `0x5d914d`) and nothing is sent. It sits below
    /// the disarmed refusal and above the toggle scan, the bind ask and the cast tail.
    NoItemsShapeshifted,
}

/// `0x5d9105`-`0x5d914d`: whether the player's form refuses an item. A form is shapeshifted
/// (`IsShapeShifted`, `0x60e9f0`) when the byte is nonzero and its `SpellShapeshiftForm` row is
/// not a stance (`flags1` bit 0); the row (`+0x2c`) then passes the item with bit `0x8`, or with
/// bit `0x40` for an equippable one (`0x5d9ff0`, a nonzero inventory type). A form with no row
/// passes (`0x5d9134`).
pub(crate) fn form_refuses_item(
    forms: &std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>,
    form: u8,
    equippable: bool,
) -> bool {
    form != 0
        && forms
            .get(&u32::from(form))
            .is_some_and(|row| !row.is_stance() && !row.allows_items(equippable))
}

/// The worn and bag slots that open the player's list, the slots past them a copy held in its
/// backpack or vault (`0x5d90fc`).
const LIST_WORN_SLOTS: u8 = 23;

/// The equip tests of an equippable item with a use spell (`0x5d8fd6`-`0x5d90ff`), the line each
/// shows, in their order, the disarmed hands of the same list walk apart ([`item_use_route`]):
/// `ITEM_FIELD_CONTAINED` must be the active player (`0x5d8fed`-`0x5d8ff9`), an unwrapped item
/// with maximum durability must have some left (`0x5d9005`-`0x5d9027`), and a copy from list slot
/// 23 on must be equipped (`0x5d90ff`). A copy missing from the list passes (`0x5d9078`).
pub(crate) fn equip_gate_refusal(
    it: ItemUse,
    item: &ObjectFields,
    me: Option<u64>,
) -> Option<&'static str> {
    if item.item_contained() != me {
        return Some("ERR_MUST_EQUIP_ITEM");
    }
    // A wrapped gift has no durability to refuse (`0x5d900a`).
    let flags = item.item_flags().unwrap_or(0);
    if flags & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED == 0
        && item.item_max_durability().unwrap_or(0) > 0
        && item.item_durability().unwrap_or(0) == 0
    {
        return Some("ERR_MUST_REPAIR_DURABILITY");
    }
    (it.bag_index == PLAYER_ARRAY && it.slot >= LIST_WORN_SLOTS).then_some("ERR_MUST_EQUIP_ITEM")
}

/// [`ItemUseRoute`]'s decision, in the reference's order: quest offer (`0x5d8dcc`), charter
/// (`0x5d8f95`), no use spell (`0x5d8fc1`), disarmed refusal, form refusal (`0x5d9105`), toggle
/// scan (`0x5d9157`), cast tail (`0x5d9249`). The toggle predicate, the disarmed hand and the form
/// refusal are caster state, passed in; a `None` guid cannot address a questgiver, so it falls
/// through to the ordinary path.
pub(crate) fn item_use_route(
    it: ItemUse,
    aura_cancels: impl Fn(u32) -> bool,
    disarmed_hand: Option<u8>,
    form_refuses: bool,
) -> ItemUseRoute {
    if let Some(npc) = it.guid.filter(|_| it.start_quest != 0) {
        return ItemUseRoute::QuestOffer {
            npc,
            quest: it.start_quest,
        };
    }
    // A charter with no resolved instance falls through: `0x5eef40` sends nothing on a zero guid.
    if let Some(item) = it.guid.filter(|_| it.is_charter) {
        return ItemUseRoute::ShowPetition { item };
    }
    let Some(spell) = it.use_spell else {
        return ItemUseRoute::Nothing;
    };
    // Rung 15: in the player array `slot` is the equipment index, which the reference finds by
    // scanning the worn guids for the item.
    if disarmed_hand.is_some() && it.bag_index == PLAYER_ARRAY && Some(it.slot) == disarmed_hand {
        return ItemUseRoute::CantUseDisarmed;
    }
    if form_refuses {
        return ItemUseRoute::NoItemsShapeshifted;
    }
    if aura_cancels(spell) {
        ItemUseRoute::ToggleCancel(spell)
    } else {
        ItemUseRoute::Cast(spell)
    }
}

/// Inverse of the carried address bands the source 0x622420 walker returns.
pub(crate) fn carried_lua_pos(bag: u8, slot: u8) -> Option<(i64, u32)> {
    if bag == PLAYER_ARRAY {
        match slot {
            0..=22 => Some((benilla_ui::script::EQUIPMENT_BAG, u32::from(slot) + 1)),
            23..=38 => Some((0, u32::from(slot) - 22)),
            81..=96 => Some((-2, u32::from(slot) - 80)),
            _ => None,
        }
    } else {
        match bag {
            19..=22 => Some((i64::from(bag) - 18, u32::from(slot) + 1)),
            _ => None,
        }
    }
}
