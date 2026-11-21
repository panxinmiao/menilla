//! Idle AFK and the normal logout request, using the process clock and raw input.
use super::{chat, ClientHost, ClientState, NativeSession};
use benilla_ui::script::{origin, SessionRequest, UiScript};
use menilla_session::ClientCommand;
use std::time::Duration;
use winit::{
    dpi::PhysicalPosition,
    event::{MouseScrollDelta, WindowEvent},
};

const AFK_AFTER: Duration = Duration::from_secs(5 * 60);
const CAMP_AFTER: Duration = Duration::from_secs(30 * 60);
const TAXI_FLIGHT: u32 = 0x10_0000;

/// The input that warms the idle clock, before bindings or the current UI consume it.
#[derive(Default)]
pub(crate) struct RawInput {
    cursor: Option<PhysicalPosition<f64>>,
    shift: bool,
}

impl RawInput {
    pub(crate) fn observe(&mut self, event: &WindowEvent, cursor_grabbed: bool) -> bool {
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => !event.repeat,
            WindowEvent::MouseInput { .. } => true,
            WindowEvent::CursorMoved { position, .. } if !cursor_grabbed => {
                self.cursor.replace(*position) != Some(*position)
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                false
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.shift = mods.state().shift_key();
                false
            }
            WindowEvent::Focused(false) => {
                self.shift = false;
                false
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(*x), f64::from(*y)),
                    MouseScrollDelta::PixelDelta(p) => (p.x, p.y),
                };
                // The reference uses vertical notches. macOS may remap Shift + wheel.
                y != 0. || (cfg!(target_os = "macos") && self.shift && x != 0.)
            }
            _ => false,
        }
    }
}

impl NativeSession {
    pub(crate) fn note_idle_input(&mut self, now: Duration) {
        self.last_idle_input = self.last_idle_input.max(now);
    }

    pub(super) fn chat_idle_frame(&mut self, now: Duration) {
        let idle = now.saturating_sub(self.last_idle_input);
        if idle < AFK_AFTER
            || !self.arrived
            || self.interface_covered
            || self.state != ClientState::InWorld
        {
            return;
        }
        let Some(ui) = &mut self.world_ui else {
            return;
        };
        // After thirty minutes both five-minute legs stop applying. Camp continues
        // through the ordinary logout owner, with the same pending/cancel behavior.
        origin::within(origin::Origin::Tick, || {
            if idle >= CAMP_AFTER {
                if self.shared.borrow().logout.idle_camp_ready() {
                    ui.script.hosted(&mut ui.host, |script| {
                        if let Ok(text) = script.lua().globals().get::<String>("IDLE_MESSAGE") {
                            chat::system_line(script, &self.shared, text);
                        }
                        if let Err(error) = script.session_call(SessionRequest::Logout) {
                            log::warn!("idle logout: {error}");
                        }
                    });
                }
            } else {
                ui.script.host_out(|script| ui.host.idle_afk_here(script));
            }
        });
    }
}

impl ClientHost {
    fn idle_afk_here(&mut self, script: &mut UiScript) {
        let (guid, sat, mark_afk) = {
            let state = self.shared.borrow();
            let Some(guid) = state.objects.active_player() else {
                return;
            };
            let Some(player) = state.objects.object(guid) else {
                return;
            };
            let fields = &player.fields;
            let sat = state.controller.borrow_mut().sit_after_idle(
                guid,
                fields,
                &state.objects,
                state.spell_state.precasts.contains_key(&guid),
                &state.commands,
            );
            (
                guid,
                sat,
                fields.unit_flags() & TAXI_FLIGHT == 0 && !state.afk,
            )
        };
        if sat {
            self.loot_move_here(script);
            if self.shared.borrow().attack.engaged(guid) {
                self.stop_attack_here(script);
            }
            // The stand state's local apply stows a drawn weapon.
            let mut state = self.shared.borrow_mut();
            let super::host::SharedState {
                objects,
                sheaths,
                commands,
                ..
            } = &mut *state;
            if let Some(input) = sheaths.input(objects, guid, &self.catalogs.classes, false) {
                if input.unit.borrow_mut().committed.set_now(
                    0,
                    input.descriptor,
                    input.ranged_allowed,
                ) {
                    let _ = commands.send(ClientCommand::SetSheathed { state: 0 });
                }
            }
        }
        if mark_afk {
            self.set_idle_afk(script);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::casting_integration_tests::{lua, setup};
    use super::*;
    use menilla_session::ChatKind;

    #[test]
    #[ignore = "requires installed read-only FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_chat_idle_uses_real_time_and_the_pending_logout_gate() {
        let (mut session, harness, _) = setup();
        lua::<()>(
            &mut session,
            r#"
            IDLE_LINES = {}
            local frame = CreateFrame("Frame")
            frame:RegisterEvent("CHAT_MSG_SYSTEM")
            frame:SetScript("OnEvent", function()
                table.insert(IDLE_LINES, arg1)
            end)
        "#,
        );
        harness.commands.try_iter().for_each(drop);
        session.note_idle_input(Duration::from_secs(10));
        session.chat_idle_frame(Duration::from_secs(309));
        assert!(harness.commands.is_empty());

        session.set_interface_covered(true);
        session.chat_idle_frame(Duration::from_secs(310));
        assert!(harness.commands.is_empty());
        session.set_interface_covered(false);
        session.chat_idle_frame(Duration::from_secs(310));
        session.chat_idle_frame(Duration::from_secs(311));
        let packets: Vec<_> = harness.commands.try_iter().collect();
        let default = lua::<String>(&mut session, "return DEFAULT_AFK_MESSAGE");
        assert!(
            matches!(packets.as_slice(), [
            ClientCommand::StandStateChange { state: 1 },
            ClientCommand::Chat { kind: ChatKind::Afk, target: None, text, language: None }
        ] if *text == default),
            "{packets:?}"
        );
        assert!(session.shared.borrow().afk);
        assert_eq!(
            lua::<usize>(&mut session, "return table.getn(IDLE_LINES)"),
            1
        );
        assert!(lua::<String>(&mut session, "return IDLE_LINES[1]").contains(&default));

        session.chat_idle_frame(Duration::from_secs(1810));
        session.chat_idle_frame(Duration::from_secs(1811));
        assert!(matches!(
            harness.commands.try_recv(),
            Ok(ClientCommand::Logout)
        ));
        assert!(harness.commands.is_empty());
        assert!(lua::<bool>(
            &mut session,
            "return IDLE_LINES[2] == IDLE_MESSAGE"
        ));
        lua::<()>(&mut session, "CancelLogout()");
        assert!(matches!(
            harness.commands.try_recv(),
            Ok(ClientCommand::LogoutCancel)
        ));
        session.chat_idle_frame(Duration::from_secs(1812));
        assert!(matches!(
            harness.commands.try_recv(),
            Ok(ClientCommand::Logout)
        ));
        assert_eq!(
            lua::<usize>(&mut session, "return table.getn(IDLE_LINES)"),
            3
        );
    }
}
