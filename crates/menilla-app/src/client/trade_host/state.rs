//! Pinned Benilla's trade offer records and extended-status comparison.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::{TradeItem, TradeStatusExtended, TRADE_SLOT_COUNT};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;

pub(super) const ENCHANT_SLOT: usize = TRADE_SLOT_COUNT - 1;

#[derive(Default)]
pub(super) struct Offer {
    pub(super) slots: [Option<TradeItem>; TRADE_SLOT_COUNT],
    pub(super) gold: u32,
    pub(super) spell: u32,
}

#[derive(Default)]
pub(crate) struct TradeSession {
    pub(super) partner: Option<u64>,
    pub(super) open: bool,
    pub(super) initiated: bool,
    pub(super) cursor_drop: bool,
    pub(super) own: Offer,
    pub(super) remote: Offer,
    pub(super) ours_accepted: bool,
    pub(super) theirs_accepted: bool,
    pub(super) partner_flag: u32,
    own_edits: u32,
    money_seen: [u32; 2],
    spells_seen: [u32; 2],
    pub(super) unspoken_initiates: Vec<u64>,
}

pub(super) enum Signal {
    Accept(bool, bool),
    Unaccept,
    Invalidate(u8),
    TargetItem(usize),
    OwnEnchant,
    PlayerMoney,
    TargetMoney,
}

impl TradeSession {
    pub(crate) fn partner_cell(&self) -> Option<u64> {
        self.open.then_some(self.partner).flatten()
    }

    pub(super) fn begin(&mut self, partner: u64, initiated: bool, cursor_drop: bool) {
        self.close_window();
        self.partner = Some(partner);
        self.initiated = initiated;
        self.cursor_drop = cursor_drop;
    }

    pub(super) fn open_window(&mut self, partner: u64) {
        self.partner = Some(partner);
        self.open = true;
        self.own_edits = 1;
        self.partner_flag = 1;
        self.own = Offer::default();
        self.remote = Offer::default();
        self.reset_tables();
    }

    pub(super) fn close_window(&mut self) {
        *self = Self {
            own: std::mem::take(&mut self.own),
            remote: std::mem::take(&mut self.remote),
            unspoken_initiates: std::mem::take(&mut self.unspoken_initiates),
            ..Default::default()
        };
    }

    pub(crate) fn reset_tables(&mut self) {
        self.own.slots = Default::default();
        self.remote.slots = Default::default();
        self.ours_accepted = false;
        self.theirs_accepted = false;
        self.money_seen = [0; 2];
        self.spells_seen = [0; 2];
    }

    pub(crate) fn free_store_callbacks(&mut self) {
        self.unspoken_initiates.clear();
    }

    pub(super) fn clear_pending(&mut self) {
        self.initiated = false;
        if !self.open {
            self.partner = None;
        }
    }

    pub(super) fn zero_gold(&mut self) {
        self.own.gold = 0;
        self.remote.gold = 0;
    }

    pub(super) fn send_edit(&mut self, commands: &Sender<ClientCommand>, command: ClientCommand) {
        self.own_edits = self.own_edits.wrapping_add(1);
        let _ = commands.send(command);
    }

    pub(super) fn fold_open_gold(&mut self, copper: u32, commands: &Sender<ClientCommand>) {
        self.own.gold = copper;
        self.money_seen[0] = copper;
        self.send_edit(commands, ClientCommand::SetTradeGold { copper });
    }

    pub(super) fn bounce_offer(&mut self, slot: u8) -> Option<Signal> {
        if slot == 0xff {
            self.own.gold = 0;
            self.money_seen[0] = 0;
            Some(Signal::PlayerMoney)
        } else {
            *self.own.slots.get_mut(usize::from(slot))? = None;
            Some(Signal::Invalidate(slot))
        }
    }

    pub(super) fn partner_accept(&mut self, accepted: bool) -> Option<Signal> {
        if self.theirs_accepted == accepted {
            return None;
        }
        self.theirs_accepted = accepted;
        Some(Signal::Accept(self.ours_accepted, accepted))
    }

    pub(super) fn revert_accepts(&mut self, signals: &mut Vec<Signal>) {
        if std::mem::take(&mut self.ours_accepted) {
            signals.push(Signal::Accept(false, self.theirs_accepted));
            signals.push(Signal::Unaccept);
        }
        signals.extend(self.partner_accept(false));
    }

    /// Our-side echoes before the latest own send belong to an older offer.
    /// The partner's update token is what CMSG_ACCEPT_TRADE has to send back.
    pub(super) fn apply_offer(&mut self, ext: &TradeStatusExtended) -> Vec<Signal> {
        if !ext.their_window && ext.sequence < self.own_edits {
            return Vec::new();
        }
        let mut signals = Vec::new();
        let shown = self.remote.slots;
        let offer = if ext.their_window {
            self.partner_flag = ext.flag;
            &mut self.remote
        } else {
            for (i, (old, new)) in self.own.slots.iter().zip(ext.slots.iter()).enumerate() {
                if old.is_some() && new.is_none() {
                    signals.push(Signal::Invalidate(i as u8));
                }
            }
            &mut self.own
        };
        *offer = Offer {
            slots: ext.slots,
            gold: ext.gold,
            spell: ext.enchant_spell_id,
        };
        self.revert_accepts(&mut signals);
        let record = |row: &Option<TradeItem>| row.map(|r| TradeItem { display_id: 0, ..r });
        for (i, (old, new)) in shown.iter().zip(self.remote.slots.iter()).enumerate() {
            if record(old) != record(new) {
                signals.push(Signal::TargetItem(i));
            }
        }
        for ((new, signal), last) in [
            (self.own.spell, Signal::TargetItem(ENCHANT_SLOT)),
            (self.remote.spell, Signal::OwnEnchant),
        ]
        .into_iter()
        .zip(&mut self.spells_seen)
        {
            if *last != new {
                *last = new;
                signals.push(signal);
            }
        }
        for ((new, signal), last) in [
            (self.own.gold, Signal::PlayerMoney),
            (self.remote.gold, Signal::TargetMoney),
        ]
        .into_iter()
        .zip(&mut self.money_seen)
        {
            if *last != new {
                *last = new;
                signals.push(signal);
            }
        }
        signals
    }
}
