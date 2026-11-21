//! Source chat-cache parser, reader burst and guarded writer snapshot.
//! Extracted from benilla pinned631 `ui_chat/settings.rs`; files and section-7
//! account-data reconciliation belong to the native session's explicit owner.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::ChatChannelsCatalog;
use benilla_protocol::{messages as m, SessionEvent};
use benilla_ui::script::{ChatTypeColor, ChatWindowLook, ScriptValue, UiScript, MESSAGE_GROUPS};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use super::{host::SharedState, query_cache::Ask, ClientCatalogs, ClientHost, NativeSession};
use benilla_ui::script::{ChannelCommand, RecruitmentPlan};
use menilla_session::ClientCommand;

mod broadcast;
mod away;
#[cfg(test)]
mod away_tests;
mod channels;
pub(super) mod combat_events;
mod drunk;
mod emote;
#[cfg(test)]
mod emote_tests;
mod feed;
mod logging;

use channels::zone_bit;
pub(super) use channels::ChannelState;
pub(super) use feed::Feed;
use feed::{ChatEvent, Packet};
pub(super) use logging::LogFiles;

pub(super) fn system_line(script: &mut UiScript, shared: &RefCell<SharedState>, text: String) {
    shared.borrow_mut().chat_logs.record_system_text(script, &text);
    ChatEvent {
        name: "CHAT_MSG_SYSTEM",
        text,
        ..Default::default()
    }
    .fire(script);
}

pub(super) fn skill_line(script: &mut UiScript, shared: &RefCell<SharedState>, text: String) {
    shared.borrow_mut().chat_logs.record_system_text(script, &text);
    ChatEvent {
        name: "CHAT_MSG_SKILL",
        text,
        ..Default::default()
    }
    .fire(script);
}

#[cfg(test)]
#[path = "chat_send_tests.rs"]
mod send_tests;

impl super::ClientHost {
    /// Pinned ui_chat/input/send with its synchronous AFK and DND signal points.
    pub(super) fn send_chat_here(
        &mut self,
        script: &mut UiScript,
        mut send: benilla_ui::script::ChatSend,
    ) -> bool {
        use menilla_session::{ChatKind as K, ClientCommand};
        let mut kind = match send.chat_type.as_str() {
            "SAY" => K::Say,
            "YELL" => K::Yell,
            "EMOTE" => K::Emote,
            "WHISPER" => K::Whisper,
            "PARTY" => K::Party,
            "RAID" => K::Raid,
            "RAID_WARNING" => K::RaidWarning,
            "GUILD" => K::Guild,
            "OFFICER" => K::Officer,
            "BATTLEGROUND" => K::Battleground,
            "CHANNEL" => K::Channel,
            "AFK" => K::Afk,
            "DND" => K::Dnd,
            _ => return false,
        };
        let refused = match kind {
            K::Party if !send.group.in_party => Some("ERR_NOT_IN_GROUP"),
            K::Raid | K::RaidWarning | K::Battleground if send.group.raid_members == 0 => {
                Some("ERR_NOT_IN_RAID")
            }
            K::RaidWarning if !send.group.leads_or_assists => Some("ERR_NOT_LEADER"),
            _ => None,
        };
        if let Some(key) = refused {
            super::host::display_key(script, &self.shared, key);
            script.signal_point(self);
            return true;
        }
        if kind == K::Raid && send.group.leads {
            kind = K::RaidLeader;
        }
        if kind == K::Battleground && send.group.leads {
            kind = K::BattlegroundLeader;
        }
        if kind == K::Channel {
            send.target = send
                .target
                .as_deref()
                .and_then(|target| script.chat_channel_target(target));
            if send.target.is_none() {
                return true;
            }
        }
        if kind == K::Afk {
            self.afk_command(script, send.text);
            return true;
        }
        // The group and channel gates precede the clear. The dead and escape gates follow it.
        self.clear_afk_for_movement(script);
        if kind == K::Dnd {
            send.text = self.dnd_echo(script, send.text);
        }
        let (dead, drunk) = {
            let shared = self.shared.borrow();
            let own = shared
                .objects
                .active_player()
                .and_then(|guid| shared.objects.object(guid));
            (
                own.is_some_and(|r| r.fields.is_dead_or_ghost()),
                own.and_then(|r| r.fields.player_drunk_byte()).unwrap_or(0),
            )
        };
        if dead && matches!(kind, K::Say | K::Yell | K::Emote) {
            super::host::display_key(script, &self.shared, "ERR_CHAT_WHILE_DEAD");
            script.signal_point(self);
            return true;
        }
        {
            let mut shared = self.shared.borrow_mut();
            let commands = shared.commands.clone();
            shared.tutorials.apply(
                benilla_ui::script::TutorialCall::Flag(super::tutorial::id::CHATTING),
                &commands,
            );
        }
        let mut text = benilla_ui::script::expand_target_tokens(&send.text, || {
            let shared = self.shared.borrow();
            let not_found = || script.global_text("TARGET_TOKEN_NOT_FOUND");
            let Some(guid) = shared.selection.guid.filter(|&guid| guid != 0) else {
                return not_found();
            };
            if let Some(unit) = shared.objects.object(guid).filter(|r| r.is_unit()) {
                shared
                    .names
                    .resolve_unit(
                        guid,
                        Some(&unit.fields),
                        super::query_cache::Ask::New(&shared.commands),
                    )
                    .map_or_else(|| script.unknown_object_text(), str::to_owned)
            } else {
                shared
                    .names
                    .resolve_player(guid, super::query_cache::Ask::Read)
                    .map_or_else(not_found, str::to_owned)
            }
        });
        if drunk != 0 {
            let cap = if text.len() < 0x100 { 0x100 } else { usize::MAX };
            let shared = self.shared.borrow();
            let enabled = shared.cvars.flag("profanityFilter").unwrap_or(true);
            let strength = (f64::from(drunk.min(100)) * f64::from(0.01_f32)) as f32;
            text = drunk::slur(
                &text,
                strength,
                cap,
                rand::random::<u32>,
                |probe| enabled && shared.chat_filters.mask(probe),
                &script.global_text("SLURRED_SPEECH"),
            );
        }
        if benilla_ui::script::validate_escapes(&mut text).is_err() {
            script.raise_in_call(benilla_ui::script::INVALID_ESCAPE);
            return true;
        }
        let _ = self.shared.borrow().commands.send(ClientCommand::Chat {
            kind,
            target: send.target,
            text,
            language: send.language,
        });
        true
    }
}

/// A pending account-data section is different from a settled missing file.
/// A state-less host may pass `Settled(None)`; configured persistence must wait
/// for the actual section-7 check/download owner before doing so.
#[derive(Clone, Copy, Debug)]
pub enum Section<'a> {
    Pending,
    Settled(Option<&'a str>),
}

/// Facts the channel owner must seat for the reader, then use for its zone walk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restored {
    pub zone_mask: u32,
    pub deferred_joins: Vec<String>,
    pub guild_recruitment_auto: bool,
    pub guild_recruitment_line: bool,
    pub repaired: bool,
}

/// The source VM/character memo and dirty/write gate. This owner does no I/O.
#[derive(Default)]
pub struct Reader {
    identity: Option<(u64, String, String)>,
    restored: bool,
    pending: bool,
    write_blocked: bool,
    dirty: bool,
    last_change: Option<Instant>,
}
impl Reader {
    /// Register between VARIABLES_LOADED and arm_player_login. A pending reader
    /// fires nothing and permits no writes. Re-registering a restored VM/character
    /// does not replay the burst; use `settled` for a newly settled section.
    pub fn register(
        &mut self,
        script: &mut UiScript,
        realm: &str,
        name: &str,
        section: Section<'_>,
        channels: &ChatChannelsCatalog,
    ) -> Option<Restored> {
        self.register_with(script, realm, name, section, channels, |_, _| {})
    }
    /// The before-burst hook seats the real channel owner's durable mask/custom
    /// rejoin list and runs its recruitment cascade before window/color events.
    pub fn register_with(
        &mut self,
        script: &mut UiScript,
        realm: &str,
        name: &str,
        section: Section<'_>,
        channels: &ChatChannelsCatalog,
        before_burst: impl FnOnce(&mut UiScript, &Restored),
    ) -> Option<Restored> {
        let identity = (script.session(), realm.to_owned(), name.to_owned());
        if self.identity.as_ref() != Some(&identity) {
            *self = Self {
                identity: Some(identity),
                ..Default::default()
            };
        }
        if matches!(section, Section::Pending) {
            self.pending = true;
            return None;
        }
        if self.restored {
            return None;
        }
        let Section::Settled(text) = section else {
            unreachable!()
        };
        self.apply(script, text, channels, before_burst)
    }
    /// A section-7 settlement replays only the reader registered for this VM.
    /// The caller supplies its packet-place ordering, not a later frame batch.
    pub fn settled(
        &mut self,
        script: &mut UiScript,
        text: Option<&str>,
        channels: &ChatChannelsCatalog,
    ) -> Option<Restored> {
        self.settled_with(script, text, channels, |_, _| {})
    }
    pub fn settled_with(
        &mut self,
        script: &mut UiScript,
        text: Option<&str>,
        channels: &ChatChannelsCatalog,
        before_burst: impl FnOnce(&mut UiScript, &Restored),
    ) -> Option<Restored> {
        if !self
            .identity
            .as_ref()
            .is_some_and(|id| id.0 == script.session())
        {
            return None;
        }
        self.apply(script, text, channels, before_burst)
    }
    fn apply(
        &mut self,
        script: &mut UiScript,
        text: Option<&str>,
        channels: &ChatChannelsCatalog,
        before_burst: impl FnOnce(&mut UiScript, &Restored),
    ) -> Option<Restored> {
        let rows: Vec<_> = channels
            .rows()
            .iter()
            .map(|r| (r.id, r.shortcut.clone()))
            .collect();
        let auto_rows: Vec<_> = channels
            .auto_join_rows()
            .map(|r| (r.shortcut.clone(), r.id))
            .collect();
        let seed_mask = auto_rows
            .iter()
            .fold(0, |mask, (_, id)| mask | zone_bit(*id));
        let mut parsed = text.map(|t| parse(t, &rows)).unwrap_or_default();
        if text.is_none() {
            let mut general = ChatWindowLook::stock(0);
            general.channels = auto_rows.clone();
            parsed.looks.push((0, general));
        }
        let repaired = text.is_some_and(|t| !t.contains(WRITER_GENERATION));
        if repaired {
            if let Some((_, general)) = parsed.looks.iter_mut().find(|(i, _)| *i == 0) {
                for (shortcut, id) in &auto_rows {
                    if !general
                        .channels
                        .iter()
                        .any(|(c, _)| c.eq_ignore_ascii_case(shortcut))
                    {
                        general.channels.push((shortcut.clone(), *id));
                    }
                }
            }
            parsed.zone_mask = Some(parsed.zone_mask.unwrap_or(0) | seed_mask);
        }
        let facts = Restored {
            zone_mask: parsed.zone_mask.unwrap_or(seed_mask),
            deferred_joins: parsed.joined,
            guild_recruitment_auto: parsed.guild_recruitment_auto,
            guild_recruitment_line: parsed.guild_recruitment_line,
            repaired,
        };
        self.pending = false;
        self.restored = true;
        self.dirty = repaired;
        self.last_change = None;
        // The source puts this mode before its optional recruitment cascade,
        // then its looks/color writes and the window/color notification burst.
        script.set_guild_recruitment_mode(u8::from(facts.guild_recruitment_auto));
        before_burst(script, &facts);
        script.set_chat_colors(parsed.colors);
        script.set_chat_window_looks(parsed.looks);
        script.fire_event("UPDATE_CHAT_WINDOWS", vec![]);
        let renorm = |b: u8| f64::from(b as f32 * (1.0f32 / 255.0f32));
        for entry in script.chat_colors() {
            script.fire_event(
                "UPDATE_CHAT_COLOR",
                vec![
                    ScriptValue::Str(entry.name),
                    ScriptValue::Number(renorm(entry.rgb[0])),
                    ScriptValue::Number(renorm(entry.rgb[1])),
                    ScriptValue::Number(renorm(entry.rgb[2])),
                ],
            );
        }
        Some(facts)
    }
    /// Observe real Lua settings writes after their calls. A held reader cannot
    /// turn these into a file: `write_snapshot` checks restoration independently.
    pub fn observe(&mut self, script: &mut UiScript, now: Instant) {
        let moved = !script.take_chat_window_changes().is_empty();
        let coloured = script.take_chat_color_changes();
        let recruitment = script.take_guild_recruitment_change();
        if moved || coloured || recruitment {
            self.dirty = true;
            self.last_change = Some(now);
        }
    }
    /// Byte grammar for the actual state/account-data writer. Pass only the real
    /// durable joined channel set and seated zone mask. A quiet save uses the
    /// source one-second debounce; teardown rewrites a restored section whole.
    pub fn write_snapshot(
        &mut self,
        script: &UiScript,
        custom_channels: &[String],
        zone_mask: Option<u32>,
        exiting: bool,
        now: Instant,
    ) -> Option<String> {
        if !self.can_write(script, exiting, now) {
            return None;
        }
        let zone_mask = zone_mask?;
        let body = render(
            &script.chat_window_looks(),
            &script.chat_colors(),
            custom_channels,
            zone_mask,
            script.guild_recruitment_mode() != 0,
        );
        self.dirty = false;
        Some(body)
    }
    fn can_write(&self, script: &UiScript, exiting: bool, now: Instant) -> bool {
        self.is_restored()
            && !self.write_blocked
            && self
                .identity
                .as_ref()
                .is_some_and(|id| id.0 == script.session())
            && (exiting
                || (self.dirty
                    && self.last_change.is_none_or(|t| {
                        now.saturating_duration_since(t) >= Duration::from_secs(1)
                    })))
    }

    pub(super) fn inhibit_failed_read(&mut self) {
        self.write_blocked = true;
    }

    fn mark_dirty(&mut self, now: Instant) {
        self.dirty = true;
        self.last_change = Some(now);
    }

    pub fn is_pending(&self) -> bool {
        self.pending
    }
    pub fn is_restored(&self) -> bool {
        self.restored && !self.pending
    }
    /// The identity seated when this VM registered, retained while its reader
    /// waits. A later roster/CVar edit cannot redirect the arrived section.
    pub fn registered_identity(&self) -> Option<(String, String)> {
        self.identity
            .as_ref()
            .map(|(_, realm, name)| (realm.clone(), name.clone()))
    }
}

const HEADER: &str = "\
# benilla chat cache, in the reference's chat-cache.txt grammar (written by
# 0x499a80, read by 0x498a60): the custom channels to re-join, the joined zone channels as bits, the
# per-type COLORS table, then one WINDOW block per chat frame — NAME (when one was set), SIZE,
# COLOR r g b a as bytes, LOCKED, DOCKED, SHOWN, the MESSAGES … END list of the groups the window
# shows, its CHANNELS … END list of custom channels, and its zone channels as ZONECHANNELS bits.
# Written whole; the tab menu, /join and ChangeChatColor are what move it.
";

/// benilla's repair marker, a header comment line, not the reference's grammar. A file without it
/// may hold `ZONECHANNELS 0` words from an empty roster, which strip window 1 of its channels;
/// [`Reader::register`] re-seeds such a file once, and the next save stamps the marker. It is
/// matched with `contains`, so a marker line with more text after it still counts.
const WRITER_GENERATION: &str = "# benilla-writer 2";

/// A parsed file: its windows (0-based), its `COLORS` rows in file order, its custom channels.
#[derive(Debug, PartialEq, Eq)]
struct Parsed {
    looks: Vec<(usize, ChatWindowLook)>,
    colors: Vec<(String, [u8; 3])>,
    joined: Vec<String>,
    /// The header's `ZONECHANNELS` word, the reference's `[0xb6e5e0]`, overwritten from the file
    /// (`0x498d83`); `None` without the line, so the loader seeds from the DBC rather than 0.
    zone_mask: Option<u32>,
    /// `OPTION_GUILD_RECRUITMENT_CHANNEL`, the latch `GetGuildRecruitmentMode` returns: `STANDARD`
    /// is 0 and any other word, or none, is 1 (`0x49ea70`, `ecx=0` only for `STANDARD`).
    guild_recruitment_auto: bool,
    /// Whether the file had the option line, whose store through `0x49ea70` runs the cascade on
    /// AUTO (`0x498e35` → `0x49ea7b`).
    guild_recruitment_line: bool,
}

impl Default for Parsed {
    fn default() -> Self {
        Self {
            looks: Vec::new(),
            colors: Vec::new(),
            joined: Vec::new(),
            zone_mask: None,
            // The boot value: the reference writes `AUTO` for characters that never set it.
            guild_recruitment_auto: true,
            guild_recruitment_line: false,
        }
    }
}

fn render(
    looks: &[ChatWindowLook],
    colors: &[ChatTypeColor],
    custom: &[String],
    zone_mask: u32,
    guild_recruitment_auto: bool,
) -> String {
    let mut out = String::from(HEADER);
    // The repair marker, a comment line.
    out.push_str(WRITER_GENERATION);
    out.push('\n');
    // The latch `SetGuildRecruitmentMode` writes; this is the one place it persists.
    let recruitment = if guild_recruitment_auto {
        "AUTO"
    } else {
        "STANDARD"
    };
    out.push_str(&format!(
        "VERSION 2\n\nADDEDVERSION 2\n\nOPTION_GUILD_RECRUITMENT_CHANNEL {recruitment}\n\nCHANNELS\n"
    ));
    for name in custom {
        out.push_str(name);
        out.push('\n');
    }
    out.push_str(&format!("END\n\nZONECHANNELS {zone_mask}\n\nCOLORS\n"));
    for c in colors {
        out.push_str(&format!(
            "{} {} {} {}\n",
            c.name, c.rgb[0], c.rgb[1], c.rgb[2]
        ));
    }
    out.push_str("END\n\n");
    for (i, l) in looks.iter().enumerate() {
        out.push_str(&format!("WINDOW {}\n", i + 1));
        if !l.name.is_empty() {
            out.push_str(&format!("NAME {}\n", l.name));
        }
        out.push_str(&format!(
            "SIZE {}\nCOLOR {} {} {} {}\nLOCKED {}\nDOCKED {}\nSHOWN {}\n\nMESSAGES\n",
            l.font_size,
            l.r,
            l.g,
            l.b,
            l.a,
            i32::from(l.locked),
            l.docked.unwrap_or(0),
            i32::from(l.shown),
        ));
        for m in &l.messages {
            out.push_str(m);
            out.push('\n');
        }
        out.push_str("END\n\nCHANNELS\n");
        let mut window_mask = 0;
        for (name, id) in &l.channels {
            if *id == 0 {
                out.push_str(name);
                out.push('\n');
            } else {
                window_mask |= zone_bit(*id);
            }
        }
        out.push_str(&format!(
            "END\n\nZONECHANNELS {}\n\nEND\n\n",
            window_mask & zone_mask
        ));
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    /// Top level, or inside a `WINDOW` whose keys arrive one per line.
    Top,
    /// The header's `CHANNELS … END`: the custom channels to re-join.
    Joined,
    Colors,
    Messages,
    Channels,
}

/// Parse a file. `rows` is `ChatChannels.dbc` as `(id, Shortcut)`, which the in-window
/// `ZONECHANNELS` arm needs to turn bits back into `(Shortcut, id)` channel rows.
fn parse(text: &str, rows: &[(u32, String)]) -> Parsed {
    let mut out = Parsed::default();
    let mut current: Option<(usize, ChatWindowLook)> = None;
    let mut block = Block::Top;
    let mut added_version: u8 = 0;
    let byte = |s: Option<&str>| -> u8 { s.and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) };
    let flush = |current: &mut Option<(usize, ChatWindowLook)>, out: &mut Parsed| {
        if let Some(w) = current.take() {
            out.looks.push(w);
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let Some(head) = it.next() else { continue };
        let is_end = head.eq_ignore_ascii_case("END");
        match block {
            Block::Colors => {
                if is_end {
                    block = Block::Top;
                } else {
                    let rgb = [byte(it.next()), byte(it.next()), byte(it.next())];
                    out.colors.push((head.to_ascii_uppercase(), rgb));
                }
                continue;
            }
            Block::Joined => {
                if is_end {
                    block = Block::Top;
                } else {
                    out.joined.push(line.to_string());
                }
                continue;
            }
            Block::Messages => {
                if is_end {
                    block = Block::Top;
                } else if let Some((_, look)) = current.as_mut() {
                    look.messages.push(head.to_ascii_uppercase());
                }
                continue;
            }
            Block::Channels => {
                if is_end {
                    block = Block::Top;
                } else if let Some((_, look)) = current.as_mut() {
                    // A word that is a `ChatChannels.dbc` Shortcut is a zone channel that lost its
                    // id: the reference never stores one by name (`AddChatWindowChannel`
                    // `0x4a1000` resolves shortcuts first), and `ChatFrame.lua:1379` matches ids.
                    let id = rows
                        .iter()
                        .find(|(_, shortcut)| shortcut.eq_ignore_ascii_case(head))
                        .map_or(0, |(id, _)| *id);
                    look.channels.push((head.to_string(), id));
                }
                continue;
            }
            Block::Top => {}
        }
        if head.eq_ignore_ascii_case("COLORS") {
            block = Block::Colors;
            continue;
        }
        if head.eq_ignore_ascii_case("WINDOW") {
            flush(&mut current, &mut out);
            let Some(index) = it.next().and_then(|n| n.parse::<usize>().ok()) else {
                log::warn!("chat cache: WINDOW line with no number ignored: {line}");
                continue;
            };
            if index == 0 {
                continue;
            }
            let mut look = ChatWindowLook::stock(index - 1);
            // benilla's older one-line row: the keys follow on the same line.
            while let Some(key) = it.next() {
                apply_key(&mut look, key, &mut it, rows);
            }
            current = Some((index - 1, look));
            continue;
        }
        let Some((_, look)) = current.as_mut() else {
            if head.eq_ignore_ascii_case("CHANNELS") {
                block = Block::Joined;
            } else if head.eq_ignore_ascii_case("ADDEDVERSION") {
                added_version = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            } else if head.eq_ignore_ascii_case("ZONECHANNELS") {
                // Overwrites `[0xb6e5e0]` (`0x498d83`), never ORs: the file holds the whole mask.
                out.zone_mask = it.next().and_then(|v| v.trim().parse::<u32>().ok());
            } else if head.eq_ignore_ascii_case("OPTION_GUILD_RECRUITMENT_CHANNEL") {
                // The reference's test, whole-word and case-folded: only `STANDARD` means 0.
                out.guild_recruitment_auto = !it
                    .next()
                    .is_some_and(|w| w.eq_ignore_ascii_case("STANDARD"));
                out.guild_recruitment_line = true;
            }
            // `VERSION` is not read.
            continue;
        };
        if is_end {
            flush(&mut current, &mut out);
        } else if head.eq_ignore_ascii_case("MESSAGES") {
            look.messages.clear();
            block = Block::Messages;
        } else if head.eq_ignore_ascii_case("CHANNELS") {
            look.channels.retain(|(_, id)| *id != 0);
            block = Block::Channels;
        } else if head.eq_ignore_ascii_case("NAME") {
            look.name = line[4..].trim().to_string();
        } else {
            apply_key(look, head, &mut it, rows);
        }
    }
    flush(&mut current, &mut out);
    // The loader's EOF back-fill (`0x49967c`): an older file gets the groups added since, the
    // first ten into window 1 and the rest, both `addedVersion` rows among them, into window 2.
    if added_version < 2 {
        for (i, (name, on, ver)) in MESSAGE_GROUPS.iter().enumerate() {
            if *on && *ver > added_version {
                let target = usize::from(i >= 10);
                if let Some((_, look)) = out.looks.iter_mut().find(|(w, _)| *w == target) {
                    if !look.messages.iter().any(|m| m == name) {
                        look.messages.push((*name).to_string());
                    }
                }
            }
        }
    }
    for (_, look) in &mut out.looks {
        look.normalize_messages();
    }
    out
}

/// One `KEY value…` of a window block, whichever line it arrived on.
fn apply_key<'a>(
    look: &mut ChatWindowLook,
    key: &str,
    it: &mut impl Iterator<Item = &'a str>,
    rows: &[(u32, String)],
) {
    let byte = |s: Option<&str>| -> u8 { s.and_then(|v| v.parse::<u8>().ok()).unwrap_or(0) };
    let flag = |s: Option<&str>| -> bool { s.is_none_or(|v| v.trim() != "0") };
    if key.eq_ignore_ascii_case("SIZE") {
        look.font_size = it
            .next()
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(0)
            .max(0);
    } else if key.eq_ignore_ascii_case("COLOR") {
        look.r = byte(it.next());
        look.g = byte(it.next());
        look.b = byte(it.next());
        look.a = byte(it.next());
    } else if key.eq_ignore_ascii_case("LOCKED") {
        look.locked = flag(it.next());
    } else if key.eq_ignore_ascii_case("DOCKED") {
        look.docked = it
            .next()
            .and_then(|v| v.trim().parse::<u8>().ok())
            .filter(|p| *p > 0);
    } else if key.eq_ignore_ascii_case("SHOWN") {
        look.shown = flag(it.next());
    } else if key.eq_ignore_ascii_case("ZONECHANNELS") {
        // The in-window arm: every DBC row whose bit is set joins the window as (Shortcut, id).
        let mask = it
            .next()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(0);
        for (id, shortcut) in rows {
            if mask & zone_bit(*id) != 0
                && !look
                    .channels
                    .iter()
                    .any(|(c, _)| c.eq_ignore_ascii_case(shortcut))
            {
                look.channels.push((shortcut.clone(), *id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> ChatChannelsCatalog {
        ChatChannelsCatalog::from_rows(vec![
            benilla_formats::ChatChannelRow {
                id: 1,
                flags: benilla_formats::chat_channel_flags::INITIAL,
                pattern: "General - %s".into(),
                shortcut: "General".into(),
            },
            benilla_formats::ChatChannelRow {
                id: 2,
                flags: benilla_formats::chat_channel_flags::INITIAL,
                pattern: "Trade - %s".into(),
                shortcut: "Trade".into(),
            },
        ])
    }
    fn script() -> UiScript {
        let s = UiScript::new().unwrap();
        s.run(
            r#"
            chat_trace={}
            local frame=CreateFrame('Frame')
            frame:RegisterEvent('UPDATE_CHAT_WINDOWS')
            frame:RegisterEvent('UPDATE_CHAT_COLOR')
            frame:SetScript('OnEvent',function() table.insert(chat_trace,event) end)
        "#,
        )
        .unwrap();
        s
    }
    #[test]
    fn pending_section_neither_initializes_windows_nor_writes_lua_changes() {
        let mut s = script();
        let mut reader = Reader::default();
        assert!(reader
            .register(&mut s, "Realm", "Character", Section::Pending, &catalog())
            .is_none());
        assert!(reader.is_pending());
        assert!(!reader.is_restored());
        assert_eq!(s.eval::<usize>("return table.getn(chat_trace)").unwrap(), 0);
        s.run("SetChatWindowColor(1,1,0,0)").unwrap();
        let now = Instant::now();
        reader.observe(&mut s, now);
        assert!(
            reader
                .write_snapshot(&s, &[], Some(3), true, now + Duration::from_secs(2))
                .is_none(),
            "an unread character section must not be overwritten with boot/Lua state"
        );
        let text = format!(
            "{WRITER_GENERATION}\nADDEDVERSION 2\nZONECHANNELS 1\nWINDOW 1\nNAME Stored\nCOLOR 7 11 13 17\nEND\n"
        );
        let facts = reader.settled(&mut s, Some(&text), &catalog()).unwrap();
        assert_eq!(
            facts.zone_mask, 1,
            "a marked file's deliberate mask is not re-seeded"
        );
        let look = &s.chat_window_looks()[0];
        assert_eq!((look.r, look.g, look.b, look.a), (7, 11, 13, 17));
        assert_eq!(look.name, "Stored");
        assert!(reader.is_restored());
        assert!(
            reader.write_snapshot(&s, &[], None, true, now).is_none(),
            "restoration alone is not permission to invent the live channel mask"
        );
        let saved = reader.write_snapshot(&s, &[], Some(1), true, now).unwrap();
        assert!(saved.contains("COLOR 7 11 13 17"));
        let replacement = script();
        assert!(
            reader
                .write_snapshot(&replacement, &[], Some(1), true, now)
                .is_none(),
            "a replacement VM's boot table cannot save under the old reader"
        );
    }
    #[test]
    fn settled_missing_file_runs_the_real_boot_reader_burst_once() {
        let mut s = script();
        let mut reader = Reader::default();
        let facts = reader
            .register(
                &mut s,
                "Realm",
                "Character",
                Section::Settled(None),
                &catalog(),
            )
            .unwrap();
        assert_eq!(facts.zone_mask, 3);
        assert_eq!(
            s.chat_window_looks()[0].channels,
            [("General".into(), 1), ("Trade".into(), 2)]
        );
        assert_eq!(
            s.eval::<String>("return chat_trace[1]").unwrap(),
            "UPDATE_CHAT_WINDOWS"
        );
        let count = s.eval::<usize>("return table.getn(chat_trace)").unwrap();
        assert_eq!(
            count,
            s.chat_colors().len() + 1,
            "the loader fires one color event for every registry entry, file or no file"
        );
        assert!(reader
            .register(
                &mut s,
                "Realm",
                "Character",
                Section::Settled(None),
                &catalog()
            )
            .is_none());
        assert_eq!(
            s.eval::<usize>("return table.getn(chat_trace)").unwrap(),
            count
        );
        assert_eq!(
            s.chat_window_looks()[0].a,
            0,
            "the source boot alpha is transparent"
        );
    }
    #[test]
    fn marked_file_preserves_window_bytes_groups_custom_channels_and_color_registry() {
        let mut s = script();
        let mut reader = Reader::default();
        let text = format!(
            r#"{WRITER_GENERATION}
VERSION 2
ADDEDVERSION 2
OPTION_GUILD_RECRUITMENT_CHANNEL STANDARD
CHANNELS
PrivateRoom
END
ZONECHANNELS 1
COLORS
SAY 3 5 7
END
WINDOW 1
NAME Saved General
SIZE 18
COLOR 19 23 29 31
LOCKED 0
DOCKED 2
SHOWN 1
MESSAGES
SAY
END
CHANNELS
PrivateRoom
END
ZONECHANNELS 1
END
"#
        );
        let mut hooked = false;
        let facts = reader
            .register_with(
                &mut s,
                "Realm",
                "Character",
                Section::Settled(Some(&text)),
                &catalog(),
                |s, facts| {
                    assert_eq!(
                        s.eval::<usize>("return table.getn(chat_trace)").unwrap(),
                        0,
                        "the real channel owner runs before reader events"
                    );
                    assert_eq!(facts.zone_mask, 1);
                    assert_eq!(s.guild_recruitment_mode(), 0);
                    hooked = true;
                },
            )
            .unwrap();
        assert!(hooked);
        assert_eq!(facts.deferred_joins, ["PrivateRoom"]);
        assert!(!facts.repaired);
        let saved = reader
            .write_snapshot(
                &s,
                &facts.deferred_joins,
                Some(facts.zone_mask),
                true,
                Instant::now(),
            )
            .unwrap();
        let parsed = parse(&saved, &[(1, "General".into()), (2, "Trade".into())]);
        let general = &parsed.looks[0].1;
        assert_eq!(
            (general.r, general.g, general.b, general.a),
            (19, 23, 29, 31)
        );
        assert_eq!(
            (general.font_size, general.locked, general.docked),
            (18, false, Some(2))
        );
        assert_eq!(general.name, "Saved General");
        assert_eq!(general.messages, ["SAY"]);
        assert_eq!(
            general.channels,
            [("PrivateRoom".into(), 0), ("General".into(), 1)]
        );
        assert!(parsed.colors.contains(&("SAY".into(), [3, 5, 7])));
        assert_eq!(parsed.joined, ["PrivateRoom"]);
        assert!(!parsed.guild_recruitment_auto);
    }
}
impl ClientHost {
    pub(super) fn fire_cast_failure_log(
        &self,
        script: &mut UiScript,
        spell: &str,
        ability: bool,
        reason: &str,
    ) {
        use benilla_ui::{
            script::origin::{within, Origin},
            strings::{fill_exact, Arg},
        };
        let key = if ability {
            "SPELLFAILPERFORMSELF"
        } else {
            "SPELLFAILCASTSELF"
        };
        let template = script.global_text(key);
        if template.is_empty() {
            return;
        }
        if let Some(text) = fill_exact(&template, &[Arg::S(spell), Arg::S(reason)]) {
            let event = ChatEvent {
                name: "CHAT_MSG_SPELL_FAILED_LOCALPLAYER",
                text,
                ..Default::default()
            };
            within(Origin::Allowed("ui_chat::frames::route"), || {
                logging::record_event(script, &self.shared, &self.catalogs, &event);
                event.fire(script);
            });
        }
    }

    /// Apply the stock verb inside Lua's call so its slot reads see the same change.
    pub(super) fn channel_here(&mut self, script: &mut UiScript, command: ChannelCommand) {
        let mut full = false;
        let mut list = None;
        let send = {
            let mut shared = self.shared.borrow_mut();
            if shared.objects.active_player().is_none() {
                return;
            }
            let channels = &mut shared.chat_channels;
            match command {
                ChannelCommand::Join { name, password, id } => {
                    full = channels.claim_slot(&name, id).is_none();
                    channels.mirror_into(script);
                    Some(ClientCommand::JoinChannel { name, password })
                }
                ChannelCommand::Leave { name } => channels.channel_key(&name).map(|name| {
                    channels.note_zone_channel_left(&name);
                    ClientCommand::LeaveChannel { name }
                }),
                ChannelCommand::ListAll => {
                    list = Some(
                        channels
                            .confirmed_slots()
                            .map(|(number, slot)| format!("[{number}. {}] ", slot.name))
                            .collect(),
                    );
                    None
                }
                admin => channels::admin_command(admin, |key| channels.channel_key(key)),
            }
        };
        if full {
            super::host::display_key(script, &self.shared, "ERR_TOO_MANY_CHAT_CHANNELS");
            script.signal_point(self);
        }
        if let Some(send) = send {
            let _ = self.shared.borrow().commands.send(send);
        }
        if let Some(text) = list {
            let event = ChatEvent {
                name: "CHAT_MSG_CHANNEL_LIST",
                text,
                ..Default::default()
            };
            logging::record_event(script, &self.shared, &self.catalogs, &event);
            event.fire(script);
            script.signal_point(self);
        }
    }

    pub(super) fn chat_read_live(&self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
        use benilla_ui::script::{
            DefaultLanguageQuery, JoinedChannelsQuery, KnownLanguagesQuery, RecruitmentPlanQuery,
        };
        if ask.answer(|_: &JoinedChannelsQuery| Some(self.shared.borrow().chat_channels.names())) {
            return true;
        }
        if ask.answer(|_: &RecruitmentPlanQuery| {
            Some(recruitment_plan(&self.shared.borrow(), &self.catalogs))
        }) {
            return true;
        }
        if ask.answer(|_: &DefaultLanguageQuery| {
            let shared = self.shared.borrow();
            let player = shared
                .objects
                .active_player()
                .and_then(|guid| shared.objects.object(guid))?;
            Some(
                player
                    .fields
                    .unit_race()
                    .zip(self.catalogs.default_languages.as_ref())
                    .and_then(|(race, langs)| langs.name(u32::from(race)))
                    .map(str::to_owned),
            )
        }) {
            return true;
        }
        ask.answer(|_: &KnownLanguagesQuery| {
            let shared = self.shared.borrow();
            let Some(player) = shared
                .objects
                .active_player()
                .and_then(|guid| shared.objects.object(guid))
            else {
                return Some(None);
            };
            let player = &player.fields;
            let spells = self.catalogs.spells.as_ref()?;
            let languages = self.catalogs.chat_languages.as_ref()?;
            let lines = self.catalogs.skill_lines.as_ref();
            let race = player.unit_race().unwrap_or(0);
            let class = player.unit_class().unwrap_or(0);
            let skill_ids: std::collections::HashSet<_> = (0..m::PLAYER_SKILL_SLOTS)
                .filter_map(|index| player.player_skill(index))
                .map(|slot| u32::from(slot.skill_id))
                .collect();
            let declared: std::collections::HashSet<_> = shared
                .action_state
                .book
                .spells
                .iter()
                .filter_map(|&spell| {
                    let line = lines?.spell_to_line(spell, race, class)?;
                    skill_ids
                        .contains(&line)
                        .then(|| spells.catalog.declared_language(spell))
                        .flatten()
                })
                .collect();
            Some(Some(
                languages
                    .names()
                    .filter(|(id, _)| declared.contains(id))
                    .map(|(_, name)| name.to_owned())
                    .collect(),
            ))
        })
    }
}

fn recruitment_plan(shared: &SharedState, catalogs: &ClientCatalogs) -> RecruitmentPlan {
    let Some(player) = shared
        .objects
        .active_player()
        .and_then(|guid| shared.objects.object(guid))
    else {
        return RecruitmentPlan::NoPlayer;
    };
    let channels = &shared.chat_channels;
    let zone = shared
        .service_area
        .and_then(|area| catalogs.areas.top_zone(area))
        .and_then(|zone| catalogs.areas.get(zone));
    let Some(zone) = zone.filter(|_| channels.zone_mask.is_some()) else {
        return RecruitmentPlan::Retry;
    };
    let guilded = player.fields.player_guild_id() != 0;
    if !guilded && zone.flags & 0x100 == 0 {
        return RecruitmentPlan::Retry;
    }
    let source = catalogs
        .chat_channels
        .rows()
        .iter()
        .find(|row| row.is_guild_recruitment())
        .zip(channels::city_word(&catalogs.areas).filter(|word| !word.is_empty()));
    let Some((row, city)) = source else {
        return RecruitmentPlan::Unnamed;
    };
    let name = row.joinable_name(city);
    if guilded {
        RecruitmentPlan::Leave(name)
    } else {
        RecruitmentPlan::Join {
            name,
            shortcut: row.shortcut.clone(),
            id: row.id,
        }
    }
}

pub(super) fn seed_vm(script: &mut UiScript, shared: &SharedState, catalogs: &ClientCatalogs) {
    shared.chat_logs.seed_flags(script);
    if let Some(rows) = &catalogs.chat_languages {
        script.set_language_table(
            rows.names()
                .map(|(id, name)| (id, name.to_owned()))
                .collect(),
        );
    }
    if let Some(languages) = &catalogs.default_languages {
        let race = shared
            .player_character
            .as_ref()
            .map(|character| character.race);
        script.set_default_language(
            race.and_then(|race| languages.name(u32::from(race)))
                .map(str::to_owned),
        );
    }
    shared.chat_channels.mirror_into(script);
    let zone = shared
        .service_area
        .and_then(|area| catalogs.areas.top_zone(area));
    seed_zone(script, catalogs, zone);
}

fn seed_zone(script: &mut UiScript, catalogs: &ClientCatalogs, zone: Option<u32>) {
    let row = zone.and_then(|id| catalogs.areas.get(id));
    script.set_zone_channel_catalog(channels::zone_channel_catalog(
        &catalogs.chat_channels,
        row.map_or("", |r| r.name.as_str()),
        row.map_or(0, |r| r.flags),
        channels::city_word(&catalogs.areas),
    ));
}

/// The section-7 reader runs before zone joins; UI reload keeps the live slots.
pub(super) fn restore(
    script: &mut UiScript,
    shared: &Rc<RefCell<SharedState>>,
    restored: &Restored,
) {
    {
        let mut state = shared.borrow_mut();
        let channels = &mut state.chat_channels;
        if channels.zone_mask.is_none() {
            channels.zone_mask = Some(restored.zone_mask);
            channels.deferred_joins.clone_from(&restored.deferred_joins);
            channels.zone = None;
        }
        channels.recruitment_owed = true;
    }
    if restored.guild_recruitment_line && script.guild_recruitment_mode() == 1 {
        let spent = script.run_guild_recruitment_cascade();
        shared.borrow_mut().chat_channels.recruitment_owed = !spent;
    }
}

pub(super) fn save(
    shared: &Rc<RefCell<SharedState>>,
    reader: &Rc<RefCell<Reader>>,
    script: &mut UiScript,
    exiting: bool,
) -> anyhow::Result<()> {
    let mut reader = reader.borrow_mut();
    if !reader.is_restored() {
        return Ok(());
    }
    let now = Instant::now();
    reader.observe(script, now);
    let (files, channels, mask) = {
        let mut shared = shared.borrow_mut();
        if std::mem::take(&mut shared.chat_channels.dirty) {
            reader.mark_dirty(now);
        }
        if !reader.can_write(script, exiting, now) {
            return Ok(());
        }
        (
            shared.account_files.clone(),
            shared.chat_channels.cache_channels(),
            shared.chat_channels.zone_mask,
        )
    };
    let Some(identity) = reader.registered_identity() else {
        return Ok(());
    };
    if let Some(body) = reader.write_snapshot(script, &channels, mask, exiting, now) {
        if let Err(error) = files.borrow_mut().write_chat_text(&identity, &body) {
            reader.mark_dirty(now);
            return Err(error);
        }
    }
    Ok(())
}

pub(super) fn macro_subject_guid(message: &m::ChatMessage) -> u64 {
    match message.chat_type {
        m::CHAT_MSG_BG_SYSTEM_NEUTRAL
        | m::CHAT_MSG_BG_SYSTEM_ALLIANCE
        | m::CHAT_MSG_BG_SYSTEM_HORDE => message.sender_guid,
        _ => message.target_guid,
    }
}

impl NativeSession {
    pub(super) fn chat_frame(&mut self) {
        let display = self.arrived && !self.interface_covered;
        self.release_chat(None, display);
        if !display || self.state != super::ClientState::InWorld {
            return;
        }
        let Some(ui) = &mut self.world_ui else {
            return;
        };
        let (zone, guild_id, eligible, ready) = {
            let state = self.shared.borrow();
            let player = state
                .objects
                .active_player()
                .and_then(|guid| state.objects.object(guid));
            let zone = state
                .service_area
                .and_then(|area| self.catalogs.areas.top_zone(area));
            (
                zone,
                player.map(|record| record.fields.player_guild_id()),
                player.is_some_and(|record| record.fields.unit_flags() & 0x0010_0000 == 0),
                state.chat_channels.zone_mask.is_some(),
            )
        };
        if !eligible || !ready {
            return;
        }
        let Some((zone, row)) =
            zone.and_then(|zone| self.catalogs.areas.get(zone).map(|row| (zone, row)))
        else {
            return;
        };
        if row.name.is_empty() {
            return;
        }
        let mut full = false;
        let (walk, owed) = {
            let mut state = self.shared.borrow_mut();
            let commands = state.commands.clone();
            let channels = &mut state.chat_channels;
            let walk = channels.zone != Some(zone);
            if walk {
                channels.zone = Some(zone);
                let steps = channels::run_walk(
                    channels,
                    &row.name,
                    row.flags,
                    channels::city_word(&self.catalogs.areas),
                    &mut full,
                );
                channels.deferred_joins.clear();
                for step in steps {
                    let command = match step {
                        channels::WalkStep::Join(name) => ClientCommand::JoinChannel {
                            name,
                            password: String::new(),
                        },
                        channels::WalkStep::Leave(name) => ClientCommand::LeaveChannel { name },
                        _ => continue,
                    };
                    let _ = commands.send(command);
                }
                channels.mirror_into(&mut ui.script);
            }
            let guild_changed = channels.guild_id != guild_id;
            channels.guild_id = guild_id;
            let mode_owed = ui.script.take_guild_recruitment_cascade();
            let owed = walk || guild_changed || mode_owed;
            if guild_changed || mode_owed {
                channels.recruitment_owed = true;
            }
            (walk, owed && channels.recruitment_owed)
        };
        if walk {
            seed_zone(&mut ui.script, &self.catalogs, Some(zone));
        }
        if full {
            ui.script.hosted(&mut ui.host, |script| {
                super::host::display_key(script, &self.shared, "ERR_TOO_MANY_CHAT_CHANNELS");
            });
        }
        if owed && ui.script.guild_recruitment_mode() == 1 {
            let spent = ui
                .script
                .hosted(&mut ui.host, UiScript::run_guild_recruitment_cascade);
            self.shared.borrow_mut().chat_channels.recruitment_owed = !spent;
        }
    }

    /// Session loss keeps the character preferences but invalidates all server memberships,
    /// so a reconnect joins the last confirmed custom channels anew.
    pub(super) fn chat_disconnected(&mut self) {
        self.chat_feed = Feed::default();
        let mut state = self.shared.borrow_mut();
        let channels = &mut state.chat_channels;
        channels.end_session_slots();
        for name in channels.cache_channels() {
            if !channels
                .deferred_joins
                .iter()
                .any(|other| other.eq_ignore_ascii_case(&name))
            {
                channels.deferred_joins.push(name);
            }
        }
        if let Some(ui) = &mut self.world_ui {
            channels.mirror_into(&mut ui.script);
        }
    }

    pub(super) fn observe_chat_event(&mut self, event: &SessionEvent) -> bool {
        let packet = match event {
            SessionEvent::PlayedTime { total, level } => {
                self.item_lane.push((
                    super::group::stamp(),
                    super::relation_host::PacketNotice::PlayedTime { total: *total, level: *level },
                ));
                return true;
            }
            SessionEvent::Chat(message) => {
                let shared = self.shared.borrow();
                let mut message = message.clone();
                if !message.is_addon() && message.chat_type == m::CHAT_MSG_RAID_BOSS_WHISPER {
                    if shared.is_ignored_player(message.target_guid) {
                        return true;
                    }
                    message.chat_type = m::CHAT_MSG_WHISPER;
                }
                if message.chat_tag != m::chat_tag::GM
                    && shared.is_ignored_player(message.sender_guid)
                {
                    if message.chat_type == m::CHAT_MSG_WHISPER {
                        let _ = shared.commands.send(ClientCommand::ChatIgnored {
                            guid: message.sender_guid,
                        });
                    }
                    return true;
                }
                Packet::Message(message)
            }
            SessionEvent::Emote { guid, emote_id } => {
                emote::receive_animation(
                    self.catalogs.emote_sounds.as_ref(),
                    &mut self.shared.borrow_mut(),
                    *guid,
                    *emote_id,
                );
                return true;
            }
            SessionEvent::TextEmote {
                guid,
                text_emote,
                target_name,
            } => {
                if self.shared.borrow().is_ignored_player(*guid) {
                    return true;
                }
                Packet::TextEmote {
                    guid: *guid,
                    text_id: *text_emote,
                    target_name: target_name.clone(),
                }
            }
            SessionEvent::ChannelNotify {
                notice,
                channel,
                tail,
            } => Packet::Notice {
                byte: *notice,
                name: channel.clone(),
                tail: tail.clone(),
            },
            SessionEvent::RandomRoll {
                guid,
                roll,
                min,
                max,
            } => Packet::Roll {
                guid: *guid,
                roll: *roll,
                min: *min,
                max: *max,
            },
            SessionEvent::ChannelList {
                channel,
                flags,
                members,
            } => {
                let lines = self
                    .chat_feed
                    .roster(&self.shared.borrow(), channel, *flags, members);
                self.fire_chat_lines(lines);
                return true;
            }
            SessionEvent::PlayerName { guid, .. } => {
                self.release_chat(Some(*guid), self.arrived && !self.interface_covered);
                return false;
            }
            SessionEvent::Disconnected { .. } => {
                self.chat_disconnected();
                return false;
            }
            SessionEvent::ZoneUnderAttack { .. } | SessionEvent::DefenseMessage { .. } => {
                self.observe_defense_broadcast(event);
                return true;
            }
            SessionEvent::ChatWrongFaction => {
                self.chat_error("ERR_CHAT_WRONG_FACTION", None);
                return true;
            }
            SessionEvent::ChatPlayerNotFound { name } => {
                self.chat_error("ERR_CHAT_PLAYER_NOT_FOUND_S", Some(name));
                return true;
            }
            SessionEvent::ServerMessage { .. } | SessionEvent::TransferAborted { .. } => {
                self.observe_system_broadcast(event);
                return true;
            }
            SessionEvent::ChatRestricted => {
                self.chat_error("ERR_CHAT_RESTRICTED", None);
                return true;
            }
            SessionEvent::Worldport { .. } => {
                self.chat_feed.xp_awarded.clear();
                return false;
            }
            SessionEvent::AttackerState(_)
            | SessionEvent::DamageShield(_)
            | SessionEvent::EnvironmentalDamageLog(_)
            | SessionEvent::PartyKillLog(_)
            | SessionEvent::SpellInstaKillLog(_)
            | SessionEvent::DurabilityDamageDeath
            | SessionEvent::XpGain(_)
            | SessionEvent::ExplorationXp(_)
            | SessionEvent::PvpCredit(_)
            | SessionEvent::SpellEnergizeLog(_)
            | SessionEvent::ProcResist(_)
            | SessionEvent::SpellOrDamageImmune(_)
            | SessionEvent::SpellDispelLog(_)
            | SessionEvent::DispelFailed(_)
            | SessionEvent::EnchantmentLog(_)
            | SessionEvent::SpellLogExecute(_)
            | SessionEvent::SpellDamageLog(_)
            | SessionEvent::PeriodicAuraLog(_)
            | SessionEvent::SpellHealLog(_)
            | SessionEvent::SpellLogMiss(_) => {
                self.observe_combat_chat(event);
                return false;
            }
            SessionEvent::SpellGo { misses, .. } if !misses.is_empty() => {
                self.observe_combat_chat(event);
                return false;
            }
            _ => return false,
        };
        let ready = self.chat_feed.push(
            packet,
            &self.shared.borrow(),
            &self.catalogs,
            self.arrived && !self.interface_covered,
        );
        if let Some(ready) = ready {
            self.fire_chat_packet(ready);
        }
        true
    }

    pub(super) fn release_chat(&mut self, answer: Option<u64>, display: bool) {
        let ready = self
            .chat_feed
            .release(answer, self.shared.borrow().ui_frame, display);
        for line in ready {
            self.fire_chat_packet(line);
        }
        if answer.is_some() {
            let lines = self.chat_feed.roster_lines(&self.shared.borrow());
            self.fire_chat_lines(lines);
        }
    }

    fn chat_error(&mut self, key: &'static str, value: Option<&str>) {
        use benilla_ui::strings::{fill, Arg};
        let Some(ui) = &self.world_ui else {
            return;
        };
        let format = ui.script.global_text(key);
        if !format.is_empty() {
            let text = match value {
                Some(value) => fill(&format, &[Arg::S(value)]),
                None => format,
            };
            self.fire_chat_lines(vec![ChatEvent {
                name: "CHAT_MSG_SYSTEM",
                text,
                ..Default::default()
            }]);
        }
    }

    fn fire_chat_packet(&mut self, line: feed::Held) {
        match line.packet {
            Packet::Message(message) => self.fire_chat_message(message),
            Packet::TextEmote {
                guid,
                text_id,
                target_name,
            } => {
                let event = self.catalogs.emote_texts.as_ref().and_then(|catalog| {
                    emote::chat_event(catalog, &self.shared.borrow(), guid, text_id, &target_name)
                });
                if let Some(event) = event {
                    self.fire_chat_lines(vec![event]);
                }
            }
            Packet::DefenseLine { text, channel } => {
                let mut event = ChatEvent {
                    name: "CHAT_MSG_CHANNEL",
                    text,
                    channel,
                    ..Default::default()
                };
                self.shared.borrow().chat_channels.stamp_channel(&mut event);
                self.fire_chat_lines(vec![event]);
            }
            Packet::Notice { byte, name, tail } => {
                let (events, free, before, after_confirm) = {
                    let mut shared = self.shared.borrow_mut();
                    let SharedState {
                        chat_channels,
                        names,
                        commands,
                        ..
                    } = &mut *shared;
                    let before = chat_channels.defense_channel;
                    let events = feed::notice(chat_channels, byte, &name, tail, |guid| {
                        names
                            .resolve_player(guid, Ask::Event(commands))
                            .map(str::to_owned)
                    });
                    if let Some(ui) = &mut self.world_ui {
                        chat_channels.mirror_into(&mut ui.script);
                    }
                    (events.0, events.1, before, chat_channels.defense_channel)
                };
                self.chat_defense_changed(before);
                self.fire_chat_lines(events);
                if free {
                    {
                        let mut shared = self.shared.borrow_mut();
                        let channels = &mut shared.chat_channels;
                        if let Some(number) = channels.free_slot(&name) {
                            self.chat_feed.free_roster(number);
                        }
                        if let Some(ui) = &mut self.world_ui {
                            channels.mirror_into(&mut ui.script);
                        }
                    }
                    self.chat_defense_changed(after_confirm);
                }
            }
            Packet::Roll {
                guid,
                roll,
                min,
                max,
            } => {
                let Some(ui) = &mut self.world_ui else {
                    return;
                };
                let name = self
                    .shared
                    .borrow()
                    .names
                    .resolve_player(guid, Ask::Read)
                    .unwrap_or("Unknown")
                    .to_owned();
                let format = ui.script.global_text("RANDOM_ROLL_RESULT");
                use benilla_ui::strings::{fill_exact, Arg};
                let args = [
                    Arg::S(&name),
                    Arg::D(i64::from(roll)),
                    Arg::D(i64::from(min)),
                    Arg::D(i64::from(max)),
                ];
                if let Some(text) = fill_exact(&format, &args) {
                    self.fire_chat_lines(vec![ChatEvent {
                        name: "CHAT_MSG_SYSTEM",
                        text,
                        ..Default::default()
                    }]);
                }
            }
        }
    }

    fn chat_defense_changed(&mut self, before: bool) {
        let changed = {
            let shared = self.shared.borrow();
            before != shared.chat_channels.defense_channel && shared.world_states.scope().is_some()
        };
        if changed {
            if let Some(ui) = &mut self.world_ui {
                ui.script.hosted(&mut ui.host, |script| {
                    script.fire_event("UPDATE_WORLD_STATES", Vec::new())
                });
            }
        }
    }

    fn fire_chat_message(&mut self, message: m::ChatMessage) {
        let shared = self.shared.borrow();
        let sender = message.sender_name.clone().or_else(|| {
            shared
                .names
                .resolve_player(message.sender_guid, Ask::Read)
                .map(str::to_owned)
        });
        if message.is_addon() {
            let (prefix, text) = message.text.split_once('\t').unwrap_or((&message.text, ""));
            let distribution = match message.chat_type {
                m::CHAT_MSG_PARTY => "PARTY",
                m::CHAT_MSG_RAID | m::CHAT_MSG_RAID_LEADER => "RAID",
                m::CHAT_MSG_GUILD => "GUILD",
                m::CHAT_MSG_BATTLEGROUND | m::CHAT_MSG_BATTLEGROUND_LEADER => "BATTLEGROUND",
                _ => "UNKNOWN",
            };
            let sender = sender.unwrap_or_else(|| "Unknown".to_owned());
            drop(shared);
            if let Some(ui) = &mut self.world_ui {
                let args = [prefix, text, distribution, &sender]
                    .into_iter()
                    .map(|value| ScriptValue::Str(value.to_owned()))
                    .collect();
                ui.script.hosted(&mut ui.host, |script| {
                    script.fire_event("CHAT_MSG_ADDON", args)
                });
            }
            return;
        }
        let Some(name) = feed::kind_of_wire(message.chat_type) else {
            return;
        };
        let fallback = macro_subject_guid(&message) != 0
            && shared
                .names
                .player_answered_unknown(macro_subject_guid(&message));
        let Some((text, language)) =
            self.chat_bubble_inbox
                .display_text(&message, &shared, &self.catalogs, fallback)
        else {
            return;
        };
        let mut event = ChatEvent {
            name,
            text,
            sender: sender.unwrap_or_else(|| {
                if feed::needs_name(message.chat_type) && message.sender_guid != 0 {
                    "Unknown".to_owned()
                } else {
                    String::new()
                }
            }),
            language: self
                .catalogs
                .chat_languages
                .as_ref()
                .and_then(|rows| {
                    rows.names()
                        .find(|&(id, _)| id == language && language != 0)
                        .map(|(_, name)| name)
                })
                .unwrap_or_default()
                .to_owned(),
            channel: message.channel.clone().unwrap_or_default(),
            flag: feed::flag_of_tag(message.chat_tag).to_owned(),
            ..Default::default()
        };
        shared.chat_channels.stamp_channel(&mut event);
        self.chat_bubble_inbox
            .enqueue(&message, &shared, &event.text);
        drop(shared);
        self.fire_chat_lines(vec![event]);
    }

    fn fire_chat_lines(&mut self, lines: Vec<ChatEvent>) {
        if let Some(ui) = &mut self.world_ui {
            ui.script.hosted(&mut ui.host, |script| {
                use benilla_ui::script::origin::{within, Origin};
                within(Origin::Allowed("ui_chat::frames::route"), || {
                    for line in lines {
                        logging::record_event(script, &self.shared, &self.catalogs, &line);
                        line.fire(script);
                    }
                });
            });
        }
    }
}
