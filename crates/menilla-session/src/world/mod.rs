//! Engine-free world ingress: the original entry-load hold, packet boundary and
//! descriptor object manager. Rendering and gameplay handlers consume its notices;
//! unsupported event families remain the application's responsibility.
//! A SelfArrival consumer commits `ObjectWorld::arrive` at that notice's place,
//! before its UI arrival sequence, not while prebuilding all packet notices.
pub mod motion;
mod objects;
use benilla_protocol::SessionEvent;
pub use objects::{ObjectBody, ObjectNotice, ObjectRecord, ObjectWorld};

/// Original `net/apply.rs::InboundHold`, with the executor's two state facts
/// supplied explicitly. A loading cover being drawn is not an acknowledgement
/// that the interface has finished loading.
#[derive(Default)]
pub struct InboundHold {
    holding: bool,
    armed: bool,
    held: Vec<SessionEvent>,
}
impl InboundHold {
    pub fn admit(&mut self, event: SessionEvent, out: &mut Vec<SessionEvent>) {
        match &event {
            SessionEvent::Pong { .. } if self.holding => out.push(event),
            SessionEvent::Disconnected { .. }
            | SessionEvent::LoggedOut
            | SessionEvent::CharacterLoginFailed { .. }
                if self.holding =>
            {
                out.append(&mut self.held);
                out.push(event);
                *self = Self::default();
            }
            _ if self.holding => self.held.push(event),
            SessionEvent::Connected { .. } => {
                out.push(event);
                self.holding = true;
            }
            _ => out.push(event),
        }
    }
    /// Called before admitting a frame's new events, exactly as the source drain.
    pub fn release(&mut self, pending_entry_load: bool, entering_world: bool) -> Vec<SessionEvent> {
        if !self.holding {
            return Vec::new();
        }
        if pending_entry_load {
            self.armed = true;
            return Vec::new();
        }
        if entering_world && !self.armed {
            return Vec::new();
        }
        std::mem::take(self).held
    }
    pub fn holding(&self) -> bool {
        self.holding
    }
    pub fn held_len(&self) -> usize {
        self.held.len()
    }
}

/// Original `net/handlers.rs::ends_its_packet`. Call every event handler
/// synchronously, then flush the packet's queued notices only at this boundary.
pub fn ends_its_packet(event: &SessionEvent) -> bool {
    !matches!(
        event,
        SessionEvent::SavedAnswer { .. }
            | SessionEvent::ActivePlayerCreate(_)
            | SessionEvent::ObjectCreate { .. }
            | SessionEvent::ItemCreate { .. }
            | SessionEvent::ObjectValues { .. }
            | SessionEvent::ObjectsRemoved(_)
            | SessionEvent::ObjectsNear(_)
            | SessionEvent::ObjectMove { .. }
            | SessionEvent::ObjectNotify { .. }
            | SessionEvent::UnitMove {
                verb: benilla_protocol::messages::RelayVerb::Speed,
                ..
            }
    )
}

#[cfg(test)]
mod tests;
