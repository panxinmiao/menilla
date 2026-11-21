//! Source battlefield list, queue and packet-time UI signals.
//! Pinned Benilla 63167449. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::time::{Duration, Instant};

use benilla_formats::MapCatalog;
use benilla_protocol::{
    messages::{BattlefieldList, BattlefieldPosition, BattlefieldPositions, BattlefieldStatus},
    SessionEvent,
};
use benilla_ui::{
    script::{
        live::LiveAsk, BattlefieldCall, BattlefieldListQuery, BattlefieldListView,
        BattlefieldMapInfo, BattlefieldQueueSlot, BattlefieldSlotQuery, BattlefieldTimes,
        BattlefieldTimesQuery, UiScript,
    },
    strings::{fill, Arg},
};
use menilla_session::ClientCommand;

use crate::client::{
    chat::system_line,
    host::{display_key, trigger_tutorial, HostAction, SharedState},
    query_cache::Ask,
    tutorial, ClientCatalogs, ClientHost,
};

pub(in crate::client) mod map;
mod score;
#[cfg(test)]
mod tests;

const REQUEST_THROTTLE: Duration = Duration::from_secs(5);
const LEASH_RADIUS_YD: f32 = 5.555_555_3;
const DEGENERATE_ANCHOR: f32 = 2.384_185_8e-7;
const GROUP_JOIN_DESERTERS: u32 = 0xffff_fffe;

#[derive(Default)]
pub(in crate::client) struct Battlefield {
    slots: [Option<(BattlefieldStatus, Instant)>; 3],
    active: Option<(usize, u32)>,
    run_started: Option<(Instant, Duration)>,
    instance_expiration: Option<Instant>,
    list: Option<BattlefieldList>,
    anchor: Option<[f32; 3]>,
    player_names: Vec<(u64, bool)>,
    positions: Positions,
    score: score::Scoreboard,
}

#[derive(Default)]
struct Positions {
    packet: Option<BattlefieldPositions>,
    last_request: Option<Instant>,
    name_callbacks: Vec<u64>,
}

impl Positions {
    fn clear_teammates(&mut self) {
        if let Some(packet) = &mut self.packet {
            packet.players.clear();
        }
    }

    fn teammates(&self) -> &[BattlefieldPosition] {
        self.packet.as_ref().map_or(&[], |p| &p.players)
    }

    fn carrier(&self) -> Option<&BattlefieldPosition> {
        self.packet.as_ref()?.carrier.as_ref()
    }

    fn request(&mut self, now: Instant, active: bool) -> bool {
        if active {
            request_due(&mut self.last_request, now)
        } else {
            self.clear_teammates();
            false
        }
    }

    fn world_enter(&mut self) {
        self.packet = None;
        self.last_request = None;
    }
}

struct StatusApplied {
    tutorial: Option<u32>,
    active_map: Option<u32>,
    cleared: bool,
}

impl Battlefield {
    fn apply_status(&mut self, status: BattlefieldStatus, now: Instant) -> Option<StatusApplied> {
        let index = status.slot as usize;
        let slot = self.slots.get_mut(index)?;
        let selected = self.active.is_some_and(|(i, _)| i == index);
        // The zero-map arm clears the slot and its clocks, leaving the active index alone.
        if status.map_id == 0 {
            if selected {
                self.run_started = None;
                self.instance_expiration = None;
            }
            *slot = None;
            return Some(StatusApplied {
                tutorial: None,
                active_map: None,
                cleared: true,
            });
        }
        let active_map = status.in_progress.map(|_| status.map_id);
        if let Some((expires_ms, elapsed_ms)) = status.in_progress {
            self.active = Some((index, status.map_id));
            self.instance_expiration = (expires_ms != 0).then(|| now + duration(expires_ms));
            self.run_started = (elapsed_ms != 0).then(|| (now, duration(elapsed_ms)));
        } else {
            self.run_started = None;
            self.instance_expiration = None;
            if selected {
                self.active = None;
            }
        }
        let tutorial = match status.status {
            1 => Some(tutorial::id::BATTLEGROUND_QUEUE),
            2 => Some(tutorial::id::PORT_TO_BATTLEGROUND),
            _ => None,
        };
        *slot = Some((status, now));
        Some(StatusApplied {
            tutorial,
            active_map,
            cleared: false,
        })
    }

    pub(in crate::client) fn active_map(&self) -> Option<u32> {
        self.active.map(|(_, map)| map)
    }

    fn times(&self, now: Instant) -> BattlefieldTimes {
        BattlefieldTimes {
            instance_expiration_ms: self
                .instance_expiration
                .map_or(0, |end| ms(end.saturating_duration_since(now))),
            run_time_ms: self.run_started.map_or(0, |(at, elapsed)| {
                ms(now.saturating_duration_since(at) + elapsed)
            }),
        }
    }

    fn slot_view(
        &self,
        index: usize,
        maps: Option<&MapCatalog>,
        now: Instant,
    ) -> BattlefieldQueueSlot {
        let slot = self.slots.get(index).and_then(Option::as_ref);
        let map_id = slot.map_or(0, |(s, _)| s.map_id);
        let mut view = BattlefieldQueueSlot {
            map_id,
            map_name: maps.and_then(|m| m.name(map_id)).map(str::to_owned),
            ..Default::default()
        };
        let Some((status, at)) = slot else {
            return view;
        };
        view.status = status.status;
        view.instance_id = status.instance_id;
        if let Some(row) = maps.and_then(|m| m.battleground(map_id)) {
            (view.min_level, view.max_level) = row.bracket_levels(status.bracket);
        }
        if let Some(delta) = status.time_ms.filter(|&d| d != 0) {
            view.port_expiration_ms = ms((*at + duration(delta)).saturating_duration_since(now));
        }
        if let Some((estimate, waited)) = status.queued {
            view.estimated_wait_ms = estimate;
            view.time_waited_ms = ms(now.saturating_duration_since(*at) + duration(waited));
        }
        view
    }

    fn listed_map(&self) -> u32 {
        self.list.as_ref().map_or(0, |l| l.map_id)
    }

    fn list_view(&self, maps: Option<&MapCatalog>, side: i8) -> BattlefieldListView {
        let map = self.listed_map();
        let row = maps.and_then(|m| m.battleground(map));
        let (bracket_min, bracket_max) = self
            .list
            .as_ref()
            .zip(row)
            .map_or((0, 0), |(l, r)| r.bracket_levels(l.bracket));
        BattlefieldListView {
            instances: self
                .list
                .as_ref()
                .map_or_else(Vec::new, |l| l.instances.clone()),
            bracket_min,
            bracket_max,
            info: maps
                .and_then(|m| m.name(map))
                .zip(row)
                .map(|(name, row)| BattlefieldMapInfo {
                    name: name.to_owned(),
                    description: usize::try_from(side)
                        .ok()
                        .and_then(|i| row.descriptions.get(i))
                        .cloned(),
                    min_level: row.min_level,
                    max_level: row.max_level,
                    field_16: row.field_16,
                    field_17: row.field_17,
                    field_18: row.field_18,
                }),
            group_queue: row.is_some_and(|r| r.group_queue != 0),
        }
    }

    pub(in crate::client) fn wants_name(&self, guid: u64) -> bool {
        self.player_names.iter().any(|&(g, _)| g == guid)
            || self.positions.name_callbacks.contains(&guid)
            || self.score.wants_name(guid)
    }

    pub(in crate::client) fn free_store_callbacks(&mut self) {
        self.player_names.clear();
        self.positions.name_callbacks.clear();
        self.score.free_store_callbacks();
    }

    pub(in crate::client) fn clear_session(&mut self) {
        *self = Self::default();
    }

    fn world_enter(&mut self) {
        self.player_names.clear();
        self.anchor = None;
        self.list = None;
        self.positions.world_enter();
        self.score = score::Scoreboard::default();
    }
}

fn duration(ms: u32) -> Duration {
    Duration::from_millis(u64::from(ms))
}

fn ms(span: Duration) -> u32 {
    span.as_millis().min(u128::from(u32::MAX)) as u32
}

fn request_due(stamp: &mut Option<Instant>, now: Instant) -> bool {
    if stamp.is_some_and(|last| now.saturating_duration_since(last) < REQUEST_THROTTLE) {
        return false;
    }
    *stamp = Some(now);
    true
}

fn side(s: &SharedState, catalogs: &ClientCatalogs) -> i8 {
    s.objects
        .active_player()
        .and_then(|g| s.objects.object(g))
        .and_then(|o| o.fields.unit_race())
        .and_then(|r| catalogs.race_teams.get(&r).copied())
        .unwrap_or(-1)
}

fn own_pos(s: &SharedState) -> Option<[f32; 3]> {
    Some(
        s.objects
            .object(s.objects.active_player()?)?
            .pose()?
            .position,
    )
}

pub(in crate::client) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::BattlefieldList(_)
            | SessionEvent::BattlefieldStatus(_)
            | SessionEvent::GroupJoinedBattleground { .. }
            | SessionEvent::BattlegroundPlayer { .. }
            | SessionEvent::BattlefieldPositions(_)
            | SessionEvent::PvpLogData(_)
            | SessionEvent::WorldStates { .. }
    )
}

impl ClientHost {
    pub(in crate::client) fn battlefield_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        let maps = self.catalogs.inventory.maps.as_ref();
        let bg = &s.battlefield;
        ask.answer(|q: &BattlefieldSlotQuery| Some(bg.slot_view(q.0, maps, Instant::now())))
            || ask.answer(|_: &BattlefieldTimesQuery| Some(bg.times(Instant::now())))
            || ask.answer(|_: &BattlefieldListQuery| {
                Some(bg.list_view(maps, side(&s, &self.catalogs)))
            })
            || bg.score.live(ask, &s.names, &self.catalogs)
            || map::live(ask, &s, &self.catalogs)
    }

    pub(in crate::client) fn battlefield_call(
        &mut self,
        script: &mut UiScript,
        call: BattlefieldCall,
    ) {
        let (command, group_refused, score_updated) = {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                battlefield: bg,
                group,
                names,
                ..
            } = &mut *s;
            let mut group_refused = false;
            let mut score_updated = false;
            let command = match call {
                BattlefieldCall::Join {
                    instance_id,
                    as_group,
                } => {
                    let map_id = bg.listed_map();
                    let capacity = self
                        .catalogs
                        .inventory
                        .maps
                        .as_ref()
                        .and_then(|m| m.battleground(map_id))
                        .map_or(0, |r| r.max_players as usize);
                    group_refused = as_group
                        && capacity < group.party_slots().count().max(group.raid_rows().count());
                    if group_refused {
                        None
                    } else {
                        Some(
                            match bg.list.as_ref().map(|l| l.battlemaster).filter(|g| *g != 0) {
                                Some(battlemaster) => ClientCommand::BattlemasterJoin {
                                    battlemaster,
                                    map_id,
                                    instance_id,
                                    as_group,
                                },
                                None => ClientCommand::BattlefieldJoin {
                                    map_id,
                                    instance_id,
                                    as_group,
                                },
                            },
                        )
                    }
                }
                BattlefieldCall::List { map_id } => Some(ClientCommand::BattlefieldList { map_id }),
                BattlefieldCall::Port { index, accept } => usize::from(index)
                    .checked_sub(1)
                    .and_then(|i| bg.slots.get(i)?.as_ref())
                    .map(|(slot, _)| ClientCommand::BattlefieldPort {
                        map_id: slot.map_id,
                        accept,
                    }),
                BattlefieldCall::ScoreData => bg
                    .score
                    .request_due(Instant::now())
                    .then_some(ClientCommand::RequestBattlefieldScoreData),
                BattlefieldCall::ScoreFaction(faction) => {
                    score_updated = bg.score.filter(faction, names, &self.catalogs);
                    None
                }
                BattlefieldCall::Leave => Some(ClientCommand::LeaveBattlefield {
                    map_id: bg.active_map().unwrap_or(0),
                }),
                BattlefieldCall::Positions => {
                    let active = bg.active_map().is_some();
                    bg.positions
                        .request(Instant::now(), active)
                        .then_some(ClientCommand::RequestBattlefieldPositions)
                }
            };
            (command, group_refused, score_updated)
        };
        if let Some(command) = command {
            let _ = self.shared.borrow().commands.send(command);
        }
        if group_refused {
            display_key(script, &self.shared, "ERR_GROUP_JOIN_BATTLEGROUND_TOO_MANY");
            script.signal_point(self);
        }
        if score_updated {
            self.battlefield_signal(script, "UPDATE_BATTLEFIELD_SCORE");
        }
    }

    pub(in crate::client) fn battlefield_packet(
        &mut self,
        mut script: Option<&mut UiScript>,
        event: SessionEvent,
    ) {
        match event {
            SessionEvent::BattlefieldList(list) => {
                self.shared.borrow_mut().battlefield.list = Some(list);
                if let Some(script) = script {
                    self.battlefield_signal(script, "BATTLEFIELDS_SHOW");
                    let mut s = self.shared.borrow_mut();
                    s.battlefield.anchor = own_pos(&s);
                }
            }
            SessionEvent::BattlefieldStatus(status) => {
                let Some(result) = self
                    .shared
                    .borrow_mut()
                    .battlefield
                    .apply_status(status, Instant::now())
                else {
                    return;
                };
                if let Some(id) = result.tutorial {
                    if let Some(script) = script.as_deref_mut() {
                        trigger_tutorial(script, &self.shared, id);
                        script.signal_point(self);
                    }
                }
                let rebuilt = {
                    let mut s = self.shared.borrow_mut();
                    let SharedState {
                        battlefield: bg,
                        names,
                        ..
                    } = &mut *s;
                    if let Some(map) = result.active_map {
                        bg.score.active(map, names, &self.catalogs)
                    } else {
                        if result.cleared {
                            bg.score.clear_columns();
                            bg.positions.clear_teammates();
                        }
                        false
                    }
                };
                if let Some(script) = script {
                    self.world_map_feed(script);
                    if rebuilt {
                        self.battlefield_signal(script, "UPDATE_BATTLEFIELD_SCORE");
                    }
                    self.battlefield_signal(script, "UPDATE_BATTLEFIELD_STATUS");
                }
            }
            SessionEvent::GroupJoinedBattleground { result } => {
                if let Some(script) = script {
                    if result == GROUP_JOIN_DESERTERS {
                        self.battlefield_line(script, "ERR_GROUP_JOIN_BATTLEGROUND_DESERTERS", &[]);
                    } else if let Some(name) = self
                        .catalogs
                        .inventory
                        .maps
                        .as_ref()
                        .and_then(|m| m.name(result))
                        .map(str::to_owned)
                    {
                        self.battlefield_line(
                            script,
                            "ERR_GROUP_JOIN_BATTLEGROUND_S",
                            &[Arg::S(&name)],
                        );
                    } else {
                        self.battlefield_line(script, "ERR_GROUP_JOIN_BATTLEGROUND_FAIL", &[]);
                    }
                }
            }
            SessionEvent::BattlegroundPlayer { guid, joined } => {
                let name = {
                    let mut s = self.shared.borrow_mut();
                    let name = s
                        .names
                        .resolve_player(guid, Ask::Event(&s.commands))
                        .map(str::to_owned);
                    if name.is_none() {
                        s.battlefield.player_names.push((guid, joined));
                    }
                    name
                };
                if let (Some(script), Some(name)) = (script, name) {
                    self.battlefield_player_line(script, &name, joined);
                }
            }
            SessionEvent::BattlefieldPositions(packet) => {
                self.shared.borrow_mut().battlefield.positions.packet = Some(packet);
            }
            SessionEvent::PvpLogData(data) => {
                let rebuilt = {
                    let mut s = self.shared.borrow_mut();
                    let SharedState {
                        battlefield: bg,
                        names,
                        commands,
                        ..
                    } = &mut *s;
                    bg.score.apply(data, commands, names, &self.catalogs)
                };
                if let (true, Some(script)) = (rebuilt, script) {
                    self.battlefield_signal(script, "UPDATE_BATTLEFIELD_SCORE");
                }
            }
            SessionEvent::WorldStates { .. } => {
                if let Some(script) = script {
                    self.world_map_feed(script);
                    self.rebuild_world_map_landmarks(script);
                    self.battlefield_signal(script, "WORLD_MAP_UPDATE");
                    self.battlefield_signal(script, "UPDATE_WORLD_STATES");
                }
            }
            _ => {}
        }
    }

    pub(in crate::client) fn battlefield_request_name(&mut self, guid: u64) {
        let mut s = self.shared.borrow_mut();
        if s.names
            .resolve_player(guid, Ask::Event(&s.commands))
            .is_none()
        {
            s.battlefield.positions.name_callbacks.push(guid);
        }
    }

    pub(in crate::client) fn battlefield_name_answered(
        &mut self,
        script: Option<&mut UiScript>,
        guid: u64,
    ) {
        let (player_notices, name, rebuilt, map_names) = {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                battlefield: bg,
                names,
                ..
            } = &mut *s;
            let mut notices = Vec::new();
            bg.player_names.retain(|&(g, joined)| {
                if g == guid {
                    notices.push(joined);
                }
                g != guid
            });
            let rebuilt = bg.score.name_answered(guid, names, &self.catalogs);
            let map_names = bg
                .positions
                .name_callbacks
                .iter()
                .filter(|&&g| g == guid)
                .count();
            bg.positions.name_callbacks.retain(|&g| g != guid);
            (
                notices,
                names.resolve_player(guid, Ask::Read).map(str::to_owned),
                rebuilt,
                map_names,
            )
        };
        if let Some(script) = script {
            if let Some(name) = name {
                for joined in player_notices {
                    self.battlefield_player_line(script, &name, joined);
                }
            }
            if rebuilt {
                self.battlefield_signal(script, "UPDATE_BATTLEFIELD_SCORE");
            }
            for _ in 0..map_names {
                self.battlefield_signal(script, "WORLD_MAP_NAME_UPDATE");
            }
        }
    }

    pub(in crate::client) fn battlefield_world_enter(&mut self, script: Option<&mut UiScript>) {
        {
            let mut s = self.shared.borrow_mut();
            s.battlefield.world_enter();
            let _ = s.commands.send(ClientCommand::BattlefieldStatusRequest);
        }
        if let Some(script) = script {
            script.reset_battlefield_selection();
            self.world_map_feed(script);
        }
    }

    pub(in crate::client) fn battlefield_watch(&mut self, script: &mut UiScript) {
        let closed = {
            let mut s = self.shared.borrow_mut();
            match s.battlefield.anchor.zip(own_pos(&s)) {
                Some((a, pos))
                    if a.iter().map(|v| v * v).sum::<f32>() > DEGENERATE_ANCHOR
                        && a.iter()
                            .zip(pos)
                            .map(|(a, p)| (a - p) * (a - p))
                            .sum::<f32>()
                            > LEASH_RADIUS_YD * LEASH_RADIUS_YD =>
                {
                    s.battlefield.anchor = None;
                    true
                }
                _ => false,
            }
        };
        if closed {
            self.battlefield_signal(script, "BATTLEFIELDS_CLOSED");
        }
    }

    fn battlefield_player_line(&mut self, script: &mut UiScript, name: &str, joined: bool) {
        if joined {
            self.battlefield_line(
                script,
                "ERR_BG_PLAYER_JOINED_SS",
                &[Arg::S(name), Arg::S(name)],
            );
        } else {
            self.battlefield_line(script, "ERR_BG_PLAYER_LEFT_S", &[Arg::S(name)]);
        }
    }

    fn battlefield_line(&mut self, script: &mut UiScript, key: &'static str, args: &[Arg<'_>]) {
        let text = fill(&script.global_text(key), args);
        if text.is_empty() {
            return;
        }
        if let Some(record) = benilla_ui::messages::by_key(key) {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        use benilla_ui::{messages::MsgKind, script::ScriptValue};
        match benilla_ui::messages::by_key(key).map_or(MsgKind::Chat, |r| r.kind) {
            MsgKind::Info => script.fire_event("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)]),
            MsgKind::Error => script.fire_event("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]),
            MsgKind::Chat => system_line(script, &self.shared, text),
        }
        script.signal_point(self);
    }

    fn battlefield_signal(&mut self, script: &mut UiScript, event: &str) {
        script.fire_event(event, Vec::new());
        script.signal_point(self);
    }
}
