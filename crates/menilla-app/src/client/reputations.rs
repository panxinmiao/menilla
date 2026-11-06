//! Pinned631 reputation slots, live reads, packet writes and synchronous verbs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! A cloned handle shares the real 64 slots and forced table. Native ingress
//! executes each message's writes and handler debts before advancing its next
//! packet; list debts run where the source replay log places them, including the
//! visible adder before its flag write. No ECS change tracking or second store
//! snapshot is needed. Callers must drop their SharedState borrow before invoking
//! a debt consumer that enters Lua, and must not defer List debts to final state.

mod event;
pub(crate) mod live;

use benilla_protocol::{messages::FACTION_LIST_LEN, ObjectFields};
use benilla_ui::script::{CallTail, ReputationCall, ReputationListOp, UiScript};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
use std::sync::{
    atomic::{AtomicI32, AtomicU8, Ordering},
    Arc, RwLock,
};

#[derive(Default)]
struct Slot {
    flags: AtomicU8,
    standing: AtomicI32,
}
struct Slots([Slot; FACTION_LIST_LEN]);
impl Default for Slots {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Slot::default()))
    }
}

/// Source `net::Reputations`: wire standing excludes the player's DBC base.
#[derive(Default, Clone)]
pub(crate) struct Reputations {
    slots: Arc<Slots>,
    forced: Arc<RwLock<Vec<(u32, u32)>>>,
}

impl Reputations {
    pub(crate) fn slot(&self, slot: usize) -> (u8, i32) {
        self.slots.0.get(slot).map_or((0, 0), |cell| {
            (
                cell.flags.load(Ordering::Relaxed),
                cell.standing.load(Ordering::Relaxed),
            )
        })
    }
    pub(crate) fn flags(&self, slot: usize) -> u8 {
        self.slot(slot).0
    }
    pub(crate) fn standing(&self, slot: usize) -> i32 {
        self.slot(slot).1
    }
    pub(crate) fn set_slots(&mut self, slots: &[(u8, i32)]) {
        for (index, cell) in self.slots.0.iter().enumerate() {
            let (flags, standing) = slots.get(index).copied().unwrap_or((0, 0));
            cell.flags.store(flags, Ordering::Relaxed);
            cell.standing.store(standing, Ordering::Relaxed);
        }
    }
    pub(crate) fn set_flags(&mut self, slot: usize, flags: u8) {
        if let Some(cell) = self.slots.0.get(slot) {
            cell.flags.store(flags, Ordering::Relaxed);
        }
    }
    pub(crate) fn set_standing(&mut self, slot: usize, standing: i32) {
        if let Some(cell) = self.slots.0.get(slot) {
            cell.standing.store(standing, Ordering::Relaxed);
        }
    }
    pub(crate) fn set_forced(&mut self, table: Vec<(u32, u32)>) {
        *self.forced.write().unwrap_or_else(|e| e.into_inner()) = table;
    }
    pub(crate) fn forced_rank(&self, faction: u32) -> Option<u32> {
        self.forced
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|&&(id, _)| id == faction)
            .map(|&(_, rank)| rank)
    }
    pub(crate) fn forced(&self) -> Vec<(u32, u32)> {
        self.forced
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub(crate) fn tear_down(&mut self) {
        self.set_forced(Vec::new());
        self.set_slots(&[]);
    }
    #[cfg(test)]
    pub(crate) fn from_slots(slots: Vec<(u8, i32)>) -> Self {
        let mut store = Self::default();
        store.set_slots(&slots);
        store
    }
    #[cfg(test)]
    pub(crate) fn empty() -> &'static Self {
        static EMPTY: std::sync::LazyLock<Reputations> = std::sync::LazyLock::new(Default::default);
        &EMPTY
    }
}

/// Temporary facts read from the canonical held self descriptor at this call.
/// Optional race/class preserve the net handler's stricter self_facts gate;
/// live pane reads use the source's zero defaults for those two missing bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlayerFacts {
    pub race: Option<u8>,
    pub class: Option<u8>,
    pub female: bool,
    pub level: Option<u32>,
    pub in_combat: bool,
    pub watched: Option<i32>,
}
impl PlayerFacts {
    pub(crate) fn read(fields: &ObjectFields) -> Self {
        Self {
            race: fields.unit_race(),
            class: fields.unit_class(),
            female: fields.unit_gender() == Some(1),
            level: fields.unit_level(),
            in_combat: fields.unit_flags() & 0x8_0000 != 0,
            watched: fields.player_watched_faction(),
        }
    }
    fn ranks(self) -> Option<(u8, u8)> {
        Some((self.race?, self.class?))
    }
}

/// Each real consumer is owed at this point. List changes must run inside the
/// handler before its next write; UPDATE_FACTION and reaction notices join the
/// packet's source lane. Chat/tutorial/quest owners must remain explicit if absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReputationDebt {
    List(ReputationListOp),
    StandingChange {
        list_id: u32,
        faction_id: u32,
        name: String,
        old: i32,
        standing: i32,
    },
    StandingLine {
        faction_id: u32,
        name: String,
        rank: u8,
        female: bool,
    },
    QuestGiverReask,
    QuestLogRankMoved,
    RefreshPlayerReaction,
    TutorialReputation,
    UpdateFaction,
    /// Source ERR_NOT_IN_COMBAT at the verb's input-event place, no write/send.
    NotInCombat,
    /// The native owner reports a closed real command channel explicitly.
    SendFailed(&'static str),
}

impl Reputations {
    /// The engine half of ScriptCall::Reputation, before the returned VM tail.
    /// Sending happens inside this call. Watch reads the descriptor and waits for
    /// the server field; it never invents an optimistic watched-faction write.
    pub(crate) fn apply_call(
        &mut self,
        call: ReputationCall,
        player: Option<PlayerFacts>,
        sender: &Sender<ClientCommand>,
        mut emit: impl FnMut(ReputationDebt),
    ) -> Option<CallTail> {
        use benilla_formats::faction_flags as flag;
        match call {
            ReputationCall::AtWar {
                rep_list_id,
                at_war,
            } => {
                if player.is_some_and(|p| p.in_combat) {
                    emit(ReputationDebt::NotInCombat);
                    return None;
                }
                let flags = self.flags(rep_list_id as usize);
                let now = at_war && flags & flag::PEACE_FORCED == 0;
                self.set_flags(
                    rep_list_id as usize,
                    if now {
                        flags | flag::AT_WAR
                    } else {
                        flags & !flag::AT_WAR
                    },
                );
                if sender
                    .send(ClientCommand::SetFactionAtWar {
                        rep_list_id,
                        at_war,
                    })
                    .is_err()
                {
                    emit(ReputationDebt::SendFailed("SetFactionAtWar"));
                }
                Some(Box::new(move |script: &mut UiScript| {
                    script.set_faction_at_war(rep_list_id, now)
                }))
            }
            ReputationCall::Inactive {
                rep_list_id,
                inactive,
            } => {
                let flags = self.flags(rep_list_id as usize);
                self.set_flags(
                    rep_list_id as usize,
                    if inactive {
                        flags | flag::INACTIVE
                    } else {
                        flags & !flag::INACTIVE
                    },
                );
                if sender
                    .send(ClientCommand::SetFactionInactive {
                        rep_list_id,
                        inactive,
                    })
                    .is_err()
                {
                    emit(ReputationDebt::SendFailed("SetFactionInactive"));
                }
                Some(Box::new(move |script: &mut UiScript| {
                    script.set_faction_inactive(rep_list_id, inactive)
                }))
            }
            ReputationCall::Watch(slot) => {
                let player = player?;
                if player.watched.unwrap_or(0) != slot
                    && sender
                        .send(ClientCommand::SetWatchedFaction { rep_list_id: slot })
                        .is_err()
                {
                    emit(ReputationDebt::SendFailed("SetWatchedFaction"));
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
