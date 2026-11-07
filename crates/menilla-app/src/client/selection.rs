//! Source 63167449 SetSelection state/continuations over canonical objects.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    attack::{StartHead, StartTarget, StopTail},
    group::GroupAsOf,
    relations::{self, LiveRelations, RelUnit, Relations},
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::SeatedSelection;
use log::info;
use menilla_session::world::{ObjectRecord, ObjectWorld};
pub(crate) mod host;

pub(crate) mod by_name;
pub(crate) mod tab;
pub(crate) use tab::{TabHistory, TabProjection};

/// A presentation-independent identity of the currently held canonical object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObjectRef {
    pub(crate) guid: u64,
    pub(crate) allocation: u64,
}
impl ObjectRef {
    pub(crate) fn of(guid: u64, object: &ObjectRecord) -> Self {
        Self {
            guid,
            allocation: object.allocation,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) target: Option<ObjectRef>,
    pub(crate) guid: Option<u64>,
    pub(crate) lit: Option<ObjectRef>,
    pub(crate) last: Option<u64>,
}
impl Selection {
    pub(crate) fn seated(&self, objects: &ObjectWorld) -> Option<SeatedSelection> {
        let guid = self.guid?;
        let target = self
            .target
            .and_then(|object| {
                objects
                    .object(object.guid)
                    .filter(|record| record.allocation == object.allocation)
            })
            .and_then(|object| object.fields.unit_target())
            .unwrap_or(0);
        Some(SeatedSelection {
            guid,
            held: self.target.is_some(),
            target,
            target_held: target != 0
                && objects
                    .object(target)
                    .is_some_and(|object| object.is_unit()),
        })
    }
    pub(crate) fn object_held(&mut self, guid: u64, object: &ObjectRecord) {
        if self.guid == Some(guid) {
            self.target = Some(ObjectRef::of(guid, object));
            self.lit = None;
        }
    }
    /// Source release returns an owed teardown unless the real group facts keep
    /// this guid. The caller runs that teardown at the release's own packet place.
    pub(crate) fn unit_released(&mut self, guid: u64, member_or_pet: bool) -> bool {
        if self.guid != Some(guid) {
            return false;
        }
        if member_or_pet {
            self.target = None;
            self.lit = None;
            false
        } else {
            true
        }
    }
    pub(crate) fn clear_with_no_world(&mut self) {
        if self.guid.is_some() {
            self.last = self.guid;
        }
        self.target = None;
        self.guid = None;
        self.lit = None;
    }
}
/// Actual owning subsystem operations. No default implementation supplies a
/// fabricated attack latch, cursor state, loot receipt or successful cast.
pub(crate) trait SelectionSeam {
    fn player_is_charmed(&self) -> bool;
    fn engaged(&self) -> bool;
    fn close_loot_on(&mut self, outgoing: u64);
    fn stop_head(&mut self) -> Option<StopTail>;
    fn stop_send(&mut self, stop: StopTail) -> bool;
    fn stop_save(&mut self);
    fn call_pet_off(&mut self) -> bool;
    /// Source Some(Tutorials) branch, not whether its ladder emitted an event.
    fn selected_tutorial(&mut self, object: ObjectRef, guid: u64) -> bool;
    fn send_selection(&self, guid: u64);
    fn start(&mut self, guid: u64, verdict: StartTarget) -> Option<StopTail>;
    fn start_head(&mut self, verdict: StartTarget) -> StartHead;
    fn start_cast_head(&mut self, control_lost: bool) -> StartHead;
    fn start_tail(&mut self, guid: u64);
    /// The source active-cursor bind and early return; inactive returns false.
    fn bind_pending_cursor(&mut self, object: ObjectRef, guid: u64, may_cast: bool) -> bool;
    fn sound_unheld_selection(&mut self);
}
/// What one [`commit_owing`] did; `swung` means it ran the re-swing (`0x4938c8`), so a caller must not ask
/// again. StartAttack's own gate may have refused it (source StartGate), and the
/// caller's would refuse alike: `swung` says it was asked, not that `CMSG_ATTACKSWING` went out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CommitOutcome {
    pub(crate) changed: bool,
    pub(crate) swung: bool,
}

/// The rest of a selection's release (`0x493910`) once it signalled, with the pair zeroed
/// (`0x4939d3`): its `StopAttack` past its head (`0x493a08`), whose tutorials' listeners run
/// before its `CMSG_ATTACKSTOP` and whose next-swing cancel's (`0x5ecb63` → `0x6e6f30`) before the
/// save's leg and the pet leg, or the pet leg called a possessed unit off (`0x493a18`), whose
/// `PET_BAR_UPDATE` (`0x4bd6b4`) listeners run before the store (`0x4936e2`) and the send
/// (`0x493871`), or a clear's send (`0x493a2a`).
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwedSend {
    to: OwedTo,
    pet: PetLeg,
    stop: Option<StopTail>,
}

/// What an [`OwedSend`] stores and sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwedTo {
    /// A switch to `guid`, whose object is `entity`.
    Select {
        entity: Option<ObjectRef>,
        guid: u64,
    },
    /// A clear, whose send names the selection as the listeners left it.
    Deselect,
}

/// The release's pet leg (`0x493a0f`-`0x493a18`), `0x5ee5a0` then `PetStopAttack 0x4bd650`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PetLeg {
    /// Still to run, behind the release's `StopAttack`.
    Owed,
    /// It called a possessed unit off: its `PET_BAR_UPDATE` is owed.
    CalledOff,
    /// It ran and called nothing off.
    Ran,
}

/// What a release owes once its `StopAttack`'s head ran (`stop`, when we attack): the rest of
/// the stop and then the pet leg, else the pet leg now, owing the store and the send of `to` when
/// it called a unit off. `None` when nothing signals, for the caller to pay `to` at once.
pub(crate) fn release_owing(
    seam: &mut dyn SelectionSeam,
    stop: Option<StopTail>,
    to: OwedTo,
) -> Option<OwedSend> {
    let pet = if stop.is_some() {
        PetLeg::Owed
    } else if seam.call_pet_off() {
        PetLeg::CalledOff
    } else {
        return None;
    };
    Some(OwedSend { to, pet, stop })
}

impl OwedSend {
    /// `to`, with nothing signalled ahead of it.
    pub(crate) fn now(to: OwedTo) -> Self {
        Self {
            to,
            pet: PetLeg::Ran,
            stop: None,
        }
    }

    /// The release's `StopAttack` past its head, for a caller that signals between its steps
    /// ([`dyn SelectionSeam::stop_send`]); `None` once taken, or when we were not
    /// attacking.
    pub(crate) fn take_stop(&mut self) -> Option<StopTail> {
        self.stop.take()
    }

    /// Run the pet leg if it waits: whether the release called a unit off, so its
    /// `PET_BAR_UPDATE` (`0x4bd6b4`) is owed.
    pub(crate) fn run_pet_leg(&mut self, seam: &mut dyn SelectionSeam) -> bool {
        if self.pet == PetLeg::Owed {
            self.pet = if seam.call_pet_off() {
                PetLeg::CalledOff
            } else {
                PetLeg::Ran
            };
        }
        self.pet == PetLeg::CalledOff
    }

    /// The stop's rest and the pet leg if they wait, then the store and the light (`0x4936e2`,
    /// `0x493701`), over whatever a listener selected, the lit unit's tutorial ladder
    /// (`0x493789`-`0x49383c`, [`super::tutorial::select_tutorial`]), and the send.
    pub(crate) fn pay(self, selection: &mut Selection, seam: &mut dyn SelectionSeam) {
        self.store(selection, seam).send(seam);
    }

    /// [`Self::pay`] up to its send: the ladder queued, and the send it owes past the ladder's
    /// listeners (`0x49388d`).
    pub(crate) fn store(
        mut self,
        selection: &mut Selection,
        seam: &mut dyn SelectionSeam,
    ) -> OwedWire {
        if let Some(stop) = self.take_stop() {
            seam.stop_send(stop);
            seam.stop_save();
        }
        self.run_pet_leg(seam);
        match self.to {
            OwedTo::Select { entity, guid } => {
                selection.target = entity;
                selection.guid = Some(guid);
                selection.lit = entity;
                let ladder = entity.is_some_and(|object| seam.selected_tutorial(object, guid));
                OwedWire { guid, ladder }
            }
            // The clear's send reads the selection as it stands (`0x493a49`-`0x493a4f`): a
            // listener's pick, or none.
            OwedTo::Deselect => OwedWire {
                guid: selection.guid.unwrap_or(0),
                ladder: false,
            },
        }
    }
}

/// `SetSelection`'s `CMSG_SET_SELECTION` (`0x493857`-`0x49388d`), owed past its tutorial
/// ladder's `TUTORIAL_TRIGGER` (`0x4937be`-`0x49383c`), whose listeners run first.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwedWire {
    guid: u64,
    ladder: bool,
}

impl OwedWire {
    /// Whether the store queued its unit's ladder, whose listeners run before the send.
    pub(crate) fn ladder(self) -> bool {
        self.ladder
    }

    /// The send.
    pub(crate) fn send(self, seam: &dyn SelectionSeam) {
        seam.send_selection(self.guid);
    }
}

/// What a [`commit_owing`] owes after its signals, for a caller that runs their listeners in place
/// first: the release's rest after its stop's report and its `PET_BAR_UPDATE`, or with no release
/// to signal the send after the ladder's `TUTORIAL_TRIGGER`, then the re-swing after
/// `PLAYER_TARGET_CHANGED`.
#[must_use]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Owed {
    pub(crate) send: Option<OwedSend>,
    pub(crate) wire: Option<OwedWire>,
    pub(crate) swing: Option<ReSwing>,
}

/// The re-swing a [`commit_owing`] owes (`0x4938a1`-`0x4938c8`), paid after `SetSelection`'s
/// `PLAYER_TARGET_CHANGED` (`0x49389c`), whose listeners run first.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReSwing {
    /// The guid the commit selected.
    guid: u64,
    /// What `StartAttack`'s target checks find of it (`0x5ecbe6`-`0x5ecc35`).
    verdict: StartTarget,
    self_guid: Option<u64>,
}

impl ReSwing {
    /// The re-swing: `StartAttack` at the selection as it stands now, since `0x4938c3` pushes the
    /// selection's address, `0xb4e2d8`, which a listener of the signal may have moved. Our own
    /// guid gets none (`0x4938ae`-`0x4938c1`), nothing selected finds no unit (`0x5ecbef`), and a
    /// unit a listener selected is judged `now`. The swing goes out despite the lock, the stop
    /// just set `[+0xc54]` (`0x5eccda`); a refused target stops again (`0x5ecc48`), its stop's
    /// rest owed past its tutorials' listeners.
    #[must_use]
    pub(crate) fn pay(
        self,
        selection: &Selection,
        seam: &mut dyn SelectionSeam,
        now: StartTarget,
    ) -> Option<StopTail> {
        let guid = selection.guid?;
        if self.self_guid == Some(guid) {
            return None;
        }
        let verdict = if guid == self.guid { self.verdict } else { now };
        seam.start(guid, verdict)
    }
}

/// Commit a target through `SetSelection` (`0x493540`). A switch while attacking is stop, select,
/// re-swing: StopAttack `0x5ecac0` (`0x493a08`) flags a stop in flight (`[player+0xc54]`),
/// `CMSG_SET_SELECTION` goes out (`0x493857`), then unless the new target is us `Attack 0x5ecb70`
/// swings past its already-attacking gate, or stops again if `new_attackable` is false
/// (`0x4938a1`, `0x5ecc48`).
/// `entity` is the guid's object, which the select lights (`0x493701`); with none the guid is
/// stored all the same (`0x4935c8` → `0x493605`), and neither `IsSelectable` nor the light runs.
/// Whether we are attacking is source Engaged as the queued unit edits leave it
/// ([`dyn SelectionSeam::engaged`]), which StartAttack's send sets locally
/// (`[+0xc48]`, `[+0xc50]` = 1, `0x5ecd51` → `0x47bf70`) and the stop's echo clears (`0x624e40`).
/// It owes what follows its signals ([`Owed`]), for a caller that runs their listeners in place
/// before paying it. `old_latches` is [`latches_on`] the selection as it stands, which a
/// selection made at another's signal finds to be that one's pick.
pub(crate) fn commit_owing(
    selection: &mut Selection,
    seam: &mut dyn SelectionSeam,
    entity: Option<ObjectRef>,
    guid: u64,
    target_store: Option<&ObjectFields>,
    self_guid: Option<u64>,
    new_attackable: bool,
    old_latches: bool,
) -> (CommitOutcome, Owed) {
    // `SelectTarget`'s charmed return (`0x49359c`) is ahead of everything, for every writer.
    if seam.player_is_charmed() {
        return Default::default();
    }
    // `IsSelectable`, before the dedup (`0x4935ec`–`0x4935f3`): a non-selectable unit is a complete
    // no-op that keeps the current target, for every selection writer.
    if !relations::is_selectable(target_store, self_guid) {
        return Default::default();
    }
    if selection.guid == Some(guid) {
        return Default::default(); // the setter's dedup
    }
    let old = selection.guid;
    let had_old = old.is_some();
    // The last-target stamp (`0x49361d`-`0x493628`), past the two early outs.
    selection.last = selection.guid;
    if let Some(old) = selection.guid {
        // The old target's teardown (`0x4936cc` → `0x493910`) closes its loot first.
        seam.close_loot_on(old);
    }
    // The latch's `0x60ecb0` leg, read before the store (`0x49367d`).
    let stop_and_repoint = seam.engaged() && had_old;
    // `0x493a08`: the real StopAttack, which also un-queues a next-swing strike (`0x6e6f30`): its
    // head here, its tutorials queued, and the rest owed behind their listeners.
    let stop = if stop_and_repoint {
        seam.stop_head()
    } else {
        None
    };
    // `0x493a0f`-`0x493a18`: the release calls a possessed unit off after its StopAttack, with the
    // pair zeroed (`0x4939d3`); the store and the send wait for the listeners of what either
    // signalled.
    let to = OwedTo::Select { entity, guid };
    let send = if had_old {
        release_owing(seam, stop, to)
    } else {
        None
    };
    // With no release to signal, the store and the ladder run now and the send waits for the
    // ladder's listeners.
    let wire = if send.is_some() {
        selection.target = None;
        selection.guid = None;
        selection.lit = None;
        None
    } else {
        let wire = OwedSend::now(to).store(selection, seam);
        if wire.ladder() {
            Some(wire)
        } else {
            wire.send(seam);
            None
        }
    };
    // The latch `[ebp-1]` was read before the store (`0x4936ac`); the rest of the test reads the
    // selection after the signal (`0x4938ae`).
    // `CanAttack` refuses the player itself (`0x4936a3`), whatever the writer knows of the rest.
    let latched = stop_and_repoint && old_latches && old != self_guid;
    let swung = latched && new_attackable && self_guid != Some(guid);
    let swing = latched.then_some(ReSwing {
        guid,
        verdict: match (entity, new_attackable) {
            (None, _) => StartTarget::Unheld,
            (Some(_), true) => StartTarget::Attackable,
            (Some(_), false) => StartTarget::Refused,
        },
        self_guid,
    });
    (
        CommitOutcome {
            changed: true,
            swung,
        },
        Owed { send, wire, swing },
    )
}

/// A swing a selecting verb owes after `SetSelection`'s `PLAYER_TARGET_CHANGED` (`0x49389c`),
/// whose listeners run first: the re-swing (`0x4938c8`), the assist tail's StartAttack at the
/// unit it selected (`0x489bfc`-`0x489c02`, a copy of that guid), when `assistAttack` is on then
/// (`0x489bd0`), or the rest of a StartAttack past its own select (`0x5eccaf` on).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DebtSwing {
    Again(ReSwing),
    Assist { guid: u64 },
    Tail { guid: u64 },
}

/// What a selecting verb owes after its signals, for its caller to pay once their listeners ran
/// ([`SelectCommit::owing`]): the send after the teardown's `PET_BAR_UPDATE`, or the rest of a
/// refused StartAttack's stop after its tutorials' (`0x5ecc48`), then the swings after
/// `PLAYER_TARGET_CHANGED`, in the order owed.
#[must_use]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectDebt {
    send: Option<OwedSend>,
    wire: Option<OwedWire>,
    stop: Option<StopTail>,
    swings: Vec<DebtSwing>,
}

impl From<Owed> for SelectDebt {
    fn from(owed: Owed) -> Self {
        Self {
            send: owed.send,
            wire: owed.wire,
            stop: None,
            swings: owed.swing.map(DebtSwing::Again).into_iter().collect(),
        }
    }
}

impl SelectDebt {
    /// The send owed after the teardown's signal.
    pub(crate) fn take_send(&mut self) -> Option<OwedSend> {
        self.send.take()
    }

    /// The send of a select with no release to signal, owed after its ladder's
    /// `TUTORIAL_TRIGGER` (`0x4937be`-`0x49383c`, `0x49388d`).
    pub(crate) fn take_wire(&mut self) -> Option<OwedWire> {
        self.wire.take()
    }

    /// A refused StartAttack's stop past its head (`0x5ecc48`), owed after its tutorials'
    /// signal, ahead of the swings still owed.
    pub(crate) fn take_stop(&mut self) -> Option<StopTail> {
        self.stop.take()
    }

    /// Whether swings are owed after the selection's signal.
    pub(crate) fn owes_swings(&self) -> bool {
        !self.swings.is_empty()
    }

    /// The debt of StartAttack's own select (`0x5eccaa`), then the rest of StartAttack at `guid`
    /// past it (`0x5eccaf` on), after the select's signals and its re-swing.
    pub(crate) fn then_tail(mut self, guid: u64) -> Self {
        self.swings.push(DebtSwing::Tail { guid });
        self
    }

    /// Pay all of it now, for an engine writer whose signals have no listeners to run first:
    /// nothing ran since its commit, so a re-swing finds the guid it stored.
    pub(crate) fn pay(self, selection: &mut Selection, seam: &mut dyn SelectionSeam) {
        if let Some(send) = self.send {
            send.pay(selection, seam);
        }
        if let Some(wire) = self.wire {
            wire.send(seam);
        }
        if let Some(stop) = self.stop {
            seam.stop_send(stop);
            seam.stop_save();
        }
        for swing in self.swings {
            match swing {
                DebtSwing::Again(owed) => {
                    if let Some(stop) = owed.pay(selection, seam, StartTarget::Unheld) {
                        seam.stop_send(stop);
                        seam.stop_save();
                    }
                }
                DebtSwing::Tail { guid } => seam.start_tail(guid),
                // The assist tail is a call's alone ([`SelectCommit::assist`]).
                DebtSwing::Assist { .. } => {}
            }
        }
    }
}

/// The canonical world and the exact relation/group/catalog audience at a call.
pub(crate) struct SelectAudience<'a> {
    pub(crate) relations: LiveRelations<'a>,
    pub(crate) group: Option<GroupAsOf<'a>>,
    pub(crate) creature_types: Option<&'a benilla_formats::CreatureTypeTable>,
}
impl SelectAudience<'_> {
    pub(crate) fn objects(&self) -> &ObjectWorld {
        self.relations.objects
    }
    pub(crate) fn object(&self, guid: u64) -> Option<ObjectRef> {
        Some(ObjectRef::of(guid, self.objects().object(guid)?))
    }
    pub(crate) fn held_unit(&self, guid: u64) -> Option<ObjectRef> {
        self.objects()
            .object(guid)
            .filter(|object| object.is_unit())
            .map(|object| ObjectRef::of(guid, object))
    }
    pub(crate) fn fields(&self, guid: u64) -> Option<&ObjectFields> {
        Some(&self.objects().object(guid)?.fields)
    }
    /// A press captures an allocated object, whose source store remains readable
    /// in the released pool. A destroyed/reused allocation cannot borrow a new store.
    pub(crate) fn fields_of(&self, object: ObjectRef) -> Option<&ObjectFields> {
        self.objects()
            .object(object.guid)
            .or_else(|| self.objects().released(object.guid))
            .filter(|record| record.allocation == object.allocation)
            .map(|record| &record.fields)
    }
    pub(crate) fn attackable_fields(&self, guid: u64, fields: &ObjectFields) -> bool {
        if !matches!(
            fields.object_type(),
            Some(
                benilla_protocol::messages::ObjectType::Unit
                    | benilla_protocol::messages::ObjectType::Player
            )
        ) {
            return false;
        }
        let unit = self.relations.unit_of(guid, fields);
        attack_target_valid(
            &self.relations.get(),
            self.relations.me().as_ref(),
            &unit,
            fields,
        )
    }
    pub(crate) fn position(&self, guid: u64) -> Option<[f32; 3]> {
        Some(self.objects().object(guid)?.pose()?.position)
    }
    pub(crate) fn member_or_pet(&self, guid: u64) -> bool {
        self.group.is_some_and(|group| {
            let fields = |guid| self.fields(guid);
            let me = self.relations.me_guid().map(|guid| (guid, fields(guid)));
            group.member_or_pet(guid, me, fields)
        })
    }
    pub(crate) fn attackable(&self, guid: u64) -> bool {
        self.relations
            .unit_and_store(guid)
            .is_some_and(|(unit, fields)| {
                attack_target_valid(
                    &self.relations.get(),
                    self.relations.me().as_ref(),
                    &unit,
                    fields,
                )
            })
    }
    pub(crate) fn latches_on(&self, old: Option<u64>) -> bool {
        old.is_some_and(|guid| self.attackable(guid))
    }
    pub(crate) fn start_target(&self, guid: u64) -> StartTarget {
        match self.held_unit(guid) {
            None => StartTarget::Unheld,
            Some(_) if self.attackable(guid) => StartTarget::Attackable,
            Some(_) => StartTarget::Refused,
        }
    }
}
/// Source scan::attack_target_valid, including the dead-looking flag exception.
pub(crate) fn attack_target_valid(
    rel: &Relations<'_>,
    me: Option<&RelUnit>,
    unit: &RelUnit,
    fields: &ObjectFields,
) -> bool {
    let alive = fields.unit_health().is_none_or(|health| health > 0)
        || fields.unit_dynamic_flags() & (1 << 5) != 0;
    alive && me.is_some_and(|me| rel.can_attack(me, unit))
}
#[derive(Default)]
struct Owing {
    on: bool,
    debt: SelectDebt,
}
/// One source selecting turn. Rebuild this borrow after each VM signal point so
/// its audience and CVar values are current before paying more debt.
pub(crate) struct SelectCommit<'a, 'b> {
    pub(crate) selection: &'a mut Selection,
    pub(crate) seam: &'a mut dyn SelectionSeam,
    pub(crate) audience: &'a SelectAudience<'b>,
    pub(crate) may_cast: bool,
    pub(crate) assist_attack: bool,
    owing: Owing,
}
impl<'a, 'b> SelectCommit<'a, 'b> {
    pub(crate) fn new(
        selection: &'a mut Selection,
        seam: &'a mut dyn SelectionSeam,
        audience: &'a SelectAudience<'b>,
        may_cast: bool,
        assist_attack: bool,
    ) -> Self {
        Self {
            selection,
            seam,
            audience,
            may_cast,
            assist_attack,
            owing: Owing::default(),
        }
    }
    pub(crate) fn owing(&mut self, f: impl FnOnce(&mut Self)) -> SelectDebt {
        debug_assert!(
            !self.owing.on,
            "a selecting verb owns its continuation bank"
        );
        self.owing.on = true;
        f(self);
        self.owing.on = false;
        std::mem::take(&mut self.owing.debt)
    }
    /// Owe what a commit owes while [`Self::owing`] runs; pay it now otherwise.
    pub(super) fn owe_all(&mut self, owed: Owed) {
        if let Some(send) = owed.send {
            self.owe_send(send);
        }
        if let Some(wire) = owed.wire {
            if self.owing.on {
                debug_assert!(self.owing.debt.wire.is_none(), "one selection per verb");
                self.owing.debt.wire = Some(wire);
            } else {
                wire.send(self.seam);
            }
        }
        if let Some(swing) = owed.swing {
            self.owe(DebtSwing::Again(swing));
        }
    }

    /// Owe a refused StartAttack's stop past its head while [`Self::owing`] runs; finish it now
    /// otherwise.
    fn owe_stop(&mut self, stop: StopTail) {
        if self.owing.on {
            debug_assert!(self.owing.debt.stop.is_none(), "one stop per payment");
            self.owing.debt.stop = Some(stop);
        } else {
            self.seam.stop_send(stop);
            self.seam.stop_save();
        }
    }

    /// Owe `send` while [`Self::owing`] runs; send it now otherwise.
    fn owe_send(&mut self, send: OwedSend) {
        if self.owing.on {
            debug_assert!(self.owing.debt.send.is_none(), "one selection per verb");
            self.owing.debt.send = Some(send);
        } else {
            self.pay_send(send);
        }
    }

    /// Owe `swing` while [`Self::owing`] runs; send it now otherwise.
    fn owe(&mut self, swing: DebtSwing) {
        if self.owing.on {
            self.owing.debt.swings.push(swing);
        } else {
            self.pay_one(swing);
        }
    }

    /// The rest of the teardown its signals held back: the pet leg if it still waits, then the
    /// store and the send ([`OwedSend::pay`]).
    pub(crate) fn pay_send(&mut self, send: OwedSend) {
        send.pay(self.selection, self.seam);
    }

    /// [`Self::pay_send`] up to its send, which waits for the ladder's listeners
    /// ([`OwedSend::store`]).
    pub(crate) fn store_send(&mut self, send: OwedSend) -> OwedWire {
        send.store(self.selection, self.seam)
    }

    /// A select's send past its ladder's listeners ([`OwedWire::send`]).
    pub(crate) fn send_wire(&self, wire: OwedWire) {
        wire.send(self.seam);
    }

    /// The teardown's pet leg, if it waits behind its stop
    /// ([`OwedSend::run_pet_leg`]): whether it called a unit off.
    pub(crate) fn run_pet_leg(&mut self, send: &mut OwedSend) -> bool {
        send.run_pet_leg(self.seam)
    }

    /// A StopAttack past its head, the teardown's or a refused StartAttack's
    /// ([`SelectionSeam::stop_send`]): whether its next-swing cancel ran.
    pub(crate) fn stop_send(&mut self, stop: StopTail) -> bool {
        self.seam.stop_send(stop)
    }

    /// That StopAttack's save leg ([`SelectionSeam::stop_save`]).
    pub(crate) fn stop_save(&mut self) {
        self.seam.stop_save();
    }

    /// Pay what `debt` still owes, in order, now that the signals' listeners have run, up to a
    /// payment whose own select moved the selection (StartAttack's, `0x5eccaa`) or whose refused
    /// target's stop ran its head (`0x5ecc48`): what that one owes, ahead of the rest, for the
    /// caller to run its signals' listeners first and pay again. A payment that moved nothing has
    /// nothing to signal, and what it owes is paid in place.
    pub(crate) fn pay(&mut self, debt: SelectDebt) -> SelectDebt {
        if let Some(send) = debt.send {
            self.pay_send(send);
        }
        if let Some(wire) = debt.wire {
            self.send_wire(wire);
        }
        if let Some(stop) = debt.stop {
            self.stop_send(stop);
            self.stop_save();
        }
        let mut swings: std::collections::VecDeque<DebtSwing> = debt.swings.into();
        while let Some(swing) = swings.pop_front() {
            let before = self.selection.guid;
            let mut owed = self.owing(|commit| commit.pay_one(swing));
            if owed.send.is_some()
                || owed.wire.is_some()
                || owed.stop.is_some()
                || self.selection.guid != before
            {
                owed.swings.extend(swings);
                return owed;
            }
            for swing in owed.swings.into_iter().rev() {
                swings.push_front(swing);
            }
        }
        SelectDebt::default()
    }

    /// Pay all of `debt` now, for a test's writer whose signals have no listeners to run first.
    #[cfg(test)]
    pub(crate) fn pay_now(&mut self, mut debt: SelectDebt) {
        while debt != SelectDebt::default() {
            debt = self.pay(debt);
        }
    }

    fn pay_one(&mut self, swing: DebtSwing) {
        match swing {
            DebtSwing::Again(owed) => {
                let now = self
                    .selection
                    .guid
                    .map_or(StartTarget::Unheld, |guid| self.start_target(guid));
                if let Some(stop) = owed.pay(self.selection, self.seam, now) {
                    self.owe_stop(stop);
                }
            }
            DebtSwing::Assist { guid } => {
                if self.assist_attack {
                    info!("assist: assistAttack is on -> opening the swing at {guid:#x}");
                    self.start_attack(guid);
                }
            }
            DebtSwing::Tail { guid } => self.seam.start_tail(guid),
        }
    }

    pub(crate) fn start_target(&self, guid: u64) -> StartTarget {
        self.audience.start_target(guid)
    }
    pub(crate) fn start_attack(&mut self, guid: u64) {
        let verdict = self.start_target(guid);
        match self.seam.start_head(verdict) {
            StartHead::Go => {}
            StartHead::Stop(stop) => return self.owe_stop(stop),
            StartHead::Returned => return,
        }
        if let Some(object) = self.audience.held_unit(guid) {
            self.commit(object, guid);
        }
        self.owe(DebtSwing::Tail { guid });
    }
    /// TryCast's post-send attack_tail uses the original argument, an already
    /// accepted Attackable verdict, and the attempt's captured OwnControlLost.
    /// The source start_attack_local does no selection of its own, including
    /// when the spell's on-self swap bound a different unit.
    pub(crate) fn start_cast_attack(&mut self, guid: u64, control_lost: bool) {
        match self.seam.start_cast_head(control_lost) {
            StartHead::Go => self.seam.start_tail(guid),
            StartHead::Stop(stop) => self.owe_stop(stop),
            StartHead::Returned => {}
        }
    }
    fn front_takes(&mut self, object: ObjectRef, guid: u64) -> bool {
        self.seam.player_is_charmed() || self.seam.bind_pending_cursor(object, guid, self.may_cast)
    }
    pub(crate) fn select(&mut self, guid: u64) -> bool {
        if self.audience.held_unit(guid).is_none() && !self.audience.member_or_pet(guid) {
            return false;
        }
        self.set(guid);
        true
    }
    pub(crate) fn set(&mut self, guid: u64) {
        match self.audience.object(guid) {
            Some(object) => self.commit(object, guid),
            None => self.commit_unheld(guid),
        }
    }
    fn commit_unheld(&mut self, guid: u64) {
        if self.seam.player_is_charmed() {
            return;
        }
        let old_latches = self.audience.latches_on(self.selection.guid);
        let (out, owed) = commit_owing(
            self.selection,
            self.seam,
            None,
            guid,
            None,
            self.audience.objects().active_player(),
            false,
            old_latches,
        );
        self.owe_all(owed);
        if out.changed {
            self.seam.sound_unheld_selection();
        }
    }
    pub(crate) fn commit(&mut self, object: ObjectRef, guid: u64) {
        if self.front_takes(object, guid) {
            return;
        }
        let attackable = self.audience.attackable(guid);
        let old_latches = self.audience.latches_on(self.selection.guid);
        let (_, owed) = commit_owing(
            self.selection,
            self.seam,
            Some(object),
            guid,
            self.audience.fields(guid),
            self.audience.objects().active_player(),
            attackable,
            old_latches,
        );
        self.owe_all(owed);
    }
    /// Source world-left select_past_cursor bypasses the script Target helper:
    /// it commits the press's object/guid, even if that unit has streamed out.
    pub(crate) fn click_unit(&mut self, object: ObjectRef, guid: u64) -> SelectDebt {
        self.owing(|commit| {
            let fields = commit.audience.fields_of(object);
            let attack =
                fields.is_some_and(|fields| commit.audience.attackable_fields(guid, fields));
            let old = commit.audience.latches_on(commit.selection.guid);
            let (_, owed) = commit_owing(
                commit.selection,
                commit.seam,
                Some(object),
                guid,
                fields,
                commit.audience.objects().active_player(),
                attack,
                old,
            );
            commit.owe_all(owed);
        })
    }
    pub(crate) fn clear(&mut self) {
        if let Some(send) = deselect_owing(self.selection, self.seam) {
            self.owe_send(send);
        }
    }
    pub(crate) fn tear_down(&mut self, guid: u64) {
        if self.selection.guid != Some(guid) {
            return;
        }
        if let Some(send) = clear_owing(self.selection, self.seam) {
            self.owe_send(send);
        }
    }
    /// Source OnDied's final selection leg, after its cancel listeners have run.
    /// The caller owns the earlier death/loot/cast/death-presentation legs.
    pub(crate) fn died_deselect(&mut self, guid: u64) -> SelectDebt {
        self.owing(|commit| {
            if commit.selection.guid == Some(guid) {
                commit.clear();
            }
        })
    }
    pub(crate) fn target_unit(&mut self, guid: u64) -> SelectDebt {
        self.owing(|commit| {
            commit.select(guid);
        })
    }
    pub(crate) fn clear_target(&mut self) -> SelectDebt {
        self.owing(|commit| commit.clear())
    }
    pub(crate) fn target_last_target(&mut self) -> SelectDebt {
        self.owing(|commit| match commit.selection.last {
            Some(guid) => {
                commit.select(guid);
            }
            None => commit.clear(),
        })
    }
    pub(crate) fn target_last_enemy(&mut self, last: Option<u64>) -> SelectDebt {
        self.owing(|commit| {
            if let Some(guid) = last {
                commit.select(guid);
            }
        })
    }
    pub(crate) fn target_by_name(
        &mut self,
        name: &str,
        exact: bool,
    ) -> Result<SelectDebt, &'static str> {
        let pick = by_name::resolve(
            self.audience,
            name,
            by_name::NameSearch::AnyUnit,
            benilla_ui::script::by_name::Filter::AcceptAll,
            if exact {
                benilla_ui::script::by_name::Match::ExactOnly
            } else {
                benilla_ui::script::by_name::Match::PrefixOk
            },
        )
        .ok_or_else(|| by_name::missing_line(name))?;
        Ok(self.owing(|commit| commit.set(pick.guid)))
    }
    pub(crate) fn assist(&mut self, basis: u64) -> SelectDebt {
        self.owing(|commit| {
            let Some(guid) = commit
                .audience
                .fields(basis)
                .and_then(|fields| fields.unit_target())
                .filter(|&guid| guid != 0)
            else {
                return;
            };
            commit.select(guid);
            commit.owe(DebtSwing::Assist { guid });
        })
    }
    pub(crate) fn target_nearest(
        &mut self,
        mode: benilla_ui::script::NearestMode,
        reverse: bool,
        now: f64,
        history: &mut TabHistory,
        range: f32,
        projection: Option<&dyn TabProjection>,
    ) -> SelectDebt {
        self.owing(|commit| tab::cycle(mode, reverse, now, history, range, projection, commit))
    }

    /// Source AttackPick::pick, before its listeners and the second resolve.
    /// The reaction keep test deliberately differs from the final CanAttack.
    pub(crate) fn pick_for_attack(
        &mut self,
        passed: Option<u64>,
        may_pick: bool,
        now: f64,
        history: &mut TabHistory,
        range: f32,
        projection: Option<&dyn TabProjection>,
    ) -> SelectDebt {
        let kept = passed.or(self.selection.guid).filter(|&guid| {
            if self.audience.objects().self_guid() == Some(guid) {
                return false;
            }
            self.audience.fields(guid).is_none_or(|fields| {
                self.audience.relations.me().is_none_or(|me| {
                    let unit = self.audience.relations.unit_of(guid, fields);
                    self.audience.relations.get().reaction(&me, &unit) < 4
                })
            })
        });
        if let Some(guid) = kept {
            self.owing(|commit| {
                let object = commit.audience.object(guid);
                if object.is_some_and(|object| commit.front_takes(object, guid)) {
                    return;
                }
                let attackable = commit.audience.attackable(guid);
                let old = commit.audience.latches_on(commit.selection.guid);
                let (_, owed) = commit_owing(
                    commit.selection,
                    commit.seam,
                    object,
                    guid,
                    commit.audience.fields(guid),
                    commit.audience.objects().self_guid(),
                    attackable,
                    old,
                );
                commit.owe_all(owed);
            })
        } else if may_pick {
            self.target_nearest(
                benilla_ui::script::NearestMode::Enemy,
                false,
                now,
                history,
                range,
                projection,
            )
        } else {
            SelectDebt::default()
        }
    }
}

/// Source AttackPick::settle: read the selection again after all pick listeners.
pub(crate) fn settle_attack(
    selection: &Selection,
    audience: &SelectAudience<'_>,
) -> Result<Option<u64>, &'static str> {
    let guid = selection.guid.ok_or("ERR_NO_ATTACK_TARGET")?;
    let Some(fields) = audience.fields(guid) else {
        return Ok(None);
    };
    let unit = audience.relations.unit_of(guid, fields);
    if !attack_target_valid(
        &audience.relations.get(),
        audience.relations.me().as_ref(),
        &unit,
        fields,
    ) {
        return Err("ERR_INVALID_ATTACK_TARGET");
    }
    Ok(Some(guid))
}

pub(crate) fn deselect_owing(
    selection: &mut Selection,
    seam: &mut dyn SelectionSeam,
) -> Option<OwedSend> {
    // Charmed returns before the guid test (`0x49359c`), so a deselect is refused too.
    if seam.player_is_charmed() {
        return None;
    }
    if selection.guid.is_some() {
        selection.last = selection.guid;
    }
    clear_owing(selection, seam)
}

pub(crate) fn clear_owing(
    selection: &mut Selection,
    seam: &mut dyn SelectionSeam,
) -> Option<OwedSend> {
    let old = selection.guid.take()?;
    selection.target = None;
    selection.lit = None;
    // The teardown `0x493910` closes the old target's loot, then stops our attack
    // (`0x493a08 call 0x5ecac0`, which also un-queues an on-next-swing strike and reports its
    // stop), calls a possessed unit off (`0x493a0f`-`0x493a18`), then sends (`0x493a2a`).
    seam.close_loot_on(old);
    let stop = seam.stop_head();
    let owed = release_owing(seam, stop, OwedTo::Deselect);
    if owed.is_none() {
        seam.send_selection(0);
    }
    owed
}

/// Source LastEnemy memory, never cleared when its remembered guid streams out.
/// Its source documented frame sampling deviation is preserved, including the
/// one retry when CanAttack rises under the standing lit selection.
#[derive(Default)]
pub(crate) struct LastEnemy {
    pub(crate) guid: Option<u64>,
    watch: StampWatch,
}
#[derive(Clone, Copy, Default)]
struct StampWatch {
    object: Option<(ObjectRef, u64)>,
    attackable: bool,
}
impl LastEnemy {
    pub(crate) fn sample(&mut self, selection: &Selection, audience: &SelectAudience<'_>) {
        let Some(object) = selection.lit.zip(selection.guid) else {
            self.watch = StampWatch::default();
            return;
        };
        let (identity, guid) = object;
        let store = audience
            .objects()
            .object(identity.guid)
            .filter(|record| record.allocation == identity.allocation)
            .map(|record| &record.fields);
        let attackable = (|| {
            let (me, unit) = (
                audience.relations.me()?,
                audience.relations.unit_of(guid, store?),
            );
            Some(audience.relations.get().can_attack(&me, &unit))
        })() == Some(true);
        let seen = self.watch;
        self.watch = StampWatch {
            object: Some(object),
            attackable,
        };
        let due = seen.object != Some(object) || !seen.attackable;
        if !(attackable && due) {
            return;
        }
        let Some(me) = audience
            .relations
            .me()
            .and_then(|unit| audience.fields(unit.guid))
        else {
            return;
        };
        if me.is_dead_or_ghost() || me.unit_mount_display_id() != 0 {
            return;
        }
        if store.is_some_and(|fields| !fields.unit_is_dead() || fields.unit_dynflag_dead()) {
            self.guid = Some(guid);
        }
    }
}

#[cfg(test)]
mod tests;
