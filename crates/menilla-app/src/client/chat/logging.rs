//! Stock chat log verbs and the C-side tee from Benilla's ui_chat::{logging, frames}.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::{cell::RefCell, fs::File, io::Write, path::Path};

use benilla_ui::{
    script::UiScript,
    strings::{fill, Arg},
};

use super::{ChatEvent, ClientHost, SharedState};
use crate::client::state::StateStore;

pub(in crate::client) struct LogFiles {
    store: StateStore,
    chat: Log,
    combat: Log,
}

#[derive(Default)]
struct Log {
    file: Option<File>,
    on: bool,
}

impl LogFiles {
    pub(in crate::client) fn new(store: StateStore) -> Self {
        Self {
            store,
            chat: Log::default(),
            combat: Log::default(),
        }
    }

    fn log(&mut self, combat: bool) -> &mut Log {
        if combat {
            &mut self.combat
        } else {
            &mut self.chat
        }
    }

    fn recording(&self, combat: bool) -> bool {
        let log = if combat { &self.combat } else { &self.chat };
        log.on && log.file.is_some()
    }

    /// Toggling off stops the writer and keeps the handle until chat teardown (0x498700).
    fn apply(&mut self, combat: bool, on: bool) -> bool {
        if !on || self.log(combat).file.is_some() {
            self.log(combat).on = on;
            return on;
        }
        let Some(home) = self.store.home() else {
            return false;
        };
        let name = if combat {
            "WoWCombatLog.txt"
        } else {
            "WoWChatLog.txt"
        };
        let dir = home.join("Logs");
        let path = dir.join(name);
        match self.open(&dir, &path) {
            Ok(file) => {
                *self.log(combat) = Log {
                    file: Some(file),
                    on: true,
                };
                true
            }
            Err(error) => {
                log::warn!("chat: cannot open {}: {error:#}", path.display());
                self.log(combat).on = false;
                false
            }
        }
    }

    fn open(&self, dir: &Path, path: &Path) -> anyhow::Result<File> {
        self.store.guard(path)?;
        std::fs::create_dir_all(dir)?;
        self.store.guard(path)?;
        Ok(File::options().create(true).append(true).open(path)?)
    }

    fn record(&mut self, combat: bool, line: &str) {
        let log = self.log(combat);
        if !log.on {
            return;
        }
        if let Some(file) = &mut log.file {
            if writeln!(file, "{}  {line}", stamp()).is_err() {
                log.file = None;
            }
        }
    }

    pub(in crate::client) fn close_all(&mut self) {
        self.chat = Log::default();
        self.combat = Log::default();
    }

    pub(super) fn seed_flags(&self, script: &mut UiScript) {
        script.set_logging(false, self.chat.on);
        script.set_logging(true, self.combat.on);
    }

    /// UI verbs that call the shared DisplayError binding have already fired their system event.
    pub(in crate::client) fn record_shown_lines(&mut self, script: &mut UiScript) {
        for (_, text) in script.take_shown_chat_lines() {
            self.record(false, &text);
        }
    }

    pub(in crate::client) fn record_system_text(&mut self, script: &mut UiScript, text: &str) {
        self.record_shown_lines(script);
        self.record(false, text);
    }
}

impl ClientHost {
    pub(in crate::client) fn logging_here(&mut self, script: &mut UiScript, combat: bool) {
        let (chat, combat_log) = script.logging_flags();
        let on = if combat { combat_log } else { chat };
        let mut shared = self.shared.borrow_mut();
        let logs = &mut shared.chat_logs;
        logs.record_shown_lines(script);
        if !logs.apply(combat, on) && on {
            script.set_logging(combat, false);
        }
    }
}

pub(super) fn record_event(
    script: &mut UiScript,
    shared: &RefCell<SharedState>,
    catalogs: &super::ClientCatalogs,
    event: &ChatEvent,
) {
    let kind = event.name.strip_prefix("CHAT_MSG_").unwrap_or_default();
    let combat = is_combat(kind);
    let language = {
        let mut shared = shared.borrow_mut();
        shared.chat_logs.record_shown_lines(script);
        if !shared.chat_logs.recording(combat) {
            return;
        }
        default_language(&shared, catalogs).unwrap_or_default()
    };
    if let Some(line) = compose(event, kind, combat, language, &|key| {
        script.lua().globals().get::<String>(key).ok()
    }) {
        shared.borrow_mut().chat_logs.record(combat, &line);
    }
}

fn default_language<'a>(
    shared: &SharedState,
    catalogs: &'a super::ClientCatalogs,
) -> Option<&'a str> {
    let player = shared
        .objects
        .active_player()
        .and_then(|guid| shared.objects.object(guid))?;
    catalogs
        .default_languages
        .as_ref()?
        .name(u32::from(player.fields.unit_race()?))
}

/// The ordinary chat file includes the XP and honor notices despite their event names.
fn is_combat(kind: &str) -> bool {
    kind.starts_with("SPELL_")
        || (kind.starts_with("COMBAT_") && !matches!(kind, "COMBAT_XP_GAIN" | "COMBAT_HONOR_GAIN"))
}

/// Upstream frames::compose transcribes ChatFrame_OnEvent's formatting from GlobalStrings.lua.
fn compose(
    event: &ChatEvent,
    kind: &str,
    combat: bool,
    default_language: &str,
    get: &impl Fn(&str) -> Option<String>,
) -> Option<String> {
    Some(match kind {
        "SYSTEM" | "TEXT_EMOTE" | "SKILL" | "LOOT" | "MONEY" | "COMBAT_XP_GAIN"
        | "COMBAT_HONOR_GAIN" | "BG_SYSTEM_NEUTRAL" | "BG_SYSTEM_ALLIANCE" | "BG_SYSTEM_HORDE" => {
            event.text.clone()
        }
        _ if combat => event.text.clone(),
        "IGNORED" => fill(
            &get("CHAT_IGNORED").unwrap_or_default(),
            &[Arg::S(&event.sender)],
        ),
        "CHANNEL_LIST" if event.channel.is_empty() => event.text.clone(),
        "CHANNEL_LIST" => fill(
            &format!(
                "{}{}",
                get("CHAT_CHANNEL_LIST_GET").unwrap_or_default(),
                event.text
            ),
            &[Arg::S(&event.channel)],
        ),
        "CHANNEL_NOTICE" | "CHANNEL_NOTICE_USER" => {
            let template = get(&format!("CHAT_{}_NOTICE", event.text))?;
            let mut args = vec![Arg::S(&event.channel)];
            if kind == "CHANNEL_NOTICE_USER" {
                args.push(Arg::S(&event.sender));
                if !event.target.is_empty() {
                    args.push(Arg::S(&event.target));
                }
            }
            let line = fill(&template, &args);
            return (!line.is_empty()).then_some(line);
        }
        _ => {
            let flag = if event.flag.is_empty() {
                String::new()
            } else {
                get(&format!("CHAT_FLAG_{}", event.flag)).unwrap_or_default()
            };
            let monster = matches!(
                kind,
                "MONSTER_SAY"
                    | "MONSTER_YELL"
                    | "MONSTER_EMOTE"
                    | "MONSTER_WHISPER"
                    | "RAID_BOSS_EMOTE"
            );
            let name = if event.sender.is_empty() {
                String::new()
            } else if monster || kind == "EMOTE" {
                format!("{flag}{}", event.sender)
            } else {
                format!("{flag}|Hplayer:{0}|h[{0}]|h", event.sender)
            };
            let language = if !event.language.is_empty() && event.language != default_language {
                format!("[{}] ", event.language)
            } else {
                String::new()
            };
            let text = if monster {
                event.text.clone()
            } else {
                event.text.replace('%', "%%")
            };
            let pattern = get(&format!("CHAT_{kind}_GET")).unwrap_or_default();
            let line = fill(&format!("{pattern}{language}{text}"), &[Arg::S(&name)]);
            if event.channel.is_empty() {
                line
            } else {
                let channel = event
                    .channel
                    .split_once(" - ")
                    .map_or(event.channel.as_str(), |(channel, _)| channel);
                format!("[{channel}] {line}")
            }
        }
    })
}

/// The reference's local wall clock stamp (0x866aa0), evaluated when the line is appended.
fn stamp() -> String {
    let [month, day, hour, min, sec, milli] = local_now();
    format!("{month}/{day} {hour:02}:{min:02}:{sec:02}.{milli:03}")
}

#[cfg(windows)]
fn local_now() -> [u32; 6] {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
    // SAFETY: GetLocalTime writes the whole SYSTEMTIME and reads nothing from it.
    let time = unsafe {
        let mut time = std::mem::zeroed::<SYSTEMTIME>();
        GetLocalTime(&mut time);
        time
    };
    [
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds,
    ]
    .map(u32::from)
}

#[cfg(not(windows))]
fn local_now() -> [u32; 6] {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let [month, day, hour, min, sec] = local_fields(now.as_secs() as i64);
    [month, day, hour, min, sec, now.subsec_millis()]
}

#[cfg(unix)]
fn local_fields(secs: i64) -> [u32; 5] {
    let epoch = secs as libc::time_t;
    // SAFETY: localtime_r fills this plain struct from a valid time_t pointer.
    let mut time = unsafe { std::mem::zeroed::<libc::tm>() };
    if unsafe { libc::localtime_r(&epoch, &mut time) }.is_null() {
        let time = benilla_ui::civil::from_unix(secs);
        return [time.month, time.day, time.hour, time.min, time.sec];
    }
    [
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
    ]
    .map(|v| v as u32)
}

#[cfg(not(any(windows, unix)))]
fn local_fields(secs: i64) -> [u32; 5] {
    let (time, _) = benilla_ui::civil::local(secs);
    [time.month, time.day, time.hour, time.min, time.sec]
}

#[cfg(test)]
mod tests;
