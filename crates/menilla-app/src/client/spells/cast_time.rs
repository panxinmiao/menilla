//! Adapted pinned631 spell globals. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
impl super::super::actions::Spells {
    pub(crate) fn cast_time_unclamped_ms(
        &self,
        def: &benilla_formats::SpellDisplay,
        caster: Option<&benilla_protocol::ObjectFields>,
        level: super::SpellLevel,
        mods: &super::SpellModifiers,
    ) -> i32 {
        let Some(row) = self.cast_times.get(def.casting_time_index) else {
            return 0;
        };
        // The row's level, `0x6e3130`, read only by a row that scales by it.
        let caster_level = if row.reads_caster_level() {
            level.read(def)
        } else {
            0
        };
        let resolved = row.resolved_ms(caster_level, def.base_level);
        let time = mods.apply(def, super::OP_CAST_TIME, resolved);
        // An ability or a trade skill keeps its time (`Attributes & 0x30`, `0x6e33c3`), and so does
        // a time at or below zero (`0x6e3424`).
        let Some(caster) = caster.filter(|_| def.attributes & ATTR_NO_CAST_SPEED == 0 && time > 0)
        else {
            return time;
        };
        // A field never sent is the descriptor's 0, which casts in no time; vmangos sends 1.0 for
        // that reason (`Player.cpp:464-466`).
        let speed = caster.unit_mod_cast_speed().unwrap_or(0.0);
        // `|speed - 1|` below the epsilon at `0x8029d4` keeps the time; equal to it, or a NaN, an
        // unordered compare, multiplies (`0x6e3432`-`0x6e3445`: `test ah, 5` then `jnp`).
        if (speed - 1.0).abs() < CAST_SPEED_EPSILON {
            return time;
        }
        // `fimul` on the x87 stack, stored as an `f32`, then `fistp`, which rounds to nearest
        // even and stores the integer indefinite for a NaN or a value out of range
        // (`0x6e3447`-`0x6e3456`). The product is exact in `f64` for any `f32` times an `i32`
        // below 2^29 ms.
        let product = f64::from((f64::from(speed) * f64::from(time)) as f32).round_ties_even();
        if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&product) {
            product as i32
        } else {
            i32::MIN
        }
    }

    /// [`Self::cast_time_unclamped_ms`] for argument 0, the cast validator's (`0x609e16`): a
    /// result at or below zero reads 0 (`0x6e3461`-`0x6e3470`).
    pub(crate) fn cast_time_ms(
        &self,
        def: &benilla_formats::SpellDisplay,
        caster: Option<&benilla_protocol::ObjectFields>,
        level: super::SpellLevel,
        mods: &super::SpellModifiers,
    ) -> u32 {
        let time = self.cast_time_unclamped_ms(def, caster, level, mods);
        time.max(0) as u32
    }
}

/// `Attributes` bits 4 and 5, vmangos `SPELL_ATTR_IS_ABILITY` and `SPELL_ATTR_IS_TRADESKILL`
/// (`SpellDefines.h:796-797`): a cast time the caster's speed does not scale (`0x6e33c3`).
const ATTR_NO_CAST_SPEED: u32 = 0x30;

/// The `f32` at `0x8029d4`, 2^-22: a cast speed this close to 1 leaves the time as it is.
const CAST_SPEED_EPSILON: f32 = f32::from_bits(0x3480_0000);
