//! IsSpellUsableNow's greying law, distinct from the TryCast validator.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_formats::{SpellCatalog, SpellDisplay};
use benilla_protocol::ObjectFields;
pub(crate) struct UsableContext<'a> {
    pub fields: &'a ObjectFields,
    pub control_lost: bool,
    pub inventory_ready: bool,
    pub form_is_stance: bool,
    pub target: Option<(&'a ObjectFields, bool, bool)>,
    pub level: SpellLevel<'a>,
}
pub(crate) fn spell_usable(
    id: u32,
    d: &SpellDisplay,
    catalog: &SpellCatalog,
    ctx: &UsableContext<'_>,
    cooldowns: &Cooldowns,
    mods: &SpellModifiers,
) -> (bool, bool) {
    if d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL {
        return (true, false);
    }
    if ctx.fields.is_dead_or_ghost()
        && d.attributes & benilla_formats::ATTR_CASTABLE_WHILE_DEAD == 0
    {
        return (false, false);
    }
    if ctx.control_lost && !exempts_lost_control(catalog, d, ctx.fields) {
        return (false, false);
    }
    if !ctx.inventory_ready {
        return (false, false);
    }
    if d.needs_combo_points() && ctx.fields.player_combo_points().unwrap_or(0) == 0 {
        return (false, false);
    }
    if !d.usable_in_form(ctx.fields.unit_shapeshift_form(), ctx.form_is_stance) {
        return (false, false);
    }
    if d.attributes & 0x20000 != 0 && !ctx.fields.unit_is_stealthed() {
        return (false, false);
    }
    if d.attributes & 0x10000000 != 0 && ctx.fields.unit_flags() & 0x80000 != 0 {
        return (false, false);
    }
    if d.caster_aura_state != 0
        && ctx.fields.unit_aura_state() & 1u32.wrapping_shl(d.caster_aura_state - 1) == 0
    {
        return (false, false);
    }
    if d.target_aura_state != 0 {
        let Some((t, attackable, assistable)) = ctx.target else {
            return (false, false);
        };
        if t.unit_aura_state() & 1u32.wrapping_shl(d.target_aura_state - 1) == 0 {
            return (false, false);
        };
        if d.implicit_target_a1 == 6 && !attackable || d.implicit_target_a1 == 21 && !assistable {
            return (false, false);
        }
    }
    if d.cooldown_on_event() && cooldowns.has_on_hold_record(id, 0, d.category) {
        return (false, false);
    }
    let available = if (d.power_type as i32) < 0 {
        ctx.fields.unit_health().unwrap_or(0)
    } else {
        ctx.fields.unit_power(d.power_type as u8).unwrap_or(0)
    };
    if (available as i32) < power::power_cost_at(d, ctx.fields, ctx.level, mods) {
        return (false, true);
    }
    (true, false)
}
pub(crate) fn exempts_lost_control(
    catalog: &SpellCatalog,
    d: &SpellDisplay,
    fields: &ObjectFields,
) -> bool {
    let scan = |ty| {
        benilla_formats::cc_exemption(d, fields.unit_aura_ids(), ty, |id| catalog.get(id)).exempt
    };
    let flags = fields.unit_flags();
    flags & 0x800000 != 0 && scan(7)
        || flags & 0x400000 != 0 && scan(5)
        || fields.unit_charmed_by().is_some() && [6, 177, 2].into_iter().any(scan)
}
