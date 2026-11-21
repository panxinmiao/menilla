//! Meeting Stone and instance messages in the native world's packet-place lane.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::SessionEvent;
use benilla_ui::script::{live::LiveAsk, ScriptCall, UiScript};
use menilla_session::ClientCommand;

use super::{ClientHost, NativeSession};

mod gm;
mod instance;
pub(super) use gm::TicketTables;
mod stone;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct WorldServices {
    pub(super) stone: stone::MeetingStone,
    instance: instance::InstanceState,
    ticket_reasks: u32,
}

impl WorldServices {
    pub(super) fn handles(&self, event: &SessionEvent) -> bool {
        match event {
            SessionEvent::MeetingStoneSetQueue { .. }
            | SessionEvent::MeetingStoneNotice(_)
            | SessionEvent::RaidGroupOnly { .. }
            | SessionEvent::RaidInstanceMessage { .. }
            | SessionEvent::InstanceSaveCreated { .. }
            | SessionEvent::InstanceReset { .. }
            | SessionEvent::InstanceResetFailed { .. }
            | SessionEvent::UpdateLastInstance { .. }
            | SessionEvent::UpdateInstanceOwnership { .. }
            | SessionEvent::GmTicket { .. }
            | SessionEvent::GmTicketSystemStatus { .. }
            | SessionEvent::GmTicketStatusUpdate { .. }
            | SessionEvent::GmTicketCreated { .. }
            | SessionEvent::GmTicketUpdated { .. }
            | SessionEvent::GmTicketDeleted { .. } => true,
            SessionEvent::PlayerName { guid, .. } => self.stone.wants_name(*guid),
            _ => false,
        }
    }

    pub(super) fn free_callbacks(&mut self) {
        self.stone.free_callbacks();
    }

    pub(super) fn end_session(&mut self) {
        self.stone = Default::default();
        self.instance.end_session();
        self.ticket_reasks = 0;
    }
}

impl ClientHost {
    pub(super) fn world_services_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::MeetingStone(_) => self.meeting_stone_cancel(script),
            ScriptCall::GmTicket(call) => self.gm_ticket_here(script, call),
            ScriptCall::Unserved(send) => self.unserved_here(send),
            ScriptCall::Instance(_) => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::ResetInstances);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn world_services_read(&self, ask: &mut LiveAsk<'_>) -> bool {
        self.meeting_stone_read(ask) || self.instance_read(ask)
    }

    pub(super) fn world_services_enter(&self) {
        let mut shared = self.shared.borrow_mut();
        shared.world_services.stone.enter_world();
        let _ = shared.commands.send(ClientCommand::MeetingStoneStatusQuery);
    }

    fn world_service_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::MeetingStoneSetQueue { area, status } => {
                self.meeting_stone_queue(script, area, status);
            }
            SessionEvent::MeetingStoneNotice(notice) => self.meeting_stone_notice(script, notice),
            SessionEvent::PlayerName { guid, .. } => self.meeting_stone_name(script, guid),
            SessionEvent::GmTicket { .. }
            | SessionEvent::GmTicketSystemStatus { .. }
            | SessionEvent::GmTicketStatusUpdate { .. }
            | SessionEvent::GmTicketCreated { .. }
            | SessionEvent::GmTicketUpdated { .. }
            | SessionEvent::GmTicketDeleted { .. } => self.gm_packet(script, event),
            _ => self.instance_packet(script, event),
        }
    }
}

pub(super) fn seed_vm(script: &mut UiScript, catalogs: &super::ClientCatalogs) {
    catalogs.ticket_tables.seed(script);
}

impl NativeSession {
    /// Acknowledged GM writes re-query after net dispatch, before the next input turn.
    pub(super) fn flush_world_services(&mut self) {
        let mut shared = self.shared.borrow_mut();
        let reasks = std::mem::take(&mut shared.world_services.ticket_reasks);
        for _ in 0..reasks {
            let _ = shared.commands.send(ClientCommand::GmTicketGet);
        }
    }

    pub(super) fn world_services_load(&mut self, map: u32) {
        let mut shared = self.shared.borrow_mut();
        let now = shared.ui_clock.borrow().frame().elapsed.as_secs();
        let services = &mut shared.world_services;
        services.stone.leave_world();
        services
            .instance
            .load(map, self.catalogs.inventory.maps.as_ref(), now);
    }

    pub(super) fn deliver_world_service(&mut self, event: SessionEvent) {
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.world_service_packet(Some(script), event));
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone())
                .world_service_packet(None, event);
        }
    }
}
