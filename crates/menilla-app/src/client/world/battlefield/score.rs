//! Battlefield score rows and their deferred name rebuilds, ported from ui_battlefield_score.rs.
//! Pinned Benilla 63167449. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::time::Instant;

use benilla_protocol::messages::{PvpLogData, PvpLogRow};
use benilla_ui::{
    crt::{qsort, str_cmp_i},
    script::{
        live::LiveAsk, BattlefieldScoreRead, BattlefieldScoreRow, BattlefieldScoreRowQuery,
        BattlefieldScoreSummary, BattlefieldScoreSummaryQuery, BattlefieldStatColumn,
        BattlefieldStatColumnQuery,
    },
};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;

use crate::client::{names::NameCache, query_cache::Ask, ClientCatalogs};

use super::request_due;

struct Row {
    wire: PvpLogRow,
    team: i8,
}

pub(super) struct Scoreboard {
    rows: Vec<Row>,
    filtered: usize,
    ended: bool,
    winner: u8,
    filter: i8,
    columns: Vec<BattlefieldStatColumn>,
    name_waits: Vec<u64>,
    freed_pending: bool,
    last_request: Option<Instant>,
}

impl Default for Scoreboard {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            filtered: 0,
            ended: false,
            winner: 0,
            filter: -1,
            columns: Vec::new(),
            name_waits: Vec::new(),
            freed_pending: false,
            last_request: None,
        }
    }
}

impl Scoreboard {
    pub(super) fn apply(
        &mut self,
        data: PvpLogData,
        commands: &Sender<ClientCommand>,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> bool {
        self.name_waits.clear();
        self.freed_pending = false;
        self.ended = data.ended;
        self.winner = data.winner.unwrap_or(0);
        self.rows = data
            .rows
            .into_iter()
            .map(|wire| Row { wire, team: -1 })
            .collect();
        for row in &self.rows {
            let guid = row.wire.guid;
            if names.resolve_player(guid, Ask::Event(commands)).is_none() {
                self.name_waits.push(guid);
            }
        }
        self.rebuild(names, catalogs)
    }

    pub(super) fn wants_name(&self, guid: u64) -> bool {
        self.name_waits.contains(&guid)
    }

    pub(super) fn name_answered(
        &mut self,
        guid: u64,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> bool {
        let before = self.name_waits.len();
        self.name_waits.retain(|&g| g != guid);
        before != self.name_waits.len() && self.rebuild(names, catalogs)
    }

    pub(super) fn free_store_callbacks(&mut self) {
        self.freed_pending |= !self.name_waits.is_empty();
        self.name_waits.clear();
    }

    pub(super) fn filter(
        &mut self,
        filter: i8,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> bool {
        self.filter = filter;
        self.rebuild(names, catalogs)
    }

    pub(super) fn active(
        &mut self,
        map: u32,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> bool {
        // The status handler takes the first contiguous run of matching stat rows.
        self.columns.clear();
        if let Some(table) = catalogs.world_state_ui.as_ref() {
            for (_, row) in table.rows() {
                if (row.map_id == map || row.map_id == u32::MAX) && row.ui_type == 2 {
                    self.columns.push(BattlefieldStatColumn {
                        text: row.text.clone(),
                        icon: row.icon.clone(),
                        tooltip: row.tooltip.clone(),
                    });
                } else if !self.columns.is_empty() {
                    break;
                }
            }
        }
        self.filter(-1, names, catalogs)
    }

    pub(super) fn clear_columns(&mut self) {
        self.columns.clear();
    }

    fn rebuild(&mut self, names: &NameCache, catalogs: &ClientCatalogs) -> bool {
        if self.freed_pending || !self.name_waits.is_empty() {
            return false;
        }
        let side = |guid| {
            names
                .player_traits(guid)
                .map(|(race, _, _)| catalogs.race_teams.get(&race).copied().unwrap_or(-1))
        };
        for row in &mut self.rows {
            row.team = side(row.wire.guid).unwrap_or(0);
        }
        let filter = self.filter;
        self.filtered = self
            .rows
            .iter()
            .filter(|r| filter == -1 || r.team == filter)
            .count();
        qsort(&mut self.rows, |a, b| {
            let (a, b) = (&a.wire, &b.wire);
            let (Some(na), Some(nb)) = (
                names.resolve_player(a.guid, Ask::Read),
                names.resolve_player(b.guid, Ask::Read),
            ) else {
                return 0;
            };
            if filter != -1 {
                let (ta, tb) = (side(a.guid).unwrap_or(-1), side(b.guid).unwrap_or(-1));
                if ta != tb {
                    return if ta != filter { 1 } else { -1 };
                }
            }
            let down = |x: u32, y: u32| (x != y).then_some(if y < x { -1 } else { 1 });
            down(a.killing_blows, b.killing_blows)
                .or_else(|| down(b.deaths, a.deaths))
                .or_else(|| down(a.honor_gained, b.honor_gained))
                .unwrap_or_else(|| str_cmp_i(na, nb))
        });
        true
    }

    pub(super) fn request_due(&mut self, now: Instant) -> bool {
        request_due(&mut self.last_request, now)
    }

    fn row(
        &self,
        i: i32,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> Option<BattlefieldScoreRead> {
        let block = self.rows.get(usize::try_from(i).ok()?.checked_sub(1)?)?;
        let wire = &block.wire;
        let name = names.resolve_player(wire.guid, Ask::Read);
        let (race, class, _) = names.player_traits(wire.guid).unwrap_or_default();
        let mut stats = [0; 8];
        for (slot, value) in stats.iter_mut().zip(&wire.stats) {
            *slot = *value;
        }
        Some(BattlefieldScoreRead {
            named: name.is_some(),
            row: BattlefieldScoreRow {
                name: name.unwrap_or_default().to_owned(),
                killing_blows: wire.killing_blows,
                honorable_kills: wire.honorable_kills,
                deaths: wire.deaths,
                honor_gained: wire.honor_gained,
                faction: i32::from(block.team),
                rank: wire.rank as i32,
                race: catalogs
                    .races
                    .as_ref()
                    .and_then(|r| r.names(u32::from(race)))
                    .map(|(n, _)| n.to_owned()),
                class: catalogs.classes.name(u32::from(class)).map(str::to_owned),
                stats,
            },
        })
    }

    pub(super) fn live(
        &self,
        ask: &mut LiveAsk<'_>,
        names: &NameCache,
        catalogs: &ClientCatalogs,
    ) -> bool {
        ask.answer(|_: &BattlefieldScoreSummaryQuery| {
            Some(BattlefieldScoreSummary {
                filtered: self.filtered,
                ended: self.ended,
                winner: self.winner,
                columns: self.columns.len(),
            })
        }) || ask.answer(|q: &BattlefieldScoreRowQuery| Some(self.row(q.0, names, catalogs)))
            || ask.answer(|q: &BattlefieldStatColumnQuery| {
                Some(
                    usize::try_from(q.0)
                        .ok()
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| self.columns.get(i))
                        .cloned(),
                )
            })
    }
}
