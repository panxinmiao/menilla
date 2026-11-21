//! Instance lockout and ejection feedback (pinned Benilla ui_instance and ui_dialog_verbs).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::time::Duration;

use benilla_formats::MapCatalog;
use benilla_protocol::{
    messages::{InstanceResetFailure, RaidInstanceMessage, RaidInstanceWarning},
    SessionEvent,
};
use benilla_ui::{
    script::{
        live::LiveAsk, CanResetInstancesQuery, InstanceBootSecsQuery, InstanceTypeQuery, UiScript,
    },
    strings::{self, Arg, Strings},
};

use crate::client::{chat, host, ClientHost};

// 0x495ce6 compares the last dungeon age in seconds, inclusive.
const RESET_OFFER_WINDOW: u64 = 90_000;

#[derive(Default)]
pub(super) struct InstanceState {
    map: u32,
    last_dungeon: Option<(u32, u64)>,
    owns_saved: bool,
    saw_own_dungeon: bool,
    boot_deadline: Option<Duration>,
}

impl InstanceState {
    pub(super) fn load(&mut self, map: u32, maps: Option<&MapCatalog>, now: u64) {
        let left = self.map;
        if left != map && maps.is_some_and(|m| m.is_party_dungeon(left)) {
            self.last_dungeon = Some((left, now));
            // Benilla's witness for servers that retract ownership upon leaving a 5-man.
            self.saw_own_dungeon = true;
        }
        self.map = map;
    }

    pub(super) fn end_session(&mut self) {
        self.saw_own_dungeon = false;
        self.boot_deadline = None;
    }

    fn can_reset(&self, maps: Option<&MapCatalog>, now: u64) -> bool {
        let Some(maps) = maps else { return false };
        (self.owns_saved || self.saw_own_dungeon)
            && !maps.is_party_dungeon(self.map)
            && self.last_dungeon.is_some_and(|(map, left)| {
                maps.is_party_dungeon(map) && now.saturating_sub(left) <= RESET_OFFER_WINDOW
            })
    }
}

impl ClientHost {
    pub(super) fn instance_read(&self, ask: &mut LiveAsk<'_>) -> bool {
        let map_catalog = self.catalogs.inventory.maps.as_ref();
        ask.answer(|_: &InstanceTypeQuery| {
            let map = self.shared.borrow().world_services.instance.map;
            Some(map_catalog.and_then(|maps| maps.instance_type(map)))
        }) || ask.answer(|_: &CanResetInstancesQuery| {
            let shared = self.shared.borrow();
            let now = shared.ui_clock.borrow().frame().elapsed.as_secs();
            Some(shared.world_services.instance.can_reset(map_catalog, now))
        }) || ask.answer(|_: &InstanceBootSecsQuery| {
            let shared = self.shared.borrow();
            let now = shared.ui_clock.borrow().frame().elapsed;
            Some(
                shared
                    .world_services
                    .instance
                    .boot_deadline
                    .map_or(0, |deadline| deadline.saturating_sub(now).as_secs() as u32),
            )
        })
    }

    pub(super) fn instance_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        let maps = self.catalogs.inventory.maps.as_ref();
        let line = {
            let mut shared = self.shared.borrow_mut();
            let now = shared.ui_clock.borrow().frame().elapsed;
            let instance = &mut shared.world_services.instance;
            match event {
                SessionEvent::RaidGroupOnly { delay_ms, reason } => {
                    let delay = delay_ms as i32;
                    instance.boot_deadline =
                        (delay > 0).then(|| now + Duration::from_millis(u64::from(delay_ms)));
                    drop(shared);
                    if let Some(script) = script {
                        self.boot_signal(script, delay, reason);
                    }
                    return;
                }
                SessionEvent::UpdateLastInstance { map } => {
                    if map != instance.map && maps.is_some_and(|m| m.is_party_dungeon(map)) {
                        instance.last_dungeon = Some((map, now.as_secs()));
                    }
                    None
                }
                SessionEvent::UpdateInstanceOwnership { owns } => {
                    instance.owns_saved = owns;
                    None
                }
                SessionEvent::InstanceReset { map } => {
                    instance.last_dungeon = None;
                    instance.saw_own_dungeon = false;
                    Some(Lockout::for_map("INSTANCE_RESET_SUCCESS", map))
                }
                SessionEvent::InstanceResetFailed { failure } => {
                    InstanceResetFailure::from_wire(failure.reason)
                        .map(|reason| Lockout::for_map(reason.token(), failure.map))
                }
                SessionEvent::InstanceSaveCreated { flag } if flag <= 1 => Some(Lockout {
                    key: "INSTANCE_SAVED",
                    debug_notice: flag == 1,
                    ..Default::default()
                }),
                SessionEvent::RaidInstanceMessage { message } => Lockout::warning(message),
                _ => None,
            }
        };
        if let (Some(script), Some(line)) = (script, line) {
            if let Some(text) = line.text(script, maps) {
                chat::system_line(script, &self.shared, text);
                script.signal_point(self);
            }
        }
    }

    fn boot_signal(&mut self, script: &mut UiScript, delay: i32, reason: u32) {
        if delay > 0 {
            script.fire_event("INSTANCE_BOOT_START", vec![]);
        } else {
            let error = match (delay, reason) {
                (0, 1) => Some("ERR_RAID_GROUP_ONLY"),
                (0, 2) => Some("ERR_RAID_GROUP_FULL"),
                _ => None,
            };
            if let Some(key) = error {
                host::display_key(script, &self.shared, key);
                script.signal_point(self);
            }
            script.fire_event("INSTANCE_BOOT_STOP", vec![]);
        }
        script.signal_point(self);
    }
}

#[derive(Default)]
struct Lockout {
    key: &'static str,
    map: Option<u32>,
    ordinal: Option<u32>,
    numbers: Vec<i32>,
    debug_notice: bool,
}

impl Lockout {
    fn for_map(key: &'static str, map: u32) -> Self {
        Self {
            key,
            map: Some(map),
            ..Default::default()
        }
    }

    fn warning(message: RaidInstanceMessage) -> Option<Self> {
        let warning = RaidInstanceWarning::from_wire(message.message_type)?;
        let seconds = message.reset;
        let (ordinal, numbers) = match warning {
            RaidInstanceWarning::Hours => one_number(seconds / 3_600),
            RaidInstanceWarning::Minutes | RaidInstanceWarning::MinutesSoon => {
                one_number(seconds / 60)
            }
            RaidInstanceWarning::Welcome => {
                let days = seconds / 86_400;
                let hours = seconds % 86_400 / 3_600;
                let minutes = seconds % 3_600 / 60;
                (None, vec![days, hours, minutes])
            }
        };
        Some(Self {
            key: warning.token(),
            map: Some(message.map),
            ordinal,
            numbers,
            debug_notice: false,
        })
    }

    fn text(&self, script: &UiScript, maps: Option<&MapCatalog>) -> Option<String> {
        let template = strings::plural(self.key, self.ordinal, Strings::Vm(script.lua()))?;
        let map_name = self.map.map(|map| match maps.filter(|m| m.has_row(map)) {
            Some(maps) => maps.name(map).unwrap_or_default().to_owned(),
            None => (map as i32).to_string(),
        });
        let mut args: Vec<_> = map_name.as_deref().map(Arg::S).into_iter().collect();
        args.extend(self.numbers.iter().map(|n| Arg::D(i64::from(*n))));
        let text = strings::fill(&template, &args);
        if text.is_empty() {
            return None;
        }
        Some(if self.debug_notice {
            format!("(Debug-Only Lock Notice) {text}")
        } else {
            text
        })
    }
}

fn one_number(n: i32) -> (Option<u32>, Vec<i32>) {
    (u32::try_from(n).ok(), vec![n])
}
