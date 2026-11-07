//! Adapted pinned631 spell globals. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::SpellTargeting;
use benilla_protocol::messages::ITEM_FLAG_PLAYERCAST;
use std::time::{Duration, Instant};
#[derive(Default)]
pub(crate) struct PendingCast {
    slot: Option<PendingCastState>,
    caster_is_player: bool,
    record_spell: u32,
    record_target: Option<u64>,
    /// The bits a bind that left the word standing or-ed into the record's mask (`0xceac5c`,
    /// `0x6e5e13`, `0x6e5fc7`), which the send writes beside the last bind's (`0x7e4e10`).
    record_mask: u16,
    /// The record's source (`0xceac48 + 0x00`) when it is an item, which the item's deactivate
    /// compares ([`Self::record_item`]).
    record_item: Option<u64>,
    /// The record as `SendCast` sends it ([`Self::record_send`]).
    record_send: Option<super::CastSend>,
    /// How many fills the record has had ([`Self::fills`]).
    fills: u32,
}

struct PendingCastState {
    spell_id: u32,
    /// The guid of the item the cast came from (`0xcecab0`), `None` for a spell's own cast.
    item: Option<u64>,
}

impl PendingCast {
    /// A cast is outstanding: the next press meets `0x6e4d97`'s refusal.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> bool {
        self.current().is_some()
    }

    /// The outstanding cast's spell id, which `HandleCastResult 0x6e7330` (`0x6e7408`) and
    /// `IsCurrentAction`'s checked state key on.
    pub(crate) fn current(&self) -> Option<u32> {
        self.slot.as_ref().map(|p| p.spell_id)
    }

    /// `SetInFlightSpell(spell, item)` as the attempt calls it (`0x6e5026`). `item_flags` is the
    /// used item's template flags, `None` for a cast with no item: an item whose flags lack
    /// [`ITEM_FLAG_PLAYERCAST`] never enters the slot (a potion, food, a healthstone), so it
    /// blocks nothing. `item` is the item object's guid, which the slot keeps beside the spell
    /// (`0x6e4b00`).
    pub(crate) fn push_cast(&mut self, spell_id: u32, item_flags: Option<u32>, item: Option<u64>) {
        if item_flags.is_some_and(|flags| flags & ITEM_FLAG_PLAYERCAST == 0) {
            return;
        }
        self.slot = Some(PendingCastState { spell_id, item });
    }

    /// [`Self::push_cast`] with no item object. `_sent` is the press time its callers stamp,
    /// which the slot does not keep.
    #[cfg(test)]
    pub(crate) fn push(&mut self, spell_id: u32, item_flags: Option<u32>, _sent: Instant) {
        self.push_cast(spell_id, item_flags, None);
    }

    /// The guid of the item the outstanding cast came from.
    pub(crate) fn item(&self) -> Option<u64> {
        self.slot.as_ref().and_then(|p| p.item)
    }

    /// Clear on a resolution for our spell only: a proc's `SMSG_SPELL_GO` mid-cast must not.
    pub(crate) fn clear_if(&mut self, spell_id: u32) {
        if self.slot.as_ref().is_some_and(|p| p.spell_id == spell_id) {
            self.slot = None;
        }
    }

    /// The world entry's zero of the slot and its item guid (`0x6e72e7`, `0x6e72ed`). The pending
    /// record is not `0x6e7150`'s to zero, so its caster word and spell stay.
    pub(crate) fn clear_slot(&mut self) {
        self.slot = None;
    }

    /// The attempt's record fill (`0x6e4fb1`, once every rung has passed and before the arm, so a
    /// cursor spell and an arm refusal have it too), and the re-arm's (`0x6e748f`): the caster
    /// word names the active player. Every player commit fills it, an item use without
    /// `ITEM_FLAG_PLAYERCAST` and a queued strike included, though neither holds this slot.
    pub(crate) fn fill_record(&mut self) {
        self.caster_is_player = true;
        self.refill();
    }

    /// [`Self::fill_record`] for a caster other than the active player (the pet bar's presses
    /// through `0x6e4b60`, `0x4bd385`): the caster word names that unit, so no cancel event fires.
    pub(crate) fn fill_unit_record(&mut self) {
        self.caster_is_player = false;
        self.refill();
    }

    /// The fill's zero of the record (`rep stos` at `0x6e4f80`).
    fn refill(&mut self) {
        self.record_target = None;
        self.record_mask = 0;
        self.record_item = None;
        self.record_send = None;
        self.fills = self.fills.wrapping_add(1);
    }

    /// A count of the record's fills, which tells an attempt whether a listener's attempt has
    /// filled it since its own ([`super::cast_send::ArmPark`]).
    pub(crate) fn fills(&self) -> u32 {
        self.fills
    }

    /// The attempt's source write (`0x6e4f8f`-`0x6e4fa1`): the casting item's guid when the
    /// attempt got one, else the caster's, which no item's deactivate matches. The auto-repeat
    /// re-arm writes the caster's (`0x6e747d`), as [`Self::fill_record`] leaves it.
    pub(crate) fn fill_record_item(&mut self, item: Option<u64>) {
        self.record_item = item;
    }

    /// The item the record's source names (`GetPendingCastBlock 0x6e3d40`, `[0xceac48]`), which
    /// an item's deactivate cancels the record's cast off (`0x5d86ab`-`0x5d86c4`).
    pub(crate) fn record_item(&self) -> Option<u64> {
        self.record_item
    }

    /// The gate of `AbortCast 0x6e4940`'s events: `SPELLCAST_STOP`, `_FAILED` or `_INTERRUPTED`
    /// fires only while the caster word is the active player's (`0x6e4a04`–`0x6e4a1e`), and firing
    /// clears it (`0x6e4a5a`), so one record fires at most once whatever pops after it. A send
    /// the record still owes finds no caster then and leaves unsent (`0x6e5572` → `0x6e59b0`).
    pub(crate) fn take_caster_event(&mut self) -> bool {
        let caster = std::mem::take(&mut self.caster_is_player);
        if caster {
            self.record_send = None;
        }
        caster
    }

    /// The record's spell (`0xceac48 + 0x10`), written by the attempt (`0x6e4f88`) and the
    /// auto-repeat re-arm (`0x6e7472`) and zeroed only by the system start (`0x6e1228`).
    pub(crate) fn fill_record_spell(&mut self, spell_id: u32) {
        self.record_spell = spell_id;
    }

    /// The record's spell, 0 before any attempt: our own `SMSG_SPELL_START` for it starts no
    /// precast (`0x6e79af`), its send having done so.
    pub(crate) fn record_spell(&self) -> u32 {
        self.record_spell
    }

    /// The record's bound object (`0xceac48 + 0x18`, `0xceac60`), which `0x6e3d50` hands the
    /// death handler (`0x6058c7`). Each fill zeroes the whole record (`rep stos` at `0x6e4f80`
    /// and `0x6e746a`).
    pub(crate) fn record_target(&self) -> Option<u64> {
        self.record_target
    }

    /// The record as an attempt or a cursor's bind completed it for `SendCast 0x6e54f0`, which
    /// reads it past the signals ahead of it; a refill or a cancel since leaves none.
    pub(crate) fn caster_is_player(&self) -> bool {
        self.caster_is_player
    }
    pub(crate) fn has_caster(&self) -> bool {
        self.caster_is_player || self.record_send.is_some()
    }

    pub(crate) fn record_send(&self) -> Option<&super::CastSend> {
        self.record_send.as_ref()
    }

    /// The record completed for its send ([`Self::record_send`]).
    pub(crate) fn set_record_send(&mut self, send: super::CastSend) {
        self.record_send = Some(send);
    }

    /// `BindTarget 0x6e5b40`'s write of the bound unit, game object or corpse (`0x6e5cdc`,
    /// `0x6e5f77`, `0x6e5fbe`), or the arm's parked guid (`0x6e5454`); an item goes to `+0x20`.
    pub(crate) fn bind_target(&mut self, guid: u64) {
        self.record_target = Some(guid);
    }

    /// A bind that left the word standing (`0x6e60c1`): its object written into the record's
    /// target, as [`Self::bind_target`], and its bit into the mask.
    pub(crate) fn hold_target(&mut self, guid: u64, mask_bit: u16) {
        self.record_target = Some(guid);
        self.record_mask |= mask_bit;
    }

    /// The bits held binds wrote into the record's mask, 0 when none has.
    pub(crate) fn record_mask(&self) -> u16 {
        self.record_mask
    }

    /// The mask a refused bind's restore puts back (`0x6e609d`), over a refill.
    pub(crate) fn restore_mask(&mut self, mask: u16) {
        self.record_mask = mask;
    }
}

/// Our queued on-next-swing spell (Heroic Strike, Cleave: `Attributes & 0x404`) in the two places
/// the reference keeps it: the in-flight slot `0xceca88`, which it holds while nothing is pushed
/// over it, and the save `0xcecaa8`. `SetInFlightSpell 0x6e4ad0` saves what the slot held as it
/// pushes (`0x6e4adf`) and copies the save back as it pops (`0x6e4b2c`), never clearing it, so a
/// strike a cast popped back over is in both. Only a strike's save matters: the attempt refuses or
/// cancels anything else in flight before it pushes (`0x6e4d62`, `0x6e4d97`).
///
/// The handler clears the save for its spell (`0x6e73ee`) and pops the slot for it
/// (`0x6e7408`); vmangos answers a dead melee slot with `SMSG_SPELL_FAILED_OTHER`, which touches
/// neither (`0x6e8e40`), then a failing `SMSG_CAST_RESULT` 0x23 (`Spell::cancel`). A re-arm
/// replaces it (the server's one `CURRENT_MELEE_SPELL`). Re-pressing the queued spell bails with
/// no red line (`0x6e4d43`); it un-queues through the StopAttack chain (`0x5ecac0`,
/// `CancelQueuedCast 0x6e6f30`), which an auto-repeat press also runs (`0x6e5976`), or through
/// Esc, which cancels it as the inflight spell (`SpellStopCasting 0x6e6e80`).
#[derive(Default)]
pub(crate) struct QueuedMeleeSpell {
    slot: Option<u32>,
    save: Option<u32>,
}

impl QueuedMeleeSpell {
    /// The strike in the in-flight slot.
    pub(crate) fn current(&self) -> Option<u32> {
        self.slot
    }

    /// The strike the save holds.
    #[cfg(test)]
    pub(crate) fn saved(&self) -> Option<u32> {
        self.save
    }

    /// The strike in the slot with nothing over it, the save untouched.
    #[cfg(test)]
    pub(crate) fn arm(&mut self, spell_id: u32) {
        self.slot = Some(spell_id);
    }

    /// `slot` in the slot over `save` in the save, as a strike cast over a queued one leaves them.
    #[cfg(test)]
    pub(crate) fn hold(&mut self, slot: u32, save: u32) {
        self.push(Some(save), Some(slot));
    }

    /// The push (`0x6e4adf`-`0x6e4af8`): the save takes the strike the slot `held`, and the slot
    /// `spell`, a strike's id or none for a spell [`PendingCast`] or the cursor holds.
    pub(super) fn push(&mut self, held: Option<u32>, spell: Option<u32>) {
        self.save = held;
        self.slot = spell;
    }

    /// The pop (`0x6e4b2c`-`0x6e4b3d`): the save back into the slot, the save kept.
    pub(super) fn restore(&mut self) {
        self.slot = self.save;
    }

    /// `HandleCastResult`'s save clear (`0x6e73ee`-`0x6e73f6`).
    pub(crate) fn clear_save_if(&mut self, spell_id: u32) {
        if self.save == Some(spell_id) {
            self.save = None;
        }
    }

    /// `CancelQueuedCast`'s save leg (`0x6e701a`): the save emptied, its strike returned.
    pub(super) fn take_save(&mut self) -> Option<u32> {
        self.save.take()
    }
}

/// What the reference's one inflight id `0xceca88` holds, joined from our slots: `IsCasting
/// 0x6e3d30`, the attempt's in-flight rungs (`0x6e4d43`, `0x6e4d97`) and `AbortCast 0x6e4940` read
/// a cast, a spell awaiting its click and a queued strike alike. It holds only what an attempt
/// pushed (`0x6e5026`): a cast whose item lacks `ITEM_FLAG_PLAYERCAST` is never in it, though it
/// runs and shows its bar.
///
/// A cast started over a queued strike pushes the strike into the save `0xcecaa8`, so the cast
/// comes first and the first Esc takes it. Its pop copies the strike back from the save, which
/// keeps it, so a second Esc cancels the strike and leaves it in the slot, and the server's echo
/// of the first cancel, which ends the melee slot too (vmangos `HandleCancelCastOpcode`), pops it
/// ([`QueuedMeleeSpell`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inflight {
    /// An ordinary cast, with a guard, a bar and a `Casting` to reap.
    Cast(u32),
    /// A queued on-next-swing strike: no bar and no [`Casting`](crate::creature_anim::Casting), so
    /// a cancel is the wire message and the slot.
    Strike(u32),
    /// The spell awaiting its click, which the attempt pushed (`0x6e5026`) before the arm raised
    /// the cursor (`0x6e5250`). A bind sends with it still in the slot, where it stays until its
    /// result, but the trade slot's bind, which pops it right after its send (`0x6e695a`,
    /// `CancelCast(0, 0, 0x17)`). A cursor whose item lacks the flag holds no
    /// slot, and the word stands alone ([`SpellTargeting`]).
    Targeting(u32),
}

impl Inflight {
    /// What a cancel names on the wire.
    pub(crate) fn spell_id(self) -> u32 {
        match self {
            Self::Cast(id) | Self::Strike(id) | Self::Targeting(id) => id,
        }
    }
}

/// The reference's inflight slot from ours.
pub(crate) fn inflight(
    pending: &PendingCast,
    queued_melee: &QueuedMeleeSpell,
    targeting: &SpellTargeting,
) -> Option<Inflight> {
    targeting
        .in_slot()
        .map(Inflight::Targeting)
        .or_else(|| pending.current().map(Inflight::Cast))
        .or_else(|| queued_melee.current().map(Inflight::Strike))
}

/// The guid of the item the in-flight slot's cast came from (`0xcecab0`, which `0x6e3d20` reads),
/// with the slot's own precedence: the cursor's commit, else the outstanding cast's. A strike has
/// none, and a cast pushed over one keeps its own, the strike's coming back with the pop
/// (`0x6e4ad0`, the save at `0xcecb20`).
pub(super) fn inflight_item(
    pending: &PendingCast,
    queued_melee: &QueuedMeleeSpell,
    targeting: &SpellTargeting,
) -> Option<u64> {
    match inflight(pending, queued_melee, targeting)? {
        Inflight::Targeting(_) => targeting.in_slot_item(),
        Inflight::Cast(_) => pending.item(),
        Inflight::Strike(_) => None,
    }
}

/// Slack past the named channel end, so a lost `MSG_CHANNEL_UPDATE(0)` cannot pin the ring on.
const CHANNEL_SLACK: Duration = Duration::from_secs(2);

/// Our running channel, from `MSG_CHANNEL_START` to `MSG_CHANNEL_UPDATE(0)`, finished or
/// interrupted: what the move cancel stops (`0x515145`-`0x515193`, which reads the player's
/// `UNIT_CHANNEL_SPELL`).
#[derive(Default)]
pub(crate) struct ActiveChannel(Option<(u32, Instant)>);

impl ActiveChannel {
    pub(crate) fn current(&self, now: Instant) -> Option<u32> {
        self.0
            .filter(|&(_, until)| now < until)
            .map(|(spell, _)| spell)
    }

    /// `MSG_CHANNEL_START`.
    pub(crate) fn start(&mut self, spell_id: u32, duration_ms: u32, now: Instant) {
        self.0 = Some((
            spell_id,
            now + Duration::from_millis(u64::from(duration_ms)) + CHANNEL_SLACK,
        ));
    }

    /// `MSG_CHANNEL_UPDATE`: 0 ends the channel, anything else re-times it (pushback shortens).
    pub(crate) fn update(&mut self, remaining_ms: u32, now: Instant) {
        if remaining_ms == 0 {
            self.0 = None;
        } else if let Some((_, until)) = &mut self.0 {
            *until = now + Duration::from_millis(u64::from(remaining_ms)) + CHANNEL_SLACK;
        }
    }
}

/// The live auto-repeat spell, the client's `0xceac30`: set at cast send (`0x6e54f0`) for
/// `AttributesEx2 & 0x20`, cleared by the stop `0x6ea080`
/// ([`crate::creature_anim::cancel_auto_repeat_local`]), whichever of its callers runs it.
/// `IsAutoRepeatAction` and the button flash read it; the sticky
/// `creature_anim::AutoRepeatArmed` is the idle gate.
#[derive(Default)]
pub(crate) struct AutoRepeatActive(pub Option<u32>);
