//! Source chat-cache parser, reader burst and guarded writer snapshot.
//! Extracted from benilla pinned631 `ui_chat/settings.rs`; files and section-7
//! account-data reconciliation belong to the native session's explicit owner.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::ChatChannelsCatalog;
use benilla_ui::script::{ChatTypeColor, ChatWindowLook, MESSAGE_GROUPS, ScriptValue, UiScript};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "chat_send_tests.rs"]
mod send_tests;

impl super::ClientHost {
    /// Pinned ui_chat/input/send: the ordinary, sober send path inside its VM call.
    /// AFK/DND echo/mirror and drunk speech still require their separate source owners.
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
        let (dead, unsupported_policy) = {
            let shared = self.shared.borrow();
            let own = shared
                .objects
                .active_player()
                .and_then(|guid| shared.objects.object(guid));
            (
                own.is_some_and(|r| r.fields.is_dead_or_ghost()),
                own.is_some_and(|r| {
                    r.fields.player_drunk_byte().unwrap_or(0) != 0
                        || (r.fields.player_flags() & 0x2 != 0
                            && script.cvar_int("autoClearAFK").is_none_or(|v| v != 0))
                }),
            )
        };
        if unsupported_policy {
            return false;
        }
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
        let same_vm = self
            .identity
            .as_ref()
            .is_some_and(|id| id.0 == script.session());
        let quiet = self
            .last_change
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1));
        if !same_vm || self.pending || !self.restored || !(exiting || (self.dirty && quiet)) {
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

fn zone_bit(id: u32) -> u32 {
    if id == 0 || id > 32 { 0 } else { 1 << (id - 1) }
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
        assert!(
            reader
                .register(&mut s, "Realm", "Character", Section::Pending, &catalog())
                .is_none()
        );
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
        assert!(
            reader
                .register(
                    &mut s,
                    "Realm",
                    "Character",
                    Section::Settled(None),
                    &catalog()
                )
                .is_none()
        );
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
