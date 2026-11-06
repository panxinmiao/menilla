//! Source net/session reputation handlers; debts are emitted at their write place.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{live, PlayerFacts, ReputationDebt as Debt, Reputations};
use benilla_formats::{faction_flags as flag, reputation_rank, FactionCatalog};
use benilla_protocol::{messages::FACTION_LIST_LEN, SessionEvent};
use benilla_ui::script::ReputationListOp;

fn slot(list_id: u32, opcode: &str) -> Option<usize> {
    let index = usize::try_from(list_id).ok()?;
    if index >= FACTION_LIST_LEN {
        log::warn!("net: {opcode} names reputation slot {list_id}, past the {FACTION_LIST_LEN}-entry faction list — dropped");
        return None;
    }
    Some(index)
}

fn line(id: u32, rank: u8, catalog: &FactionCatalog, female: bool, emit: &mut impl FnMut(Debt)) {
    if let Some(name) = catalog.faction_name(id) {
        emit(Debt::StandingLine {
            faction_id: id,
            name: name.to_owned(),
            rank,
            female,
        });
    }
}

impl Reputations {
    /// Call through a cloned shared handle outside the SharedState borrow. Each
    /// List debt must be consumed now, before this function's next store write.
    /// UPDATE_FACTION/reaction debts are queued at this place and fired at this
    /// packet's end, before any later packet mutates the shared slots.
    /// Returns false for event families owned elsewhere.
    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        catalog: Option<&FactionCatalog>,
        player: Option<PlayerFacts>,
        mut emit: impl FnMut(Debt),
    ) -> bool {
        let facts = player.and_then(|player| {
            player
                .ranks()
                .map(|(race, class)| (race, class, player.female))
        });
        match event {
            SessionEvent::Reputations { standings } => {
                self.set_slots(standings);
                if facts.is_some() {
                    emit(Debt::List(ReputationListOp::Rebuild));
                }
                for _ in 0..1 + 2 * usize::from(facts.is_some()) {
                    emit(Debt::UpdateFaction);
                }
            }
            SessionEvent::ForcedReactions { reactions } => {
                self.set_forced(reactions.clone());
                if player.is_some() {
                    emit(Debt::RefreshPlayerReaction);
                }
            }
            SessionEvent::ReputationVisible { list_id } => {
                let Some(index) = slot(*list_id, "SMSG_SET_FACTION_VISIBLE") else {
                    return true;
                };
                let flags = self.flags(index);
                let listed = flags & flag::VISIBLE == 0;
                if listed {
                    emit(Debt::List(ReputationListOp::Edit {
                        listed: vec![*list_id],
                        sort: false,
                    }));
                    // Source visible_line reads the old flag and the current wire standing.
                    if let (Some(catalog), Some((race, class, female))) = (catalog, facts) {
                        if let Some((id, info)) =
                            live::faction_of_slot(catalog, *list_id, race, class)
                        {
                            line(
                                id,
                                reputation_rank(info.base_for(race, class) + self.standing(index)),
                                catalog,
                                female,
                                &mut emit,
                            );
                        }
                    }
                }
                self.set_flags(index, flags | flag::VISIBLE);
                if listed {
                    emit(Debt::List(ReputationListOp::Edit {
                        listed: vec![],
                        sort: true,
                    }));
                    emit(Debt::UpdateFaction);
                }
            }
            SessionEvent::ReputationAtWar {
                list_id,
                flags: wire,
            } => {
                if let Some(index) = slot(*list_id, "SMSG_SET_FACTION_ATWAR") {
                    let flags = self.flags(index);
                    self.set_flags(
                        index,
                        if wire & flag::AT_WAR != 0 {
                            flags | flag::AT_WAR
                        } else {
                            flags & !flag::AT_WAR
                        },
                    );
                }
                // Even an unchanged/invalid slot owes this packet's own signal.
                emit(Debt::List(ReputationListOp::Edit {
                    listed: vec![],
                    sort: false,
                }));
                emit(Debt::UpdateFaction);
            }
            SessionEvent::ReputationDelta { standings } => {
                let ranks = catalog.zip(facts);
                let rank = |store: &Reputations, index| {
                    ranks.map(|(catalog, (race, class, _))| {
                        live::slot_rank(catalog, store, race, class, index)
                    })
                };
                let mut flags_moved = false;
                let mut rank_moved = false;
                for (n, &(list_id, standing)) in standings.iter().enumerate() {
                    let Some(index) = slot(list_id, "SMSG_SET_FACTION_STANDING") else {
                        continue;
                    };
                    let (stored, was) = self.slot(index);
                    let old = rank(self, index);
                    self.set_standing(index, standing);
                    // Only packet entry zero, not the first valid entry, prints this change.
                    if n == 0 {
                        if let Some(catalog) = catalog.filter(|_| stored & flag::HIDDEN == 0) {
                            if standing - was != 0 {
                                if let Ok(index) = i32::try_from(list_id) {
                                    if let Some((id, name)) = catalog
                                        .reputation_factions()
                                        .find(|(_, info)| info.rep_index == index)
                                        .and_then(|(id, _)| {
                                            catalog.faction_name(id).map(|name| (id, name))
                                        })
                                    {
                                        emit(Debt::StandingChange {
                                            list_id,
                                            faction_id: id,
                                            name: name.to_owned(),
                                            old: was,
                                            standing,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    let changed_line = ranks.and_then(|(catalog, (race, class, female))| {
                        live::delta_line((list_id, standing), stored, was, catalog, race, class)
                            .map(|(id, rank)| (catalog, id, rank, female))
                    });
                    let mut flags = stored;
                    let listed = flags & (flag::VISIBLE | flag::HIDDEN) == 0;
                    if listed {
                        flags |= flag::VISIBLE;
                        emit(Debt::List(ReputationListOp::Edit {
                            listed: vec![list_id],
                            sort: false,
                        }));
                        if let Some((catalog, id, rank, female)) = changed_line {
                            line(id, rank, catalog, female, &mut emit);
                        }
                    }
                    if let (Some(old), Some(new)) = (old, rank(self, index)) {
                        rank_moved |= new != old;
                        if new < 2 {
                            flags |= flag::AT_WAR;
                        } else if new > old {
                            flags &= !flag::AT_WAR;
                        }
                    }
                    if flags != stored {
                        flags_moved = true;
                        self.set_flags(index, flags);
                    }
                    if !listed {
                        if let Some((catalog, id, rank, female)) = changed_line {
                            line(id, rank, catalog, female, &mut emit);
                        }
                    }
                }
                emit(Debt::QuestGiverReask);
                emit(Debt::List(ReputationListOp::Edit {
                    listed: vec![],
                    sort: flags_moved,
                }));
                if flags_moved {
                    emit(Debt::UpdateFaction);
                }
                if rank_moved {
                    emit(Debt::QuestLogRankMoved);
                    emit(Debt::RefreshPlayerReaction);
                }
                if player
                    .and_then(|p| p.level)
                    .is_some_and(|level| level as i32 >= 10)
                {
                    emit(Debt::TutorialReputation);
                }
                emit(Debt::UpdateFaction);
            }
            // Source session teardown, never an ordinary worldport.
            SessionEvent::LoggedOut | SessionEvent::Disconnected { .. } => self.tear_down(),
            _ => return false,
        }
        true
    }
}
