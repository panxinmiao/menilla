//! AFK and DND command state from pinned Benilla ui_chat/away.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::field::FIELD_PLAYER_FLAGS;
use benilla_ui::{
    script::UiScript,
    strings::{fill, Arg},
};
use menilla_session::{world::ObjectNotice, ChatKind, ClientCommand};

use super::{system_line, ClientHost, SharedState};

const AFK: u32 = 0x2;
const DND: u32 = 0x4;
const GM: u32 = 0x8;

impl SharedState {
    fn chat_flags(&self) -> u32 {
        self.objects
            .active_player()
            .and_then(|guid| self.objects.object(guid))
            .map_or(0, |player| player.fields.player_flags())
    }

    /// World entry initializes the AFK mirror from the active descriptor.
    pub(in crate::client) fn seed_afk(&mut self) {
        self.afk = self.chat_flags() & AFK != 0;
    }

    pub(in crate::client) fn reconcile_afk(&mut self, notice: &ObjectNotice) {
        if let ObjectNotice::Field {
            guid,
            index: FIELD_PLAYER_FLAGS,
            old,
            new,
            ..
        } = notice
        {
            // An unrelated change such as resting must leave an in-flight /afk intact.
            if self.objects.active_player() == Some(*guid) && (old ^ new) & (AFK | DND | GM) != 0 {
                self.afk = new & AFK != 0;
            }
        }
    }
}

impl ClientHost {
    /// SetAFK and ClearAFK echo before committing the mirror and writing the packet.
    pub(super) fn afk_command(&mut self, script: &mut UiScript, message: String) {
        let marked = self.shared.borrow().afk;
        if marked && message.is_empty() {
            self.clear_afk_here(script);
        } else if marked {
            self.write_afk(message);
        } else {
            let body = default_body(script, message, "DEFAULT_AFK_MESSAGE");
            let line = marked_line(script, "MARKED_AFK_MESSAGE", &body);
            self.away_echo(script, line);
            self.shared.borrow_mut().afk = true;
            self.write_afk(body);
        }
    }

    /// DND reads the live descriptor on each call, including two calls in one Lua turn.
    pub(super) fn dnd_echo(&mut self, script: &mut UiScript, message: String) -> String {
        if message.is_empty() && self.shared.borrow().chat_flags() & DND != 0 {
            let line = script.global_text("CLEARED_DND");
            self.away_echo(script, line);
            return message;
        }
        let body = default_body(script, message, "DEFAULT_DND_MESSAGE");
        let line = marked_line(script, "MARKED_DND", &body);
        self.away_echo(script, line);
        body
    }

    /// ClearAFK(0) from an eligible movement press or a chat type other than AFK.
    pub(in crate::client) fn clear_afk_for_movement(&mut self, script: &mut UiScript) {
        if self.shared.borrow().afk
            && script
                .cvar_int("autoClearAFK")
                .is_none_or(|value| value != 0)
        {
            self.clear_afk_here(script);
        }
    }

    pub(in crate::client) fn set_idle_afk(&mut self, script: &mut UiScript) {
        if !self.shared.borrow().afk {
            self.afk_command(script, String::new());
        }
    }

    fn clear_afk_here(&mut self, script: &mut UiScript) {
        let line = script.global_text("CLEARED_AFK");
        self.away_echo(script, line);
        self.shared.borrow_mut().afk = false;
        self.write_afk(String::new());
    }

    fn away_echo(&mut self, script: &mut UiScript, line: String) {
        system_line(script, &self.shared, line);
        script.signal_point(self);
    }

    fn write_afk(&self, text: String) {
        let _ = self.shared.borrow().commands.send(ClientCommand::Chat {
            kind: ChatKind::Afk,
            target: None,
            text,
            language: None,
        });
    }
}

fn default_body(script: &UiScript, body: String, default: &str) -> String {
    if body.is_empty() {
        script.global_text(default)
    } else {
        body
    }
}

fn marked_line(script: &UiScript, key: &str, body: &str) -> String {
    fill(&script.global_text(key), &[Arg::S(body)])
}
