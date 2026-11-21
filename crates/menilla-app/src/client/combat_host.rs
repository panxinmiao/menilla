//! Pinned631 script_calls::attack/stop_attack with live canonical selection.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    ClientHost, combat, host,
    selection::{
        self,
        host::{SelectionVm, Signalled},
    },
    selection_host::audience,
};
use benilla_ui::script::{ScriptCall, UiScript};

impl ClientHost {
    pub(super) fn combat_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let ScriptCall::AttackTarget { may_pick, may_cast } = *call else {
            return false;
        };
        self.attack_at(script, None, may_pick, may_cast);
        true
    }

    pub(super) fn stop_attack_here(&mut self, script: &mut UiScript) {
        let mut at = Signalled::capture(self);
        let stop = self.selection_step(false, |c, _, _, _, _, _| c.seam.stop_head());
        let Some(stop) = stop else { return };
        selection::host::at_point(self, script, &mut at);
        if self.selection_step(false, |c, _, _, _, _, _| c.stop_send(stop)) {
            selection::host::at_point(self, script, &mut at);
        }
        self.selection_step(false, |c, _, _, _, _, _| c.stop_save());
        selection::host::at_point(self, script, &mut at);
    }

    pub(super) fn stop_attack_without_vm(&mut self) {
        if let Some(stop) = self.selection_step(false, |c, _, _, _, _, _| c.seam.stop_head()) {
            self.selection_step(false, |c, _, _, _, _, _| c.stop_send(stop));
            self.selection_step(false, |c, _, _, _, _, _| c.stop_save());
        }
    }

    /// Attack's selection listeners complete before the validator's second
    /// resolve and toggle. A bound cursor casts before that final swing.
    pub(super) fn attack_at(
        &mut self,
        script: &mut UiScript,
        passed: Option<u64>,
        may_pick: bool,
        may_cast: bool,
    ) {
        let refusal = {
            let shared = self.shared.borrow();
            let own = shared
                .objects
                .active_player()
                .and_then(|g| shared.objects.object(g));
            combat::actor_refusal(own.map(|o| &o.fields), shared.objects.self_guid())
        };
        if let Some(key) = refusal {
            host::display_key(script, &self.shared, key);
            return;
        }
        let mut at = Signalled::capture(self);
        let owed = self.selection_step(may_cast, |c, history, _, now, range, projection| {
            c.pick_for_attack(passed, may_pick, now, history, range, projection)
        });
        self.finish_casts(script);
        selection::host::settle(self, script, &mut at, owed);
        let target = {
            let shared = self.shared.borrow();
            selection::settle_attack(&shared.selection, &audience(&shared, &self.catalogs))
        };
        let target = match target {
            Ok(Some(guid)) => guid,
            Ok(None) => return,
            Err(key) => {
                host::display_key(script, &self.shared, key);
                return;
            }
        };
        let toggles = {
            let shared = self.shared.borrow();
            shared
                .objects
                .active_player()
                .is_some_and(|me| shared.attack.engaged(me))
                && !shared.objects.control_lost
        };
        if toggles {
            self.stop_attack_here(script);
        } else {
            let owed = self.selection_step(may_cast, |c, _, _, _, _, _| {
                c.owing(|c| c.start_attack(target))
            });
            selection::host::settle(self, script, &mut at, owed);
        }
    }
}
