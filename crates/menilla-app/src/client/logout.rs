//! Source ui_logout.rs session bytes and synchronous verbs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::SessionEvent;
use benilla_ui::script::{ScriptValue, SessionRequest, UiScript};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;

/// LeaveWorldUI's cinematic sweep edge belongs to the outgoing VM. This
/// path only publishes the UI event, because teardown sends no completion.
pub(super) fn leave_cinematic_ui(script: &mut UiScript) {
    if script.eval::<bool>("return InCinematic() == 1").unwrap_or(false) {
        script.set_in_cinematic(false);
        script.fire_event("CINEMATIC_STOP", vec![]);
    }
}

#[derive(Default)]
pub(super) struct Logout {
    quitting: bool,
    pending: bool,
    world_handle: bool,
    exit: bool,
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Camping,
    Quiting,
    Cancelled,
    Refused,
}
impl Signal {
    pub fn fire(self, script: &mut UiScript) {
        let (event, args) = match self {
            Self::Camping => ("PLAYER_CAMPING", vec![]),
            Self::Quiting => ("PLAYER_QUITING", vec![]),
            Self::Cancelled => ("LOGOUT_CANCEL", vec![]),
            Self::Refused => {
                // Message catalog row 384 is Error with no sound. The sink drops empty text.
                let text = script
                    .lua()
                    .globals()
                    .get::<String>("ERR_LOGOUT_FAILED")
                    .unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                ("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)])
            }
        };
        script.fire_event(event, args);
    }
}
impl Logout {
    /// Account-data's actual owner must flush its armed timers before the send.
    /// Only already-armed timers are flushed; this verb does not invent a UI
    /// shutdown or upload uninitialized settings.
    pub fn request(
        &mut self,
        request: SessionRequest,
        active: bool,
        commands: &Sender<ClientCommand>,
        mut flush: impl FnMut(),
    ) -> bool {
        let in_world = active && self.world_handle;
        match request {
            SessionRequest::Logout | SessionRequest::Quit => {
                if self.pending {
                    return true;
                }
                let quit = request == SessionRequest::Quit;
                if in_world {
                    self.quitting = quit;
                    flush();
                }
                if !in_world || commands.send(ClientCommand::Logout).is_err() {
                    if quit {
                        self.exit = true;
                    }
                    return true;
                }
                self.pending = true;
            }
            SessionRequest::CancelLogout => {
                self.pending = false;
                let _ = commands.send(ClientCommand::LogoutCancel);
            }
            SessionRequest::ForceQuit => self.exit = true,
            SessionRequest::ForceLogout => {
                if in_world {
                    self.quitting = false;
                    flush();
                    let _ = commands.send(ClientCommand::ForceLogout);
                }
            }
            SessionRequest::ReloadUi | SessionRequest::StopCinematic => return false,
        }
        true
    }
    pub fn set_world(&mut self, seated: bool) -> Option<Signal> {
        self.world_handle = seated;
        std::mem::take(&mut self.pending).then_some(Signal::Cancelled)
    }
    pub fn event(&mut self, event: &SessionEvent) -> Option<Signal> {
        match event {
            SessionEvent::LogoutResponse { reason, instant } => {
                if *reason != 0 {
                    self.pending = false;
                    Some(Signal::Refused)
                } else if *instant {
                    None
                } else {
                    Some(if self.quitting {
                        Signal::Quiting
                    } else {
                        Signal::Camping
                    })
                }
            }
            SessionEvent::LogoutCancelled => {
                std::mem::take(&mut self.pending).then_some(Signal::Cancelled)
            }
            SessionEvent::LoggedOut => {
                let signal = self.set_world(false);
                self.exit |= self.quitting;
                signal
            }
            SessionEvent::Worldport {
                needs_ack: false, ..
            }
            | SessionEvent::CharacterLoginFailed { .. } => self.set_world(false),
            _ => None,
        }
    }
    pub(super) fn idle_camp_ready(&self) -> bool {
        self.world_handle && !self.pending
    }

    pub fn take_exit(&mut self) -> bool {
        std::mem::take(&mut self.exit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_camp_cannot_turn_into_quit_and_a_refusal_allows_retry() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut state = Logout::default();
        state.set_world(true);
        let mut flushed = 0;
        state.request(SessionRequest::Logout, true, &tx, || flushed += 1);
        state.request(SessionRequest::Quit, true, &tx, || flushed += 1);
        assert_eq!(flushed, 1);
        assert!(matches!(rx.try_recv(), Ok(ClientCommand::Logout)));
        assert!(rx.is_empty());
        assert_eq!(
            state.event(&SessionEvent::LogoutResponse {
                reason: 0,
                instant: false
            }),
            Some(Signal::Camping)
        );
        assert_eq!(
            state.event(&SessionEvent::LogoutResponse {
                reason: 1,
                instant: false
            }),
            Some(Signal::Refused)
        );
        state.request(SessionRequest::Quit, true, &tx, || flushed += 1);
        assert_eq!(flushed, 2);
        assert_eq!(
            state.event(&SessionEvent::LogoutResponse {
                reason: 0,
                instant: false
            }),
            Some(Signal::Quiting)
        );
        assert!(!state.take_exit());
        assert_eq!(
            state.event(&SessionEvent::LoggedOut),
            Some(Signal::Cancelled)
        );
        assert!(state.take_exit());
    }
    #[test]
    fn cancelled_ack_is_silent_after_local_cancel_and_cover_drops_logout() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut state = Logout::default();
        state.request(SessionRequest::Logout, true, &tx, || {
            panic!("covered world has no write")
        });
        assert!(rx.is_empty());
        state.set_world(true);
        state.request(SessionRequest::Logout, true, &tx, || {});
        state.request(SessionRequest::CancelLogout, true, &tx, || {});
        assert_eq!(state.event(&SessionEvent::LogoutCancelled), None);
        assert!(matches!(rx.try_recv(), Ok(ClientCommand::Logout)));
        assert!(matches!(rx.try_recv(), Ok(ClientCommand::LogoutCancel)));
    }
}
