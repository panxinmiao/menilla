//! The pinned trade bindings at their synchronous Lua and session-packet sites.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::time::Instant;

use benilla_protocol::{
    messages::{ObjectType, TradeStatus, TradeStatusExtended, UseItemTarget},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, CallTail, CursorPayload, ScriptCall, ScriptValue, TradeCall, TradeMoney,
    TradeMoneyQuery, TradeOpenItem, TradeSlotQuery, UiScript,
};
use menilla_session::ClientCommand;

use super::{
    casting_inventory::InventoryWait,
    host::{self, SharedState},
    query_cache::Ask,
    relations::RelUnit,
    selection::ObjectRef,
    spells::ladder::CastStage,
    ClientHost, HostAction,
};

mod items;
mod state;
pub(super) use state::TradeSession;
use state::{Signal, ENCHANT_SLOT};

pub(super) enum Notice {
    Status(TradeStatus),
    Offer(Box<TradeStatusExtended>),
    Name(u64),
}

impl Notice {
    pub(super) fn from_packet(event: &SessionEvent, trade: &TradeSession) -> Option<Self> {
        match event {
            SessionEvent::TradeStatus { status } => Some(Self::Status(*status)),
            SessionEvent::TradeStatusExtended { state } => Some(Self::Offer(state.clone())),
            SessionEvent::PlayerName { guid, .. } if trade.unspoken_initiates.contains(guid) => {
                Some(Self::Name(*guid))
            }
            _ => None,
        }
    }
}

pub(super) fn purse_change(
    notice: &menilla_session::world::ObjectNotice,
    objects: &menilla_session::world::ObjectWorld,
) -> Option<u16> {
    const COINAGE: u16 = 1176;
    match notice {
        menilla_session::world::ObjectNotice::Field {
            index: COINAGE,
            guid,
            ..
        } if objects.active_player() == Some(*guid) => Some(COINAGE),
        _ => None,
    }
}

fn player_fields(s: &SharedState) -> Option<&benilla_protocol::ObjectFields> {
    s.objects
        .object(s.objects.active_player()?)
        .map(|o| &o.fields)
}

fn is_player(fields: &benilla_protocol::ObjectFields) -> bool {
    fields.object_type() == Some(ObjectType::Player)
}

impl ClientHost {
    fn trade_status(&mut self, mut script: Option<&mut UiScript>, status: TradeStatus) {
        use TradeStatus as T;
        match status {
            T::OpenWindow => self.trade_open(script),
            T::Accept | T::Rejected => {
                let signal = self
                    .shared
                    .borrow_mut()
                    .trade
                    .partner_accept(status == T::Accept);
                self.trade_signals(script, signal);
            }
            T::BackToTrade => {
                let mut signals = Vec::new();
                self.shared.borrow_mut().trade.revert_accepts(&mut signals);
                self.trade_signals(script, signals);
            }
            T::Canceled | T::Complete | T::CloseWindow { .. } => {
                {
                    let mut s = self.shared.borrow_mut();
                    s.trade.zero_gold();
                    s.trade.clear_pending();
                }
                if let Some(ui) = script.as_deref_mut() {
                    ui.zero_trade_gold();
                    if status == T::Canceled {
                        self.trade_signal(ui, "PLAYER_MONEY");
                        self.trade_signal(ui, "TRADE_REQUEST_CANCEL");
                    }
                    ui.unlock_trade_items();
                    self.inventory_sync_locks(ui);
                    ui.signal_point(self);
                    if let T::CloseWindow { result, side, .. } = status {
                        if let Some(key) = close_error(result, side != 0) {
                            self.trade_line(ui, key, &[benilla_ui::strings::Arg::D(1)]);
                        }
                    }
                }
                self.trade_close(script.as_deref_mut(), status == T::Complete);
                if let (Some(ui), Some(key)) = (script, status_line(status)) {
                    self.trade_line(ui, key, &[]);
                }
            }
            T::Unknown13 => {
                {
                    let mut s = self.shared.borrow_mut();
                    s.trade.zero_gold();
                    s.trade.clear_pending();
                }
                if let Some(ui) = script {
                    ui.zero_trade_gold();
                    self.trade_signal(ui, "PLAYER_MONEY");
                }
            }
            T::OnlyConjured { slot } => {
                if let Some(ui) = script.as_deref_mut() {
                    self.trade_line(ui, "ERR_TRADE_WRONG_REALM", &[]);
                }
                let signal = self.shared.borrow_mut().trade.bounce_offer(slot);
                self.trade_signals(script, signal);
            }
            T::Busy | T::Busy2 | T::IgnoreYou => {
                let name = {
                    let mut s = self.shared.borrow_mut();
                    let guid = s.trade.initiated.then_some(s.trade.partner).flatten();
                    s.trade.clear_pending();
                    guid.filter(|g| s.objects.object(*g).is_some_and(|o| is_player(&o.fields)))
                        .map(|g| {
                            s.names
                                .resolve_player(g, Ask::Event(&s.commands))
                                .map(str::to_string)
                        })
                };
                if let (Some(ui), Some(name)) = (script, name) {
                    let name = name.unwrap_or_else(|| unknown_object(ui));
                    let key = if status == T::IgnoreYou {
                        "ERR_IGNORING_YOU_S"
                    } else {
                        "ERR_PLAYER_BUSY_S"
                    };
                    self.trade_line(ui, key, &[benilla_ui::strings::Arg::S(&name)]);
                }
            }
            T::BeginTrade { .. } | T::Unknown(_) => {}
            status => {
                self.shared.borrow_mut().trade.clear_pending();
                if let (Some(ui), Some(key)) = (script, status_line(status)) {
                    self.trade_line(ui, key, &[]);
                }
            }
        }
    }

    pub(super) fn trade_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &TradeSlotQuery| {
            Some(items::slot_view(&self.shared.borrow(), &self.catalogs, q))
        }) || ask.answer(|_: &TradeMoneyQuery| {
            let s = self.shared.borrow();
            Some(TradeMoney {
                partner: s.trade.partner_cell().unwrap_or(0),
                player: s.trade.own.gold,
                target: s.trade.remote.gold,
            })
        })
    }

    pub(super) fn trade_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        use benilla_ui::script::RecordAsk;
        let call = match call {
            ScriptCall::Trade(call) => call,
            ScriptCall::RecordAsk(RecordAsk::TradeItem { entry, owner }) => {
                let s = self.shared.borrow();
                if s.casting_items
                    .template(*entry, *owner, Ask::Event(&s.commands))
                    .is_none()
                {
                    s.casting_items.wait_for(*entry, InventoryWait::Trade);
                }
                return Some(Box::new(|_| {}));
            }
            ScriptCall::DropItemOnUnit(token) => {
                if !matches!(script.cursor_payload(), Some(CursorPayload::Item(_))) {
                    return Some(Box::new(|_| {}));
                }
                // Keep non-trade targets at their existing owner boundary.
                let guid = self.token_guid(token)?;
                if !self.trade_drop_on_unit(script, guid) {
                    return None;
                }
                return Some(Box::new(|_| {}));
            }
            _ => return None,
        };
        match *call {
            TradeCall::Initiate(guid) => {
                let dead =
                    player_fields(&self.shared.borrow()).is_some_and(|p| p.is_dead_or_ghost());
                if dead {
                    host::display_key(script, &self.shared, "ERR_PLAYER_DEAD");
                    script.signal_point(self);
                } else {
                    self.trade_initiate(script, guid, false);
                }
            }
            TradeCall::Accept(flag) => {
                let mut s = self.shared.borrow_mut();
                if s.trade.ours_accepted != flag {
                    s.trade.ours_accepted = flag;
                    let theirs = s.trade.theirs_accepted;
                    return Some(Box::new(move |ui| {
                        ui.finish_trade_accept(flag, flag, theirs)
                    }));
                }
            }
            TradeCall::SendAccept(flag) => {
                let s = self.shared.borrow();
                let _ = s.commands.send(if flag {
                    ClientCommand::AcceptTrade {
                        flag: s.trade.partner_flag,
                    }
                } else {
                    ClientCommand::UnacceptTrade
                });
            }
            TradeCall::Begin => self.trade_send(ClientCommand::BeginTrade),
            TradeCall::Cancel => self.trade_send(ClientCommand::CancelTrade),
            TradeCall::Gold(copper) => {
                let mut s = self.shared.borrow_mut();
                let commands = s.commands.clone();
                s.trade.own.gold = copper;
                s.trade
                    .send_edit(&commands, ClientCommand::SetTradeGold { copper });
            }
            TradeCall::SetItem {
                slot,
                guid,
                bag,
                bag_slot,
                place,
            } => {
                let sent = items::place_item(
                    &mut self.shared.borrow_mut(),
                    TradeOpenItem {
                        slot,
                        guid,
                        bag,
                        bag_slot,
                    },
                );
                return Some(Box::new(move |ui| ui.finish_trade_placement(place, sent)));
            }
            TradeCall::ClearItem { slot, place } => {
                items::clear_item(&mut self.shared.borrow_mut(), slot);
                return Some(Box::new(move |ui| ui.finish_trade_placement(place, true)));
            }
            TradeCall::TargetEnchant => self.trade_enchant(script, true),
            TradeCall::ReplaceEnchant => self.trade_enchant(script, false),
            TradeCall::Close => self.trade_close(Some(script), false),
        }
        Some(Box::new(|_| {}))
    }

    fn trade_send(&self, command: ClientCommand) {
        let _ = self.shared.borrow().commands.send(command);
    }

    fn trade_initiate(&mut self, script: &mut UiScript, target: u64, cursor_drop: bool) {
        let name = {
            let mut s = self.shared.borrow_mut();
            let _ = s.commands.send(ClientCommand::InitiateTrade { target });
            s.trade.begin(target, true, cursor_drop);
            let name = s
                .names
                .resolve_player(target, Ask::Event(&s.commands))
                .map(str::to_string);
            if name.is_none() {
                s.trade.unspoken_initiates.push(target);
            }
            name
        };
        if let Some(name) = name.as_deref() {
            self.trade_line(
                script,
                "ERR_INITIATE_TRADE_S",
                &[benilla_ui::strings::Arg::S(name)],
            );
        }
    }

    /// Left world and nameplate clicks reach the trade leg after the ordinary
    /// targeting test. The armed pick must still refer to the same player.
    pub(super) fn trade_world_click(&mut self, script: &mut UiScript, pick: ObjectRef) -> bool {
        let dead = {
            let s = self.shared.borrow();
            let player = s
                .objects
                .object(pick.guid)
                .is_some_and(|o| o.allocation == pick.allocation && is_player(&o.fields));
            if !player {
                return false;
            }
            player_fields(&s).is_some_and(|p| p.is_dead_or_ghost())
        };
        let held = match script.cursor_payload() {
            Some(CursorPayload::Item(_)) => {
                self.with_inventory_reads(script, |ui| ui.cursor_item_from_container())
            }
            Some(CursorPayload::Money(money)) => money.copper > 0,
            _ => false,
        };
        if !held {
            return false;
        }
        let refusal = self.with_inventory_reads(script, |ui| ui.trade_click_refusal());
        if let Some(key) = refusal.or(dead.then_some("ERR_PLAYER_DEAD")) {
            host::display_key(script, &self.shared, key);
            script.signal_point(self);
        } else {
            self.trade_offer_or_initiate(script, pick.guid, true);
        }
        true
    }

    fn trade_drop_on_unit(&mut self, script: &mut UiScript, guid: u64) -> bool {
        let allowed = {
            let s = self.shared.borrow();
            let (Some(me), Some(other), Some(own_guid)) = (
                player_fields(&s),
                s.objects.object(guid),
                s.objects.active_player(),
            ) else {
                return false;
            };
            if !is_player(&other.fields) {
                return false;
            }
            guid != own_guid
                && s.relations(&self.catalogs).get().can_cooperate(
                    &RelUnit::of(own_guid, me),
                    &RelUnit::of(guid, &other.fields),
                )
        };
        if allowed {
            self.trade_offer_or_initiate(script, guid, false);
        }
        true
    }

    fn trade_offer_or_initiate(&mut self, script: &mut UiScript, guid: u64, report_busy: bool) {
        let partner = self.shared.borrow().trade.partner_cell();
        match partner {
            Some(partner) if guid == partner => {
                if let Err(error) = self.with_inventory_reads(script, UiScript::offer_cursor_item) {
                    log::debug!("trade: placing a held item raised: {error}");
                }
                script.signal_point(self);
            }
            Some(_) if report_busy => {
                host::display_key(script, &self.shared, "ERR_ALREADY_TRADING");
                script.signal_point(self);
            }
            Some(_) => {}
            None => self.trade_initiate(script, guid, true),
        }
    }

    fn trade_accept_request(&mut self, mut script: Option<&mut UiScript>, initiator: u64) {
        let cinematic = script.as_deref_mut().is_some_and(|ui| {
            ui.eval::<bool>("return InCinematic() ~= nil")
                .unwrap_or(false)
        });
        let name = {
            let mut s = self.shared.borrow_mut();
            if s.trade.initiated {
                return;
            }
            if s.is_ignored_player(initiator) {
                let _ = s.commands.send(ClientCommand::IgnoreTrade);
                return;
            }
            let Some(other) = s.objects.object(initiator).filter(|o| is_player(&o.fields)) else {
                return;
            };
            if other.fields.is_dead_or_ghost()
                || cinematic
                || s.objects.control_lost
                || s.auction.auctioneer.is_some()
            {
                let _ = s.commands.send(ClientCommand::BusyTrade);
                return;
            }
            if !s.cvars.flag("BlockTrades").unwrap_or(false) {
                s.trade.begin(initiator, false, false);
                let _ = s.commands.send(ClientCommand::BeginTrade);
                return;
            }
            let _ = s.commands.send(ClientCommand::BusyTrade);
            s.names
                .resolve_player(initiator, Ask::Event(&s.commands))
                .map(str::to_string)
        };
        if let Some(ui) = script {
            let name = name.unwrap_or_else(|| unknown_object(ui));
            self.trade_line(
                ui,
                "ERR_TRADE_BLOCKED_S",
                &[benilla_ui::strings::Arg::S(&name)],
            );
        }
    }

    pub(super) fn trade_notice(&mut self, script: Option<&mut UiScript>, notice: Notice) {
        match notice {
            Notice::Status(TradeStatus::BeginTrade { partner }) => {
                self.trade_accept_request(script, partner)
            }
            Notice::Status(status) => self.trade_status(script, status),
            Notice::Offer(state) => {
                let signals = self.shared.borrow_mut().trade.apply_offer(&state);
                self.trade_signals(script, signals);
            }
            Notice::Name(guid) => {
                let (count, name) = {
                    let mut s = self.shared.borrow_mut();
                    let waits = &mut s.trade.unspoken_initiates;
                    let before = waits.len();
                    waits.retain(|g| *g != guid);
                    let count = before - waits.len();
                    (
                        count,
                        s.names.resolve_player(guid, Ask::Read).map(str::to_string),
                    )
                };
                if let (Some(ui), Some(name)) = (script, name.as_deref()) {
                    for _ in 0..count {
                        self.trade_line(
                            ui,
                            "ERR_INITIATE_TRADE_S",
                            &[benilla_ui::strings::Arg::S(name)],
                        );
                    }
                }
            }
        }
    }

    fn trade_open(&mut self, script: Option<&mut UiScript>) {
        let (partner, purse) = {
            let s = self.shared.borrow();
            (
                s.trade.partner,
                (s.trade.initiated && s.trade.cursor_drop).then(|| {
                    u64::from(
                        player_fields(&s)
                            .and_then(|p| p.player_money())
                            .unwrap_or(0),
                    )
                }),
            )
        };
        let Some(partner) = partner else {
            self.trade_close(script, false);
            return;
        };
        let Some(ui) = script else {
            self.register_interaction_without_vm(partner);
            self.shared.borrow_mut().trade.open_window(partner);
            return;
        };
        self.register_interaction_here(ui, partner);
        self.shared.borrow_mut().trade.open_window(partner);
        ui.open_trade_window(partner);
        if let Some(purse) = purse {
            if let Some(copper) = ui.trade_open_money(purse) {
                {
                    let mut s = self.shared.borrow_mut();
                    let commands = s.commands.clone();
                    s.trade.fold_open_gold(copper, &commands);
                }
                ui.trade_open_money_clear();
                self.trade_signal(ui, "PLAYER_TRADE_MONEY");
                self.trade_signal(ui, "PLAYER_MONEY");
            } else if let Some(item) = self.with_inventory_reads(ui, UiScript::trade_open_item) {
                items::place_item(&mut self.shared.borrow_mut(), item);
                self.with_inventory_reads(ui, |ui| ui.trade_open_item_store(&item));
                self.inventory_sync_locks(ui);
                ui.signal_point(self);
            }
        }
        self.trade_signal(ui, "TRADE_SHOW");
    }

    pub(super) fn trade_close(&mut self, mut script: Option<&mut UiScript>, done: bool) {
        let partner = self.shared.borrow().trade.partner_cell();
        if let Some(partner) = partner {
            if let Some(ui) = script.as_deref_mut() {
                ui.set_trade_done(done);
                if self.release_interaction_here(ui, partner, true) {
                    self.trade_close(Some(ui), false);
                }
            } else {
                self.release_interaction_without_vm(partner, true);
            }
            self.shared.borrow_mut().trade.close_window();
            if let Some(ui) = script {
                ui.close_trade_window();
                self.trade_signal(ui, "TRADE_CLOSED");
            }
        }
        self.trade_send(ClientCommand::CancelTrade);
    }

    fn trade_signal(&mut self, script: &mut UiScript, event: &'static str) {
        script.fire_event(event, vec![]);
        script.signal_point(self);
    }

    fn trade_line(
        &mut self,
        script: &mut UiScript,
        key: &'static str,
        args: &[benilla_ui::strings::Arg<'_>],
    ) {
        use benilla_ui::messages::MsgKind;
        let template = script
            .lua()
            .globals()
            .get::<String>(key)
            .unwrap_or_default();
        let text = benilla_ui::strings::fill(&template, args);
        if text.is_empty() {
            return;
        }
        let record = benilla_ui::messages::by_key(key);
        if let Some(record) = record {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        match record.map_or(MsgKind::Error, |r| r.kind) {
            MsgKind::Error => script.fire_event("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]),
            MsgKind::Info => script.fire_event("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)]),
            MsgKind::Chat => super::chat::system_line(script, &self.shared, text),
        }
        script.signal_point(self);
    }

    fn trade_signals(
        &mut self,
        mut script: Option<&mut UiScript>,
        signals: impl IntoIterator<Item = Signal>,
    ) {
        for signal in signals {
            if matches!(signal, Signal::Unaccept) {
                self.trade_send(ClientCommand::UnacceptTrade);
                continue;
            }
            let Some(ui) = script.as_deref_mut() else {
                continue;
            };
            match signal {
                Signal::Accept(ours, theirs) => {
                    ui.fire_event(
                        "TRADE_ACCEPT_UPDATE",
                        vec![
                            ScriptValue::Int(i64::from(ours)),
                            ScriptValue::Int(i64::from(theirs)),
                        ],
                    );
                    ui.signal_point(self);
                }
                Signal::Invalidate(slot) => {
                    ui.invalidate_trade_slot(slot);
                    self.inventory_sync_locks(ui);
                    ui.signal_point(self);
                }
                Signal::TargetItem(slot) => {
                    self.trade_update(ui, "TRADE_TARGET_ITEM_CHANGED", slot)
                }
                Signal::OwnEnchant => {
                    self.trade_update(ui, "TRADE_PLAYER_ITEM_CHANGED", ENCHANT_SLOT)
                }
                Signal::PlayerMoney => {
                    self.trade_signal(ui, "PLAYER_TRADE_MONEY");
                    self.trade_signal(ui, "PLAYER_MONEY");
                }
                Signal::TargetMoney => self.trade_signal(ui, "TRADE_MONEY_CHANGED"),
                Signal::Unaccept => {}
            }
        }
    }

    pub(super) fn trade_purse_changed(&mut self, script: Option<&mut UiScript>) {
        if let Some(ui) = script {
            self.trade_signal(ui, "PLAYER_MONEY");
        }
        let mut s = self.shared.borrow_mut();
        let Some(copper) = player_fields(&s).and_then(|p| p.player_money()) else {
            return;
        };
        if s.trade.own.gold > copper {
            let commands = s.commands.clone();
            s.trade.own.gold = copper;
            s.trade
                .send_edit(&commands, ClientCommand::SetTradeGold { copper });
        }
    }

    fn trade_enchant(&mut self, script: &mut UiScript, check: bool) {
        let (id, commit, existing) = {
            let s = self.shared.borrow();
            let Some(item) = s.trade.remote.slots[ENCHANT_SLOT] else {
                return;
            };
            if !s.spell_state.targeting.wants_item() {
                return;
            }
            let Some((id, commit, _)) = s.spell_state.targeting.pending() else {
                return;
            };
            (id, commit, item.perm_enchant)
        };
        if check {
            let Some(def) = self
                .catalogs
                .spells
                .as_ref()
                .and_then(|s| s.catalog.get(id))
            else {
                return;
            };
            if let Some(enchants) = &self.catalogs.inventory.enchants {
                let replacement =
                    def.effects
                        .iter()
                        .zip(def.effect_misc_value)
                        .find_map(|(&effect, id)| {
                            let new = u32::try_from(id).ok()?;
                            (effect == benilla_formats::SPELL_EFFECT_ENCHANT_ITEM
                                && new != 0
                                && enchants.has_row(new))
                            .then_some(new)
                        });
                if let Some(new) =
                    replacement.filter(|_| existing != 0 && enchants.has_row(existing))
                {
                    script.signal_trade_replace_enchant(
                        enchants.name(existing).unwrap_or_default().to_string(),
                        enchants.name(new).unwrap_or_default().to_string(),
                    );
                    script.signal_point(self);
                    return;
                }
            }
        }
        let mut mark = {
            let mut s = self.shared.borrow_mut();
            let mark = s.spell_state.effect_mark();
            s.spell_state.bind_record_target(
                id,
                commit,
                UseItemTarget::TradeItem(ENCHANT_SLOT as u8),
            );
            mark
        };
        self.run_cast_stage(
            script,
            Some(CastStage::CursorSend {
                reread_word: true,
                now: Instant::now(),
            }),
            &mut mark,
            true,
        );
        {
            let mut s = self.shared.borrow_mut();
            let commands = s.commands.clone();
            s.spell_state.cancel(false, false, 0x17, &commands);
        }
        self.flush_spell_since(script, &mut mark);
    }

    /// Worldport and ReloadUI close the remaining interaction after listeners.
    pub(super) fn trade_world_leave(&mut self, script: Option<&mut UiScript>) {
        let latched = {
            let s = self.shared.borrow();
            s.trade
                .partner_cell()
                .is_some_and(|partner| s.interaction_guid == Some(partner))
        };
        if latched {
            match script {
                Some(ui) => self.dispatch_interaction_here(ui),
                None => self.npc_dispatch_without_vm(),
            }
        }
    }

    pub(super) fn trade_world_enter(&mut self, script: &mut UiScript) {
        self.shared.borrow_mut().trade.reset_tables();
        script.reset_trade_tables();
    }
}

fn unknown_object(ui: &UiScript) -> String {
    ui.lua()
        .globals()
        .get::<String>("UNKNOWNOBJECT")
        .unwrap_or_default()
}

fn status_line(status: TradeStatus) -> Option<&'static str> {
    use TradeStatus as T;
    Some(match status {
        T::Canceled => "ERR_TRADE_CANCELLED",
        T::NoTarget => "ERR_GENERIC_NO_TARGET",
        T::Complete => "ERR_TRADE_COMPLETE",
        T::TargetTooFar => "ERR_TRADE_TOO_FAR",
        T::WrongFaction => "ERR_PLAYER_WRONG_FACTION",
        T::YouStunned => "ERR_GENERIC_STUNNED",
        T::TargetStunned => "ERR_TARGET_STUNNED",
        T::YouDead => "ERR_PLAYER_DEAD",
        T::TargetDead => "ERR_TRADE_TARGET_DEAD",
        T::YouLogout => "ERR_LOGGING_OUT",
        T::TargetLogout => "ERR_TARGET_LOGGING_OUT",
        T::TrialAccount => "ERR_RESTRICTED_ACCOUNT",
        _ => return None,
    })
}

fn close_error(result: u32, side: bool) -> Option<&'static str> {
    Some(match (result, side) {
        (4, false) => "ERR_TRADE_TARGET_BAG_FULL",
        (4, true) => "ERR_TRADE_BAG_FULL",
        (0x11, false) => "ERR_TRADE_MAX_COUNT_EXCEEDED",
        (0x11, true) => "ERR_TRADE_TARGET_MAX_COUNT_EXCEEDED",
        (0x1c, false) => "ERR_SPELL_FAILED_REAGENTS_GENERIC",
        (0x1c, true) => return None,
        (result, _) => super::inventory::equip_error::inventory_result_key(result)?,
    })
}
