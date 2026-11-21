//! Actual aura live getters and the synchronous native CancelAura continuation.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    ClientHost, HostAction,
    auras::{AuraCancel, AuraClock, AuraLive, AuraViews, CancelEffect, CancelGate},
    selection::host::{self as selection_vm, Signalled},
};
use benilla_ui::script::{AuraCall, AuraListRead, ScriptCall, UiScript, live::LiveAsk};

/// Typed tails for actual engine owners. EndPrecast's logical word has already
/// been written; PrecastTail still owes its source loot-close tail. Stop kits
/// and far-sight are not silently considered complete when their owner is absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuraHostAction {
    PrecastTail {
        unit: u64,
        allocation: u64,
        spell_id: u32,
        tail: bool,
    },
    StopSpellKits {
        unit: u64,
        allocation: u64,
        spell_id: u32,
    },
    FarSightUnbound {
        unit: u64,
        allocation: u64,
        farsight: Option<u64>,
        spell_id: u32,
    },
    SendFailed {
        spell_id: u32,
    },
}
impl ClientHost {
    /// The callback reads no Lua and cannot retain the borrowed aura source.
    /// group_view is the source immutable packet-place view while its listener
    /// is firing, otherwise the canonical live group records are read directly.
    fn with_aura_live<T>(&self, read: impl FnOnce(&AuraLive<'_>) -> T) -> T {
        let shared = self.shared.borrow();
        let relations = shared.relations(&self.catalogs);
        let clock = {
            let clock = shared.ui_clock.borrow();
            AuraClock {
                frame: clock.frame(),
                reading: clock.reading(),
            }
        };
        let records = shared
            .group_view
            .as_ref()
            .map_or(&shared.group.stats, |view| &view.records);
        let live = AuraLive {
            objects: &shared.objects,
            views: AuraViews {
                spells: self.catalogs.spells.as_ref(),
                book: Some(&shared.action_state.book),
                pet: Some(super::auras::PetBookView {
                    has_bar: shared.pet.guid() != 0,
                    spells: &shared.pet.spells.spells,
                }),
            },
            relations: &relations,
            records: Some(records),
            durations: &shared.auras.durations,
            clock: Some(clock),
        };
        read(&live)
    }
    pub(super) fn aura_read_unit(
        &mut self,
        guid: u64,
        read: &mut dyn FnMut(Option<&dyn AuraListRead>),
    ) -> bool {
        self.with_aura_live(|live| live.read(guid, read))
    }
    pub(super) fn aura_read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.with_aura_live(|live| live.answer_live(ask))
    }
    pub(super) fn aura_effect_book(&mut self, effect: CancelEffect) -> Option<AuraHostAction> {
        let mut shared = self.shared.borrow_mut();
        let action = match effect {
            CancelEffect::EndPrecast {
                player,
                spell_id,
                tail,
            } => {
                if !shared
                    .objects
                    .object(player.guid)
                    .is_some_and(|r| r.allocation == player.allocation)
                {
                    return None;
                }
                // The real shared spell owner, read by AttackCast/live call
                // gates on the next line; no parallel precast boolean exists.
                let matched = shared
                    .spell_state
                    .precasts
                    .get(&player.guid)
                    .is_some_and(|held| held.spell_id == spell_id);
                // This aura edit pays its matched tail through AuraHostAction
                // below. Keep the logical word effect from paying it twice.
                shared
                    .spell_state
                    .end_precast_tail(player.guid, Some(spell_id), false);
                // Change::End(Some(id)) runs its tail only for a matching
                // held spell. StopSpellKits is the separate next source edit.
                if !matched {
                    return None;
                }
                AuraHostAction::PrecastTail {
                    unit: player.guid,
                    allocation: player.allocation,
                    spell_id,
                    tail,
                }
            }
            CancelEffect::StopSpellKits { player, spell_id } => AuraHostAction::StopSpellKits {
                unit: player.guid,
                allocation: player.allocation,
                spell_id,
            },
            CancelEffect::FarSightUnbound { player, spell_id } => AuraHostAction::FarSightUnbound {
                unit: player.guid,
                allocation: player.allocation,
                farsight: player.farsight,
                spell_id,
            },
            CancelEffect::SendFailed { spell_id } => {
                shared.errors.push("The world command owner closed".into());
                AuraHostAction::SendFailed { spell_id }
            }
        };
        Some(action)
    }
    pub(super) fn aura_action_here(&mut self, script: &mut UiScript, action: AuraHostAction) {
        let mut shared = self.shared.borrow_mut();
        if let AuraHostAction::PrecastTail {
            unit, tail: true, ..
        } = &action
        {
            if shared.objects.active_player() == Some(*unit) {
                let moving =
                    shared.controller.borrow().spell_move_flags(&shared.objects) & 0x200f != 0;
                drop(shared);
                self.loot_precast_end_here(script, moving);
                return;
            }
        }
        shared.actions.push(HostAction::Aura(action));
    }
    fn aura_effect(&mut self, script: &mut UiScript, effect: CancelEffect) {
        if let Some(action) = self.aura_effect_book(effect) {
            self.aura_action_here(script, action);
        }
    }
    pub(super) fn aura_action_without_vm(&mut self, action: AuraHostAction) {
        let mut shared = self.shared.borrow_mut();
        if let AuraHostAction::PrecastTail {
            unit, tail: true, ..
        } = &action
        {
            if shared.objects.active_player() == Some(*unit) {
                let moving =
                    shared.controller.borrow().spell_move_flags(&shared.objects) & 0x200f != 0;
                drop(shared);
                self.loot_precast_end_without_vm(moving);
                return;
            }
        }
        shared.actions.push(HostAction::Aura(action));
    }
    /// Source script_calls::cancel_aura: two unit edits, far-sight gate, then
    /// spell2584's synchronous event listeners, then the original wire send.
    pub(super) fn aura_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let ScriptCall::Aura(AuraCall::Cancel(spell_id)) = *call else {
            return false;
        };
        let mut at = Signalled::capture(self);
        let mut effects = Vec::new();
        {
            let shared = self.shared.borrow();
            AuraCancel {
                objects: &shared.objects,
                catalog: self.catalogs.spells.as_ref().map(|s| &s.catalog),
                commands: &shared.commands,
            }
            .end_on_player(spell_id, |effect| effects.push(effect));
        }
        for effect in effects {
            self.aura_effect(script, effect);
        }
        let mut effects = Vec::new();
        let gate = {
            let shared = self.shared.borrow();
            AuraCancel {
                objects: &shared.objects,
                catalog: self.catalogs.spells.as_ref().map(|s| &s.catalog),
                commands: &shared.commands,
            }
            .passes_far_sight(
                spell_id,
                |player| Some(shared.far_sight.update(player.farsight, &shared.objects, &shared.commands)),
                |effect| effects.push(effect),
            )
        };
        for effect in effects {
            self.aura_effect(script, effect);
        }
        let CancelGate::Pass {
            spirit_healer_event,
        } = gate
        else {
            return true;
        };
        if spirit_healer_event {
            script.fire_event("AREA_SPIRIT_HEALER_OUT_OF_RANGE", vec![]);
            selection_vm::at_point(self, script, &mut at);
        }
        let mut effects = Vec::new();
        {
            let shared = self.shared.borrow();
            AuraCancel {
                objects: &shared.objects,
                catalog: self.catalogs.spells.as_ref().map(|s| &s.catalog),
                commands: &shared.commands,
            }
            .send(spell_id, |effect| effects.push(effect));
        }
        for effect in effects {
            self.aura_effect(script, effect);
        }
        true
    }
}
