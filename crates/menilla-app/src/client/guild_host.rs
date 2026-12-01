//! Guild identity, roster and charter behavior at the stock client's call sites.
//! Adapted from pinned Benilla 63167449 (ui_guild, ui_petition and ui_tabard).
use super::{host::SharedState, query_cache::Ask, ClientHost, HostAction};
use benilla_protocol::{
    messages::{
        guild_command, guild_command_error, guild_event, GuildInfo, GuildQueryResponse,
        GuildRoster, ObjectType, GUILD_RANKS_MAX_COUNT, GUILD_RANKS_MIN_COUNT,
        GUILD_RANK_MAX_LENGTH,
    },
    ObjectFields, SessionEvent,
};
use benilla_ui::{
    messages::{by_key, MsgKind},
    script::{
        live::LiveAsk, GuildAnswer, GuildCall, GuildMemberInfo, GuildRead, LastOnline, OwnGuild,
        ScriptValue, UiScript, UnitGuild, UnitGuildRead,
    },
    strings::{fill, Arg},
};
use menilla_session::ClientCommand;
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
};

mod lines;
pub(super) mod petition;
mod sort;
pub(super) mod tabard;
#[cfg(test)]
mod tests;

use sort::{RosterRow, SortField, SortStack};

#[derive(Default)]
pub(super) struct Guild {
    motd: String,
    info: String,
    rights: Vec<u32>,
    online: usize,
    // Raw wire order is the starting order for every CRT sort, including ties.
    rows: Vec<RosterRow>,
    ordered: OnceCell<Vec<RosterRow>>,
    filter_notes: OnceCell<bool>,
    sort: SortStack,
    show_offline: bool,
    allow_roster: f64,
    identity_waiters: RefCell<HashMap<u32, Vec<IdentityWaiter>>>,
    stamps: HashMap<u32, u32>,
}

#[derive(Clone, Copy)]
enum IdentityWaiter {
    Roster,
    Unit(u64),
    Members,
}

impl Guild {
    pub(super) fn free_callbacks(&self) {
        self.identity_waiters.borrow_mut().clear();
    }

    pub(super) fn world_enter(&mut self) {
        self.allow_roster = 0.0;
        self.rights.clear();
        self.replace_rows(Vec::new());
        self.online = 0;
        self.sort = SortStack::default();
        self.show_offline = false;
    }

    fn rights(&self, rank: u32) -> u32 {
        self.rights.get(rank as usize).copied().unwrap_or_default()
    }

    fn replace_rows(&mut self, rows: Vec<RosterRow>) {
        self.rows = rows;
        self.ordered.take();
        self.filter_notes.take();
    }
}

/// The first ordered read of a roster fixes both notes under the current filter
/// (0x4d09d0). A sort reuses that result from the exact-text mask cache.
fn ordered(s: &SharedState) -> &[RosterRow] {
    let g = &s.guild;
    g.ordered.get_or_init(|| {
        let mut rows = g.rows.clone();
        let filter_notes = g
            .filter_notes
            .get_or_init(|| s.cvars.flag("profanityFilter").unwrap_or(true));
        if *filter_notes {
            for row in &mut rows {
                s.chat_filters.mask_cached(&mut row.info.note);
                s.chat_filters.mask_cached(&mut row.info.officer_note);
            }
        }
        g.sort.order(&mut rows, g.show_offline);
        rows
    })
}

fn row_at(s: &SharedState, index: i64) -> Option<&RosterRow> {
    ordered(s).get(usize::try_from(index.checked_sub(1)?).ok()?)
}

#[derive(Debug)]
struct Line(&'static str, Vec<String>);

impl Line {
    fn key(key: &'static str) -> Self {
        Self(key, Vec::new())
    }

    fn string(key: &'static str, arg: &str) -> Self {
        Self::strings(key, &[arg])
    }

    fn strings(key: &'static str, args: &[&str]) -> Self {
        Self(key, args.iter().map(|s| (*s).to_owned()).collect())
    }
}

fn own(s: &SharedState) -> Option<&ObjectFields> {
    Some(&s.objects.object(s.objects.active_player()?)?.fields)
}

fn identity(s: &SharedState, id: u32, waiter: IdentityWaiter) -> Option<&GuildQueryResponse> {
    let found = s.name_guilds.read(id, Ask::Event(&s.commands), |commands| {
        let _ = commands.send(ClientCommand::GuildQuery { guild_id: id });
    });
    if found.is_none() && id != 0 {
        s.guild
            .identity_waiters
            .borrow_mut()
            .entry(id)
            .or_default()
            .push(waiter);
    }
    found
}

fn rank_name(identity: &GuildQueryResponse, rank: u32) -> String {
    identity
        .rank_names
        .get(rank as usize)
        .cloned()
        .unwrap_or_default()
}

fn last_online(days: f32) -> LastOnline {
    if !days.is_finite() || days <= 0.0 {
        return LastOnline::default();
    }
    let days = f64::from(days);
    let years = (days * f64::from(1.0f32 / 365.0)) as u32;
    let rest = days - f64::from(years) * 365.0;
    let months = (rest * f64::from(1.0f32 / 30.0)) as u32;
    let rest = (rest - f64::from(months) * 30.0) as f32;
    let days = rest.max(0.0) as u32;
    LastOnline {
        years,
        months,
        days,
        hours: ((rest - days as f32) * 24.0) as u32,
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::GuildQueryResponse(_)
            | SessionEvent::GuildRoster(_)
            | SessionEvent::GuildEvent(_)
            | SessionEvent::GuildCommandResult(_)
            | SessionEvent::GuildInvite { .. }
            | SessionEvent::GuildDecline { .. }
            | SessionEvent::GuildInfo(_)
    ) || petition::handles(event)
        || tabard::handles(event)
}

impl ClientHost {
    fn guild_mask_cached(&self, text: &mut String) {
        let shared = self.shared.borrow();
        if shared.cvars.flag("profanityFilter").unwrap_or(true) {
            shared.chat_filters.mask_cached(text);
        }
    }

    pub(super) fn guild_info_ask(&self, id: u32, guid: u64) {
        identity(&self.shared.borrow(), id, IdentityWaiter::Unit(guid));
    }

    pub(super) fn guild_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|read: &GuildRead| Some(self.guild_read(*read)))
            || self.petition_live(ask)
            || self.tabard_live(ask)
    }

    fn guild_read(&self, read: GuildRead) -> GuildAnswer {
        let s = self.shared.borrow();
        let g = &s.guild;
        let own_id = own(&s).map_or(0, ObjectFields::player_guild_id);
        match read {
            GuildRead::Own => GuildAnswer::Own(own(&s).map(|p| {
                let rank_index = p.player_guild_rank();
                OwnGuild {
                    in_guild: own_id != 0,
                    rank_index,
                    rights: g.rights(rank_index),
                }
            })),
            GuildRead::Texts => GuildAnswer::Texts {
                motd: g.motd.clone(),
                info: g.info.clone(),
            },
            GuildRead::Count { all, show_offline } => GuildAnswer::Count(if all || show_offline {
                g.rows.len()
            } else {
                g.online
            }),
            GuildRead::Member { index, named, .. } => {
                let record = if named {
                    let Some(record) = identity(&s, own_id, IdentityWaiter::Roster) else {
                        return GuildAnswer::Member(None);
                    };
                    Some(record)
                } else {
                    None
                };
                GuildAnswer::Member(row_at(&s, index).map(|r| {
                    let mut info = r.info.clone();
                    if let Some(record) = record {
                        info.rank = rank_name(record, info.rank_index);
                        self.guild_mask_cached(&mut info.rank);
                    }
                    info
                }))
            }
            GuildRead::GuidAt { index, .. } => GuildAnswer::Guid(row_at(&s, index).map(|r| r.guid)),
            GuildRead::RowOf { guid, .. } => {
                GuildAnswer::Row(ordered(&s).iter().position(|r| r.guid == guid))
            }
            GuildRead::RankCount => GuildAnswer::Count(g.rights.len()),
            GuildRead::RankName(rank) => {
                let name = ((rank as usize) < g.rights.len())
                    .then(|| {
                        let mut name =
                            rank_name(identity(&s, own_id, IdentityWaiter::Roster)?, rank);
                        self.guild_mask_cached(&mut name);
                        Some(name)
                    })
                    .flatten();
                GuildAnswer::RankName(name)
            }
            GuildRead::Rights(rank) => GuildAnswer::Rights(g.rights(rank)),
            GuildRead::Unit(guid) => GuildAnswer::Unit(self.guild_of(&s, guid)),
        }
    }

    fn guild_of(&self, s: &SharedState, guid: u64) -> UnitGuildRead {
        let Some(f) = s
            .objects
            .object(guid)
            .map(|r| &r.fields)
            .filter(|f| f.object_type() == Some(ObjectType::Player))
        else {
            return UnitGuildRead::None;
        };
        let guild_id = f.player_guild_id();
        if guild_id == 0 {
            return UnitGuildRead::None;
        }
        let Some(record) = s.name_guilds.get(guild_id) else {
            return UnitGuildRead::Miss { guild_id };
        };
        let rank_index = f.player_guild_rank();
        let mut rank_name = rank_name(record, rank_index);
        self.guild_mask_cached(&mut rank_name);
        UnitGuildRead::Named(UnitGuild {
            name: record.name.clone(),
            rank_name,
            rank_index,
        })
    }

    pub(super) fn guild_call(&mut self, script: &mut UiScript, call: GuildCall) {
        let command = match call {
            GuildCall::Roster => {
                let mut shared = self.shared.borrow_mut();
                if shared.world_elapsed < shared.guild.allow_roster {
                    return;
                }
                shared.guild.allow_roster = shared.world_elapsed + 10.0;
                ClientCommand::GuildRosterRequest
            }
            GuildCall::Info => ClientCommand::GuildInfoRequest,
            GuildCall::Invite(name) => ClientCommand::GuildInvite { name },
            GuildCall::Uninvite(name) => ClientCommand::GuildRemove { name },
            GuildCall::Promote(name) => ClientCommand::GuildPromote { name },
            GuildCall::Demote(name) => ClientCommand::GuildDemote { name },
            GuildCall::SetLeader(name) => ClientCommand::GuildLeader { name },
            GuildCall::Accept => ClientCommand::GuildAccept,
            GuildCall::Decline => ClientCommand::GuildDecline,
            GuildCall::Leave => ClientCommand::GuildLeave,
            GuildCall::Disband => ClientCommand::GuildDisband,
            GuildCall::SetMotd(motd) => ClientCommand::GuildMotd { motd },
            GuildCall::SetInfoText(text) => ClientCommand::GuildInfoText { text },
            GuildCall::SetPublicNote { index, note } => {
                let shared = self.shared.borrow();
                let Some(row) = row_at(&shared, i64::from(index)) else {
                    return;
                };
                if row.info.note == note {
                    return;
                }
                ClientCommand::GuildSetPublicNote {
                    name: row.info.name.clone(),
                    note,
                }
            }
            GuildCall::SetOfficerNote { index, note } => {
                let shared = self.shared.borrow();
                let Some(row) = row_at(&shared, i64::from(index)) else {
                    return;
                };
                if row.info.officer_note == note {
                    return;
                }
                ClientCommand::GuildSetOfficerNote {
                    name: row.info.name.clone(),
                    note,
                }
            }
            GuildCall::SaveRank {
                rank_index,
                rights,
                name,
            } if name.chars().count() <= GUILD_RANK_MAX_LENGTH => ClientCommand::GuildRank {
                rank_id: rank_index,
                rights,
                name,
            },
            GuildCall::AddRank(name)
                if self.shared.borrow().guild.rights.len() < GUILD_RANKS_MAX_COUNT
                    && name.chars().count() <= GUILD_RANK_MAX_LENGTH =>
            {
                ClientCommand::GuildAddRank { name }
            }
            GuildCall::DelRank
                if self.shared.borrow().guild.rights.len() > GUILD_RANKS_MIN_COUNT =>
            {
                ClientCommand::GuildDelRank
            }
            GuildCall::SetShowOffline => {
                let populated = {
                    let mut shared = self.shared.borrow_mut();
                    shared.guild.show_offline = script.guild_show_offline() != 0;
                    shared.guild.ordered.take();
                    !shared.guild.rows.is_empty()
                };
                if populated {
                    self.guild_signal(script, "GUILD_ROSTER_UPDATE", vec![]);
                }
                return;
            }
            GuildCall::Sort(field) => {
                {
                    let mut shared = self.shared.borrow_mut();
                    shared.guild.sort.select(SortField::parse(&field));
                    shared.guild.ordered.take();
                }
                self.guild_signal(script, "GUILD_ROSTER_UPDATE", vec![]);
                return;
            }
            _ => return,
        };
        let _ = self.shared.borrow().commands.send(command);
    }

    fn install_roster(&mut self, mut roster: GuildRoster) {
        self.guild_mask_cached(&mut roster.motd);
        self.guild_mask_cached(&mut roster.info);
        let online = roster.members.iter().filter(|row| row.is_online()).count();
        let mut rows = Vec::with_capacity(roster.members.len());
        for row in roster.members {
            let is_online = row.is_online();
            rows.push(RosterRow {
                guid: row.guid,
                last_online_days: row.last_online_days,
                info: GuildMemberInfo {
                    guid: row.guid,
                    name: row.name,
                    rank_index: row.rank_id,
                    level: u32::from(row.level),
                    class: self
                        .catalogs
                        .classes
                        .name(u32::from(row.class))
                        .unwrap_or_default()
                        .to_owned(),
                    zone: self
                        .catalogs
                        .areas
                        .name(row.zone)
                        .unwrap_or_default()
                        .to_owned(),
                    note: row.public_note,
                    officer_note: row.officer_note,
                    online: is_online,
                    presence: row.presence,
                    last_online: if is_online {
                        LastOnline::default()
                    } else {
                        last_online(row.last_online_days)
                    },
                    ..Default::default()
                },
            });
        }
        let mut shared = self.shared.borrow_mut();
        shared.guild.replace_rows(rows);
        shared.guild.online = online;
        shared.guild.motd = roster.motd;
        shared.guild.info = roster.info;
        roster.rank_rights.truncate(GUILD_RANKS_MAX_COUNT);
        shared.guild.rights = roster.rank_rights;
    }

    fn guild_signal(&mut self, script: &mut UiScript, event: &str, args: Vec<ScriptValue>) {
        script.fire_event(event, args);
        script.signal_point(self);
    }

    fn guild_line(&mut self, script: &mut UiScript, line: Line) {
        if line.1.is_empty() {
            super::host::display_key(script, &self.shared, line.0);
            script.signal_point(self);
            return;
        }
        let args = line.1.iter().map(|s| Arg::S(s)).collect::<Vec<_>>();
        self.service_line(script, line.0, &args, true);
    }

    fn service_line(
        &mut self,
        script: &mut UiScript,
        key: &'static str,
        args: &[Arg<'_>],
        keyed: bool,
    ) {
        let Ok(template) = script.lua().globals().get::<String>(key) else {
            return;
        };
        let text = fill(&template, args);
        if text.is_empty() {
            return;
        }
        let kind = if keyed {
            let record = by_key(key);
            if let Some(record) = record {
                self.shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::MessageSound(record));
            }
            record.map_or(MsgKind::Error, |r| r.kind)
        } else {
            MsgKind::Chat
        };
        match kind {
            MsgKind::Chat => {
                super::chat::system_line(script, &self.shared, text);
                script.signal_point(self);
            }
            MsgKind::Info => {
                self.guild_signal(script, "UI_INFO_MESSAGE", vec![ScriptValue::Str(text)])
            }
            MsgKind::Error => {
                self.guild_signal(script, "UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)])
            }
        }
    }

    fn guild_info(&mut self, script: &mut UiScript, info: GuildInfo) {
        self.service_line(script, "GUILD_NAME_TEMPLATE", &[Arg::S(&info.name)], false);
        let args = [
            info.created_month,
            info.created_day,
            info.created_year,
            info.member_count,
            info.account_count,
        ]
        .map(|n| Arg::D(i64::from(n)));
        self.service_line(script, "GUILD_INFO_TEMPLATE", &args, false);
    }

    fn stale_roster(&mut self, script: Option<&mut UiScript>) {
        self.shared.borrow_mut().guild.allow_roster = 0.0;
        if let Some(script) = script {
            self.guild_signal(script, "GUILD_ROSTER_UPDATE", vec![ScriptValue::Int(1)]);
        }
    }

    pub(super) fn guild_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::GuildQueryResponse(record) => {
                let guild_id = record.guild_id;
                let (landed, waiters) = {
                    let mut shared = self.shared.borrow_mut();
                    let landed = !record.name.is_empty();
                    if landed {
                        shared.name_guilds.insert(guild_id, record);
                    } else {
                        shared.name_guilds.refuse(guild_id);
                    }
                    let waiters = shared.guild.identity_waiters.borrow_mut().remove(&guild_id);
                    (landed, waiters)
                };
                if let (true, Some(script), Some(waiters)) = (landed, script, waiters) {
                    for waiter in waiters {
                        match waiter {
                            IdentityWaiter::Roster => {
                                self.guild_signal(script, "GUILD_ROSTER_UPDATE", vec![])
                            }
                            IdentityWaiter::Unit(guid) => {
                                script.hosted(self, |s| signal_guild_unit(s, guid));
                            }
                            IdentityWaiter::Members => {
                                let members: Vec<_> = {
                                    let s = self.shared.borrow();
                                    s.objects
                                        .listed_guids()
                                        .iter()
                                        .copied()
                                        .filter(|&guid| {
                                            s.objects.object(guid).is_some_and(|o| {
                                                o.fields.created_as() == Some(ObjectType::Player)
                                                    && o.fields.player_guild_id() == guild_id
                                            })
                                        })
                                        .collect()
                                };
                                for guid in members {
                                    refresh_guild_tag(script, self, guid);
                                }
                            }
                        }
                    }
                }
            }
            SessionEvent::GuildRoster(roster) => {
                self.install_roster(roster);
                if let Some(script) = script {
                    self.guild_signal(script, "GUILD_ROSTER_UPDATE", vec![]);
                }
            }
            SessionEvent::GuildEvent(mut notice) => {
                let announce =
                    {
                        let shared = self.shared.borrow();
                        shared.cvars.flag("guildMemberNotify").unwrap_or(false)
                            && shared.objects.self_guid().zip(notice.guid).is_some_and(
                                |(me, peer)| me != peer && !shared.social.is_friend(peer),
                            )
                    };
                let mut stale = !matches!(
                    notice.event,
                    guild_event::SIGNED_ON | guild_event::SIGNED_OFF
                );
                if notice.event == guild_event::UPDATE_RANK_NAME {
                    let mut shared = self.shared.borrow_mut();
                    let id = own(&shared).map_or(0, ObjectFields::player_guild_id);
                    let rank = notice.params.first().and_then(|n| n.parse::<usize>().ok());
                    if let Some(record) = shared.name_guilds.get_mut(id) {
                        if let Some(slot) = rank.and_then(|rank| record.rank_names.get_mut(rank)) {
                            *slot = notice.params.get(1).cloned().unwrap_or_default();
                        }
                    } else {
                        stale = false;
                    }
                }
                let mut script = script;
                if let Some(vm) = script.as_deref_mut() {
                    if notice.event == guild_event::MOTD {
                        let mut motd = notice
                            .params
                            .first_mut()
                            .map(std::mem::take)
                            .unwrap_or_default();
                        {
                            let s = self.shared.borrow();
                            if s.cvars.flag("profanityFilter").unwrap_or(true) {
                                s.chat_filters.mask(&mut motd);
                            }
                        }
                        self.guild_signal(vm, "GUILD_MOTD", vec![ScriptValue::Str(motd)]);
                    } else if let Some(line) = lines::event_line(&notice, announce) {
                        self.guild_line(vm, line);
                    }
                }
                if stale {
                    self.stale_roster(script);
                }
            }
            SessionEvent::GuildCommandResult(result) => {
                let mut script = script;
                let stale = match result.result {
                    guild_command_error::PLAYER_NO_MORE_IN_GUILD => {
                        matches!(result.command, guild_command::UNK19 | guild_command::UNK20)
                    }
                    guild_command_error::UNK20 => result.command == 0x05,
                    _ => false,
                };
                if let Some(s) = script.as_deref_mut() {
                    if let Some(line) = lines::command_line(&result) {
                        self.guild_line(s, line);
                    }
                }
                if stale {
                    self.stale_roster(script);
                }
            }
            SessionEvent::GuildInvite { inviter, guild } => {
                if let Some(s) = script {
                    self.guild_signal(
                        s,
                        "GUILD_INVITE_REQUEST",
                        vec![
                            ScriptValue::Str(inviter.clone()),
                            ScriptValue::Str(guild.clone()),
                        ],
                    );
                    self.guild_line(s, lines::invite_line(&inviter, &guild));
                }
            }
            SessionEvent::GuildDecline { name } => {
                if let Some(s) = script {
                    self.guild_line(s, lines::decline_line(&name));
                }
            }
            SessionEvent::GuildInfo(info) => {
                if let Some(s) = script {
                    self.guild_info(s, info);
                }
            }
            event if petition::handles(&event) => self.petition_packet(script, event),
            event if tabard::handles(&event) => self.tabard_packet(script, event),
            _ => unreachable!(),
        }
    }
}

pub(super) enum FieldNotice {
    Tag(u64),
    Rank,
    Timestamp { guild_id: u32, stamp: u32 },
}

fn signal_guild_unit(script: &mut UiScript, guid: u64) {
    for token in script.unit_tokens_of(guid) {
        script.fire_event("PLAYER_GUILD_UPDATE", vec![ScriptValue::Str(token)]);
    }
}

/// RefreshGuildTag (0x5e08e0), including the bare tabard event for players with no unit token.
fn refresh_guild_tag(script: &mut UiScript, host: &mut ClientHost, guid: u64) {
    script.hosted(host, |s| {
        s.gate_nameplate(guid);
        s.fire_event("TABARD_CANSAVE_CHANGED", vec![]);
        signal_guild_unit(s, guid);
    });
}

pub(super) fn field_notice(
    notice: &menilla_session::world::ObjectNotice,
    objects: &menilla_session::world::ObjectWorld,
) -> Option<(u16, FieldNotice)> {
    use menilla_session::world::ObjectNotice;
    let (guid, index, notify) = match notice {
        ObjectNotice::Field {
            guid,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            index,
            notify,
            ..
        } => (*guid, *index, notify),
        _ => return None,
    };
    if !matches!(index, 191 | 192 | 197) || notify.edge(index).is_none() {
        return None;
    }
    let f = &objects.object(guid)?.fields;
    if f.created_as() != Some(ObjectType::Player) {
        return None;
    }
    let notice = match index {
        191 => FieldNotice::Tag(guid),
        192 => FieldNotice::Rank,
        197 => FieldNotice::Timestamp {
            guild_id: f.player_guild_id(),
            stamp: f.player_guild_timestamp(),
        },
        _ => unreachable!(),
    };
    Some((index, notice))
}

impl ClientHost {
    pub(super) fn guild_field_notice(
        &mut self,
        script: Option<&mut UiScript>,
        notice: FieldNotice,
    ) {
        match notice {
            FieldNotice::Tag(guid) => {
                if let Some(script) = script {
                    refresh_guild_tag(script, self, guid);
                }
            }
            FieldNotice::Rank => {
                if let Some(script) = script {
                    self.guild_signal(script, "PLAYER_GUILD_UPDATE", vec![]);
                }
            }
            FieldNotice::Timestamp { guild_id, stamp } => {
                let mut s = self.shared.borrow_mut();
                if guild_id != 0 && s.guild.stamps.insert(guild_id, stamp) != Some(stamp) {
                    s.guild.identity_waiters.borrow_mut().remove(&guild_id);
                    s.name_guilds.evict(guild_id);
                    identity(&s, guild_id, IdentityWaiter::Members);
                }
            }
        }
    }
}
