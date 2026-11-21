//! The group loot rolls: `SMSG_LOOT_START_ROLL`, `SMSG_LOOT_ROLL`, `SMSG_LOOT_ROLL_WON` and
//! `SMSG_LOOT_ALL_PASSED` become the stock `GroupLootFrame`'s events and the roll chat lines, and
//! its `RollOnLoot` votes go back out as `CMSG_LOOT_ROLL`. The getters read the native list
//! live. Signals dispatch at the packet or cache callback in the existing loot notice turn.
//!
//! A fresh roll's `START_LOOT_ROLL` waits for its item template, as in the reference: `0x61b310`
//! ends in the cache lookup `0x55ba30`, whose hit fires the event at once (`0x61b430`) and whose
//! miss fires it from the arrival callback `0x61b460`. `GroupLootFrame` paints once, from `OnShow`,
//! so an event ahead of the template paints a blank frame. Deviation: a negative answer, or none
//! within [`TEMPLATE_HOLD_MAX_MS`], opens the frame unresolved, because a frame that never opens
//! cannot even be passed on; the reference's callback fires on success only.
//!
//! At most [`MAX_OPEN`] rolls are open at once (`0x61b430` tests `[0xc4dda8]` against 4). A roll
//! whose template is in finds the slots full and waits, deferred, in arrival order; every close
//! (our vote `0x61bf46`, a win `0x61bc6b`, all-passed `0x61b74c`) walks the list oldest first
//! (`0x61b310` links each record at the tail, `0x61b384`) and opens deferred rolls while a slot is
//! free (`0x61b760`). Stock `GroupLootFrame_OpenNewFrame` has four frames and drops a fifth
//! silently, so an unqueued fifth could never be voted.
//!
//! Deviation: the open count is the number of rolls announced and not closed, because the reference
//! keeps a counter that its server-close paths decrement for any roll whose closed byte is clear
//! (`0x61b6f8`, `0x61bc17`), a deferred roll that never counted up included, so it under-counts
//! and lets a fifth frame open; here a deferred roll's close changes nothing.
//!
//! A result's line, its `CANCEL_LOOT_ROLL` and the promotion after it wait for the result's item
//! record and, for a win, the winner's name (`0x61b96a` → `0x61b9a0` → `0x61b9bf` → `0x61b9e0`,
//! `0x61b5c0` → `0x61b640`); until then the roll stays listed. Deviation: a refused record or name
//! closes the roll unspoken because in 1.12.1 the failure callbacks (`0x61bc80`, `0x61bd50`,
//! `0x61b7d0`) free the record with no `CANCEL_LOOT_ROLL` and leave the open count unlowered, so
//! its frame stays up, empty and dead, until a `/reload`, and holds one of the four frames, so a
//! later fourth roll never shows; benilla closes the roll instead.
//!
//! A promoted roll's `arg2` is still the wire's countdown (`0x61b430` and `0x61b79a` push
//! `node+0x3c`, which nothing rewrites); only the bar is short, as `GetLootRollTimeLeft` counts
//! from the packet's arrival.
//!
//! `rollID` is a client-local serial; the wire addresses a roll by `(lootedTarget, itemSlot)`. Our
//! own vote closes our frame at once, as `RollOnLoot` (`0x61bdf0`) sends the CMSG and fires
//! `CANCEL_LOOT_ROLL` in one call; the closed roll stays listed until its result. On a
//! bind-on-pickup roll, Need or Greed only raises `CONFIRM_LOOT_ROLL` and `ConfirmLootRoll` sends,
//! the reference's C `RollOnLoot` gate; Pass is never gated.

//! Adapted from Benilla at 63167449d89a65dfc4f62400cacb1bbf54d9f1ff.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::time::Duration;

use benilla_protocol::messages::{roll_vote, LootAllPassed, LootRoll, LootRollWon, LootStartRoll};
use benilla_ui::script::{live::LiveAsk, origin, LootRollCall, LootRollEntry, LootRollQuery};
use log::debug;

use super::{
    host::loot_chat, Ask, ClientCommand, InventoryWait, ItemDisplays, Items, LootConfig,
    NetCommands, RollCatalogs, ScriptValue, SessionEvent, UiScript, BIND_WHEN_PICKED_UP,
};
use crate::client::{
    casting_inventory::InventoryLanded,
    host::SharedState,
    inventory::{item_link_full, quality_color},
    names::NameCache,
    ClientHost, NativeSession,
};

/// How long a fresh roll waits for its item template before `START_LOOT_ROLL` fires anyway: wall
/// clock, not frames, as the wait comes out of the roll's own minute.
const TEMPLATE_HOLD_MAX_MS: u64 = 2_000;

/// Rolls open at once (`0x61b435`, `0x61b765`); a fifth waits for a close.
const MAX_OPEN: usize = 4;

/// Where a roll stands between its packet and its frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Its item template is not in, so `0x61b430` has not run on it: the lookup's callback
    /// `0x61b460` waits under the serial.
    Waiting(u32),
    /// `0x61b430` found four open: the node's queued byte `+0x39`, the oldest promoted first.
    Deferred,
    /// `START_LOOT_ROLL` has gone onto the lane.
    Open,
}

/// One group loot roll the engine lists (`0xc4dc00`).
struct ActiveRoll {
    /// The id Lua addresses the roll by (`+0x8`).
    roll_id: u32,
    looted_target: u64,
    item_slot: u32,
    item_id: u32,
    /// The drop's random-suffix roll: the reference's `SetLootRollItem` (`0x5364a0`) copies it
    /// into the tooltip's `+0x424` with no item object, so it is the hover's only enchant source.
    random_property_id: u32,
    /// The wire's `countdownTime`, kept whole: `START_LOOT_ROLL`'s `arg2` (`+0x3c`).
    countdown_ms: u32,
    /// The clock at the packet; the expiry `+0x28` is it plus the countdown (`0x61b404`).
    arrived: Duration,
    phase: Phase,
    /// The closed byte `+0x3a`, which our vote sets (`0x61bf32`); the roll stays listed.
    closed: bool,
}

impl ActiveRoll {
    /// Counted at `[0xc4dda8]`: announced and not closed.
    fn counted(&self) -> bool {
        self.phase == Phase::Open && !self.closed
    }

    /// The roll as `GetLootRollItemInfo`, `GetLootRollItemLink` and `GetLootRollTimeLeft` read it
    /// at the call (`0x4c3050`, `0x4c31f0`, `0x4c32d0`): the item looked up with no callback
    /// (`0x4c30d2`), its fields `None` or `false` until the template answers, and the expiry less
    /// the clock (`0x4c331c`).
    fn entry(
        &self,
        items: &Items,
        icons: Option<&ItemDisplays>,
        catalogs: RollCatalogs,
        now: Duration,
    ) -> LootRollEntry {
        let t = items.template(self.item_id, 0, Ask::Read);
        let texture = t
            .and_then(|t| icons?.get(t.display_info_id))
            .and_then(|d| d.icon.clone());
        let expires = self.arrived + Duration::from_millis(u64::from(self.countdown_ms));
        LootRollEntry {
            roll_id: self.roll_id,
            name: t.map(|t| catalogs.name(&t.name, self.random_property_id)),
            texture,
            quality: t.map(|t| t.quality),
            bind_on_pickup: t.is_some_and(|t| t.bonding == BIND_WHEN_PICKED_UP),
            // The 32-bit difference, unclamped: a past expiry wraps to about 4.29e9, which the
            // stock bar reads as its minimum (`LootFrame.lua:290-293`).
            time_left_ms: (expires.as_millis() as u32).wrapping_sub(now.as_millis() as u32),
            item_id: self.item_id,
            random_property_id: self.random_property_id,
            // `GetLootRollItemLink`, the chat lines' link; `None` until the template answers.
            link: t.map(|t| {
                item_link_full(
                    self.item_id,
                    0,
                    self.random_property_id,
                    0,
                    &catalogs.name(&t.name, self.random_property_id),
                    t.quality,
                )
            }),
            closed: self.closed,
        }
    }
}

/// Which announcement a line renders.
#[derive(Clone, Copy, Debug)]
enum RollLine {
    Announce(LootRoll),
    Won(LootRollWon, Option<u32>),
    AllPassed(LootAllPassed, Option<u32>),
}

impl RollLine {
    /// The line's item: every line embeds its link, so its record comes first.
    fn item_id(&self) -> u32 {
        match self {
            Self::Announce(p) => p.item_id,
            Self::Won(p, _) => p.item_id,
            Self::AllPassed(p, _) => p.item_id,
        }
    }

    /// The roller or the winner, whose name a line asks after its record.
    fn who(&self) -> Option<u64> {
        match self {
            Self::Announce(p) => Some(p.roller),
            Self::Won(p, _) => Some(p.winner),
            Self::AllPassed(..) => None,
        }
    }

    /// Capture the local id at packet receipt: a late cache callback after a map load must not
    /// close a later instance's roll on the same source and slot.
    fn closes(&self) -> Option<u32> {
        match self {
            Self::Announce(_) => None,
            Self::Won(_, id) | Self::AllPassed(_, id) => *id,
        }
    }
}

/// What a line's lookup waits on: the item record's callback under its serial, or the name's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineWait {
    Item(u32),
    Name(u64),
}

/// One announcement whose record or name is in flight.
struct PendingLine {
    line: RollLine,
    wait: LineWait,
}

/// A line composed where its last lookup landed, its text read from the strings as it fires.
#[derive(Clone, Debug)]
struct ReadyLine {
    line: RollLine,
    name: Option<String>,
    is_self: bool,
    item: RollItem,
    /// `showLootSpam` as the composer read it (`0x61ba3a`, `0x61bafe`).
    detailed: bool,
}

/// What a lane item signals.
#[derive(Clone, Debug)]
enum RollEvent {
    /// `START_LOOT_ROLL(rollID, countdown)` (`0x61b452`, `0x61b7ac`).
    Start { roll_id: u32, countdown_ms: u32 },
    /// `CANCEL_LOOT_ROLL(rollID)` (`0x61b2c7`, `0x61b6f3`, `0x61bc12`).
    Cancel(u32),
    /// A roll line, added to chat as type 24 (`0x61c38c`, `0x61bbf8`, `0x61b6d9`).
    Line(ReadyLine),
}

/// Every group loot roll the engine lists, the lines whose lookups are in flight, and the rolls'
/// lane; cleared on disconnect.
#[derive(Default)]
pub(super) struct LootRolls {
    /// Oldest first, as the list walks (`0x61b2a0`, `0x61b780`).
    active: Vec<ActiveRoll>,
    /// Never reused within a session, so a late packet for a closed roll cannot hit a fresh one.
    next_id: u32,
    /// The serial of the next item-record wait ([`InventoryWait::LootRoll`]).
    next_wait: u32,
    pending: Vec<PendingLine>,
    /// Signals raised by the current packet, lookup or vote tail.
    events: Vec<RollEvent>,
}

/// What a roll's or a line's lookups read and ask through.
struct RollLookups<'a> {
    items: &'a Items,
    names: &'a NameCache,
    net: &'a NetCommands,
    self_guid: Option<u64>,
    catalogs: RollCatalogs<'a>,
    /// `showLootSpam` (`0xb4e2bc`), read as each line is composed (`0x61c0b9`, `0x61ba3a`,
    /// `0x61bafe`).
    detailed: bool,
}

impl LootRolls {
    /// The teardown's free of the lines' item and name callbacks, running none (`0x55c1b0`,
    /// `0x55f990`), with the lines they held. A result's line took its roll's close with it
    /// (`0x61bc12`, `0x61b6f3`), so the roll goes unsignalled and the oldest deferred one opens,
    /// where the reference strands it holding a slot.
    pub(super) fn free_store_callbacks(&mut self) {
        let before = self.active.len();
        for pending in std::mem::take(&mut self.pending) {
            if let Some(id) = pending.line.closes() {
                self.active.retain(|r| r.roll_id != id);
            }
        }
        if self.active.len() != before {
            self.promote();
        }
    }

    fn push(&mut self, event: RollEvent) {
        self.events.push(event);
    }

    fn wait_serial(&mut self) -> u32 {
        self.next_wait = self.next_wait.wrapping_add(1);
        self.next_wait
    }

    /// `SMSG_LOOT_START_ROLL` (`0x61b310`): list the roll under a fresh id, then look its item up
    /// with the callback `0x61b460` (`0x61b40e`), a hit opening it at once (`0x61b41c`). A duplicate
    /// `(looted_target, item_slot)` is ignored, as vmangos can re-send every active roll on
    /// reconnect (`Group::SendLootStartRollsForPlayer`, under `SendLootRollUponReconnect`).
    fn start(&mut self, p: LootStartRoll, now: Duration, look: &RollLookups) {
        if self.wire_id(p.looted_target, p.item_slot).is_some() {
            debug!(
                "ui_loot_roll: duplicate start for {:#x} slot {} — ignored",
                p.looted_target, p.item_slot
            );
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        let wait = self.wait_serial();
        self.active.push(ActiveRoll {
            roll_id: self.next_id,
            looted_target: p.looted_target,
            item_slot: p.item_slot,
            item_id: p.item_id,
            random_property_id: p.random_property_id,
            countdown_ms: p.countdown_ms,
            arrived: now,
            phase: Phase::Waiting(wait),
            closed: false,
        });
        if p.item_id == 0
            || look
                .items
                .template(p.item_id, 0, Ask::Event(look.net))
                .is_some()
        {
            self.reach(self.active.len() - 1);
        } else {
            look.items
                .wait_for(p.item_id, InventoryWait::LootRoll(wait));
        }
    }

    /// Rolls counted open (`[0xc4dda8]`).
    fn open_count(&self) -> usize {
        self.active.iter().filter(|r| r.counted()).count()
    }

    /// `0x61b430` on roll `i`: a free slot opens it with its `START_LOOT_ROLL`, else it is
    /// deferred (`0x61b45b`).
    fn reach(&mut self, i: usize) {
        if self.open_count() < MAX_OPEN {
            self.open(i);
        } else {
            self.active[i].phase = Phase::Deferred;
        }
    }

    fn open(&mut self, i: usize) {
        let r = &mut self.active[i];
        r.phase = Phase::Open;
        let (roll_id, countdown_ms) = (r.roll_id, r.countdown_ms);
        debug!("ui_loot_roll: roll {roll_id} opened ({countdown_ms} ms)");
        self.push(RollEvent::Start {
            roll_id,
            countdown_ms,
        });
    }

    /// `0x61b760`: while a slot is free, open the oldest deferred roll. Run after every close.
    fn promote(&mut self) {
        for i in 0..self.active.len() {
            if self.open_count() >= MAX_OPEN {
                return;
            }
            if self.active[i].phase == Phase::Deferred {
                self.open(i);
            }
        }
    }

    /// The module doc's deviation: every roll still waiting on its template past the hold opens
    /// unresolved.
    fn expire_holds(&mut self, now: Duration) {
        for i in 0..self.active.len() {
            let r = &self.active[i];
            if matches!(r.phase, Phase::Waiting(_))
                && now.saturating_sub(r.arrived) >= Duration::from_millis(TEMPLATE_HOLD_MAX_MS)
            {
                debug!(
                    "ui_loot_roll: roll {} opening unresolved (template hold expired)",
                    r.roll_id
                );
                self.reach(i);
            }
        }
    }

    /// `SMSG_LOOT_ROLL` (`0x61bfa0`): the line, its record and the roller's name looked up first.
    fn announce(&mut self, p: LootRoll, look: &RollLookups) {
        self.look_up(RollLine::Announce(p), look);
    }

    /// `SMSG_LOOT_ROLL_WON` (`0x61b870`): the line, then the roll's close.
    fn won(&mut self, p: LootRollWon, look: &RollLookups) {
        self.look_up(
            RollLine::Won(p, self.wire_id(p.looted_target, p.item_slot)),
            look,
        );
    }

    /// `SMSG_LOOT_ALL_PASSED` (`0x61b500`): the line, then the roll's close; the item stays
    /// lootable.
    fn all_passed(&mut self, p: LootAllPassed, look: &RollLookups) {
        self.look_up(
            RollLine::AllPassed(p, self.wire_id(p.looted_target, p.item_slot)),
            look,
        );
    }

    /// A line's record lookup with its callback (`0x61c047`, `0x61b96a`, `0x61b5c0`): a hit goes
    /// on to the name, a miss waits for the answer.
    fn look_up(&mut self, line: RollLine, look: &RollLookups) {
        let entry = line.item_id();
        if entry == 0 {
            return self.refuse(line);
        }
        if look
            .items
            .template(entry, 0, Ask::Event(look.net))
            .is_some()
        {
            self.name_stage(line, look);
        } else {
            let wait = self.wait_serial();
            look.items.wait_for(entry, InventoryWait::LootRoll(wait));
            self.pending.push(PendingLine {
                line,
                wait: LineWait::Item(wait),
            });
        }
    }

    /// The name lookup with its callback (`0x61c08e`, `0x61b9bf`): every third-person line needs a
    /// name, and so does our own dice line (no self form); all-passed none.
    fn name_stage(&mut self, line: RollLine, look: &RollLookups) {
        let is_self = line.who().is_some() && line.who() == look.self_guid;
        let needs_name = match &line {
            RollLine::Announce(p) => is_dice(p) || !is_self,
            RollLine::Won(..) => !is_self,
            RollLine::AllPassed(..) => false,
        };
        match line.who() {
            Some(0) if needs_name => self.refuse(line),
            Some(guid) if needs_name => {
                match look.names.resolve_player(guid, Ask::Event(look.net)) {
                    Some(name) => {
                        let name = name.to_string();
                        self.show(line, Some(name), look);
                    }
                    None => self.pending.push(PendingLine {
                        line,
                        wait: LineWait::Name(guid),
                    }),
                }
            }
            _ => self.show(line, None, look),
        }
    }

    /// The line's composer (`0x61c0b0`, `0x61b9e0`, `0x61b640`): its line onto the lane, then a
    /// result's close. With `showLootSpam` at 0 a vote or dice line is dropped (`0x61c0b9`).
    fn show(&mut self, line: RollLine, name: Option<String>, look: &RollLookups) {
        let Some(t) = look.items.template(line.item_id(), 0, Ask::Read) else {
            return self.refuse(line);
        };
        let (random_property_id, suffix_factor) = match &line {
            RollLine::Announce(p) => (p.random_property_id, p.suffix_factor),
            RollLine::Won(p, _) => (p.random_property_id, p.suffix_factor),
            RollLine::AllPassed(p, _) => (p.random_property_id, p.suffix_factor),
        };
        // The link names the rolled drop, suffix included, as the roll frame does.
        let item = RollItem {
            quality: t.quality,
            item_id: line.item_id(),
            random_property_id,
            suffix_factor,
            name: look.catalogs.name(&t.name, random_property_id),
        };
        if look.detailed || !matches!(line, RollLine::Announce(_)) {
            self.push(RollEvent::Line(ReadyLine {
                line,
                name,
                is_self: line.who().is_some() && line.who() == look.self_guid,
                item,
                detailed: look.detailed,
            }));
        }
        if let Some(id) = line.closes() {
            self.close(id);
        }
    }

    /// A refused record or name: a vote or dice line is dropped, and a result closes its roll
    /// unspoken (the module doc's deviation).
    fn refuse(&mut self, line: RollLine) {
        if let Some(id) = line.closes() {
            self.close(id);
        }
    }

    /// An item record's answer for the wait `wait`, found or refused: a waiting roll reaches
    /// `0x61b430` (`0x61b4ee`; a refusal too, the module doc's deviation), a line goes on to its
    /// name (`0x61c4b0` → `0x61c070`, `0x61bd50` → `0x61b9a0`) or is shown (`0x61b7d0` →
    /// `0x61b640`).
    fn item_answered(&mut self, wait: u32, found: bool, look: &RollLookups) {
        if let Some(i) = self
            .active
            .iter()
            .position(|r| r.phase == Phase::Waiting(wait))
        {
            if !found {
                debug!(
                    "ui_loot_roll: roll {} opening unresolved (the server does not know the entry)",
                    self.active[i].roll_id
                );
            }
            return self.reach(i);
        }
        let Some(i) = self
            .pending
            .iter()
            .position(|p| p.wait == LineWait::Item(wait))
        else {
            return;
        };
        let line = self.pending.remove(i).line;
        if found {
            self.name_stage(line, look);
        } else {
            self.refuse(line);
        }
    }

    /// The player-name answer for `guid`, an empty name a refusal: the lines waiting on it, in the
    /// order they asked, shown (`0x61c3e0`, `0x61bc80`).
    fn name_answered(&mut self, guid: u64, name: &str, look: &RollLookups) {
        while let Some(i) = self
            .pending
            .iter()
            .position(|p| p.wait == LineWait::Name(guid))
        {
            let line = self.pending.remove(i).line;
            if name.is_empty() {
                self.refuse(line);
            } else {
                self.show(line, Some(name.to_string()), look);
            }
        }
    }

    /// The result's close (`0x61b6de`-`0x61b74c`, `0x61bbfd`-`0x61bc6b`): a listed roll not yet
    /// closed signals its `CANCEL_LOOT_ROLL`, announced or not, as the closed byte `+0x3a` alone
    /// gates it; the roll is freed, and the oldest deferred roll promoted.
    fn close(&mut self, id: u32) {
        let Some(i) = self.active.iter().position(|r| r.roll_id == id) else {
            return;
        };
        let r = self.active.remove(i);
        if !r.closed {
            debug!("ui_loot_roll: roll {} cancelled", r.roll_id);
            self.push(RollEvent::Cancel(r.roll_id));
        }
        self.promote();
    }

    fn wire_id(&self, looted_target: u64, item_slot: u32) -> Option<u32> {
        self.active
            .iter()
            .find(|r| r.looted_target == looted_target && r.item_slot == item_slot)
            .map(|r| r.roll_id)
    }

    /// The listed, unclosed roll `roll_id`'s wire identity, the vote's send (`0x61bede`-
    /// `0x61bef1`); `None` for a stale click (`0x61be3f`).
    fn vote(&self, roll_id: u32) -> Option<(u64, u32)> {
        self.active
            .iter()
            .find(|r| r.roll_id == roll_id && !r.closed)
            .map(|r| (r.looted_target, r.item_slot))
    }

    /// The vote's tail after its `CANCEL_LOOT_ROLL`: the closed byte (`0x61bf32`), and the oldest
    /// deferred roll promoted (`0x61bf46`); the roll stays listed.
    fn close_voted(&mut self, roll_id: u32) {
        if let Some(r) = self
            .active
            .iter_mut()
            .find(|r| r.roll_id == roll_id && !r.closed)
        {
            r.closed = true;
            self.promote();
        }
    }

    /// `CancelAllLootRolls` (`0x61b290`), then `FreeAllLootRolls` (`0x61b240`): every roll neither
    /// deferred (the node's queued byte `+0x39`) nor closed signals its `CANCEL_LOOT_ROLL`, oldest
    /// first, announced or not; then every roll is gone and the open count is zero.
    fn cancel_all(&mut self) {
        for r in std::mem::take(&mut self.active) {
            if r.phase != Phase::Deferred && !r.closed {
                self.push(RollEvent::Cancel(r.roll_id));
            }
        }
    }
}

/// Pick and fill an announcement: the key's template from the install's strings
/// (`FrameScript_GetText`, `0x703bf0`), filled with the pieces the reference pushes, or `None` for
/// no line, as for a key the strings lack.
///
/// A vote or dice line (`0x61c0b0`) branches on `roll_number` as a signed byte and the type: a
/// negative number with type 2 is a Greed vote (`0x61c162`-`0x61c16c`), any other negative one a
/// pass (`0x61c1ae`), a non-negative one with type 0 a Need vote (`0x61c1f5`), and anything else a
/// dice result, `ROLLED_GREED` for type 2 and `ROLLED_NEED` otherwise, with no self form
/// (`0x61c320`). A vote has a `_SELF` form for the active player (`0x61c144`-`0x61c159`); another's
/// takes the name first (`0x61c266`), and a dice line the number first and the name last
/// (`0x61c326`, `0x61c33d`).
///
/// `detailed` is `showLootSpam` (`0xb4e2bc`). At 0, vote and dice lines drop (`0x61c0b9`) and the
/// won line (`0x61b9e0`) takes `*_NO_SPAM_NEED` on `rollType == 1`, else `_GREED`, with the roll
/// number after the name (`0x61baa2`, `0x61bb6a`); all-passed is never gated (`0x61b640`).
fn format_line(
    line: &RollLine,
    name: Option<&str>,
    is_self: bool,
    item: &RollItem,
    detailed: bool,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    use benilla_ui::strings::{fill, Arg};
    let color = format!("|c{}", quality_color(item.quality));
    let pieces = [
        Arg::S(&color),
        Arg::D(i64::from(item.item_id as i32)),
        Arg::D(0),
        Arg::D(i64::from(item.random_property_id as i32)),
        Arg::D(i64::from(item.suffix_factor as i32)),
        Arg::S(&item.name),
        Arg::S("|r"),
    ];
    let name = Arg::S(name.unwrap_or_default());
    let (key, args): (&str, Vec<Arg<'_>>) = match line {
        RollLine::Announce(_) if !detailed => return None,
        RollLine::Announce(p) => {
            let number = p.roll_number as i8;
            let vote = |own: &'static str, other: &'static str| {
                if is_self {
                    (own, pieces.to_vec())
                } else {
                    (other, [&[name][..], &pieces].concat())
                }
            };
            match (number < 0, p.roll_type) {
                (true, roll_vote::GREED) => vote("LOOT_ROLL_GREED_SELF", "LOOT_ROLL_GREED"),
                (true, _) => vote("LOOT_ROLL_PASSED_SELF", "LOOT_ROLL_PASSED"),
                _ if !is_dice(p) => vote("LOOT_ROLL_NEED_SELF", "LOOT_ROLL_NEED"),
                (false, roll_type) => (
                    if roll_type == roll_vote::GREED {
                        "LOOT_ROLL_ROLLED_GREED"
                    } else {
                        "LOOT_ROLL_ROLLED_NEED"
                    },
                    [&[Arg::D(i64::from(number))][..], &pieces, &[name]].concat(),
                ),
            }
        }
        RollLine::Won(..) if detailed => {
            if is_self {
                ("LOOT_ROLL_YOU_WON", pieces.to_vec())
            } else {
                ("LOOT_ROLL_WON", [&[name][..], &pieces].concat())
            }
        }
        RollLine::Won(p, _) => {
            let need = p.roll_type == roll_vote::NEED;
            let number = Arg::D(i64::from(p.roll_number as i8));
            match (is_self, need) {
                (true, true) => (
                    "LOOT_ROLL_YOU_WON_NO_SPAM_NEED",
                    [&[number][..], &pieces].concat(),
                ),
                (true, false) => (
                    "LOOT_ROLL_YOU_WON_NO_SPAM_GREED",
                    [&[number][..], &pieces].concat(),
                ),
                (false, true) => (
                    "LOOT_ROLL_WON_NO_SPAM_NEED",
                    [&[name, number][..], &pieces].concat(),
                ),
                (false, false) => (
                    "LOOT_ROLL_WON_NO_SPAM_GREED",
                    [&[name, number][..], &pieces].concat(),
                ),
            }
        }
        RollLine::AllPassed(..) => ("LOOT_ROLL_ALL_PASSED", pieces.to_vec()),
    };
    let text = fill(&get(key)?, &args);
    (!text.is_empty()).then_some(text)
}

/// Whether an announcement is a dice result: a roll number non-negative as a signed byte, with a
/// type other than 0, the Need vote's (`0x61c1ae`, `0x61c1f5`).
fn is_dice(p: &LootRoll) -> bool {
    p.roll_number as i8 >= 0 && p.roll_type != 0
}

/// The item pieces every roll line's template carries after its names: the quality's colour
/// escape (`0x52ad90`, at `0x61c116`), the item id, 0, the roll's two property words (`+0x20`,
/// then `+0x24`, `0x61c16e`-`0x61c171`), the item's
/// name with its suffix (`0x5d8b00`, at `0x61c13f`) and the `|r` reset (`0x844538`).
#[derive(Clone, Debug)]
struct RollItem {
    quality: u32,
    item_id: u32,
    random_property_id: u32,
    suffix_factor: u32,
    name: String,
}

impl ClientHost {
    fn with_rolls(&mut self, run: impl FnOnce(&mut LootRolls, &RollLookups<'_>)) -> Vec<RollEvent> {
        let mut shared = self.shared.borrow_mut();
        let SharedState {
            loot,
            casting_items,
            names,
            commands,
            objects,
            inventory,
            cvars,
            ..
        } = &mut *shared;
        let look = RollLookups {
            items: casting_items,
            names,
            net: commands,
            self_guid: objects.self_guid(),
            catalogs: RollCatalogs {
                props: self.catalogs.inventory.random.as_ref(),
                enchants: self.catalogs.inventory.enchants.as_ref(),
                suffix_template: inventory.suffix_template.as_deref(),
            },
            detailed: LootConfig::from_cvars(cvars).show_loot_spam,
        };
        run(&mut loot.rolls, &look);
        std::mem::take(&mut loot.rolls.events)
    }

    fn signal_rolls(&mut self, script: Option<&mut UiScript>, events: Vec<RollEvent>) {
        let Some(script) = script else { return };
        // Every receiver runs with the host lent back, including GetLootRollItemInfo in
        // GroupLootFrame_OnShow and votes issued by an addon's start handler.
        for event in events {
            origin::within(origin::Origin::Lane, || match event {
                RollEvent::Start {
                    roll_id,
                    countdown_ms,
                } => script.fire_event(
                    "START_LOOT_ROLL",
                    vec![
                        ScriptValue::Int(i64::from(roll_id)),
                        ScriptValue::Int(i64::from(countdown_ms)),
                    ],
                ),
                RollEvent::Cancel(id) => {
                    script.fire_event("CANCEL_LOOT_ROLL", vec![ScriptValue::Int(i64::from(id))])
                }
                RollEvent::Line(line) => {
                    if let Some(text) = format_line(
                        &line.line,
                        line.name.as_deref(),
                        line.is_self,
                        &line.item,
                        line.detailed,
                        &|key| benilla_ui::strings::global(script.lua(), key),
                    ) {
                        loot_chat(script, "CHAT_MSG_LOOT", text);
                    }
                }
            });
            script.signal_point(self);
        }
    }

    pub(super) fn loot_roll_call(&mut self, script: &mut UiScript, call: LootRollCall) {
        match call {
            LootRollCall::Vote { roll_id, roll_type } => {
                let shared = self.shared.borrow();
                if let Some((looted_target, item_slot)) = shared.loot.rolls.vote(roll_id) {
                    let _ = shared.commands.send(ClientCommand::LootRoll {
                        looted_target,
                        item_slot,
                        roll_type,
                    });
                }
            }
            LootRollCall::Close { roll_id } => {
                let events = self.with_rolls(|rolls, _| rolls.close_voted(roll_id));
                self.signal_rolls(Some(script), events);
            }
        }
    }

    pub(super) fn loot_roll_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &LootRollQuery| {
            let shared = self.shared.borrow();
            let now = shared.ui_clock.borrow().frame().elapsed;
            Some(
                shared
                    .loot
                    .rolls
                    .active
                    .iter()
                    .find(|roll| roll.roll_id == q.roll_id)
                    .map(|roll| {
                        roll.entry(
                            &shared.casting_items,
                            self.catalogs.item_displays.as_ref(),
                            RollCatalogs {
                                props: self.catalogs.inventory.random.as_ref(),
                                enchants: self.catalogs.inventory.enchants.as_ref(),
                                suffix_template: shared.inventory.suffix_template.as_deref(),
                            },
                            now,
                        )
                    }),
            )
        })
    }

    pub(super) fn loot_roll_packet(&mut self, script: Option<&mut UiScript>, event: &SessionEvent) {
        let events = match event {
            SessionEvent::LootStartRoll(p) => {
                let now = self.shared.borrow().ui_clock.borrow().frame().elapsed;
                self.with_rolls(|rolls, look| rolls.start(*p, now, look))
            }
            SessionEvent::LootRoll(p) => self.with_rolls(|rolls, look| rolls.announce(*p, look)),
            SessionEvent::LootRollWon(p) => self.with_rolls(|rolls, look| rolls.won(*p, look)),
            SessionEvent::LootAllPassed(p) => {
                self.with_rolls(|rolls, look| rolls.all_passed(*p, look))
            }
            SessionEvent::PlayerName { guid, name, .. } => {
                self.with_rolls(|rolls, look| rolls.name_answered(*guid, name, look))
            }
            _ => return,
        };
        self.signal_rolls(script, events);
    }

    pub(super) fn loot_roll_record(
        &mut self,
        script: Option<&mut UiScript>,
        landed: InventoryLanded,
    ) {
        let InventoryWait::LootRoll(wait) = landed.callback else {
            return;
        };
        let events = self.with_rolls(|rolls, look| rolls.item_answered(wait, landed.known, look));
        self.signal_rolls(script, events);
    }

    fn turn_rolls(&mut self, script: Option<&mut UiScript>, run: impl FnOnce(&mut LootRolls)) {
        let events = self.with_rolls(|rolls, _| run(rolls));
        self.signal_rolls(script, events);
    }
}

impl NativeSession {
    /// Template holds use the native frame clock, ahead of new packet ingress.
    pub(in crate::client) fn loot_roll_frame(&mut self, now: Duration) {
        self.loot_roll_turn(|rolls| rolls.expire_holds(now));
    }

    /// The object/manager load leg's CancelAllLootRolls (0x401c2c).
    pub(in crate::client) fn loot_roll_worldport(&mut self) {
        self.loot_roll_turn(LootRolls::cancel_all);
    }

    fn loot_roll_turn(&mut self, run: impl FnOnce(&mut LootRolls)) {
        // Avoid borrowing the script and caches on the normal no-roll frame.
        {
            let shared = self.shared.borrow();
            let rolls = &shared.loot.rolls;
            if rolls.active.is_empty() && rolls.events.is_empty() {
                return;
            }
        }
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.turn_rolls(Some(script), run));
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone()).turn_rolls(None, run);
        }
    }
}

#[cfg(test)]
#[path = "roll_tests.rs"]
mod tests;
