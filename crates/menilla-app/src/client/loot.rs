//! Pinned631 loot session, original cell/lane and call continuations.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::inventory::items::RollCatalogs;
use super::{
    casting_inventory::{CastingInventory as Items, InventoryWait},
    group::{GroupState, GROUP_MEMBER_SUBGROUP},
    query_cache::Ask,
};
use benilla_formats::ItemDisplayCatalog as ItemDisplays;
use benilla_protocol::{
    messages::{ItemPushResult, LootItem, BAG_PLAYER_INVENTORY},
    ObjectFields, SessionEvent,
};
use benilla_ui::script::{LootRow, ScriptValue, UiScript};
use crossbeam_channel::Sender;
use log::debug;
use menilla_session::{world::ObjectWorld, ClientCommand};
type NetCommands = Sender<ClientCommand>;
use super::spells::lanes::{Stamp, Until};
const KEYRING_CONTAINER: i64 = -2;
const BIND_WHEN_PICKED_UP: u32 = 1;
const BIND_CONFIRM_MIN_QUALITY: u32 = 2;
const COIN_QUALITY: u32 = 0;
const PUSH_KEYRING_SLOTS: std::ops::RangeInclusive<u32> = 81..=112;
mod calls;
mod interaction;
pub(crate) use interaction::attack_fork;
#[path = "loot_host.rs"]
mod host;
mod live;
mod push;
mod roll;
#[cfg(test)]
mod tests;
pub(crate) use calls::{interaction_byte, OpenItem};
/// A push, on the lane at its packet or waiting on its item template. `OnItemPush 0x491a60` defers
/// both of its outputs the same way: on a cache miss (`0x491a93`) it re-enters from the cache
/// callback `0x491ee0`, at the answer, and a refused answer frees it (`0x491eea`-`0x491efb` →
/// `SMemFree 0x646430`) ([`LootState::push_answered`]), so every wait ends at its answer.
#[derive(Clone, Debug)]
struct PendingReceive {
    /// Crafted or conjured: "You create: …".
    created: bool,
    entry: u32,
    count: u32,
    from_npc: bool,
    random_property_id: u32,
    suffix_factor: u32,
    /// `showInChat` gates the line only: `ITEM_PUSH` fires (`0x491be8`) before the chat test
    /// (`0x491bf3`), so a silent push still animates.
    in_chat: bool,
    container: i64,
    /// Another group member's push, by guid; `None` for the active player's own.
    owner: Option<u64>,
}

/// `ITEM_PUSH`'s `arg1`, the reference's selector at `0x491bb5`-`0x491bd6`: a wire bag other than
/// 255 gives `bag + 1` (20..=23 for an equipped bag, the ids its bar buttons carry), a keyring slot
/// gives [`KEYRING_CONTAINER`], and anything else 0, the backpack.
fn push_container(bag: u8, slot: u32) -> i64 {
    if bag != BAG_PLAYER_INVENTORY {
        return i64::from(bag) + 1;
    }
    if PUSH_KEYRING_SLOTS.contains(&slot) {
        return KEYRING_CONTAINER;
    }
    0
}

/// The window's cells: the source `0xb71b48`, the money `0xb71ba0`, the type `0xb71bbc` and the
/// row array `0xb71968`. The copier fills them at a response (`0x4c1cb0`), a removal zeroes its
/// row in place (`0x4c1f59`), and a close zeroes only the source (`0x4c1da0`): the rows, the money
/// and the type stay until the next response, and the take dispatcher `0x4c2790` reads them
/// without asking for a source.
#[derive(Clone, Debug, Default, PartialEq)]
struct Window {
    /// The looted object; `None` when no loot is open.
    source: Option<u64>,
    /// The coin pile in copper, 0 once taken.
    gold: u32,
    /// The money cell is nonzero, so row 1 is the coin row: set at the response, kept once the
    /// coin is taken (-1).
    coin_slot: bool,
    /// The item rows in wire order; a taken row lands in `taken`, a gap in place.
    items: Vec<LootItem>,
    /// Wire slots taken by anyone (`SMSG_LOOT_REMOVED`), left as gaps.
    taken: Vec<u8>,
    /// The wire `loot_type`, the cell `0xb71bbc` (`0x4c2740`) a close leaves: fishing for
    /// `IsFishingLoot()`, and a disenchant window with rows left survives a close.
    loot_type: u8,
    /// The candidate array `0xc4dc38` as the last `SMSG_LOOT_MASTER_LIST` placed it
    /// ([`place_candidates`]), its one writer (`0x61c562`-`0x61c637`). It is no cell of the
    /// window: no response or close touches it, so each response carries it over, and it rides
    /// here so a step's listeners read it as their packet left it.
    master_candidates: Vec<Option<u64>>,
}

/// A clicked row resolved: the coin pile, or an item at its wire loot slot.
enum LootAction {
    Money,
    Item {
        wire_slot: u8,
        display_id: u32,
        item_id: u32,
        /// The take dispatcher branches on it (`0x4c28a9`).
        slot_type: u8,
    },
}

/// The client's candidate array: 40 slots at `0xc4dc38`, bound-checked by the getter `0x61c660`.
const MASTER_LOOT_CANDIDATE_SLOTS: usize = 40;
/// A raid subgroup's block within it (`0x61c609`).
const MEMBERS_PER_RAID_GROUP: usize = 5;

/// The candidate slots as `HandleLootMasterList 0x61c550` lays them out at its packet, split on
/// the raid roster's count as the packet finds it (`0x61c577`), not the group type: wire order
/// with no roster held (`0x61c5b9`), a raid of one included; with one, each guid in the first free
/// slot of its subgroup's block of five (`0x61c5c9`-`0x61c637`), holes kept for
/// `GroupLootDropDown_Initialize`'s "Group N" submenus (`LootFrame.lua:197-213`). The getter and the
/// give read the same array, so an index means one candidate.
fn place_candidates(candidates: &[u64], group: &GroupState) -> Vec<Option<u64>> {
    if !group.raid_held() {
        return candidates.iter().copied().map(Some).collect();
    }
    let mut slots: Vec<Option<u64>> = vec![None; MASTER_LOOT_CANDIDATE_SLOTS];
    for &guid in candidates {
        // The stored row's subgroup (`[row+8]`, `0x61c606`); a guid on no row below the count,
        // ours included, is placed nowhere (`0x61c5f9`).
        let Some(row) = group.raid.iter().find(|r| r.guid == guid) else {
            continue;
        };
        let base = usize::from(row.subgroup & GROUP_MEMBER_SUBGROUP) * MEMBERS_PER_RAID_GROUP;
        let end = (base + MEMBERS_PER_RAID_GROUP).min(MASTER_LOOT_CANDIDATE_SLOTS);
        if let Some(free) = (base..end).find(|&i| slots[i].is_none()) {
            slots[free] = Some(guid);
        }
    }
    while slots.last().is_some_and(Option::is_none) {
        slots.pop(); // trailing empties read as 0 either way
    }
    slots
}

impl Window {
    fn has_coin(&self) -> bool {
        // Both take and auto-loot test the signed money cell for a positive amount.
        (self.gold as i32) > 0
    }

    /// No money above 0 and no row left: the second half of `LootHasContents` (`0x4c2a9c`-
    /// `0x4c2ab8`).
    fn is_empty(&self) -> bool {
        !self.has_coin() && self.items.iter().all(|it| self.taken.contains(&it.slot))
    }

    /// The display rows of the fixed layout, gaps included.
    fn row_count(&self) -> u32 {
        (self.items.len() + usize::from(self.coin_slot)) as u32
    }

    /// A 1-based display row of the fixed layout; a gap answers `None`, like the hidden button.
    fn action_at(&self, index_1based: u32) -> Option<LootAction> {
        let mut index = index_1based.checked_sub(1)? as usize; // 0-based layout position
        if self.coin_slot {
            if index == 0 {
                return self.has_coin().then_some(LootAction::Money);
            }
            index -= 1;
        }
        let it = self.items.get(index)?;
        (!self.taken.contains(&it.slot)).then_some(LootAction::Item {
            wire_slot: it.slot,
            display_id: it.display_info_id,
            item_id: it.item_id,
            slot_type: it.slot_type,
        })
    }

    /// The display row of the item with `wire_slot`: its array position plus one, plus one more
    /// while the money cell is nonzero (`0x4c1f60`-`0x4c1f6b`).
    fn row_of(&self, wire_slot: u8) -> Option<u32> {
        let at = self.items.iter().position(|it| it.slot == wire_slot)?;
        Some(at as u32 + 1 + u32::from(self.coin_slot))
    }

    /// The display row at a 0-based position of the fixed layout as the getters read it, every
    /// cache only read: `None` with no window or past the end, `Some(None)` for a cleared row, the
    /// coin row first while the money cell is set.
    fn row(
        &self,
        at: usize,
        items: &Items,
        icons: Option<&ItemDisplays>,
        rolls: RollCatalogs,
    ) -> Option<Option<LootRow>> {
        self.source?;
        let mut index = at;
        if self.coin_slot {
            if index == 0 {
                return Some(self.has_coin().then(|| coin_row(self.gold)));
            }
            index -= 1;
        }
        let it = self.items.get(index)?;
        Some(
            (!self.taken.contains(&it.slot))
                .then(|| resolve_item(it, items, icons, Ask::Read, rolls)),
        )
    }

    /// `GetNumLootItems` (`0x4c2260`): the last occupied row's position plus one (`0x4c2281`), plus
    /// one while the money cell is nonzero (`0x4c229b`); 0 with no window (`0x4c226d`).
    fn count(&self) -> usize {
        if self.source.is_none() {
            return 0;
        }
        let items = self
            .items
            .iter()
            .rposition(|it| !self.taken.contains(&it.slot))
            .map_or(0, |i| i + 1);
        items + usize::from(self.coin_slot)
    }

    /// Whether a row still waits on its item record: the reference's pending count `[0xb71b44]`
    /// ([`LootState::records_pending`]). Deviation: a negative answer releases the row, where the
    /// reference's callback `0x4c2ac0` returns on a failed query and the window never opens,
    /// because an entry the server cannot describe would otherwise keep the loot shut for good.
    fn records_pending(&self, items: &Items) -> bool {
        self.items.iter().any(|it| {
            !self.taken.contains(&it.slot)
                && items.template(it.item_id, 0, Ask::Read).is_none()
                && !items.template_answered_unknown(it.item_id)
        })
    }
}

/// The cells a response's handler writes over before its copier runs, as the session it replaces
/// left them: the latch (`0x5ebb60`), the bind stash (`[0x847cec]`, `0x4c1df5`) and whether a
/// copier's end waits on records (`0x4c1e77`). The steps that session's packets queued ahead of
/// the response run on these, as each packet's dispatch ran them before the response arrived.
/// The auto-loot byte is none of them: only `SetAutoLoot` writes it (`0x5df468`), never a
/// response, so every step reads it live.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cells {
    latch: Option<u64>,
    stash: Option<u32>,
    copier_due: bool,
    /// The session's window is still open (`0xb71b48` set), so the copier's teardown signals its
    /// `LOOT_CLOSED` (`0x4c1ccb`, `0x4c1dac`): set at the response, and kept as that session's
    /// steps leave it ([`restore_live`]), a listener's close among them.
    open: bool,
}

/// What a packet signals that the VM has yet to hear, in its order on the loot lane, each with the
/// window as its packet left it, which its listeners read through the host while it fires
/// ([`on_its_window`]).
#[derive(Clone, Debug)]
enum Step {
    Deselect(u64),
    /// A removal's `LOOT_SLOT_CLEARED` with its display row (`0x4c1f77`, `0x4c276f`), window or
    /// not, on the window it left.
    Cleared {
        row: u32,
        left: Window,
    },
    /// A close's teardown's `LOOT_CLOSED` (`0x4c1cb0(0)`, `0x4c1dac`), on the window it left, the
    /// source zeroed.
    Closed(Window),
    /// `UPDATE_MASTER_LOOT_LIST`, the name callback `0x4c2fb0` a candidate's lookup registered,
    /// at its name's answer (`0x4c2fba`).
    CandidateNamed(Window),
    /// An `UnlockItem` (`0x495420`) signalled in its place: a close's own (`0x48f2bd`) or its
    /// teardown's (`0x4c1d36`), after the removal's `LOOT_SLOT_CLEARED` and before the close's
    /// `LOOT_CLOSED`, or a refusal's. Flagged when it needs a live item object.
    Unlock(u64, bool, Window),
    /// A close's `CMSG_LOOT_RELEASE` (`0x48f311`), past what the lane signals ahead of it (a
    /// removal's `LOOT_SLOT_CLEARED`, `0x4c1f77`) and an item's own unlock's `ITEM_LOCK_CHANGED`
    /// (`0x48f2bd`), and ahead of its teardown's (`0x4c1d36`).
    Release(u64),
    /// A response's copier (`0x4c1cb0`): the cells its teardown leaves, the ended session's with
    /// the source zeroed (`0x4c1da0`), its `LOOT_CLOSED` while that window is open
    /// ([`Cells::open`]), then the window it fills, and whether its end ran inside its packet,
    /// every row's record held when its handler asked for each (`0x4c1e77`, `0x4c1ea6`); unknown
    /// for a window no handler asked for. `moving`: the response's tail owes the move-start close
    /// behind that end (`0x5ebc3a`-`0x5ebc51`).
    Opened {
        ended: Window,
        window: Window,
        ends: Option<bool>,
        prior: Cells,
        moving: bool,
    },
    /// The copier's end a response's pending records held, run by the cache callback at the last
    /// answer (`0x4c2ac0`, `0x4c2afc`), on its own session's window: a later response in the
    /// frame replaced the live cells.
    CopierEnd(Window),
    /// An inventory failure's tail (`0x5e3af3`-`0x5e3b20`): `LOOT_OPENED` again while a window
    /// is open (`0xb71b48`, as the failure's packet found it) and the active player's auto-loot
    /// byte is set, read at the failure's place.
    FailureTail(Window),
    /// The sweep a close with no VM owed a disenchant window with rows left (`0x48f264` →
    /// `0x4c1fa0`).
    Sweep,
    /// `SMSG_ITEM_PUSH_RESULT`'s `OnItemPush` (`0x491a60`): `ITEM_PUSH` and the line, reading the
    /// window the packets before it left.
    Push(PendingReceive, Window),
}

/// The loot session: the window, the loot lane, the pushes waiting on their records, which outlive
/// the window, and what the loot calls owe.
#[derive(Default)]
pub(crate) struct LootState {
    window: Window,
    rolls: roll::LootRolls,
    /// The pushes waiting on their item templates, each queued again at its answer.
    waiting: Vec<PendingReceive>,
    /// The loot lane: what the packets signal that the VM has yet to hear, each stamped where it
    /// was raised ([`crate::lanes::stamp`]), each with the window its packet left.
    steps: std::collections::VecDeque<(Stamp, Step)>,
    /// The row a `LOOT_BIND_CONFIRM` is open for, the reference's `[0x847cec]`: set after the
    /// signal's handlers (`0x4c2917`, `0x4c21dc`), cleared by the confirmed send (`0x4c281a`) and
    /// by the next response (`0x4c1df5`), not by a close.
    /// Deviation: it is the display row, where the reference's is the item index plus one
    /// (`0x4c2885`), because that way an addon's `GetLootSlotInfo(arg1)` reads the row the dialog
    /// is for.
    pending_bind_confirm: Option<u32>,
    /// The candidates `GetMasterLootCandidate` looked up and the name cache missed, each a
    /// registration of the callback `0x4c2fb0` (dedupe flag 0, `0x4c2f61`), spent by the name's
    /// answer ([`Self::name_answered`]).
    name_waits: Vec<u64>,
    /// A close with `dl` clear found a disenchant window with rows left and owes its sweep
    /// (`0x48f264` → `0x4c1fa0`), run by its step on the lane ([`Step::Sweep`]), which holds the
    /// VM; a response or a close since cancels it.
    sweep_owed: bool,
    /// The owed sweep's close ran in its item source's own deactivate, the item still in the live
    /// table (`0x46496f`): the sweep, which the reference runs inside that close (`0x48f264`),
    /// reads the source resolving at its end (`0x4c2228` → `0x4c2a8c`), though the release has
    /// unlinked it by the time the lane fires.
    sweep_source_live: bool,
    /// The `UnlockItem` (`0x495420`) calls a close owes on an item source that a call or a turn
    /// runs in place, after its line ([`close_interaction_in_place`]); a window's clear keeps
    /// them. The flag marks a window source's, owed only while the guid resolves as a live item
    /// object. Every other close and the copier's ending put theirs on the lane at their place
    /// ([`close_interaction`], [`Self::open`]), as a refusal's does ([`Self::unlock_item_here`]).
    item_unlocks: Vec<(u64, bool)>,
    /// The `CMSG_LOOT_RELEASE`s such closes owe (`0x48f311`), innermost last, each sent once
    /// its line's and its own unlock's listeners have run ([`calls::Then::Release`]): a listener's
    /// `CloseLoot` inside an outer close's unlock owes its own, as the reference's nested
    /// `EndLootWindow` sends one of its own.
    release_owed: Vec<u64>,
    /// The response's copier end, `LOOT_OPENED` or the sweep, waits on its item records: the
    /// copier returns with a fetch outstanding (`0x4c1ea6`) and the cache callback ends it at the
    /// last arrival (`0x4c2afc`).
    copier_due: bool,
    /// `0xb71bc4`: a sweep of this session has run (`0x4c221e`), so the next prints no money line
    /// (`0x4c2008`); the session's end clears it (`0x4c1d95`).
    coin_line_shown: bool,
    /// What the loot steps owe once their signals' handlers have run, innermost last
    /// ([`calls::Then`]).
    then: Vec<calls::Then>,
    /// The source of the window a step fires on, while a later packet's handler has closed that
    /// session: its release and latch went at that packet, its signals are queued behind
    /// ([`LootState::take_queued_close`]).
    closed_since: Option<u64>,
}

impl LootState {
    /// The teardown's free of the candidates' callbacks `0x4c2fb0` and the pushes' `0x491ee0`,
    /// running none (`0x55f990`, `0x55c1b0`), with what the pushes held for them.
    pub(crate) fn free_store_callbacks(&mut self) {
        self.name_waits.clear();
        self.waiting.clear();
        self.rolls.free_store_callbacks();
    }

    /// The copier (`0x4c1cb0`) at a response: it ends the session in progress, then fills the
    /// window; quest items ride the same rows at `slot = items.len() + i`.
    pub(crate) fn open(&mut self, source: u64, loot_type: u8, gold: u32, items: Vec<LootItem>) {
        // The ending unlocks an item source (`0x5ebc35` → `0x48f3a0` → `0x4c1d36`), on the lane
        // ahead of the step whose firing signals the ended session's `LOOT_CLOSED` (`0x4c1dac`),
        // and clears the money line's flag (`0x4c1d95`).
        if let Some(old) = self.window.source {
            self.queue_source_unlock(old, Source::CheckedAtTheFire);
            self.coin_line_shown = false;
        }
        let ended = Window {
            source: None,
            ..self.window.clone()
        };
        let prior = Cells {
            latch: self.window.source,
            stash: self.pending_bind_confirm,
            copier_due: self.copier_due,
            open: self.window.source.is_some(),
        };
        self.window = Window {
            source: Some(source),
            gold,
            coin_slot: gold > 0, // `0x4c1de9`
            items,
            taken: Vec::new(),
            loot_type, // `0x4c1dd6`
            master_candidates: std::mem::take(&mut self.window.master_candidates),
        };
        self.pending_bind_confirm = None; // `0x4c1df5`
        self.sweep_owed = false;
        self.sweep_source_live = false;
        self.copier_due = true;
        self.queue(Step::Opened {
            ended,
            window: self.window.clone(),
            ends: None,
            prior,
            moving: false,
        });
    }

    /// The copier returned with an item record outstanding (`0x4c1ea6`), its end left to the last
    /// answer (`0x4c2afc`).
    pub(crate) fn copier_waits(&self) -> bool {
        self.copier_due
    }

    /// The response's tail on the move (`0x5ebc3a`-`0x5ebc51`) after a copier that ended inside its
    /// packet: the move-start close behind that end, which the lane runs as the response's step
    /// fires ([`end_open`]), so the copier's sends and signals go first.
    pub(crate) fn close_after_the_copier(&mut self) {
        let opened = self.steps.iter_mut().rev().find_map(|(_, s)| match s {
            Step::Opened { moving, .. } => Some(moving),
            _ => None,
        });
        if let Some(moving) = opened {
            *moving = true;
        }
    }

    /// The latch as it stood before the response's handler wrote it (`0x5ebb60`), for the steps
    /// of the session it replaces.
    pub(crate) fn note_replaced_latch(&mut self, latch: Option<u64>) {
        if let Some(prior) = self.replaced_cells_from_back() {
            prior.latch = latch;
        }
    }

    /// The last queued response's cells, the one a handler just queued.
    fn replaced_cells_from_back(&mut self) -> Option<&mut Cells> {
        self.steps.iter_mut().rev().find_map(|(_, s)| match s {
            Step::Opened { prior, .. } => Some(prior),
            _ => None,
        })
    }

    /// The first queued response's cells: those of the session the steps ahead of it belong to.
    fn replaced_cells(&mut self) -> Option<&mut Cells> {
        self.steps.iter_mut().find_map(|(_, s)| match s {
            Step::Opened { prior, .. } => Some(prior),
            _ => None,
        })
    }

    /// The copier's asks at its packet (`0x4c1e77`): each row's record looked up with the callback
    /// `0x4c2ac0`, the copier returning with any outstanding (`0x4c1ea6`), so its end waits for
    /// the last answer ([`Step::CopierEnd`]) whatever lands before the lane fires it; with none
    /// outstanding it ends inside the packet, whatever a later packet does to the window.
    pub(crate) fn ask_rows(&mut self, items: &Items, commands: &NetCommands) {
        for it in &self.window.items {
            if items
                .template(it.item_id, 0, Ask::Event(commands))
                .is_none()
            {
                items.wait_for(it.item_id, InventoryWait::LootRow);
            }
        }
        let ends = !self.records_pending(items);
        if ends {
            self.copier_due = false;
        }
        let opened = self.steps.iter_mut().rev().find_map(|(_, s)| match s {
            Step::Opened { ends, .. } => Some(ends),
            _ => None,
        });
        if let Some(verdict) = opened {
            *verdict = Some(ends);
        }
    }

    /// Queue `step` on the lane behind everything stamped before it.
    fn queue(&mut self, step: Step) {
        let stamp = Stamp(super::group::stamp());
        let at = self.steps.partition_point(|(s, _)| *s < stamp);
        self.steps.insert(at, (stamp, step));
    }

    /// The lane's head.
    fn peek(&self) -> Option<Stamp> {
        self.steps.front().map(|(s, _)| *s)
    }

    /// Take the head if `until` admits it.
    fn pop(&mut self, until: Until) -> Option<(Stamp, Step)> {
        until
            .admits(self.peek()?)
            .then(|| self.steps.pop_front())
            .flatten()
    }

    /// Whether the session a step's window `at` shows open is open still where the step fires:
    /// the replaced session's cells' ([`Cells::open`]), else the live window's.
    fn session_open(&self, at: &Window) -> bool {
        let replaced = self.steps.iter().find_map(|(_, s)| match s {
            Step::Opened { prior, .. } => Some(prior.open),
            _ => None,
        });
        at.source.is_some() && replaced.unwrap_or(self.window.source == at.source)
    }

    /// The window a step fires on is of a session a later packet's handler closed.
    fn window_closed_since(&self) -> bool {
        self.closed_since.is_some() && self.closed_since == self.window.source
    }

    /// A close a call makes on a step's window whose session a later packet's handler closed
    /// ([`Self::closed_since`]): the reference made it here, before that packet arrived, whose
    /// close then found no window (`0x48f23f`). So it takes that close's unlocks, its release and
    /// `LOOT_CLOSED` off the lane, queued ahead of the next response: whether it took a release,
    /// `None` when they were gone, signalled, and this close finds no window either.
    fn take_queued_close(&mut self, source: u64) -> Option<bool> {
        let end = self
            .steps
            .iter()
            .position(|(_, s)| matches!(s, Step::Opened { .. }))
            .unwrap_or(self.steps.len());
        let mut at = self
            .steps
            .iter()
            .take(end)
            .position(|(_, s)| matches!(s, Step::Closed(_)))?;
        self.steps.remove(at);
        // Ahead of it, the teardown's unlock, the release and the close's own unlock.
        let mut released = false;
        while let Some(before) = at.checked_sub(1) {
            match self.steps[before].1 {
                Step::Unlock(g, ..) if g == source => {}
                Step::Release(g) if g == source && !released => released = true,
                _ => break,
            }
            self.steps.remove(before);
            at = before;
        }
        Some(released)
    }

    /// Whether a later response's copier is queued: the steps ahead of it ran on the cells their
    /// session left, as each packet's dispatch ran them before the next arrived.
    fn replaced(&self) -> bool {
        self.steps
            .iter()
            .any(|(_, s)| matches!(s, Step::Opened { .. }))
    }

    /// A row's record answered, or was refused (`0x4c2ac0`; [`Window::records_pending`]'s
    /// deviation): at the last of the session's answers the copier ends (`0x4c2afc`), on the
    /// session's window as the answer finds it.
    pub(crate) fn row_answered(&mut self, items: &Items) {
        if self.copier_due && !self.records_pending(items) {
            self.copier_due = false;
            self.queue(Step::CopierEnd(self.window.clone()));
        }
    }

    /// A push's record answered (`0x491ee0`): the first push waiting on `entry` runs with its
    /// record held, and a refusal frees it unrun (`0x491ee8`, `0x491efb` → `SMemFree 0x646430`).
    pub(crate) fn push_answered(&mut self, items: &Items, entry: u32) {
        let Some(at) = self.waiting.iter().position(|r| r.entry == entry) else {
            return;
        };
        let r = self.waiting.remove(at);
        if items.template(entry, 0, Ask::Read).is_some() {
            self.queue(Step::Push(r, self.window.clone()));
        }
    }

    /// `HandleLootMasterList 0x61c550`: the array cleared (`0x61c567`) and each guid placed off
    /// the roster as the packet finds it ([`place_candidates`]). It signals nothing: the one
    /// `UPDATE_MASTER_LOOT_LIST` is a name lookup's callback (`0x4c2fb0`).
    pub(crate) fn set_master_candidates(&mut self, candidates: &[u64], group: &GroupState) {
        self.window.master_candidates = place_candidates(candidates, group);
    }

    /// `0x61c660(index)`: the candidate at a 0-based index of the array, `None` for a zero slot or
    /// an index of 40 or more (`0x61c660`-`0x61c669`).
    pub(crate) fn master_candidate(&self, index: usize) -> Option<u64> {
        if index >= MASTER_LOOT_CANDIDATE_SLOTS {
            return None;
        }
        self.window.master_candidates.get(index).copied().flatten()
    }

    /// `GetMasterLootCandidate`'s lookup on a name the cache misses: its callback `0x4c2fb0`
    /// waits on the guid, once per call (`0x4c2f61`).
    pub(crate) fn wait_for_name(&mut self, guid: u64) {
        self.name_waits.push(guid);
    }

    /// A player name's answer (`0x55f426`): each callback waiting on `guid` runs, and for a found
    /// name signals `UPDATE_MASTER_LOOT_LIST` (`0x4c2fb6`-`0x4c2fbf`), on the lane at the answer.
    pub(crate) fn name_answered(&mut self, guid: u64, found: bool) {
        let before = self.name_waits.len();
        self.name_waits.retain(|&g| g != guid);
        if found {
            for _ in self.name_waits.len()..before {
                self.queue(Step::CandidateNamed(self.window.clone()));
            }
        }
    }

    /// `ClearLootRow` (`0x4c1f00`): the row with the wire slot becomes a gap, whether or not a
    /// window is open, and `LOOT_SLOT_CLEARED` signals with its display row (`0x4c1f77`); whether
    /// one did.
    pub(crate) fn remove_slot(&mut self, wire_slot: u8) -> bool {
        let w = &mut self.window;
        if !w.items.iter().any(|it| it.slot == wire_slot) || w.taken.contains(&wire_slot) {
            return false; // `0x4c1f22`
        }
        w.taken.push(wire_slot);
        let Some(row) = self.window.row_of(wire_slot) else {
            return false;
        };
        self.queue(Step::Cleared {
            row,
            left: self.window.clone(),
        });
        true
    }

    /// `ClearLootCoinRow` (`0x4c2750`): money above 0 goes to -1, the coin row a gap, whether a
    /// window is open or not, and `LOOT_SLOT_CLEARED` signals with row 1 (`0x4c276f`); whether it
    /// was there (`0x4c2757`).
    pub(crate) fn clear_money(&mut self) -> bool {
        if !self.window.has_coin() {
            return false;
        }
        self.take_coin();
        self.queue(Step::Cleared {
            row: 1,
            left: self.window.clone(),
        });
        true
    }

    /// The money cell to -1 (`0x4c2858`, `0x4c2765`): the coin row stays a gap.
    fn take_coin(&mut self) {
        self.window.gold = 0;
    }

    /// Queues a push the net handler has already checked is ours, at its packet, or, when its
    /// record was not `held` there (`0x491a93`), keeps it for the record's answer.
    pub(crate) fn push_receive(&mut self, p: &ItemPushResult, held: bool) {
        self.enqueue_receive(p, None, held);
    }

    /// Queues another group member's push, for its line alone, as [`Self::push_receive`] does
    /// the active player's.
    pub(crate) fn push_receive_other(&mut self, p: &ItemPushResult, held: bool) {
        self.enqueue_receive(p, Some(p.player_guid), held);
    }

    fn enqueue_receive(&mut self, p: &ItemPushResult, owner: Option<u64>, held: bool) {
        let r = PendingReceive {
            created: p.created,
            entry: p.item_entry,
            count: p.count,
            from_npc: p.from_npc,
            random_property_id: p.random_property_id,
            suffix_factor: p.suffix_factor,
            in_chat: p.show_in_chat,
            container: push_container(p.bag_slot, p.item_slot),
            owner,
        };
        if held {
            self.queue(Step::Push(r, self.window.clone()));
        } else {
            self.waiting.push(r);
        }
    }

    /// The close's teardown (`0x4c1cb0(0)`): the source goes (`0x4c1da0`) and the rows stay, and
    /// the lane signals `LOOT_CLOSED` (`0x4c1dac`) at the close's place. Queued pushes outlive it.
    pub(crate) fn clear(&mut self) {
        if self.clear_here() {
            self.queue(Step::Closed(self.window.clone()));
        }
    }

    /// The teardown of a close in place ([`close_interaction_in_place`]), once its unlocks have
    /// signalled: the source zeroed, then `LOOT_CLOSED` (`0x4c1da0`, `0x4c1dac`).
    fn tear_down_here(&mut self, script: &mut UiScript) {
        if self.clear_here() {
            announce_loot_closed(script);
        }
    }

    /// [`Self::clear`] for a call or a turn that signals the teardown's `LOOT_CLOSED` in place
    /// itself; whether a window was open.
    fn clear_here(&mut self) -> bool {
        let open = self.window.source.take().is_some();
        if open {
            self.coin_line_shown = false; // `0x4c1d95`
        }
        self.copier_due = false;
        self.sweep_owed = false;
        self.sweep_source_live = false;
        open
    }

    /// Session end: drops the window, the queued pushes and the owed unlocks.
    pub(crate) fn clear_session(&mut self) {
        *self = LootState::default();
    }

    /// `UnlockItem` on `guid` inside a packet's handler, on the lane at the packet's place, its
    /// `ITEM_LOCK_CHANGED` firing whether or not the guid names an item we hold (`0x495450`); a
    /// zero guid unlocks nothing (`0x49542d`).
    pub(crate) fn unlock_item_here(&mut self, guid: u64) {
        if guid != 0 {
            self.queue(Step::Unlock(guid, false, self.window.clone()));
        }
    }

    /// The lane's queued signals dropped, as though they fired long ago: for a test that seats an
    /// open window ahead of a close that must find no open still queued ahead of it.
    #[cfg(test)]
    pub(crate) fn signals_fired(&mut self) {
        self.steps.clear();
    }

    /// The lane's queued unlock steps, taken unfired, in order, each flagged when it needs a live
    /// item object.
    #[cfg(test)]
    pub(crate) fn take_queued_unlocks(&mut self) -> Vec<(u64, bool)> {
        let mut out = Vec::new();
        self.steps.retain(|(_, s)| match s {
            Step::Unlock(g, live, _) => {
                out.push((*g, *live));
                false
            }
            _ => true,
        });
        out
    }

    /// The lane's queued release steps, taken unsent, in order.
    #[cfg(test)]
    pub(crate) fn take_queued_releases(&mut self) -> Vec<u64> {
        let mut out = Vec::new();
        self.steps.retain(|(_, s)| match s {
            Step::Release(g) => {
                out.push(*g);
                false
            }
            _ => true,
        });
        out
    }

    /// The guids the lane's queued unlock steps will unlock, in order.
    #[cfg(test)]
    pub(crate) fn queued_unlocks(&self) -> Vec<u64> {
        self.steps
            .iter()
            .filter_map(|(_, s)| match s {
                Step::Unlock(g, ..) => Some(*g),
                _ => None,
            })
            .collect()
    }

    /// Owe the window teardown's `UnlockItem` on its source, which runs only when the source
    /// resolves as a live item object (`0x48f299`/`0x48f2ab`, `0x4c1cdf`/`0x4c1d23`): checked
    /// where the unlocks run, against the objects.
    pub(crate) fn unlock_item_source(&mut self, guid: u64) {
        if benilla_protocol::guid::is_item(guid) {
            self.item_unlocks.push((guid, true));
        }
    }

    /// The window teardown's `UnlockItem` on its source, on the lane at the caller's place, ahead
    /// of what it queues next: it runs only while the source resolves as a live item object
    /// (`0x48f299`/`0x48f2ab`, `0x4c1cdf`/`0x4c1d23`), checked as the step fires unless the
    /// caller knows it does ([`Source`]).
    fn queue_source_unlock(&mut self, guid: u64, source: Source) {
        if benilla_protocol::guid::is_item(guid) {
            let checked = source == Source::CheckedAtTheFire;
            self.queue(Step::Unlock(guid, checked, self.window.clone()));
        }
    }

    /// A close's own unlock, its release when it sends one, and its teardown's unlock, on the
    /// lane at its place, each signalling or sending past the one before ([`Step::Release`]);
    /// only an item source unlocks. With nothing on the lane ahead of the release it goes now, in
    /// its place among the handler's sends.
    fn queue_source_close(&mut self, guid: u64, source: Source, release: Option<&NetCommands>) {
        self.queue_source_unlock(guid, source);
        if let Some(net) = release {
            if self.steps.is_empty() {
                let _ = net.send(ClientCommand::LootRelease { guid });
            } else {
                self.queue(Step::Release(guid));
            }
        }
        self.queue_source_unlock(guid, source);
    }

    /// The next owed unlock, flagged when it needs a live item object.
    fn take_item_unlock(&mut self) -> Option<(u64, bool)> {
        (!self.item_unlocks.is_empty()).then(|| self.item_unlocks.remove(0))
    }

    /// The last push queued, taken off the lane.
    #[cfg(test)]
    fn take_push(&mut self) -> Option<PendingReceive> {
        let at = self
            .steps
            .iter()
            .rposition(|(_, s)| matches!(s, Step::Push(..)))?;
        match self.steps.remove(at)?.1 {
            Step::Push(r, _) => Some(r),
            _ => None,
        }
    }

    /// Queued and waiting pushes, for the net handler's self-gate test.
    #[cfg(test)]
    pub(crate) fn pending_receive_count(&self) -> usize {
        let queued = self
            .steps
            .iter()
            .filter(|(_, s)| matches!(s, Step::Push(..)))
            .count();
        queued + self.waiting.len()
    }

    /// The open loot's guid; the chest lid watcher in [`crate::go_anim`] reads it too.
    pub(crate) fn source(&self) -> Option<u64> {
        self.window.source
    }

    /// `ClearLootRollState` (`0x5ebcf0`), from `SMSG_LOOT_ALL_PASSED` (`0x61b5dd`) and
    /// `SMSG_LOOT_ROLL_WON` (`0x61b97c`): the row at `slot` of the open source `guid` goes back to
    /// the type 0 its click re-reads (`0x4c28a9` → `0x5ebce0`), so the freed item loots.
    pub(crate) fn roll_resolved(&mut self, guid: u64, slot: u8) {
        if self.window.source != Some(guid) {
            return;
        }
        if let Some(row) = self.window.items.iter_mut().find(|i| i.slot == slot) {
            row.slot_type = benilla_protocol::messages::slot_type::ALLOW_LOOT;
        }
    }

    /// `LootHasContents` (`0x4c2a70`): the source resolves as any object (`0x4c2a8c`, mask 1) and
    /// has money above 0 or a row left.
    fn has_contents(&self, objects: &LootObjects) -> bool {
        self.window
            .source
            .is_some_and(|source| objects.entity(source).is_some())
            && !self.window.is_empty()
    }

    /// [`Self::has_contents`] at a sweep's end (`0x4c2228`), which reads the source resolving
    /// when its close found it live ([`Self::sweep_source_live`]), the fact spent.
    pub(super) fn sweep_has_contents(&mut self, objects: &LootObjects) -> bool {
        let live = std::mem::take(&mut self.sweep_source_live);
        self.window
            .source
            .is_some_and(|source| live || objects.entity(source).is_some())
            && !self.window.is_empty()
    }

    /// `0x48f200`'s early-out with `dl` clear (`0x48f245`-`0x48f26f`): a disenchant window
    /// (`0x4c2740` == 4) with contents (`0x4c2a70`, its source resolving) is not closed but swept
    /// (`0x48f264` → `0x4c1fa0`), with no release, no latch clear and no `LOOT_CLOSED`. Every
    /// close with `dl` clear tests it; the move-start close, `dl` set, returns instead
    /// (`0x48f25a`).
    pub(crate) fn disenchant_hold(&self, objects: &LootObjects) -> bool {
        self.window.loot_type == benilla_protocol::messages::loot_type::DISENCHANTING
            && self.has_contents(objects)
    }

    /// [`Self::disenchant_hold`] for the selection teardown's close, which holds no object manager:
    /// a set source stands in for one that resolves (`0x4c2a8c`).
    pub(crate) fn disenchant_holds(&self) -> bool {
        self.window.source.is_some()
            && self.window.loot_type == benilla_protocol::messages::loot_type::DISENCHANTING
            && !self.window.is_empty()
    }

    /// `0xb71b44` above 0: a row's item record is still being fetched, counted from the copier
    /// (`0x4c1e77`) until its callback (`0x4c2ac0`); a negative answer releases the row, as
    /// [`Window::records_pending`] has it. Deviation: a row cleared meanwhile stops counting,
    /// because `ClearLootRow` (`0x4c1f00`) cancels its callback (`0x4c1f52`) and never lowers the
    /// count (its writers are `0x4c1def`, `0x4c1e94` and `0x4c2af6` alone), so in 1.12.1 a group
    /// member's take of an uncached item before the answer leaves that corpse's window shut until
    /// the next loot response resets the count (`0x4c1def`), and ours opens.
    fn records_pending(&self, items: &Items) -> bool {
        self.window.records_pending(items)
    }

    /// Owe an inventory failure's tail to the lane, behind its line and unlocks, with whether a
    /// window is open at the failure's packet (`0x5e3aff`).
    pub(crate) fn owe_failure_tail(&mut self) {
        self.queue(Step::FailureTail(self.window.clone()));
    }

    /// Owe the hold's sweep to the lane, from a close with no VM at hand.
    pub(crate) fn owe_sweep(&mut self) {
        self.sweep_owed = true;
        self.queue(Step::Sweep);
    }
}

/// The active player's auto-loot byte (`+0x1d30`): the copier's end sweeps while it is set
/// (`0x4c1ec7`, `0x4c2b1d`), and the sweep clears it (`0x4c2219`). Each loot interaction stores it
/// through `SetAutoLoot` (`0x5df460`), from the keys held then ([`interaction_byte`]).
#[derive(Default)]
pub(crate) struct AutoLootByte(pub(crate) bool);

/// The loot CVars. `showLootSpam` is 1.12's Detailed Loot Information checkbox (`0xb4e2bc`,
/// registered at `0x48fd1c`, default `"1"`), read only by the loot-roll line composers.
/// Deviation: `autoLootDefault` is benilla's own option, 1.12 auto-looting only on a shift-click,
/// and off is 1.12's behaviour. On, every window auto-loots unless Shift is held: an interaction
/// stores the byte inverted by it ([`interaction_byte`]), and a pickpocket or disenchant window,
/// which no interaction stores the byte for, takes it at its copier's end from the Shift held
/// then.

pub(crate) struct LootConfig {
    pub(crate) auto_loot: bool,
    pub(crate) show_loot_spam: bool,
}

impl Default for LootConfig {
    fn default() -> Self {
        Self {
            // Off leaves 1.12's shift-click as the only auto-loot.
            auto_loot: false,
            // The reference's registered `"1"`.
            show_loot_spam: true,
        }
    }
}

/// The loot-target latch, the reference's `[player+0x1d28]` guid: a loot session is open on this
/// object; kneeling is [`LootKneel`]'s question. Armed at the `CMSG_LOOT` send
/// (`0x5df253`/`0x5df40d`), at `SMSG_SPELL_GO` for an `OPEN_LOCK` on a chest (`0x6e831b`), by an
/// admitted response (`0x5eb900`), and at the `CMSG_OPEN_ITEM` send (`0x5edcc0`), which is what
/// admits vmangos' type-1 answer for the item.
///
/// Deviation: our close paths clear it guid-matched, where `CloseInteraction` clears it
/// unconditionally (`0x48f2c9`), because that way closing an old window keeps a newer `CMSG_LOOT`'s
/// latch.
#[derive(Default)]
pub(crate) struct LootLatch(pub(crate) Option<u64>);

/// The coin row's icon: the reference's six-step ladder (`0x4c2460` → `0x6c62d0`), shared with
/// `GetCoinIcon` and the money cursor.
fn coin_icon(copper: u32) -> &'static str {
    benilla_ui::script::coin_icon(i64::from(copper))
}

/// One wire row for the Lua: the icon from the wire display id, the rest from the item template.
/// The link's suffix factor is 0, as the wire's `randomSuffix` always is (`LootMgr.cpp:842`).
fn resolve_item(
    item: &LootItem,
    items: &Items,
    icons: Option<&ItemDisplays>,
    ask: Ask<'_>,
    rolls: RollCatalogs,
) -> LootRow {
    let (name, quality, link) = match items.template(item.item_id, 0, ask) {
        Some(t) => {
            // The rolled name: the reference composes every display of it through `0x5d8b00`.
            let name = rolls.name(&t.name, item.random_property_id);
            (
                Some(name.clone()),
                Some(t.quality),
                Some(super::inventory::item_link_full(
                    item.item_id,
                    0,
                    item.random_property_id,
                    0,
                    &name,
                    t.quality,
                )),
            )
        }
        None => (None, None, None),
    };
    let texture = icons
        .and_then(|i| i.get(item.display_info_id))
        .and_then(|d| d.icon.clone());
    LootRow {
        name,
        texture,
        quantity: item.count,
        quality,
        is_coin: false,
        money: 0,
        item_id: item.item_id,
        link,
        // The raw id, as the client's loot record keeps it; the tooltip resolves it (`0x52b7bf`).
        random_property_id: item.random_property_id,
    }
}

/// The coin row as the getters read it while the money is above 0: its copper, which
/// `GetLootSlotInfo` spells out at the call (`0x4c2550`), and the ladder's icon.
fn coin_row(gold: u32) -> LootRow {
    LootRow {
        // Spelled out at `GetLootSlotInfo`'s call, from the money cell (`0x4c2550`).
        name: None,
        money: gold,
        texture: Some(coin_icon(gold).into()),
        // 0: `0x4c22e0`'s coin guard returns before the record read (`0x4c22fd`).
        quantity: 0,
        quality: Some(COIN_QUALITY),
        is_coin: true,
        item_id: 0,
        // No item behind it: a modified click finds nil.
        link: None,
        random_property_id: 0,
    }
}

/// Whether a take must raise `LOOT_BIND_CONFIRM` first (`0x4c28f2`/`0x4c28fb`): bind on pickup
/// and uncommon or better. An unresolved template answers false, as the reference's cache peek.
fn bind_confirm_required(items: &Items, item_id: u32) -> bool {
    items
        .template(item_id, 0, Ask::Read)
        .is_some_and(|t| t.bonding == BIND_WHEN_PICKED_UP && t.quality >= BIND_CONFIRM_MIN_QUALITY)
}

/// `CloseInteraction 0x48f200` past its early returns, the one close every loot close shares: the
/// latch drops (`0x48f2c9`), the release goes out when `release` is given (the `cl` argument,
/// `0x48f2da`) and the frame closes (`0x48f33d`). An item source's two unlocks and the teardown's
/// `LOOT_CLOSED` go on the lane at the close's place, so a packet's close signals them inside its
/// packet and an engine step's at its own, behind what the lane already holds. Returns the closed
/// source for [`DeadUnitDeselect`], the close's last step.
pub(crate) fn close_interaction(
    loot: &mut LootState,
    latch: &mut LootLatch,
    release: Option<&NetCommands>,
    items: Option<&Items>,
) -> Option<u64> {
    close_with(
        loot,
        latch,
        release,
        items,
        Unlocks::OnTheLane(Source::CheckedAtTheFire),
    )
}

/// `EndLootWindow 0x48f200(1, 0, 0)` from an engine step: nothing with no window (`0x48f23f`); a
/// disenchant window with rows left owes its sweep (`0x48f24f`, `0x48f264`); any other closes with
/// its release ([`close_interaction`]). The selection teardown's (`0x493974`) and our own death's
/// (`0x5e9a5c`).
pub(crate) fn end_loot_window(
    loot: &mut LootState,
    latch: &mut LootLatch,
    net: &NetCommands,
    items: Option<&Items>,
) {
    end_window_with(loot, latch, net, items, Source::CheckedAtTheFire);
}

/// [`end_loot_window`] from the item source's own deactivate (`0x5d869b`), which runs while the
/// item is still in the live table (`0x46496f`, ahead of its unlink after `0x464974`): both of
/// the close's `UnlockItem`s find it (`0x48f299`, `0x4c1cdf`), though the release has unlinked it
/// by the time the lane fires.
pub(crate) fn end_loot_window_on_its_item(
    loot: &mut LootState,
    latch: &mut LootLatch,
    net: &NetCommands,
    items: Option<&Items>,
) {
    end_window_with(loot, latch, net, items, Source::LiveAtTheClose);
}

fn end_window_with(
    loot: &mut LootState,
    latch: &mut LootLatch,
    net: &NetCommands,
    items: Option<&Items>,
    source: Source,
) {
    if loot.disenchant_holds() {
        loot.owe_sweep();
        loot.sweep_source_live = source == Source::LiveAtTheClose;
        return;
    }
    close_with(loot, latch, Some(net), items, Unlocks::OnTheLane(source));
}

/// [`close_interaction`] for a call or a turn that signals the unlocks and the teardown in place
/// itself, after the line the close's flag shows (`0x48f27b`): the unlocks wait in the session's
/// own list ([`unlock_closed_source`]), signalled with the window still open, and the teardown,
/// the source zeroed (`0x4c1da0`) and `LOOT_CLOSED` (`0x4c1dac`), is the caller's after them
/// ([`LootState::tear_down_here`]).
pub(crate) fn close_interaction_in_place(
    loot: &mut LootState,
    latch: &mut LootLatch,
    release: Option<&NetCommands>,
    items: Option<&Items>,
) -> Option<u64> {
    close_with(loot, latch, release, items, Unlocks::InPlace)
}

/// Where a close's two unlocks go.
#[derive(Clone, Copy)]
enum Unlocks {
    OnTheLane(Source),
    InPlace,
}

/// Where a window source's unlocks learn whether it resolves as a live item object.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// As the step fires.
    CheckedAtTheFire,
    /// It does at the close's place, its caller knows.
    LiveAtTheClose,
}

fn close_with(
    loot: &mut LootState,
    latch: &mut LootLatch,
    release: Option<&NetCommands>,
    items: Option<&Items>,
    unlocks: Unlocks,
) -> Option<u64> {
    let source = loot.source()?;
    latch.clear_for(source);
    // The teardown (`0x48f33d` → `0x4c1cb0`) cancels each row's pending fetch
    // (`0x4c1d40`-`0x4c1d68`), so a record's answer reaches no closed window.
    if let Some(items) = items {
        items.cancel_waits(InventoryWait::LootRow);
    }
    // An item source unlocks twice, each with its `ITEM_LOCK_CHANGED`: the close's own
    // `UnlockItem` (`0x48f2bd`), ahead of the release (`0x48f311`), then the frame teardown's
    // (`0x4c1d36`), ahead of its `LOOT_CLOSED` (`0x4c1dac`). So the release waits for what was
    // signalled ahead of it: the line its flag shows (`0x48f27b`), an item's first unlock, and on
    // the lane what the packet signalled before its close (`0x4c1f77`). A move-start close, the
    // one with `dl` set, returns before both unlocks and never reaches here with an item.
    match unlocks {
        Unlocks::OnTheLane(live) => {
            loot.queue_source_close(source, live, release);
            loot.clear();
        }
        Unlocks::InPlace => {
            loot.unlock_item_source(source);
            if release.is_some() {
                loot.release_owed.push(source);
            }
            loot.unlock_item_source(source);
        }
    }
    Some(source)
}

/// The VM's half of a close that signals in place: the next of an item source's two unlocks
/// (`0x48f2bd`, `0x4c1d36`), each resolved as the close's own lookup (`0x48f29e`). Both come
/// before the teardown zeroes the source (`0x4c1cb0`), so their handlers read the window open,
/// and each runs as its own turn or tail ends, the first ahead of the release
/// ([`LootState::release_owed`]), the second ahead of [`announce_loot_closed`].
fn unlock_closed_source(script: &mut UiScript, loot: &mut LootState, objects: &LootObjects) {
    if let Some(unlock) = loot.take_item_unlock() {
        fire_unlock(script, unlock, objects);
    }
}

/// The innermost close's owed release (`0x48f311`), past its line's and its own unlock's
/// listeners.
fn send_owed_release(loot: &mut LootState, net: &NetCommands) {
    if let Some(guid) = loot.release_owed.pop() {
        let _ = net.send(ClientCommand::LootRelease { guid });
    }
}

/// `UnlockItem` (`0x495420`) on a guid, with its `ITEM_LOCK_CHANGED`; one flagged as a window
/// source's only while it resolves as a live item object.
fn fire_unlock(script: &mut UiScript, (guid, live): (u64, bool), objects: &LootObjects) {
    if !live || objects.object(guid).is_some_and(|f| f.is_item()) {
        script.unlock_item(guid);
    }
}

/// The close's teardown's `LOOT_CLOSED` (`0x4c1dac`), signalled in place.
fn announce_loot_closed(script: &mut UiScript) {
    script.fire_event("LOOT_CLOSED", vec![]);
}

/// `IsLooting 0x6126b0` for the active player: its loot guid `[+0x1d28]` is set (`0x6126bc`). The
/// movement guard (`0x60e9ce`) and the stand apply (`0x5f07c6`) skip their close on a clear one
/// (`je` past `0x60e9dd`, `0x5f07d5`), so a window a releasing refusal left open with the latch
/// dropped (`0x5ebac2`) stays open through a move or a sit.
pub(super) fn loot_target_held(latch: &LootLatch) -> bool {
    latch.0.is_some()
}

/// [`close_on_move_start`], its teardown's signals on the lane or in place by `unlocks`.
fn move_start_close(
    loot: &mut LootState,
    latch: &mut LootLatch,
    commands: &NetCommands,
    items: Option<&Items>,
    unlocks: Unlocks,
) -> Option<u64> {
    let source = loot.source()?;
    if move_start_keeps(loot, source) {
        return None;
    }
    debug!("ui_loot: movement started with {source:#x} open — release");
    close_with(loot, latch, Some(commands), items, unlocks)
}

/// What a movement start's close keeps, `dl` set: a disenchant window with rows left
/// (`0x48f24a`) and an item's loot (`0x48f2ab`).
pub(super) fn move_start_keeps(loot: &LootState, source: u64) -> bool {
    use benilla_protocol::guid;
    use benilla_protocol::messages::loot_type;
    loot.window.loot_type == loot_type::DISENCHANTING && !loot.window.is_empty()
        || guid::is_item(source)
}

/// A borrowing lookup seam, not another object store.
#[derive(Clone, Copy)]
pub(crate) struct LootObjects<'a>(pub &'a ObjectWorld);
impl<'a> LootObjects<'a> {
    fn entity(&self, guid: u64) -> Option<u64> {
        self.0.object(guid).map(|_| guid)
    }
    fn object(&self, guid: u64) -> Option<&'a ObjectFields> {
        self.0.object(guid).map(|r| &r.fields)
    }
    fn player(&self) -> Option<&'a ObjectFields> {
        self.0.active_player().and_then(|g| self.object(g))
    }
    fn dead_unit(&self, guid: Option<u64>) -> Option<u64> {
        let guid = guid?;
        let r = self.0.object(guid)?;
        (r.is_unit() && (r.fields.unit_health().unwrap_or(0) as i32) <= 0).then_some(guid)
    }
    fn is_unit(&self, guid: u64) -> bool {
        self.0.object(guid).is_some_and(|r| r.is_unit())
    }
}
#[derive(Clone, Debug)]
pub enum LootEffect {
    Interaction {
        guid: Option<u64>,
        operation: &'static str,
    },
    Error(&'static str),
    CoinSound,
    PickupSound {
        display_id: u32,
    },
    Deselect(u64),
    Money(String),
    /// The stock UI event already fired; the independent optional chat-file
    /// tee/logging owner still owes this line, never another UI dispatch.
    ChatFileTee {
        event: &'static str,
        text: String,
    },
}
impl calls::LootSteps<'_> {
    fn after_close(&mut self, closed: Option<u64>) {
        if let Some(guid) = self.objects.dead_unit(closed) {
            self.loot.queue(Step::Deselect(guid));
        }
    }
}
impl LootConfig {
    pub(crate) fn from_cvars(cvars: &super::cvars::Cvars) -> Self {
        Self {
            auto_loot: cvars.flag("autoLootDefault").unwrap_or(false),
            show_loot_spam: cvars.flag("showLootSpam").unwrap_or(true),
        }
    }
}
pub(crate) fn handles_record(wait: InventoryWait) -> bool {
    matches!(wait, InventoryWait::LootRow | InventoryWait::Push | InventoryWait::LootRoll(_))
}
pub(crate) fn handles_event(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::LootResponse { .. }
            | SessionEvent::LootError { .. }
            | SessionEvent::LootRemoved { .. }
            | SessionEvent::LootMoneyNotify { .. }
            | SessionEvent::LootClearMoney
            | SessionEvent::LootReleaseResponse { .. }
            | SessionEvent::LootMasterList { .. }
            | SessionEvent::PlayerName { .. }
            | SessionEvent::FishNotHooked
            | SessionEvent::FishEscaped
            | SessionEvent::ItemPushResult(_)
            | SessionEvent::LootStartRoll(_)
            | SessionEvent::LootRoll(_)
            | SessionEvent::LootAllPassed(_)
            | SessionEvent::LootRollWon(_)
    )
}
impl LootState {
    pub(crate) fn peek_stamp(&self) -> Option<u64> {
        self.peek().map(|s| s.0)
    }
}
/// The `loot_type`s a cold latch admits (`0x5eb94b`, `0x5eb953`, `0x5eb95b`): pickpocketing,
/// fishing and disenchanting, which the server starts. `CORPSE` (1) answers our own `CMSG_LOOT`
/// or `CMSG_OPEN_ITEM` (`SpellHandler.cpp:227`).
const SERVER_STARTED_LOOT: [u8; 3] = [2, 3, 4];

/// `SMSG_LOOT_RESPONSE`'s item shape, behind the admission gate `0x5eb924`: it opens when the
/// latch holds the packet's guid, or when the latch is cold and the type is server-started.
/// Anything else is refused (`0x5eb963`): no window, a `CMSG_LOOT_RELEASE` for the packet's guid,
/// the latch cleared whatever it held, and `UnlockItem` on the packet's guid (`0x5eb9de`). An
/// admitted one for an object we hold writes the latch (`0x5ebb60`) and plays no anim; a chest
/// already knelt at its `SMSG_SPELL_GO` (`0x6e831b`).
fn admit_response(
    guid: u64,
    loot_type: u8,
    latch: &mut LootLatch,
    loot: &mut LootState,
    net: &NetCommands,
) -> bool {
    let accept = match latch.0 {
        Some(latched) => latched == guid,
        None => SERVER_STARTED_LOOT.contains(&loot_type),
    };
    if !accept {
        // Inert against vmangos: a corpse always pre-arms, a chest or fishing answer is 2 or 3.
        debug!(
            "net: loot response {guid:#x} type {loot_type} REFUSED (latch {:?})",
            latch.0
        );
        if loot_type != 0 {
            let _ = net.send(ClientCommand::LootRelease { guid });
        }
        latch.0 = None; // not guid-matched: `0x5eb9d2` clears whatever was there
        loot.unlock_item_here(guid);
        return false;
    }
    true
}

/// The default arm is code 7's arm (`0x5eba11 ja 0x5ebabd`), so it releases; the compare is
/// unsigned, so codes 0..3 and 15..255 all land there.
const DEFAULT_ARM_RELEASES: bool = true;

/// One arm of the loot-refusal jump table: the message it pushes, and whether it falls into the
/// release tail at `0x5ebac2`.
struct LootRefusal {
    /// The `GlobalStrings` key of the id the arm hands `CGGameUI::DisplayError` (`0x496720`).
    key: &'static str,
    /// The tail zeroes the loot guid (our [`LootLatch`]), runs `UnlockItem 0x495420` and
    /// `RecomputeBaseAnim 0x5fd9e0(-1)`: it ends the kneel.
    releases: bool,
}

/// The reference's refusal jump table for codes 4..=14 (`0x5eba0b`, entries at `0x5ebc64`). The
/// four that answer an already-open window (10, 12, 13, 14) skip the release tail. Every other
/// code takes the default, `ERR_LOOT_DIDNT_KILL`: 1.12 has no string for vmangos'
/// `ALREADY_PICKPOCKETED` (15) or `NOT_WHILE_SHAPESHIFTED` (16).
fn loot_refusal(reason: u8) -> LootRefusal {
    use benilla_protocol::messages::loot_error as e;
    // A gap in the vmangos enum, but a real arm of the client's table.
    const UNNAMED_DIDNT_KILL: u8 = 7;
    let (key, releases) = match reason {
        e::TOO_FAR => ("ERR_LOOT_TOO_FAR", true),
        e::BAD_FACING => ("ERR_LOOT_BAD_FACING", true),
        e::LOCKED => ("ERR_LOOT_LOCKED", true),
        UNNAMED_DIDNT_KILL => ("ERR_LOOT_DIDNT_KILL", true),
        e::NOTSTANDING => ("ERR_LOOT_NOTSTANDING", true),
        e::STUNNED => ("ERR_LOOT_STUNNED", true),
        e::PLAYER_NOT_FOUND => ("ERR_LOOT_PLAYER_NOT_FOUND", false),
        e::PLAY_TIME_EXCEEDED => ("ERR_PLAY_TIME_EXCEEDED", true),
        e::MASTER_INV_FULL => ("ERR_LOOT_MASTER_INV_FULL", false),
        e::MASTER_UNIQUE_ITEM => ("ERR_LOOT_MASTER_UNIQUE_ITEM", false),
        e::MASTER_OTHER => ("ERR_LOOT_MASTER_OTHER", false),
        _ => ("ERR_LOOT_DIDNT_KILL", DEFAULT_ARM_RELEASES),
    };
    LootRefusal { key, releases }
}

impl LootLatch {
    pub(crate) fn clear_for(&mut self, guid: u64) {
        if self.0 == Some(guid) {
            self.0 = None;
        }
    }
}
fn close_on_move_start(
    loot: &mut LootState,
    latch: &mut LootLatch,
    commands: &NetCommands,
    items: Option<&Items>,
) -> Option<u64> {
    move_start_close(
        loot,
        latch,
        commands,
        items,
        Unlocks::OnTheLane(Source::CheckedAtTheFire),
    )
}

/// Pinned resolve_loot_kneel plus the native driver's stationary/mount gates.
/// Self reads the target-class latch; remote units read only their source flags.
pub(crate) fn kneels(objects: &ObjectWorld, latch: &LootLatch, guid: u64) -> bool {
    let Some(actor) = objects.object(guid).filter(|r| r.is_unit()) else {
        return false;
    };
    if actor.fields.unit_mount_display_id() != 0
        || actor.animation_motion().flags
            & menilla_assets::source_creature_animation::move_flags::ANY_MOVE
            != 0
    {
        return false;
    }
    if objects.active_player() != Some(guid) {
        let flags = actor.fields.unit_flags();
        return flags & 0x400 != 0 && flags & 0x1000_0000 == 0;
    }
    latch
        .0
        .and_then(|g| objects.object(g))
        .is_some_and(|target| match target.body {
            menilla_session::world::ObjectBody::World {
                kind: benilla_protocol::EntityKind::GameObject,
                ..
            } => target.fields.gameobject_type_id() != 17,
            menilla_session::world::ObjectBody::World {
                kind: benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player,
                ..
            } => target.fields.unit_health().unwrap_or(0) == 0,
            _ => false,
        })
}
