//! Server-supplied text and mount results on the stock UI error lane.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{NativeSession, SharedState, group, host};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{ScriptValue, UiScript};
use std::{cell::RefCell, rc::Rc};

pub(super) enum WorldMessage {
    Error(String),
    Info(String),
    Key(&'static str),
}

impl WorldMessage {
    pub(super) fn fire(self, script: &mut UiScript, shared: &Rc<RefCell<SharedState>>) {
        let (event, text) = match self {
            Self::Error(text) => ("UI_ERROR_MESSAGE", text),
            Self::Info(text) => ("UI_INFO_MESSAGE", text),
            Self::Key(key) => return host::display_key(script, shared, key),
        };
        if !text.is_empty() {
            script.fire_event(event, vec![ScriptValue::Str(text)]);
        }
    }
}

// The 1.12 DisplayError catalog keeps the ordinary mount and dismount refusal
// rows consecutive. Forced dismount has its own, later row.
fn mount_result_key(mount: bool, code: u32) -> Option<&'static str> {
    let id = match (mount, code) {
        (true, 0..=8) => 197 + code as u16,
        (true, 9) => 293,
        (false, 0..=2) => 206 + code as u16,
        _ => return None,
    };
    benilla_ui::messages::by_id(id).map(|row| row.key)
}

impl NativeSession {
    pub(super) fn observe_world_message(&mut self, event: &SessionEvent) -> bool {
        let message = match event {
            SessionEvent::Notification { text } => WorldMessage::Error(text.clone()),
            SessionEvent::AreaTriggerMessage { text } => WorldMessage::Info(text.clone()),
            SessionEvent::MountResult { mount, code } => {
                let Some(key) = mount_result_key(*mount, *code) else {
                    return true;
                };
                if self.objects().active_player().is_none() {
                    return true;
                }
                WorldMessage::Key(key)
            }
            SessionEvent::Connected { .. }
            | SessionEvent::Disconnected { .. }
            | SessionEvent::LoggedOut => {
                self.world_messages.clear();
                return false;
            }
            _ => return false,
        };
        self.world_messages.push_back((group::stamp(), message));
        true
    }

    // Raw server text starts its on-screen lifetime at world reveal. A held
    // line also holds subsequent mount errors in the same FIFO.
    pub(super) fn world_message_ready(&self) -> bool {
        self.world_ui.is_some()
            && self.world_messages.front().is_some_and(|(_, msg)| {
                !self.interface_covered || matches!(msg, WorldMessage::Key(_))
            })
    }
}

#[cfg(test)]
mod tests;
