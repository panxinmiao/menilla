//! Pinned ui_binder: stock confirmation, live range, and the server's success line.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{ClientHost, HostAction, NativeSession};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{
    live::LiveAsk, BinderCall, BinderPendingQuery, ScriptCall, ScriptValue, UiScript,
};
use menilla_session::{world::ObjectWorld, ClientCommand};

const SERVICE_RANGE_SQ: f32 = 30.864;

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::BinderConfirm { .. } | SessionEvent::PlayerBound { .. }
    )
}

fn service_distance(objects: &ObjectWorld, npc: u64) -> Option<f32> {
    let target = objects
        .object(npc)
        .filter(|record| record.is_unit())?
        .pose()?;
    let me = objects.object(objects.active_player()?)?.pose()?;
    Some(
        target
            .position
            .into_iter()
            .zip(me.position)
            .map(|(a, b)| (a - b) * (a - b))
            .sum(),
    )
}

pub(super) fn in_reach(objects: &ObjectWorld, npc: u64) -> bool {
    // Opening and confirming pass NaN; the stock dialog's poll refuses it.
    service_distance(objects, npc)
        .is_some_and(|d| d.partial_cmp(&SERVICE_RANGE_SQ) != Some(std::cmp::Ordering::Greater))
}

pub(super) fn polled(objects: &ObjectWorld, npc: u64) -> bool {
    service_distance(objects, npc).is_some_and(|d| d <= SERVICE_RANGE_SQ)
}

impl NativeSession {
    pub(crate) fn set_service_area(&self, area: Option<u32>) {
        self.shared.borrow_mut().service_area = area;
    }
}

impl ClientHost {
    pub(super) fn binder_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &BinderPendingQuery| {
            let shared = self.shared.borrow();
            Some(
                shared
                    .binder
                    .is_some_and(|guid| polled(&shared.objects, guid)),
            )
        })
    }

    pub(super) fn binder_call(&self, call: &ScriptCall) -> bool {
        if !matches!(call, ScriptCall::Binder(BinderCall::Confirm)) {
            return false;
        }
        let shared = self.shared.borrow();
        if let Some(binder) = shared
            .binder
            .filter(|&guid| in_reach(&shared.objects, guid))
        {
            let _ = shared
                .commands
                .send(ClientCommand::BinderActivate { binder });
        }
        true
    }

    pub(super) fn binder_ask(&mut self, script: Option<&mut UiScript>, npc: u64) {
        let area = {
            let mut shared = self.shared.borrow_mut();
            if !in_reach(&shared.objects, npc) {
                return;
            }
            shared.binder = Some(npc);
            shared.service_area
        };
        if let Some(script) = script {
            let areas = &self.catalogs.areas;
            let name = area
                .and_then(|id| areas.get(id))
                .and_then(|row| {
                    if !row.name.is_empty() {
                        Some(row.name.clone())
                    } else {
                        areas
                            .name(row.zone_id)
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                    }
                })
                .or_else(|| script.lua().globals().get::<String>("HOME_INN").ok())
                .unwrap_or_default();
            script.fire_event("CONFIRM_BINDER", vec![ScriptValue::Str(name)]);
            script.signal_point(self);
        }
    }

    pub(super) fn binder_event(&mut self, script: Option<&mut UiScript>, event: &SessionEvent) {
        match *event {
            SessionEvent::BinderConfirm { binder } => self.binder_ask(script, binder),
            SessionEvent::PlayerBound { area, .. } => {
                {
                    let mut shared = self.shared.borrow_mut();
                    // Pinned deviation: a completed question no longer accepts.
                    shared.binder = None;
                    shared.actions.push(HostAction::SoundKit(1141));
                }
                let Some(script) = script else { return };
                let Some(area) = self
                    .catalogs
                    .areas
                    .name(area)
                    .filter(|name| !name.is_empty())
                else {
                    return;
                };
                if let Ok(raw) = script
                    .lua()
                    .globals()
                    .get::<String>("ERR_DEATHBIND_SUCCESS_S")
                {
                    let line =
                        benilla_ui::strings::fill(&raw, &[benilla_ui::strings::Arg::S(area)]);
                    if !line.is_empty() {
                        script.fire_event(
                            "CHAT_MSG_SYSTEM",
                            benilla_ui::script::system_chat_args(line),
                        );
                        script.signal_point(self);
                    }
                }
            }
            _ => unreachable!("only binder packets enter this lane"),
        }
    }
}
