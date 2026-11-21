//! Senderless defense broadcasts routed through the stock chat frames.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::borrow::Cow;

use benilla_formats::{chat_channel_flags as flags, AreaTableCatalog};
use benilla_protocol::SessionEvent;
use benilla_ui::script::UiScript;

use super::{ChannelState, ChatEvent, NativeSession, Packet};

fn lines(
    event: &SessionEvent,
    script: &UiScript,
    areas: &AreaTableCatalog,
    player_area: Option<u32>,
    channels: &ChannelState,
) -> Vec<Packet> {
    // Both source handlers remap the wire id to its immediate parent when known.
    let parent = |area| {
        areas
            .get(area)
            .map(|row| if row.zone_id == 0 { area } else { row.zone_id })
    };
    let (zone, text) = match event {
        SessionEvent::ZoneUnderAttack { area_id } => {
            let (Some(name), Some(zone)) = (areas.name(*area_id), parent(*area_id)) else {
                return Vec::new();
            };
            let template = script.global_text("ZONE_UNDER_ATTACK");
            if template.is_empty() {
                return Vec::new();
            }
            (zone, Cow::Owned(template.replacen("%s", name, 1)))
        }
        SessionEvent::DefenseMessage { zone_id, text } => (
            parent(*zone_id).unwrap_or(*zone_id),
            Cow::Borrowed(text.as_str()),
        ),
        _ => return Vec::new(),
    };
    let player_zone = player_area.and_then(|area| areas.top_zone(area));
    channels
        .confirmed_slots()
        .filter(|(_, slot)| {
            channels.channels.row(slot.id).is_some_and(|row| {
                row.flags & flags::DEFENSE != 0
                    && (!row.is_zone_dependent() || player_zone == Some(zone))
            })
        })
        .map(|(_, slot)| Packet::DefenseLine {
            text: text.to_string(),
            channel: slot.name.clone(),
        })
        .collect()
}

impl NativeSession {
    /// Server notices use the stock system row even while ordinary chat is covered.
    pub(super) fn observe_system_broadcast(&mut self, event: &SessionEvent) {
        let Some(ui) = &self.world_ui else { return };
        let text = match event {
            SessionEvent::ServerMessage { message_type, text } => {
                let Some(catalog) = &self.catalogs.server_messages else {
                    return;
                };
                catalog.compose(*message_type, text)
            }
            SessionEvent::TransferAborted { reason } => {
                let key = match reason {
                    1 => "TRANSFER_ABORT_MAX_PLAYERS",
                    2 => "TRANSFER_ABORT_NOT_FOUND",
                    3 => "TRANSFER_ABORT_TOO_MANY_INSTANCES",
                    5 => "TRANSFER_ABORT_ZONE_IN_COMBAT",
                    _ => return,
                };
                ui.script.global_text(key)
            }
            _ => return,
        };
        self.fire_chat_lines(vec![ChatEvent {
            name: "CHAT_MSG_SYSTEM",
            text,
            ..Default::default()
        }]);
    }

    pub(super) fn observe_defense_broadcast(&mut self, event: &SessionEvent) {
        let Some(ui) = &self.world_ui else { return };
        let lines = {
            let state = self.shared.borrow();
            lines(
                event,
                &ui.script,
                &self.catalogs.areas,
                state.service_area,
                &state.chat_channels,
            )
        };
        let display = self.arrived && !self.interface_covered;
        // Resolve the audience at the packet before the display latch can defer the lines.
        for line in lines {
            let ready = self
                .chat_feed
                .push(line, &self.shared.borrow(), &self.catalogs, display);
            if let Some(ready) = ready {
                self.fire_chat_packet(ready);
            }
        }
    }
}

#[cfg(test)]
mod tests;
