//! Pinned `ui_talent_wipe` and `ui_dialog_verbs` questions, `0x5df980` and `0x5dfba0`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{binder, host, ClientHost};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{
    live::LiveAsk, PetUntrainerPendingQuery, ScriptCall, ScriptValue, TalentCall,
    TalentMasterPending, UiScript,
};
use menilla_session::ClientCommand;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Talent,
    Pet,
}

#[derive(Clone, Copy)]
pub(super) struct Question {
    dialog: Dialog,
    trainer: u64,
    cost: u32,
}

impl Question {
    pub(super) fn from_packet(event: &SessionEvent) -> Option<Self> {
        let (dialog, trainer, cost) = match *event {
            SessionEvent::TalentWipeConfirm { trainer, cost } => (Dialog::Talent, trainer, cost),
            SessionEvent::PetUnlearnConfirm { trainer, cost } => (Dialog::Pet, trainer, cost),
            _ => return None,
        };
        Some(Self {
            dialog,
            trainer,
            cost,
        })
    }
}

#[derive(Default)]
pub(super) struct Respec {
    pending: [Option<Question>; 2],
}

impl ClientHost {
    pub(super) fn respec_event(&mut self, script: Option<&mut UiScript>, question: Question) {
        let Question {
            dialog,
            trainer,
            cost,
        } = question;
        if trainer == 0 {
            // vmangos' empty talent ask means there is nothing to reset. The
            // source drops it to keep it from entering the Accept branch again.
            if let (Dialog::Pet, Some(script)) = (dialog, script) {
                host::display_key(script, &self.shared, "ERR_TALENT_WIPE_ERROR");
                script.signal_point(self);
            }
            return;
        }
        {
            let mut shared = self.shared.borrow_mut();
            if !binder::in_reach(&shared.objects, trainer) {
                return;
            }
            shared.respec.pending[dialog as usize] = Some(question);
        }
        if let Some(script) = script {
            let event = match dialog {
                Dialog::Talent => "CONFIRM_TALENT_WIPE",
                Dialog::Pet => "CONFIRM_PET_UNLEARN",
            };
            script.fire_event(event, vec![ScriptValue::Int(i64::from(cost))]);
            script.signal_point(self);
        }
    }

    pub(super) fn respec_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &TalentMasterPending| Some(self.respec_in_range(Dialog::Talent)))
            || ask.answer(|_: &PetUntrainerPendingQuery| Some(self.respec_in_range(Dialog::Pet)))
    }

    fn respec_in_range(&self, dialog: Dialog) -> bool {
        let shared = self.shared.borrow();
        shared.respec.pending[dialog as usize]
            .is_some_and(|q| binder::polled(&shared.objects, q.trainer))
    }

    pub(super) fn respec_call(&self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let dialog = match call {
            ScriptCall::Talent(TalentCall::ConfirmWipe) => Dialog::Talent,
            ScriptCall::ConfirmPetUnlearn => Dialog::Pet,
            _ => return false,
        };
        let mut shared = self.shared.borrow_mut();
        let Some(Question { trainer, cost, .. }) = shared.respec.pending[dialog as usize] else {
            return true;
        };
        if !binder::in_reach(&shared.objects, trainer) {
            return true;
        }
        let money = shared
            .objects
            .active_player()
            .and_then(|guid| shared.objects.object(guid))
            .and_then(|player| player.fields.player_money())
            .unwrap_or(0);
        if cost > money {
            drop(shared);
            host::display_key(script, &self.shared, "ERR_NOT_ENOUGH_MONEY");
            return true;
        }
        let _ = shared.commands.send(match dialog {
            Dialog::Talent => ClientCommand::TalentWipeConfirm { trainer },
            Dialog::Pet => ClientCommand::PetUnlearn { trainer },
        });
        if dialog == Dialog::Talent {
            // Source client-host policy prevents resending an answered wipe.
            shared.respec.pending[Dialog::Talent as usize] = None;
        }
        true
    }
}
