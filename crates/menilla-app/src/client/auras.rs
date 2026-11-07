//! Pinned631 aura cache, live descriptor/roster walks and packet callbacks.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod cache;
mod cancel;
mod duration;
mod live;
mod notices;
#[cfg(test)]
mod tests;
pub(crate) mod visual;

pub(crate) use cache::{PlayerAuraCache, PlayerAuraSnapshot, Publish};
pub(crate) use cancel::{AuraCancel, CancelEffect, CancelGate, CancelPlayer};
pub(crate) use duration::{AuraClock, AuraDurations};
pub(crate) use live::{AuraLive, AuraViews, PetBookView, UnitAuraSource};
pub(crate) use notices::{field_notices, AuraFieldNotice, AuraNotice, AuraWatch, AURA_WATCH_SPAN};

/// These two resources survive avatar teardown/worldport and VM reload. Clear
/// after PLAYER_LOGOUT at session end, before the next Glue VM is installed.
#[derive(Default)]
pub(crate) struct Auras {
    pub durations: AuraDurations,
    pub player: PlayerAuraCache,
}
impl Auras {
    pub(crate) fn event(&mut self, event: &benilla_protocol::SessionEvent, real_now: f64) -> bool {
        self.durations.event(event, real_now)
    }
    pub(crate) fn tear_down(&mut self, script: Option<&mut benilla_ui::script::UiScript>) {
        if let Some(script) = script {
            script.clear_auras();
            script.set_unit_guids(&Default::default());
            script.set_tracking(None);
        }
        self.player.clear();
        self.durations.clear();
    }
}
