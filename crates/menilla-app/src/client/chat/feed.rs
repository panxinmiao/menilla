//! Native packet-place chat events, from Benilla ui_chat/event.rs, feed.rs and roster.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::collections::{BTreeMap, BTreeSet};

use benilla_protocol::messages::{self, channel_notice, ChannelNoticeTail, ChatMessage};
use benilla_ui::script::{ScriptValue, UiScript};

use super::{
    super::{chat_bubbles::macro_subject, host::SharedState, query_cache::Ask, ClientCatalogs},
    channels::{ChannelState, SlotState},
};

#[derive(Default)]
pub(super) struct ChatEvent {
    pub name: &'static str,
    pub text: String,
    pub sender: String,
    pub language: String,
    pub channel: String,
    pub target: String,
    pub flag: String,
    pub zone_channel_id: u32,
    pub channel_number: u32,
    pub channel_base: String,
    pub instance: u32,
}

impl ChatEvent {
    pub fn fire(self, script: &mut UiScript) {
        use ScriptValue::{Int, Str};
        script.fire_event(
            self.name,
            vec![
                Str(self.text),
                Str(self.sender),
                Str(self.language),
                Str(self.channel),
                Str(self.target),
                Str(self.flag),
                Int(i64::from(self.zone_channel_id)),
                Int(i64::from(self.channel_number)),
                Str(self.channel_base),
                Int(i64::from(self.instance)),
            ],
        );
    }
}

pub(super) enum Packet {
    Message(ChatMessage),
    TextEmote {
        guid: u64,
        text_id: u32,
        target_name: String,
    },
    DefenseLine { text: String, channel: String },
    Notice {
        byte: u8,
        name: String,
        tail: ChannelNoticeTail,
    },
    Roll {
        guid: u64,
        roll: u32,
        min: u32,
        max: u32,
    },
}

impl Packet {
    fn needs_display(&self) -> bool {
        match self {
            Self::Message(message) => !message.is_addon(),
            Self::DefenseLine { .. } | Self::TextEmote { .. } => true,
            _ => false,
        }
    }

    fn name_guids(&self, me: u64) -> [u64; 2] {
        match self {
            Self::Message(message) => {
                let sender = if message.is_addon()
                    || (message.sender_name.is_none() && needs_name(message.chat_type))
                {
                    message.sender_guid
                } else {
                    0
                };
                let subject = if messages::MACRO_EXPANDED_TYPES.contains(&message.chat_type)
                    && super::super::npc_text::needs_subject(&message.text)
                {
                    super::macro_subject_guid(message)
                } else {
                    0
                };
                [sender, subject]
            }
            Self::Notice { tail, .. } => match tail {
                ChannelNoticeTail::Guid(guid) | ChannelNoticeTail::Actor(guid) => [*guid, 0],
                ChannelNoticeTail::Actors { target, source } => [*target, *source],
                _ => [0, 0],
            },
            Self::Roll { guid, .. } => [*guid, 0],
            Self::TextEmote { guid, .. } if *guid == me => [*guid, 0],
            Self::TextEmote { guid, .. } => [*guid, me],
            Self::DefenseLine { .. } => [0, 0],
        }
    }
}

pub(super) struct Held {
    pub packet: Packet,
    deadline: u32,
    waiting: [u64; 2],
}

impl Held {
    fn waits_for_subject(&self) -> bool {
        self.waiting[1] != 0 && matches!(self.packet, Packet::Message(_))
    }
}

#[derive(Default)]
pub(crate) struct Feed {
    pub(in crate::client) xp_awarded: BTreeMap<u64, u64>,
    held: BTreeMap<u64, Held>,
    subject_waits: BTreeSet<u64>,
    next_held: u64,
    rosters: BTreeMap<u32, Roster>,
}

#[derive(Default)]
struct Roster {
    flags: u8,
    members: Vec<(u64, u8)>,
}

impl Feed {
    pub(super) fn push(
        &mut self,
        packet: Packet,
        shared: &SharedState,
        catalogs: &ClientCatalogs,
        display: bool,
    ) -> Option<Held> {
        // Named text emotes received under a covering screen never reappear.
        if let Packet::TextEmote { guid, .. } = &packet {
            if !display && shared.names.resolve_player(*guid, Ask::Read).is_some() {
                return None;
            }
        }
        let mut waiting = packet.name_guids(shared.objects.self_guid().unwrap_or(0));
        if waiting[1] != 0
            && matches!(packet, Packet::Message(_))
            && macro_subject(shared, catalogs, waiting[1]).is_some()
        {
            waiting[1] = 0;
        }
        for guid in &mut waiting {
            if *guid != 0
                && (shared
                    .names
                    .resolve_player(*guid, Ask::Event(&shared.commands))
                    .is_some()
                    || shared.names.player_answered_unknown(*guid))
            {
                *guid = 0;
            }
        }
        let line = Held {
            packet,
            deadline: shared.ui_frame.wrapping_add(120),
            waiting,
        };
        if waiting == [0, 0] && (display || !line.packet.needs_display()) {
            Some(line)
        } else {
            let seq = self.next_held;
            self.next_held += 1;
            if line.waits_for_subject() {
                // Benilla bounds monster and battleground $-subject callbacks whose
                // name may never arrive. Other held lines keep their own places.
                if self.subject_waits.len() >= 64 {
                    if let Some(oldest) = self.subject_waits.pop_first() {
                        self.held.remove(&oldest);
                    }
                }
                self.subject_waits.insert(seq);
            }
            self.held.insert(seq, line);
            None
        }
    }

    /// Only release matching or expired records. Unmatched records keep their original
    /// position through repeated answer scans, including those waiting on two names.
    pub(super) fn release(&mut self, answer: Option<u64>, frame: u32, display: bool) -> Vec<Held> {
        let mut ready = Vec::new();
        if answer.is_none() && self.held.len() == self.subject_waits.len() {
            return ready;
        }
        let released = self.held.extract_if(.., |seq, line| {
            if let Some(answer) = answer {
                if line.waiting[1] == answer && line.waits_for_subject() {
                    self.subject_waits.remove(seq);
                }
                for guid in &mut line.waiting {
                    if *guid == answer {
                        *guid = 0;
                    }
                }
            }
            let expired =
                !line.waits_for_subject() && frame.wrapping_sub(line.deadline) < u32::MAX / 2;
            let hidden_emote = !display && matches!(line.packet, Packet::TextEmote { .. });
            (hidden_emote && (line.waiting[0] == 0 || expired))
                || ((line.waiting == [0, 0] || expired) && (display || !line.packet.needs_display()))
        });
        for (_, line) in released {
            if display || !matches!(line.packet, Packet::TextEmote { .. }) {
                ready.push(line);
            }
        }
        ready
    }

    pub(super) fn roster(
        &mut self,
        shared: &SharedState,
        name: &str,
        flags: u8,
        members: &[(u64, u8)],
    ) -> Vec<ChatEvent> {
        let Some(slot) = shared.chat_channels.number_of(name) else {
            return Vec::new();
        };
        let roster = self.rosters.entry(slot).or_default();
        roster.flags = flags;
        roster.members.extend(members);
        for &(guid, _) in members {
            shared
                .names
                .resolve_player(guid, Ask::Event(&shared.commands));
        }
        self.roster_lines(shared)
    }

    pub(super) fn free_roster(&mut self, number: u32) {
        self.rosters.remove(&number);
    }

    pub(super) fn roster_lines(&mut self, shared: &SharedState) -> Vec<ChatEvent> {
        let mut events = Vec::new();
        self.rosters.retain(|&number, roster| {
            let Some(slot) = shared.chat_channels.joined[number as usize - 1].held() else {
                return false;
            };
            roster
                .members
                .retain(|&(guid, _)| !shared.names.player_answered_unknown(guid));
            let names: Option<Vec<_>> = roster
                .members
                .iter()
                .map(|&(guid, flags)| {
                    shared
                        .names
                        .resolve_player(guid, Ask::Read)
                        .map(|name| (name.to_owned(), flags))
                })
                .collect();
            let Some(names) = names else {
                return true;
            };
            for text in list_lines(roster.flags, &names) {
                let mut event = ChatEvent {
                    name: "CHAT_MSG_CHANNEL_LIST",
                    channel: slot.name.clone(),
                    text,
                    ..Default::default()
                };
                shared.chat_channels.stamp_channel(&mut event);
                events.push(event);
            }
            false
        });
        events
    }
}

/// Prepare a notice and the slot to free after delivery. Confirm first so
/// handlers may look it up or send to the server-confirmed number in place.
pub(super) fn notice(
    channels: &mut ChannelState,
    byte: u8,
    name: &str,
    tail: ChannelNoticeTail,
    resolve: impl Fn(u64) -> Option<String>,
) -> (Vec<ChatEvent>, bool) {
    use channel_notice as n;
    if let ChannelNoticeTail::ModeChange {
        guid,
        old_flags,
        new_flags,
    } = tail
    {
        let Some(sender) = resolve(guid) else {
            return (Vec::new(), false);
        };
        let events = [
            (2, "SET_MODERATOR", "UNSET_MODERATOR"),
            (4, "SET_VOICE", "UNSET_VOICE"),
        ]
        .into_iter()
        .filter(|(bit, _, _)| (old_flags ^ new_flags) & bit != 0)
        .map(|(bit, gain, lose)| {
            let mut event = notice_event(byte, name.to_owned(), Some(sender.clone()), None);
            event.text = if new_flags & bit != 0 { gain } else { lose }.into();
            channels.stamp_channel(&mut event);
            event
        })
        .collect();
        return (events, false);
    }
    let state = channels.slot_state(name);
    let player = |guid| resolve(guid).or_else(|| (guid != 0).then(|| "Unknown".into()));
    let (who, target) = match tail {
        ChannelNoticeTail::Guid(guid) | ChannelNoticeTail::Actor(guid) => (player(guid), None),
        ChannelNoticeTail::Actors { target, source } => (player(target), player(source)),
        ChannelNoticeTail::Name(name) => (Some(name), None),
        ChannelNoticeTail::YouJoined { instance, .. } => {
            if let Some(number) = channels.confirm_slot(name) {
                channels.store_instance(number, instance);
            }
            (None, None)
        }
        ChannelNoticeTail::Empty => (None, None),
        ChannelNoticeTail::ModeChange { .. } => unreachable!(),
    };
    let mut event = notice_event(byte, name.to_owned(), who, target);
    event.text = notice_token(byte, state).unwrap_or_default().to_owned();
    channels.stamp_channel(&mut event);
    let free = match byte {
        n::YOU_LEFT => state != Some(SlotState::Suspended),
        n::WRONG_PASSWORD | n::NOT_MEMBER | n::BANNED | n::WRONG_FACTION | n::INVALID_NAME => true,
        _ => false,
    };
    (vec![event], free)
}

pub(crate) fn kind_of_wire(chat_type: u8) -> Option<&'static str> {
    use benilla_protocol::messages as m;
    Some(match chat_type {
        m::CHAT_MSG_SAY => "CHAT_MSG_SAY",
        m::CHAT_MSG_PARTY => "CHAT_MSG_PARTY",
        m::CHAT_MSG_RAID => "CHAT_MSG_RAID",
        m::CHAT_MSG_GUILD => "CHAT_MSG_GUILD",
        m::CHAT_MSG_OFFICER => "CHAT_MSG_OFFICER",
        m::CHAT_MSG_YELL => "CHAT_MSG_YELL",
        m::CHAT_MSG_WHISPER => "CHAT_MSG_WHISPER",
        m::CHAT_MSG_WHISPER_INFORM => "CHAT_MSG_WHISPER_INFORM",
        m::CHAT_MSG_EMOTE => "CHAT_MSG_EMOTE",
        m::CHAT_MSG_SYSTEM => "CHAT_MSG_SYSTEM",
        m::CHAT_MSG_MONSTER_SAY => "CHAT_MSG_MONSTER_SAY",
        m::CHAT_MSG_MONSTER_YELL => "CHAT_MSG_MONSTER_YELL",
        m::CHAT_MSG_MONSTER_EMOTE => "CHAT_MSG_MONSTER_EMOTE",
        m::CHAT_MSG_CHANNEL => "CHAT_MSG_CHANNEL",
        m::CHAT_MSG_AFK => "CHAT_MSG_AFK",
        m::CHAT_MSG_DND => "CHAT_MSG_DND",
        m::CHAT_MSG_IGNORED => "CHAT_MSG_IGNORED",
        m::CHAT_MSG_MONSTER_WHISPER => "CHAT_MSG_MONSTER_WHISPER",
        m::CHAT_MSG_RAID_LEADER => "CHAT_MSG_RAID_LEADER",
        m::CHAT_MSG_RAID_WARNING => "CHAT_MSG_RAID_WARNING",
        m::CHAT_MSG_RAID_BOSS_EMOTE => "CHAT_MSG_RAID_BOSS_EMOTE",
        m::CHAT_MSG_FILTERED => "CHAT_MSG_FILTERED",
        m::CHAT_MSG_BATTLEGROUND => "CHAT_MSG_BATTLEGROUND",
        m::CHAT_MSG_BATTLEGROUND_LEADER => "CHAT_MSG_BATTLEGROUND_LEADER",
        m::CHAT_MSG_BG_SYSTEM_NEUTRAL => "CHAT_MSG_BG_SYSTEM_NEUTRAL",
        m::CHAT_MSG_BG_SYSTEM_ALLIANCE => "CHAT_MSG_BG_SYSTEM_ALLIANCE",
        m::CHAT_MSG_BG_SYSTEM_HORDE => "CHAT_MSG_BG_SYSTEM_HORDE",
        _ => return None,
    })
}

/// The arg6 flag token for a wire chat-tag byte (vmangos `Player::GetChatTag`), read as
/// `CHAT_FLAG_<flag>`.
pub(crate) fn flag_of_tag(chat_tag: u8) -> &'static str {
    use benilla_protocol::messages::chat_tag as t;
    match chat_tag {
        t::AFK => "AFK",
        t::DND => "DND",
        t::GM => "GM",
        _ => "",
    }
}

/// Whether a wire chat type carries a player guid to name (not a monster's inline name).
pub(super) fn needs_name(chat_type: u8) -> bool {
    use benilla_protocol::messages as m;
    matches!(
        chat_type,
        m::CHAT_MSG_SAY
            | m::CHAT_MSG_PARTY
            | m::CHAT_MSG_RAID
            | m::CHAT_MSG_GUILD
            | m::CHAT_MSG_OFFICER
            | m::CHAT_MSG_YELL
            | m::CHAT_MSG_WHISPER
            | m::CHAT_MSG_WHISPER_INFORM
            | m::CHAT_MSG_EMOTE
            | m::CHAT_MSG_CHANNEL
            | m::CHAT_MSG_AFK
            | m::CHAT_MSG_DND
            | m::CHAT_MSG_IGNORED
            | m::CHAT_MSG_RAID_LEADER
            | m::CHAT_MSG_RAID_WARNING
            | m::CHAT_MSG_BATTLEGROUND
            | m::CHAT_MSG_BATTLEGROUND_LEADER
    )
}
fn notice_token(byte: u8, state: Option<SlotState>) -> Option<&'static str> {
    use benilla_protocol::messages::channel_notice as n;
    Some(match byte {
        // A border crossing prints "Changed Channel: [1. General - Westfall]".
        n::YOU_JOINED if state == Some(SlotState::Renamed) => "YOU_CHANGED",
        n::YOU_JOINED => "YOU_JOINED",
        // Walking out of a capital keeps the record, so not the token that deletes it.
        n::YOU_LEFT if state == Some(SlotState::Suspended) => "SUSPENDED",
        n::YOU_LEFT => "YOU_LEFT",
        n::WRONG_PASSWORD => "WRONG_PASSWORD",
        n::NOT_MEMBER => "NOT_MEMBER",
        n::NOT_MODERATOR => "NOT_MODERATOR",
        n::PASSWORD_CHANGED => "PASSWORD_CHANGED",
        n::OWNER_CHANGED => "OWNER_CHANGED",
        n::PLAYER_NOT_FOUND => "PLAYER_NOT_FOUND",
        n::NOT_OWNER => "NOT_OWNER",
        n::CHANNEL_OWNER => "CHANNEL_OWNER",
        n::ANNOUNCEMENTS_ON => "ANNOUNCEMENTS_ON",
        n::ANNOUNCEMENTS_OFF => "ANNOUNCEMENTS_OFF",
        n::MODERATION_ON => "MODERATION_ON",
        n::MODERATION_OFF => "MODERATION_OFF",
        n::MUTED => "MUTED",
        n::PLAYER_KICKED => "PLAYER_KICKED",
        n::BANNED => "BANNED",
        n::PLAYER_BANNED => "PLAYER_BANNED",
        n::PLAYER_UNBANNED => "PLAYER_UNBANNED",
        n::PLAYER_NOT_BANNED => "PLAYER_NOT_BANNED",
        n::PLAYER_ALREADY_MEMBER => "PLAYER_ALREADY_MEMBER",
        n::INVITE => "INVITE",
        n::INVITE_WRONG_FACTION => "INVITE_WRONG_FACTION",
        n::WRONG_FACTION => "WRONG_FACTION",
        n::INVALID_NAME => "INVALID_NAME",
        n::NOT_MODERATED => "NOT_MODERATED",
        n::PLAYER_INVITED => "PLAYER_INVITED",
        n::PLAYER_INVITE_BANNED => "PLAYER_INVITE_BANNED",
        n::THROTTLED => "THROTTLED",
        _ => return None,
    })
}

fn notice_event(
    notice_byte: u8,
    channel: String,
    a: Option<String>,
    b: Option<String>,
) -> ChatEvent {
    // Each arm's `mov edi` in the `0x49c60c` jump table: MODE_CHANGE's arm fires its own lines
    // (`mode_change_events`), a byte past THROTTLED fires SYSTEM, the rest CHANNEL_NOTICE (0x12)
    // or CHANNEL_NOTICE_USER (0x13).
    use channel_notice as n;
    let kind = match notice_byte {
        n::JOINED => "CHAT_MSG_CHANNEL_JOIN",
        n::LEFT => "CHAT_MSG_CHANNEL_LEAVE",
        n::MODE_CHANGE => "CHAT_MSG_CHANNEL_NOTICE_USER",
        n::YOU_JOINED
        | n::YOU_LEFT
        | n::WRONG_PASSWORD
        | n::NOT_MEMBER
        | n::NOT_MODERATOR
        | n::NOT_OWNER
        | n::MUTED
        | n::BANNED
        | n::THROTTLED => "CHAT_MSG_CHANNEL_NOTICE",
        n::PASSWORD_CHANGED
        | n::OWNER_CHANGED
        | n::PLAYER_NOT_FOUND
        | n::CHANNEL_OWNER
        | n::ANNOUNCEMENTS_ON
        | n::ANNOUNCEMENTS_OFF
        | n::MODERATION_ON
        | n::MODERATION_OFF
        | n::PLAYER_KICKED
        | n::PLAYER_BANNED
        | n::PLAYER_UNBANNED
        | n::PLAYER_NOT_BANNED
        | n::PLAYER_ALREADY_MEMBER
        | n::INVITE
        | n::INVITE_WRONG_FACTION
        | n::WRONG_FACTION
        | n::INVALID_NAME
        | n::NOT_MODERATED
        | n::PLAYER_INVITED
        | n::PLAYER_INVITE_BANNED => "CHAT_MSG_CHANNEL_NOTICE_USER",
        _ => "CHAT_MSG_SYSTEM",
    };
    ChatEvent {
        name: kind,
        sender: a.unwrap_or_default(),
        target: b.unwrap_or_default(),
        channel,
        ..Default::default()
    }
}

/// The printer's text (`0x49c85c`-`0x49ca7b`): one `"%s%s%s"` entry per member (`0x8362d8`, cut at
/// 50 bytes by `SStrPrintf(buf, 0x33)`, `0x49c98f`), the separator `", "` unless the line is empty
/// (`0x49c8e5`-`0x49c8f6`), then `*` for the owner (member flag `0x01`), `@` for a moderator
/// (`0x02`) or `#` for a member without `0x04` when the channel's flags have `0x02`
/// (`0x49c8b2`-`0x49c8e0`), then the name. An entry that would bring the line to 256 bytes posts
/// the line first and starts the next without its separator (`0x49c9b0`-`0x49ca10`). The name
/// cache's realm, `-` and the realm after the name when set (`0x49c91b`-`0x49c975`), is not kept
/// here: a 1.12 server sends it empty.
pub(super) fn list_lines(channel_flags: u8, members: &[(String, u8)]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut entries = 0;
    for (name, flags) in members {
        let prefix = if flags & 0x01 != 0 {
            "*"
        } else if flags & 0x02 != 0 {
            "@"
        } else if channel_flags & 0x02 != 0 && flags & 0x04 == 0 {
            "#"
        } else {
            ""
        };
        let separator = if line.is_empty() { "" } else { ", " };
        let mut entry = format!("{separator}{prefix}{name}");
        cut_at(&mut entry, 0x33 - 1);
        if entry.len() + line.len() >= 0x100 {
            lines.push(std::mem::take(&mut line));
            if entry.starts_with(',') {
                entry.drain(..2);
            }
            line.push_str(&entry);
            entries = 1;
        } else {
            line.push_str(&entry);
            entries += 1;
        }
    }
    if entries != 0 {
        lines.push(line);
    }
    lines
}

/// `text` cut to at most `max` bytes, backed off to a char boundary.
fn cut_at(text: &mut String, max: usize) {
    if text.len() > max {
        let mut cut = max;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
}
