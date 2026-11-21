//! The pinned Benilla bank's interaction cell, live purchase row and packet signals.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::{messages::bank_slot_result, SessionEvent};
use benilla_ui::script::{
    live::LiveAsk, BankCall, BankSlotsQuery, BankState, ScriptCall, UiScript,
};
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};

use super::{host, inventory::BANK_BAGS, ClientHost};

/// PLAYER_BYTES_2 byte 2: the server's purchased bank bag slot count.
const PLAYER_BYTES_2: u16 = 194;

#[derive(Clone, Copy)]
pub(super) enum Notice {
    Open(u64),
    PurchaseResult(u32),
}

impl Notice {
    pub(super) fn from_packet(event: &SessionEvent) -> Option<Self> {
        match *event {
            SessionEvent::ShowBank { banker } => Some(Self::Open(banker)),
            SessionEvent::BuyBankSlotResult { result } => Some(Self::PurchaseResult(result)),
            _ => None,
        }
    }
}

pub(super) fn bank_slot_change(notice: &ObjectNotice, objects: &ObjectWorld) -> Option<u16> {
    let ObjectNotice::Field {
        guid,
        index: PLAYER_BYTES_2,
        old,
        new,
        ..
    } = notice
    else {
        return None;
    };
    (objects.active_player() == Some(*guid) && (old ^ new) & 0x00ff_0000 != 0)
        .then_some(PLAYER_BYTES_2)
}

impl ClientHost {
    pub(super) fn bank_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &BankSlotsQuery| {
            let s = self.shared.borrow();
            let Some(player) = s
                .objects
                .active_player()
                .and_then(|guid| s.objects.object(guid))
            else {
                return Some(BankState::default());
            };
            let count = player.fields.player_bank_bag_slots_purchased().unwrap_or(0);
            Some(BankState {
                num_purchased: u32::from(count),
                next_cost: self.bank_slot_price(count),
            })
        })
    }

    pub(super) fn bank_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::Bank(BankCall::Close) => self.bank_close_here(script),
            ScriptCall::Bank(BankCall::Purchase) => self.bank_purchase_here(script),
            _ => return false,
        }
        true
    }

    pub(super) fn bank_notice_here(&mut self, script: &mut UiScript, notice: Notice) {
        match notice {
            Notice::Open(guid) => {
                self.register_interaction_here(script, guid);
                self.shared.borrow_mut().banker = Some(guid);
                script.set_bank(Some(BankState::default()));
                script.fire_event("BANKFRAME_OPENED", vec![]);
                script.signal_point(self);
            }
            Notice::PurchaseResult(result) => {
                let key = match result {
                    bank_slot_result::FAILED_TOO_MANY => "ERR_BANKSLOT_FAILED_TOO_MANY",
                    bank_slot_result::INSUFFICIENT_FUNDS => "ERR_BANKSLOT_INSUFFICIENT_FUNDS",
                    bank_slot_result::NOTBANKER => "ERR_BANKSLOT_NOTBANKER",
                    _ => return,
                };
                host::display_key(script, &self.shared, key);
                script.signal_point(self);
            }
        }
    }

    pub(super) fn bank_notice_without_vm(&mut self, notice: Notice) {
        if let Notice::Open(guid) = notice {
            self.register_interaction_without_vm(guid);
            self.shared.borrow_mut().banker = Some(guid);
        }
    }

    /// 0x4f84d0 fires before release and clear. Stock OnHide can call
    /// CloseBankFrame synchronously, while the bank's getters still see the cell.
    pub(super) fn bank_close_here(&mut self, script: &mut UiScript) {
        script.fire_event("BANKFRAME_CLOSED", vec![]);
        script.signal_point(self);
        let banker = self.shared.borrow().banker;
        if let Some(banker) = banker {
            if self.release_interaction_here(script, banker, true) {
                self.bank_close_here(script);
            }
        }
        self.shared.borrow_mut().banker = None;
        script.set_bank(None);
    }

    pub(super) fn bank_close_without_vm(&mut self) {
        let banker = self.shared.borrow_mut().banker.take();
        if let Some(banker) = banker {
            self.release_interaction_without_vm(banker, true);
        }
    }

    /// The bank survives the individual leave-world legs. The final interaction
    /// dispatch after PLAYER_LEAVING_WORLD closes the remaining banker.
    pub(super) fn bank_world_leave_here(&mut self, script: &mut UiScript) {
        if self.bank_holds_interaction() {
            self.dispatch_interaction_here(script);
        }
    }

    pub(super) fn bank_world_leave_without_vm(&mut self) {
        if self.bank_holds_interaction() {
            self.npc_dispatch_without_vm();
        }
    }

    fn bank_holds_interaction(&self) -> bool {
        let s = self.shared.borrow();
        s.banker.is_some() && s.banker == s.interaction_guid
    }

    fn bank_slot_price(&self, count: u8) -> u32 {
        self.catalogs
            .bank_prices
            .as_ref()
            .and_then(|prices| prices.next_slot_price(count))
            .unwrap_or(0)
    }

    /// 0x4f86b0 checks the current player, control and purse. A successful
    /// purchase changes coinage and slot count only through server descriptors.
    fn bank_purchase_here(&mut self, script: &mut UiScript) {
        {
            let s = self.shared.borrow();
            let Some(player) = s
                .objects
                .active_player()
                .and_then(|guid| s.objects.object(guid))
            else {
                return;
            };
            if s.objects.control_lost || s.banker.is_none() {
                return;
            }
            let count = player.fields.player_bank_bag_slots_purchased().unwrap_or(0);
            if count >= BANK_BAGS {
                return;
            }
            if player.fields.player_money().unwrap_or(0) >= self.bank_slot_price(count) {
                let _ = s.commands.send(ClientCommand::BuyBankSlot {
                    guid: s.interaction_guid.unwrap_or(0),
                });
                return;
            }
        }
        host::display_key(script, &self.shared, "ERR_BANKSLOT_INSUFFICIENT_FUNDS");
        script.signal_point(self);
    }
}
