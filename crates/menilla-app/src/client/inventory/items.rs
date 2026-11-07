//! Pinned631 item cells, enchant/bind and random-property read laws.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory as Items, names, query_cache::Ask};
use benilla_protocol::{ItemInfo, ObjectFields};
use std::time::{Duration, Instant};
pub(crate) const ENCHANT_SLOTS: usize = 7;
pub(crate) type EnchantSlot = (u8, i32, u32, Option<u64>);
/// An item's countdowns, the reference's deadline cells on `CGItem_C`: its lifetime at `+0x320`
/// (fed only by `SMSG_ITEM_TIME_UPDATE`) and one temporary-enchant deadline per slot at `+0x324`
/// (fed only by `SMSG_ITEM_ENCHANT_TIME_UPDATE`; the enchantment field's duration is never read).
/// Absolute deadlines, recomputed on every read and never ticked (`0x5d9c60`, `0x5d9d00`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Countdowns {
    lifetime: Option<Instant>,
    enchants: [Option<Instant>; ENCHANT_SLOTS],
}

/// The setters' store rule (`0x5d9c00`, `0x5d9cc0`): a signed `<= 0` (`jle`) clears the cell, so a
/// top-bit value is absence, not a 68-year deadline; anything else parks `now + seconds`.
fn deadline(seconds: u32) -> Option<Instant> {
    ((seconds as i32) > 0).then(|| Instant::now() + Duration::from_secs(u64::from(seconds)))
}

/// A cell's time left: `None` when unset, `Some(0)` once elapsed (`0x5d9d00`'s `max(0, …)`).
fn left(cell: Option<Instant>) -> Option<Duration> {
    cell.map(|at| at.saturating_duration_since(Instant::now()))
}

/// The tooltip's read: an elapsed cell is no timer (its `!= 0` gate prints the plain line).
fn remaining_ms(cell: Option<Instant>) -> Option<u64> {
    left(cell)
        .filter(|l| !l.is_zero())
        .map(|l| l.as_millis() as u64)
}

impl Countdowns {
    /// `SMSG_ITEM_ENCHANT_TIME_UPDATE`'s setter `0x5d9cc0`. A slot past the seventh is refused
    /// (`false`), where the reference indexes unchecked and overruns into the next member.
    pub(crate) fn set_enchant(&mut self, slot: u32, seconds: u32) -> bool {
        let Some(cell) = self.enchants.get_mut(slot as usize) else {
            return false;
        };
        *cell = deadline(seconds);
        true
    }

    /// `SMSG_ITEM_TIME_UPDATE`'s setter `0x5d9c00`.
    pub(crate) fn set_lifetime(&mut self, seconds: u32) {
        self.lifetime = deadline(seconds);
    }

    fn enchant(&self, slot: u32) -> Option<Instant> {
        self.enchants.get(slot as usize).copied().flatten()
    }

    /// Milliseconds left on the temporary enchant in `slot`; `None` also once expired.
    pub(crate) fn enchant_remaining_ms(&self, slot: u32) -> Option<u64> {
        remaining_ms(self.enchant(slot))
    }

    /// [`Self::enchant_remaining_ms`] floored to the second, the whole seconds a slot's view shows.
    pub(crate) fn enchant_remaining_display_ms(&self, slot: u32) -> Option<u64> {
        self.enchant_remaining_ms(slot).map(|ms| ms - ms % 1000)
    }

    /// The deadline read without the expired-is-absent collapse: `Some(0)` once run out, `None`
    /// only when never set. `GetWeaponEnchantInfo` returns `max(0, deadline - now)` (`0x5d9d00`),
    /// so an elapsed enchant answers 0 and `BuffFrame_Enchant_OnUpdate` draws "0 s".
    pub(crate) fn enchant_deadline_ms(&self, slot: u32) -> Option<u64> {
        left(self.enchant(slot)).map(|l| l.as_millis() as u64)
    }

    /// Milliseconds left on the item's own lifetime; `None` also once elapsed.
    pub(crate) fn lifetime_remaining_ms(&self) -> Option<u64> {
        remaining_ms(self.lifetime)
    }

    /// [`Self::lifetime_remaining_ms`] floored to the whole second, as the enchant read is.
    pub(crate) fn lifetime_remaining_display_ms(&self) -> Option<u64> {
        self.lifetime_remaining_ms().map(|ms| ms - ms % 1000)
    }
}

pub(crate) fn gift_creator_name(fields: &ObjectFields, names: &names::NameCache) -> Option<String> {
    if fields.item_flags()? & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED == 0 {
        return None;
    }
    let giver = fields.item_gift_creator()?;
    names.resolve_player(giver, Ask::Read).map(str::to_string)
}

pub(crate) fn creator_guids(fields: &ObjectFields) -> (u64, u64) {
    let wrapped = fields
        .item_flags()
        .is_some_and(|f| f & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED != 0);
    (
        fields.item_creator().unwrap_or(0),
        if wrapped {
            fields.item_gift_creator().unwrap_or(0)
        } else {
            0
        },
    )
}

pub(crate) fn already_bound(
    fields: &ObjectFields,
    record_flags: u32,
    cat: Option<&benilla_formats::EnchantCatalog>,
) -> bool {
    fields.item_flags().is_some_and(|f| f & 0x1 != 0)
        || (record_flags & benilla_protocol::messages::ITEM_FLAG_CHARTER == 0
            && (0..7).any(|slot| live_enchant(fields, slot, cat).is_some_and(|id| binds(id, cat))))
}

pub(crate) fn record_page_text(items: &Items, entry: u32, guid: u64) -> u32 {
    items
        .template(entry, guid, Ask::Read)
        .map_or(0, |t| t.page_text)
}

pub(crate) fn record_flags(items: &Items, entry: u32, guid: u64) -> u32 {
    items
        .template(entry, guid, Ask::Read)
        .map_or(0, |t| t.flags)
}

pub(crate) fn live_enchant(
    fields: &ObjectFields,
    slot: u8,
    cat: Option<&benilla_formats::EnchantCatalog>,
) -> Option<u32> {
    let id = u32::try_from(fields.item_enchant(slot)?).ok()?;
    cat.is_some_and(|c| c.has_row(id)).then_some(id)
}

pub(crate) fn binds(id: u32, cat: Option<&benilla_formats::EnchantCatalog>) -> bool {
    cat.is_some_and(|c| c.binds_the_item(id))
}

fn enchant_lines_quiet(
    slots: impl IntoIterator<Item = EnchantSlot>,
    enchants: Option<&benilla_formats::EnchantCatalog>,
) -> Vec<benilla_ui::script::EnchantView> {
    let Some(enchants) = enchants else {
        return Vec::new();
    };
    let lines: Vec<benilla_ui::script::EnchantView> = slots
        .into_iter()
        .filter(|&(_, id, _, _)| id != 0)
        // `SpellItemEnchantment.Flags & 0x2`: no line; both reference printers return before
        // reading the name (`0x6290e4`, `0x62923e`). Twelve rows: the totem weapon imbues,
        // Firestone, Orb of Fire.
        .filter(|&(_, id, _, _)| !enchants.tooltip_hides_name(id.unsigned_abs()))
        .filter_map(|(slot, id, charges, remaining_ms)| {
            let name = enchants.name(id.unsigned_abs())?.to_string();
            Some(benilla_ui::script::EnchantView {
                slot,
                name,
                negative: id < 0,
                charges,
                remaining_ms,
            })
        })
        .collect();
    lines
}

pub(crate) fn enchant_lines(
    slots: impl IntoIterator<Item = EnchantSlot>,
    enchants: Option<&benilla_formats::EnchantCatalog>,
) -> Vec<benilla_ui::script::EnchantView> {
    enchant_lines_quiet(slots, enchants)
}
#[derive(Clone, Copy, Default)]
pub(crate) struct RollCatalogs<'a> {
    pub(crate) props: Option<&'a benilla_formats::RandomPropertyCatalog>,
    pub(crate) enchants: Option<&'a benilla_formats::EnchantCatalog>,
    pub(crate) suffix_template: Option<&'a str>,
}
impl RollCatalogs<'_> {
    pub(crate) fn name(&self, base: &str, id: u32) -> String {
        let Some(row) = self.props.and_then(|p| p.get(id as i32)) else {
            return base.to_owned();
        };
        benilla_ui::strings::fill(
            self.suffix_template.unwrap_or("%s %s"),
            &[
                benilla_ui::strings::Arg::S(base),
                benilla_ui::strings::Arg::S(&row.suffix),
            ],
        )
    }
    pub(crate) fn lines(&self, id: u32) -> Vec<benilla_ui::script::EnchantView> {
        let Some(row) = self.props.and_then(|p| p.get(id as i32)) else {
            return Vec::new();
        };
        enchant_lines_quiet(
            row.enchants.iter().enumerate().map(|(i, &id)| {
                (
                    benilla_formats::RANDOM_PROPERTY_FIRST_SLOT + i as u8,
                    id as i32,
                    0,
                    None,
                )
            }),
            self.enchants,
        )
    }
}

/// Whole load-once random-property table, source `items::random_property_views`.
pub(crate) fn random_property_views(
    props: &benilla_formats::RandomPropertyCatalog,
    enchants: Option<&benilla_formats::EnchantCatalog>,
) -> std::collections::HashMap<u32, benilla_ui::script::RandomPropertyView> {
    props
        .iter()
        .map(|(id, row)| {
            (
                id,
                benilla_ui::script::RandomPropertyView {
                    suffix: row.suffix.clone(),
                    enchants: enchant_lines_quiet(
                        row.enchants.iter().enumerate().map(|(i, &id)| {
                            (
                                benilla_formats::RANDOM_PROPERTY_FIRST_SLOT + i as u8,
                                id as i32,
                                0,
                                None,
                            )
                        }),
                        enchants,
                    ),
                },
            )
        })
        .collect()
}
