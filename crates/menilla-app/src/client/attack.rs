//! Pinned631 melee attack words and the selection's source attack seam.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod cast;
use super::tutorial::LowVitals;
use benilla_protocol::{AttackSwingError, ObjectFields, SessionEvent};
pub(crate) use cast::{AttackCast, CastRead, PrecastFacts, UnboundCast};
use crossbeam_channel::Sender;
use menilla_session::{
    ClientCommand,
    world::{ObjectNotice, ObjectWorld},
};
use std::{collections::HashMap, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Engaged(pub(crate) u64);

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AttackStopInFlight(Option<u64>);
impl AttackStopInFlight {
    pub(crate) fn of(&self, unit: u64) -> bool {
        self.0 == Some(unit)
    }
    fn set(&mut self, unit: u64) {
        self.0 = Some(unit);
    }
    pub(crate) fn clear(&mut self, unit: u64) {
        if self.of(unit) {
            self.0 = None;
        }
    }
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PetAttackLatch(pub(crate) Option<u64>);
impl PetAttackLatch {
    pub(crate) fn up(&self) -> bool {
        self.0.is_some()
    }
}

/// GUID keys stand for the actual ObjectWorld lifetime; Allocated/Destroyed
/// clear the corresponding words. A release leaves the original real Entity
/// engaged while a reactivation creates a fresh Entity without that component.
#[derive(Default)]
pub(crate) struct AttackState {
    attacks: HashMap<u64, Engaged>,
    pub(crate) stop_word: AttackStopInFlight,
    pub(crate) pet_latch: PetAttackLatch,
    pet_bar_guid: u64,
    swing_refusal: Option<(&'static str, Duration)>,
}
impl AttackState {
    pub(crate) fn attack_target(&self, unit: u64) -> Option<u64> {
        self.attacks.get(&unit).map(|held| held.0)
    }
    pub(crate) fn engaged(&self, unit: u64) -> bool {
        self.attacks.contains_key(&unit)
    }
    pub(crate) fn notice(&mut self, notice: &ObjectNotice) {
        if let ObjectNotice::Allocated(unit)
        | ObjectNotice::Reactivated(unit)
        | ObjectNotice::Destroyed(unit) = notice
        {
            self.died(*unit);
        }
    }
    /// Actual source Died/StopAttack, not a guessed absent-health test.
    pub(crate) fn died(&mut self, unit: u64) {
        self.attacks.remove(&unit);
        self.stop_word.clear(unit);
    }
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
    /// Object-manager sweep destroys unit words, but the process pet-bar latch
    /// survives until its own world-enter/session-end reset or PetSpells change.
    pub(crate) fn clear_units(&mut self) {
        self.attacks.clear();
        self.stop_word = AttackStopInFlight::default();
        self.swing_refusal = None;
    }
    /// The PetBar owner calls this on the actual SMSG_PET_SPELLS guid store.
    /// Same-pet re-sends keep the latch, a changed guid (zero included) lowers it.
    pub(crate) fn pet_guid(&mut self, guid: u64) {
        if self.pet_bar_guid != guid {
            self.pet_latch.0 = None;
        }
        self.pet_bar_guid = guid;
    }
    /// The two repeating refusals are due now, then every four seconds
    /// while the active player still has an attack target (0x5ec950).
    pub(crate) fn refusal_tick(&mut self, engaged: bool, now: Duration) -> Option<&'static str> {
        let (key, due) = self.swing_refusal?;
        if !engaged || now < due {
            return None;
        }
        self.swing_refusal = Some((key, now + Duration::from_secs(4)));
        Some(key)
    }

    /// Source handlers update only held attackers. A stop flushes pending swing
    /// feedback before its active-player combat edge, through explicit debts.
    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        objects: &ObjectWorld,
        now: Duration,
        mut emit: impl FnMut(AttackDebt),
    ) -> bool {
        match *event {
            SessionEvent::AttackStart { attacker, victim } => {
                if objects.object(attacker).is_some() {
                    self.attacks.insert(attacker, Engaged(victim));
                    emit(AttackDebt::AttackTargetChanged {
                        unit: attacker,
                        target: Some(victim),
                    });
                    if objects.self_guid() == Some(attacker) {
                        emit(AttackDebt::CombatEdge(true));
                    }
                }
            }
            SessionEvent::AttackStop { attacker, .. } => {
                if objects.object(attacker).is_some() {
                    self.died(attacker);
                    emit(AttackDebt::AttackTargetChanged {
                        unit: attacker,
                        target: None,
                    });
                    emit(AttackDebt::StopSwing { attacker });
                    if objects.self_guid() == Some(attacker) {
                        emit(AttackDebt::CombatEdge(false));
                    }
                }
            }
            SessionEvent::AttackSwingError(AttackSwingError::NotInRange) => {
                self.swing_refusal = Some(("ERR_BADATTACKPOS", now));
            }
            SessionEvent::AttackSwingError(AttackSwingError::BadFacing) => {
                self.swing_refusal = Some(("ERR_BADATTACKFACING", now));
            }
            SessionEvent::AttackSwingError(AttackSwingError::DeadOrUnattackable)
            | SessionEvent::CancelCombat => emit(AttackDebt::ServerStop),
            SessionEvent::FeignDeathResisted => emit(AttackDebt::Error("ERR_FEIGN_DEATH_RESISTED")),
            SessionEvent::AttackerState(swing)
                if objects.active_player() == Some(swing.attacker)
                    && objects.object(swing.victim).is_some() =>
            {
                self.swing_refusal = None;
                return false; // The combat lane still owns attack presentation.
            }
            _ => return false,
        }
        true
    }
}

#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StopTail {
    me: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartTarget {
    Unheld,
    Refused,
    Attackable,
}
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartHead {
    Go,
    Returned,
    Stop(StopTail),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastOperation {
    ReadStartHead,
    ReadStandGate,
    ReadStartTail,
    CancelRangedPrecast,
    CancelQueuedSlot,
    CancelQueuedSave,
    EndPrecastBusy,
    CancelAutoRepeat,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttackDebt {
    /// Engaged's actual store changed; the animation/ready-idle consumer must
    /// observe this source word rather than manufacture attack animation state.
    AttackTargetChanged {
        unit: u64,
        target: Option<u64>,
    },
    Tutorial(u32),
    CastUnbound {
        unit: Option<u64>,
        operation: CastOperation,
    },
    /// Real StandStateChange(0) was sent; source posture pass applies it locally.
    StandState {
        unit: u64,
        state: u8,
    },
    /// Source sheath request (state1, ceremony=false), after its swing send.
    SheathMelee {
        unit: u64,
    },
    StopSwing {
        attacker: u64,
    },
    ServerStop,
    Error(&'static str),
    /// The source chat/combat lane fires PLAYER_ENTER/LEAVE_COMBAT here.
    CombatEdge(bool),
    /// LootState/Items close owner is absent: do not invent its source GUID or
    /// send a guessed LootRelease. Selection must retain this unresolved leg.
    LootCloseUnbound {
        outgoing: u64,
    },
    SendFailed(&'static str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartGate {
    pacified: bool,
    control_lost: bool,
    pub(crate) seated: bool,
    pub(crate) stand_refused: bool,
    pub(crate) low: LowVitals,
}
impl StartGate {
    pub(crate) fn of(own: Option<&ObjectFields>, control_lost: bool) -> Self {
        Self {
            pacified: own.is_some_and(|f| f.unit_flags() & 0x0002_0000 != 0),
            control_lost,
            seated: own.is_some_and(|f| f.unit_stand_state() != 0),
            stand_refused: own.is_some_and(|f| {
                f.unit_mount_display_id() != 0
                    || f.unit_flags() & 0x0010_0000 != 0
                    || f.unit_is_dead()
                    || f.unit_dynflag_dead()
                    || f.unit_channel_spell() != 0
            }),
            low: LowVitals::of(own),
        }
    }
    pub(crate) fn refuses(self) -> bool {
        self.pacified || self.control_lost
    }
    pub(crate) fn has_control(self) -> bool {
        !self.control_lost
    }
}

/// Construct only for a single synchronous selection step. emit queues typed
/// debts, running no Lua under a borrowed canonical object/attack state. The
/// selection owner pays tutorials/cast signals before resuming the next step.
pub(crate) struct AttackSeam<'a> {
    pub(crate) state: &'a mut AttackState,
    pub(crate) objects: &'a ObjectWorld,
    pub(crate) commands: &'a Sender<ClientCommand>,
    pub(crate) casts: &'a mut dyn AttackCast,
    pub(crate) emit: &'a mut dyn FnMut(AttackDebt),
}
impl AttackSeam<'_> {
    fn me(&self) -> Option<u64> {
        self.objects
            .self_guid()
            .filter(|&guid| self.objects.object(guid).is_some())
    }
    fn own(&self) -> Option<&ObjectFields> {
        self.me()
            .and_then(|guid| self.objects.object(guid))
            .map(|record| &record.fields)
    }
    pub(crate) fn player_is_charmed(&self) -> bool {
        self.own().is_some_and(|f| f.unit_charmed_by().is_some())
    }
    pub(crate) fn close_loot_on(&mut self, outgoing: u64) {
        (self.emit)(AttackDebt::LootCloseUnbound { outgoing });
    }
    pub(crate) fn start_gate(&self) -> StartGate {
        StartGate::of(self.own(), self.objects.control_lost)
    }
    pub(crate) fn engaged(&self) -> bool {
        self.me().is_some_and(|me| self.state.engaged(me))
    }
    fn send(&mut self, command: ClientCommand, name: &'static str) {
        if self.commands.send(command).is_err() {
            (self.emit)(AttackDebt::SendFailed(name));
        }
    }
    fn missing(&mut self, unit: u64, operation: CastOperation) {
        (self.emit)(AttackDebt::CastUnbound {
            unit: Some(unit),
            operation,
        });
    }
    fn precast(&mut self, unit: u64, operation: CastOperation) -> Option<Option<PrecastFacts>> {
        match self.casts.precast(unit) {
            CastRead::Known(value) => Some(value),
            CastRead::Unbound => {
                self.missing(unit, operation);
                None
            }
        }
    }
    pub(crate) fn stop_head(&mut self) -> Option<StopTail> {
        let me = self.me().filter(|&me| self.state.engaged(me))?;
        for id in self.start_gate().low.tutorials() {
            (self.emit)(AttackDebt::Tutorial(id));
        }
        Some(StopTail { me })
    }
    /// Packet and stop word are certain even without CastCore. None means the
    /// queued-slot cancellation owner is missing, not "the slot was empty".
    pub(crate) fn stop_send(&mut self, tail: StopTail) -> Option<bool> {
        self.send(ClientCommand::AttackStop, "AttackStop");
        self.state.stop_word.set(tail.me);
        let result = self.casts.cancel_queued_slot(tail.me);
        if result.is_none() {
            self.missing(tail.me, CastOperation::CancelQueuedSlot);
        }
        result
    }
    pub(crate) fn stop_save(&mut self) {
        if !self.casts.cancel_queued_save() {
            let unit = self.me();
            (self.emit)(AttackDebt::CastUnbound {
                unit,
                operation: CastOperation::CancelQueuedSave,
            });
        }
    }
    pub(crate) fn start_head(&mut self, verdict: StartTarget) -> StartHead {
        self.start_head_with_control(verdict, self.objects.control_lost)
    }
    /// TryCast captures only OwnControlLost in its Attempt. The remaining
    /// StartGate descriptor facts are read at the post-send attack tail.
    pub(crate) fn start_head_with_control(
        &mut self,
        verdict: StartTarget,
        control_lost: bool,
    ) -> StartHead {
        let Some(me) = self.me() else {
            return StartHead::Returned;
        };
        let gate = StartGate::of(self.own(), control_lost);
        if gate.refuses() {
            return StartHead::Returned;
        }
        match verdict {
            StartTarget::Unheld => return StartHead::Returned,
            StartTarget::Refused => {
                return self
                    .stop_head()
                    .map_or(StartHead::Returned, StartHead::Stop);
            }
            StartTarget::Attackable => {}
        }
        let Some(precast) = self.precast(me, CastOperation::ReadStartHead) else {
            return StartHead::Returned;
        };
        if precast.is_some_and(|p| p.ranged) && !self.casts.cancel_ranged_precast(me) {
            self.missing(me, CastOperation::CancelRangedPrecast);
            return StartHead::Returned;
        }
        if gate.seated {
            let Some(precast) = self.precast(me, CastOperation::ReadStandGate) else {
                return StartHead::Returned;
            };
            if !gate.stand_refused && precast.is_none() {
                self.send(
                    ClientCommand::StandStateChange { state: 0 },
                    "StandStateChange",
                );
                (self.emit)(AttackDebt::StandState { unit: me, state: 0 });
            }
        }
        StartHead::Go
    }
    pub(crate) fn start_tail(&mut self, target: u64) {
        let Some(me) = self.me() else {
            return;
        };
        let Some(precast) = self.precast(me, CastOperation::ReadStartTail) else {
            return;
        };
        if precast.is_some_and(|p| p.interrupt_flags & 0x8 != 0) {
            return;
        }
        if !self.state.engaged(me) || self.state.stop_word.of(me) {
            self.send(ClientCommand::AttackSwing { guid: target }, "AttackSwing");
            self.state.attacks.insert(me, Engaged(target));
            (self.emit)(AttackDebt::AttackTargetChanged {
                unit: me,
                target: Some(target),
            });
        }
        (self.emit)(AttackDebt::SheathMelee { unit: me });
        if !self.casts.end_precast_busy(me) {
            self.missing(me, CastOperation::EndPrecastBusy);
        }
        if !self.casts.cancel_auto_repeat(me, self.commands) {
            self.missing(me, CastOperation::CancelAutoRepeat);
        }
    }
    pub(crate) fn start(&mut self, target: u64, verdict: StartTarget) -> Option<StopTail> {
        match self.start_head(verdict) {
            StartHead::Go => {
                self.start_tail(target);
                None
            }
            StartHead::Stop(stop) => Some(stop),
            StartHead::Returned => None,
        }
    }
    /// The possessed far-sight unit must really be ours. The source sends the
    /// latched bar GUID, then lowers its latch; caller owns PET_BAR_UPDATE.
    pub(crate) fn call_pet_off(&mut self) -> bool {
        let Some(guid) = self.own().and_then(ObjectFields::player_farsight) else {
            return false;
        };
        let unit = self.objects.object(guid).map(|record| &record.fields);
        if !super::relations::is_possessed_by(unit, self.objects.self_guid()) {
            return false;
        }
        let Some(pet_guid) = self.state.pet_latch.0.take() else {
            return false;
        };
        self.send(ClientCommand::PetStopAttack { pet_guid }, "PetStopAttack");
        true
    }
}

#[cfg(test)]
mod tests;
