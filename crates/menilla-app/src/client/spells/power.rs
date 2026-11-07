//! Adapted from pinned631 spell owner. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{SpellLevel, SpellModifiers, OP_COST};
use benilla_formats::SpellDisplay;
pub(crate) fn power_cost_at(
    d: &SpellDisplay,
    unit: &benilla_protocol::ObjectFields,
    level: SpellLevel,
    mods: &SpellModifiers,
) -> i32 {
    let base = match cost_basis(d) {
        CostBasis::None => 0,
        CostBasis::BaseMana => unit.unit_base_mana().unwrap_or(0),
        CostBasis::BaseHealth => unit.unit_base_health().unwrap_or(0),
        CostBasis::Fixed(value) => value,
    };
    // Only a spell with a per-level cost, a creature's, reads the level. The sums are the
    // reference's 32-bit ones (`0x6e325f`-`0x6e32a1`).
    let level_term = if d.mana_cost_per_level != 0 {
        level
            .read(d)
            .wrapping_sub(d.base_level)
            .wrapping_mul(d.mana_cost_per_level) as i32
    } else {
        0
    };
    let pct = (base as i32).wrapping_mul(d.mana_cost_pct as i32) / 100;
    let cost = (d.mana_cost as i32)
        .wrapping_add(level_term)
        .wrapping_add(pct);
    // The school's flat term (`0x6e32ad`), then its factor: `(1 + multiplier) × cost` on the x87
    // stack, stored as an `f32`, then `fistp`, which rounds to nearest even and stores the
    // integer indefinite for a NaN or a value out of range (`0x6e32c0`-`0x6e32d6`).
    let cost = cost.wrapping_add(unit.unit_power_cost_modifier(d.school).unwrap_or(0));
    let factor = f64::from(unit.unit_power_cost_multiplier(d.school).unwrap_or(0.0)) + 1.0;
    let scaled = f64::from((factor * f64::from(cost)) as f32).round_ties_even();
    let cost = if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&scaled) {
        scaled as i32
    } else {
        i32::MIN
    };
    // The clamp at 0 (`0x6e32de`-`0x6e32ea`), then the talent modifier, which can take the cost
    // below 0 again (`0x6e32f0`).
    mods.apply(d, OP_COST, cost.max(0))
}

/// The per-second cost the tooltip's `_PER_TIME` cell shows, `0x6e3300`: `manaPerSecond` plus
/// `(level - baseLevel) * manaPerSecondPerLevel` (`0x6e3323`-`0x6e3335`), in 32-bit arithmetic,
/// `level` the value `0x6e3130` reads.
pub(crate) fn per_second_cost(d: &SpellDisplay, level: SpellLevel) -> i32 {
    let level_term = if d.mana_per_second_per_level != 0 {
        level
            .read(d)
            .wrapping_sub(d.base_level)
            .wrapping_mul(d.mana_per_second_per_level)
    } else {
        0
    };
    d.mana_per_second.wrapping_add(level_term) as i32
}

/// What [`power_cost_at`] scales `d`'s percentage cost by: `0x612c50`, a jump table on the power
/// type plus 2 (`612c53`-`612c5e`), on the caster's fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CostBasis {
    /// No percentage, or a type the table sends to 0 (`612c97`): the cost reads no unit field.
    None,
    /// Mana: `UNIT_FIELD_BASE_MANA`, unit block `+0x270` (`612c65`-`612c6b`).
    BaseMana,
    /// Health (-2): `UNIT_FIELD_BASE_HEALTH`, unit block `+0x274` (`612c87`-`612c8d`).
    BaseHealth,
    /// A constant, not the pool: 1000 for rage (`612c7e`), 100 for focus and energy (`612c75`).
    Fixed(u32),
}

fn cost_basis(d: &SpellDisplay) -> CostBasis {
    if d.mana_cost_pct == 0 {
        return CostBasis::None;
    }
    match d.power_type as i32 {
        -2 => CostBasis::BaseHealth,
        0 => CostBasis::BaseMana,
        1 => CostBasis::Fixed(1000),
        2 | 3 => CostBasis::Fixed(100),
        _ => CostBasis::None,
    }
}
