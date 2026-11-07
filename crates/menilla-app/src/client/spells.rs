//! Pinned631 spell globals and pure spell laws over canonical session objects.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod cast_time;
mod commit;
pub(crate) mod cooldowns;
mod inflight;
pub(crate) mod ladder;
pub(crate) mod lanes;
pub(crate) mod level;
pub(crate) mod mods;
mod net;
pub(crate) mod power;
mod state;
pub(crate) mod targeting;
pub(crate) mod usable;
pub(crate) mod validator;
pub(crate) use commit::CastCommit;
pub(crate) use inflight::{
    inflight, ActiveChannel, AutoRepeatActive, Inflight, PendingCast, QueuedMeleeSpell,
};
pub(crate) use state::{AttackCast, CastBarEdge, CastSend, Held, SpellEffect, SpellState};
pub(crate) use targeting::SpellTargeting;
fn trace_line(_: &str, _: &str) {}
#[cfg(test)]
mod tests;
pub(crate) use cooldowns::{CooldownInfo, Cooldowns, Signal};
pub(crate) use mods::{
    CategoryPad, SpellModifiers, OP_CAST_TIME, OP_COOLDOWN, OP_COST, OP_GCD, OP_RADIUS, OP_RANGE,
};
pub(crate) const SPELL_INTERRUPT_MOVEMENT: u32 = 1;
const UNIT_FLAG_STUNNED: u32 = 0x40000;
const UNIT_FLAG_IN_COMBAT: u32 = 0x80000;
const RANK_BOUNDS: [i32; 8] = [-42000, -6000, -3000, 0, 3000, 9000, 21000, 42000];

/// The level query is supplied at the call from the source skill-line reader.
/// Known is also the source pet-caster path; no character-level substitution.
#[derive(Clone, Copy)]
pub(crate) enum SpellLevel<'a> {
    Known(u32),
    Player(&'a dyn Fn(&benilla_formats::SpellDisplay) -> u32),
}
impl SpellLevel<'_> {
    pub(crate) fn read(self, d: &benilla_formats::SpellDisplay) -> u32 {
        match self {
            Self::Known(n) => n,
            Self::Player(read) => read(d),
        }
    }
}
