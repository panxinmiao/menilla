//! Stock summon and mirror-timer signals in the server packet's place.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::time::Duration;

use benilla_protocol::{
    messages::{MirrorTimerKind, MirrorTimerStart},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, ScriptValue, SummonConfirmQuery, SummonConfirmUiState, UiScript,
};
use menilla_session::ClientCommand;

use super::{host, query_cache::Ask, tutorial, ClientHost, NativeSession};

#[derive(Default)]
pub(super) struct Summon {
    guid: u64,
    zone: u32,
    expires: Duration,
}

impl Summon {
    pub(super) fn summoner(&self) -> Option<u64> {
        (self.guid != 0).then_some(self.guid)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Notice {
    Summon { guid: u64, zone: u32, delay_ms: u32 },
    TimerStart(MirrorTimerStart),
    TimerPause { kind: u32, paused: bool },
    TimerStop(u32),
}

impl Notice {
    pub(super) fn from_packet(event: &SessionEvent) -> Option<Self> {
        match *event {
            SessionEvent::SummonRequest {
                summoner,
                zone,
                delay_ms,
            } => Some(Self::Summon {
                guid: summoner,
                zone,
                delay_ms,
            }),
            SessionEvent::MirrorTimerStart(start) => Some(Self::TimerStart(start)),
            SessionEvent::MirrorTimerPause { kind, paused } => {
                Some(Self::TimerPause { kind, paused })
            }
            SessionEvent::MirrorTimerStop { kind } => Some(Self::TimerStop(kind)),
            _ => None,
        }
    }

    pub(super) fn stop_timers() -> impl Iterator<Item = Self> {
        (0..3).map(Self::TimerStop)
    }
}

impl ClientHost {
    pub(super) fn summon_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &SummonConfirmQuery| {
            let shared = self.shared.borrow();
            let summon = &shared.summon;
            let now = shared.ui_clock.borrow().frame().elapsed;
            Some(SummonConfirmUiState {
                summoner: summon
                    .summoner()
                    .and_then(|guid| shared.names.resolve_player(guid, Ask::Read))
                    .unwrap_or_default()
                    .to_string(),
                area: self
                    .catalogs
                    .areas
                    .name(summon.zone)
                    .unwrap_or_default()
                    .to_string(),
                time_left_ms: summon.expires.saturating_sub(now).as_millis() as u32,
            })
        })
    }

    pub(super) fn confirm_summon(&self) {
        let shared = self.shared.borrow();
        if let Some(summoner) = shared.summon.summoner() {
            let _ = shared
                .commands
                .send(ClientCommand::SummonResponse { summoner });
        }
    }

    fn world_dialog(&mut self, script: Option<&mut UiScript>, notice: Notice) {
        let kind = match notice {
            Notice::Summon {
                guid,
                zone,
                delay_ms,
            } => {
                // The original accepts with no held player and preserves a live offer
                // when a later request is refused because the player is dead or a ghost.
                let mut shared = self.shared.borrow_mut();
                if shared
                    .objects
                    .active_player()
                    .and_then(|guid| shared.objects.object(guid))
                    .is_some_and(|player| player.fields.is_dead_or_ghost())
                {
                    return;
                }
                let now = shared.ui_clock.borrow().frame().elapsed;
                shared.summon = Summon {
                    guid,
                    zone,
                    expires: now + Duration::from_millis(delay_ms.into()),
                };
                drop(shared);
                if let Some(script) = script {
                    script.fire_event("CONFIRM_SUMMON", vec![]);
                    script.signal_point(self);
                }
                return;
            }
            Notice::TimerStart(start) => start.kind,
            Notice::TimerPause { kind, .. } | Notice::TimerStop(kind) => kind,
        };
        let (Some(kind), Some(script)) = (MirrorTimerKind::from_wire(kind), script) else {
            return;
        };
        let (name, tutorial) = match kind {
            MirrorTimerKind::Fatigue => ("EXHAUSTION", Some(tutorial::id::FATIGUE)),
            MirrorTimerKind::Breath => ("BREATH", Some(tutorial::id::BREATH)),
            MirrorTimerKind::FeignDeath => ("FEIGNDEATH", None),
        };
        let name_value = ScriptValue::Str(name.into());
        let (event, args) = match notice {
            Notice::TimerStart(start) => {
                let caption = (start.spell_id != 0)
                    .then(|| self.catalogs.spells.as_ref()?.catalog.get(start.spell_id))
                    .flatten()
                    .map(|spell| spell.name.clone())
                    .unwrap_or_else(|| {
                        benilla_ui::strings::global(script.lua(), &format!("{name}_LABEL"))
                            .unwrap_or_default()
                    });
                (
                    "MIRROR_TIMER_START",
                    vec![
                        name_value,
                        ScriptValue::Int(i64::from(start.remaining_ms)),
                        ScriptValue::Int(i64::from(start.duration_ms)),
                        ScriptValue::Int(i64::from(start.scale)),
                        ScriptValue::Int(i64::from(start.paused)),
                        ScriptValue::Str(caption),
                    ],
                )
            }
            Notice::TimerPause { paused, .. } => (
                "MIRROR_TIMER_PAUSE",
                vec![name_value, ScriptValue::Int(i64::from(paused))],
            ),
            Notice::TimerStop(_) => ("MIRROR_TIMER_STOP", vec![name_value]),
            Notice::Summon { .. } => unreachable!(),
        };
        script.fire_event(event, args);
        script.signal_point(self);
        if let (Notice::TimerStart(_), Some(id)) = (notice, tutorial) {
            host::trigger_tutorial(script, &self.shared, id);
            script.signal_point(self);
        }
    }
}

#[cfg(test)]
mod tests;

impl NativeSession {
    pub(super) fn deliver_world_dialog(&mut self, notice: Notice) {
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.world_dialog(Some(script), notice));
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone()).world_dialog(None, notice);
        }
    }
}
