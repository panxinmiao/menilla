//! The real in-flight, channel and precast words; effects keep source order.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use crossbeam_channel::Sender;
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};
use std::{
    collections::{HashMap, VecDeque},
    time::Instant,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CastBarEdge {
    Start { spell_id: u32, cast_time_ms: u32 },
    Stop,
    Failed,
    Interrupted,
    Delayed { delay_ms: u32 },
    ChannelStart { spell_id: u32, duration_ms: u32 },
    ChannelUpdate { remaining_ms: u32 },
}
#[derive(Clone, Debug)]
pub(crate) enum SpellEffect {
    Bar(CastBarEdge),
    Changed,
    AutoRepeat(bool),
    Refused {
        spell_id: u32,
        reason: u8,
        arg: Option<u32>,
    },
    ServerRefusalTail {
        spell_id: u32,
        reason: u8,
        arg: Option<u32>,
    },
    Line(validator::RefusalLine),
    Tutorial(u32),
    ProfessionOpen(u32),
    TradeSkillDisarm,
    TradeSkillGo { spell_id: u32, at: Instant },
    PrecastStart {
        unit: u64,
        spell_id: u32,
    },
    PrecastEnd {
        unit: u64,
        spell_id: u32,
        tail: bool,
    },
    /// Source cancel_reaping's UnitEdit::AbortCasting, distinct from GO's
    /// logical PrecastEnd which must not prematurely stop a visual channel.
    AbortCasting {
        unit: u64,
        spell_id: u32,
    },
    Go {
        caster: u64,
        spell_id: u32,
        target: Option<u64>,
    },
    Chain(u32),
    Boundary(&'static str),
    SendFailed(&'static str),
}
#[derive(Clone, Debug)]
pub(crate) struct CastSend {
    pub spell_id: u32,
    pub commit: CastCommit,
    pub packet: ClientCommand,
}
#[derive(Clone, Copy)]
pub(crate) enum Held {
    Strike,
    Cast {
        item_flags: Option<u32>,
        item: Option<u64>,
    },
}
#[derive(Clone, Copy)]
pub(crate) struct Precast {
    pub spell_id: u32,
    pub ranged: bool,
    pub interrupt_flags: u32,
    pub busy: bool,
}
pub(crate) struct SpellState {
    pub pending: PendingCast,
    pub queued: QueuedMeleeSpell,
    pub targeting: SpellTargeting,
    pub channel: ActiveChannel,
    pub auto_repeat: AutoRepeatActive,
    pub cooldowns: Cooldowns,
    pub pet_cooldowns: Cooldowns,
    pub modifiers: SpellModifiers,
    pub precasts: HashMap<u64, Precast>,
    effects: VecDeque<(u64, SpellEffect)>,
    pub pet_guid: u64,
}
impl Default for SpellState {
    fn default() -> Self {
        Self {
            pending: Default::default(),
            queued: Default::default(),
            targeting: Default::default(),
            channel: Default::default(),
            auto_repeat: Default::default(),
            cooldowns: Default::default(),
            pet_cooldowns: Cooldowns::pet(),
            modifiers: Default::default(),
            precasts: Default::default(),
            effects: Default::default(),
            pet_guid: 0,
        }
    }
}
impl SpellState {
    /// Source SpellStopCasting stops one thing, repeat first. Movement/jump
    /// never cancel an active targeting word and test InterruptFlags bit 0.
    pub(crate) fn self_cancel(
        &mut self,
        esc: bool,
        player: Option<u64>,
        catalog: Option<&benilla_formats::SpellCatalog>,
        commands: &Sender<ClientCommand>,
    ) {
        if esc && self.auto_repeat.0.is_some() {
            self.cancel_repeat_on(player, commands);
            return;
        }
        let Some(slot) = self.slot() else { return };
        if esc
            || !self.targeting.active()
                && catalog
                    .and_then(|c| c.get(slot.spell_id()))
                    .is_some_and(|d| d.interrupt_flags & 1 != 0)
        {
            self.cancel_reaping(false, true, 0x1c, catalog, player, commands);
        }
    }
    /// The source move channel leg runs after the cast-cancel listeners, and
    /// sends only; the server update, not the key, changes the channel word.
    pub(crate) fn cancel_channel_for_move(
        &mut self,
        mover_is_player: bool,
        catalog: Option<&benilla_formats::SpellCatalog>,
        commands: &Sender<ClientCommand>,
        now: Instant,
    ) {
        if !mover_is_player {
            return;
        }
        let Some(id) = self.channel.current(now) else {
            return;
        };
        if catalog
            .and_then(|c| c.get(id))
            .is_some_and(|d| d.channel_interrupt_flags & 8 != 0)
        {
            if commands
                .send(ClientCommand::CancelChannelling { spell_id: id })
                .is_err()
            {
                self.emit(SpellEffect::SendFailed("CancelChannelling"));
            }
        }
    }
    pub(crate) fn emit(&mut self, e: SpellEffect) {
        self.effects.push_back((super::super::group::stamp(), e));
    }
    pub(crate) fn take_effects(&mut self) -> Vec<(u64, SpellEffect)> {
        self.effects.drain(..).collect()
    }
    pub(crate) fn effect_mark(&self) -> u64 {
        super::super::group::stamp().wrapping_add(1)
    }
    pub(crate) fn take_effects_since(&mut self, mark: u64) -> Vec<(u64, SpellEffect)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.effects.len() {
            if self.effects[i].0 >= mark {
                out.push(self.effects.remove(i).unwrap());
            } else {
                i += 1;
            }
        }
        out
    }
    pub(crate) fn slot(&self) -> Option<Inflight> {
        inflight(&self.pending, &self.queued, &self.targeting)
    }
    pub(crate) fn push(&mut self, id: u32, held: Held) {
        let slot = self.slot();
        if slot.map(Inflight::spell_id) == Some(id) {
            return;
        }
        let strike = match slot {
            Some(Inflight::Strike(id)) => Some(id),
            _ => None,
        };
        match held {
            Held::Strike => self.queued.push(strike, Some(id)),
            Held::Cast { item_flags, item } => {
                self.queued.push(strike, None);
                self.pending.push_cast(id, item_flags, item);
            }
        }
        self.emit(SpellEffect::Changed);
    }
    pub(crate) fn pop(&mut self) {
        self.pop_slot(self.slot());
    }
    fn pop_slot(&mut self, slot: Option<Inflight>) {
        let Some(top) = slot else { return };
        match top {
            Inflight::Cast(id) => self.pending.clear_if(id),
            Inflight::Targeting(_) => self.targeting.leave_slot(),
            Inflight::Strike(_) => {}
        };
        self.queued.restore();
        self.emit(SpellEffect::Changed);
    }
    pub(crate) fn cancel(
        &mut self,
        failed: bool,
        send: bool,
        reason: u8,
        commands: &Sender<ClientCommand>,
    ) {
        let slot = self.slot();
        if self.targeting.active() {
            self.targeting.clear();
            self.emit(SpellEffect::Changed)
        } else if let (Some(top), true) = (slot, send) {
            if commands
                .send(ClientCommand::CancelCast {
                    spell_id: top.spell_id(),
                })
                .is_err()
            {
                self.emit(SpellEffect::SendFailed("CancelCast"));
            }
        }
        self.pop_slot(slot);
        if self.pending.take_caster_event() {
            self.emit(SpellEffect::Bar(if !failed {
                CastBarEdge::Stop
            } else if matches!(reason, 0x23 | 0x24) {
                CastBarEdge::Interrupted
            } else {
                CastBarEdge::Failed
            }));
        }
        if failed {
            self.emit(SpellEffect::TradeSkillDisarm);
        }
    }
    /// Source CancelCast's optional local abort tail. A normal report's cancel
    /// does not acquire this tail; its actual callers are self cancellation,
    /// StartMeleeAttack's ranged precast and inventory refusal/deactivation.
    pub(crate) fn cancel_reaping(
        &mut self,
        failed: bool,
        send: bool,
        reason: u8,
        catalog: Option<&benilla_formats::SpellCatalog>,
        player: Option<u64>,
        commands: &Sender<ClientCommand>,
    ) {
        let record = self.pending.record_spell();
        let caster = self.pending.caster_is_player();
        self.cancel(failed, send, reason, commands);
        let kept = catalog
            .and_then(|c| c.get(record))
            .is_some_and(|d| d.attributes_ex & 4 != 0);
        if let Some(unit) = player.filter(|_| caster && !kept && record != 0) {
            self.emit(SpellEffect::AbortCasting {
                unit,
                spell_id: record,
            });
        }
    }
    pub(crate) fn report_line(&mut self, id: u32, reason: u8, arg: Option<u32>) {
        if reason == 0x2f {
            self.emit(SpellEffect::Tutorial(
                super::super::tutorial::id::AMMUNITION,
            ));
        }
        self.emit(SpellEffect::Refused {
            spell_id: id,
            reason,
            arg,
        });
    }
    pub(crate) fn report_tail(
        &mut self,
        id: u32,
        reason: u8,
        from_server: bool,
        reaches: bool,
        commands: &Sender<ClientCommand>,
    ) {
        if !reaches {
            return;
        }
        match self.slot() {
            Some(s) if s.spell_id() == id => self.cancel(true, !from_server, reason, commands),
            Some(_) => {}
            None if reason == 0x61 => {}
            None => self.emit(SpellEffect::Bar(if matches!(reason, 0x23 | 0x24) {
                CastBarEdge::Interrupted
            } else {
                CastBarEdge::Failed
            })),
        }
    }
    pub(crate) fn stop_targeting(&mut self, commands: &Sender<ClientCommand>) -> bool {
        if !self.targeting.active() {
            return false;
        }
        self.cancel(true, true, 0x1c, commands);
        true
    }
    pub(crate) fn cancel_repeat(&mut self, commands: &Sender<ClientCommand>) {
        self.cancel_repeat_on(None, commands);
    }
    pub(crate) fn cancel_repeat_on(
        &mut self,
        player: Option<u64>,
        commands: &Sender<ClientCommand>,
    ) {
        if let Some(id) = self.auto_repeat.0 {
            if commands.send(ClientCommand::CancelAutoRepeat).is_err() {
                self.emit(SpellEffect::SendFailed("CancelAutoRepeat"));
            }
            if let Some(player) = player {
                self.end_precast(player, Some(id));
            }
            if self.slot().map(Inflight::spell_id) == Some(id) {
                self.pop();
            }
            self.auto_repeat.0 = None;
            self.emit(SpellEffect::AutoRepeat(false));
        }
    }
    pub(crate) fn view(
        &self,
        objects: &ObjectWorld,
        attacking: bool,
    ) -> benilla_ui::script::CastView {
        let item = match self.slot() {
            Some(Inflight::Targeting(_)) => self.targeting.in_slot_item(),
            Some(Inflight::Cast(_)) => self.pending.item(),
            _ => None,
        }
        .and_then(|g| objects.object(g))
        .filter(|o| o.fields.is_item())
        .and_then(|o| o.fields.object_entry());
        benilla_ui::script::CastView {
            slot: self.slot().map(Inflight::spell_id),
            targeting: self.targeting.spell(),
            auto_repeat: self.auto_repeat.0,
            attacking,
            form: objects
                .active_player()
                .and_then(|g| objects.object(g))
                .map_or(0, |o| o.fields.unit_shapeshift_form()),
            item,
        }
    }
    pub(crate) fn notice(&mut self, n: &ObjectNotice) {
        if let ObjectNotice::Allocated(g) | ObjectNotice::Destroyed(g) | ObjectNotice::Released(g) =
            n
        {
            self.precasts.remove(g);
        }
    }
    pub(crate) fn world_load(&mut self) {
        self.cooldowns.free_all();
        self.pet_cooldowns.free_all();
        self.precasts.clear();
    }
    pub(crate) fn session_end(&mut self) {
        self.cooldowns.clear_session();
        self.pet_cooldowns.clear_session();
        self.precasts.clear();
        self.channel = ActiveChannel::default();
    }
    /// Merge both source write/signal logs on their shared stamp clock. A lane
    /// can consume a write and return no signal: that is progress, not the end
    /// of the other lane. Replaying just the oldest entry also prevents a later
    /// signal from jumping over the other list's earlier write or signal.
    pub(crate) fn next_cooldown_signal(
        &mut self,
        until: lanes::Until,
    ) -> Option<(lanes::Stamp, Signal)> {
        self.cooldowns.rewind();
        self.pet_cooldowns.rewind();
        loop {
            let p = self.cooldowns.lane_head().filter(|s| until.admits(*s));
            let q = self.pet_cooldowns.lane_head().filter(|s| until.admits(*s));
            let player = p.is_some() && (q.is_none() || p <= q);
            let at = if player { p } else { q }?;
            let one = lanes::Until::through(at.0);
            let next = if player {
                self.cooldowns.replay(one)
            } else {
                self.pet_cooldowns.replay(one)
            };
            if next.is_some() {
                return next;
            }
        }
    }
    pub(crate) fn connected(&mut self) {
        self.modifiers.clear();
        self.targeting.clear();
        self.pending.clear_slot();
        self.queued = QueuedMeleeSpell::default();
        self.auto_repeat.0 = None;
    }
    pub(crate) fn set_precast(
        &mut self,
        unit: u64,
        id: u32,
        d: Option<&benilla_formats::SpellDisplay>,
    ) {
        self.precasts.insert(
            unit,
            Precast {
                spell_id: id,
                ranged: d.is_some_and(|d| d.ranged_attack()),
                interrupt_flags: d.map_or(0, |d| d.interrupt_flags),
                busy: true,
            },
        );
        self.emit(SpellEffect::PrecastStart { unit, spell_id: id });
    }
    pub(crate) fn end_precast(&mut self, unit: u64, id: Option<u32>) {
        self.end_precast_tail(unit, id, true);
    }
    pub(crate) fn end_precast_tail(&mut self, unit: u64, id: Option<u32>, tail: bool) {
        let matches = self
            .precasts
            .get(&unit)
            .is_some_and(|p| id.is_none_or(|id| p.spell_id == id));
        if matches {
            let p = self.precasts.remove(&unit).unwrap();
            self.emit(SpellEffect::PrecastEnd {
                unit,
                spell_id: p.spell_id,
                tail,
            });
        } else if id.is_none() && !self.precasts.contains_key(&unit) {
            // End with the unit's own +0xc8c matches its empty value too.
            self.emit(SpellEffect::PrecastEnd {
                unit,
                spell_id: 0,
                tail,
            });
        }
    }
}
/// The selection/attack seam borrows the same real precast and cast slots.
pub(crate) struct AttackCast<'a> {
    pub state: &'a mut SpellState,
    pub commands: &'a Sender<ClientCommand>,
    pub self_guid: Option<u64>,
    pub catalog: Option<&'a benilla_formats::SpellCatalog>,
}
impl super::super::attack::AttackCast for AttackCast<'_> {
    fn precast(&self, unit: u64) -> super::super::attack::CastRead {
        super::super::attack::CastRead::Known(self.state.precasts.get(&unit).map(|p| {
            super::super::attack::PrecastFacts {
                ranged: p.ranged,
                interrupt_flags: p.interrupt_flags,
            }
        }))
    }
    fn cancel_ranged_precast(&mut self, unit: u64) -> bool {
        self.state
            .cancel_reaping(false, true, 0x1c, self.catalog, Some(unit), self.commands);
        true
    }
    fn cancel_queued_slot(&mut self, _: u64) -> Option<bool> {
        let strike = matches!(self.state.slot(), Some(Inflight::Strike(_)));
        if strike {
            self.state.cancel(false, true, 0x1c, self.commands);
        }
        Some(strike)
    }
    fn cancel_queued_save(&mut self) -> bool {
        if let Some(id) = self.state.queued.take_save() {
            let _ = self
                .commands
                .send(ClientCommand::CancelCast { spell_id: id });
        }
        true
    }
    fn end_precast_busy(&mut self, unit: u64) -> bool {
        if let Some(p) = self.state.precasts.get_mut(&unit) {
            p.busy = false;
        }
        true
    }
    fn cancel_auto_repeat(&mut self, _: u64, _: &Sender<ClientCommand>) -> bool {
        self.state.cancel_repeat_on(self.self_guid, self.commands);
        true
    }
}
