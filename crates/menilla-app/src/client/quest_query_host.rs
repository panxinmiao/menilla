//! Pinned631 quest sweep placement over the sole descriptor and status owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    host::SharedState, quest_markers::QueryEffect, relations::LiveRelations, ClientCatalogs,
    ClientHost, HostAction,
};

#[derive(Debug)]
pub enum QuestBoundary {
    /// Taxi has not acquired its source FlightMasterStatus cell yet.
    ClearFlightMaster { guid: u64 },
}

fn run(s: &mut SharedState, c: &ClientCatalogs, death: bool) {
    let reask = s.quest_statuses.reask_epoch();
    let latch = s.quest_giver.latch_epoch();
    let moved = if death {
        false
    } else {
        std::mem::take(&mut s.quest_relations_changed)
    };
    let SharedState {
        objects,
        names,
        reputations,
        group_roster,
        quest_queries,
        quest_statuses,
        commands,
        actions,
        ..
    } = s;
    let relations = LiveRelations {
        objects,
        names,
        factions: Some(&c.factions),
        reputations,
        roster: Some(group_roster),
        self_guid: objects.self_guid(),
    };
    let effects = if death {
        quest_queries.sweep_now(objects, &relations, quest_statuses)
    } else {
        quest_queries.update(objects, &relations, quest_statuses, reask, latch, moved)
    };
    for effect in effects {
        match effect {
            QueryEffect::Send(command) => {
                let _ = commands.send(command);
            }
            QueryEffect::ClearFlightMaster { guid } => {
                actions.push(HostAction::Quest(QuestBoundary::ClearFlightMaster { guid }))
            }
        }
    }
}
impl ClientHost {
    pub(super) fn quest_query_frame(&mut self) {
        run(&mut self.shared.borrow_mut(), &self.catalogs, false);
    }
    pub(super) fn quest_query_death(&mut self) {
        run(&mut self.shared.borrow_mut(), &self.catalogs, true);
    }
}
