//! Scoped source RequestBattlefieldPositions owner: real queue-status input,
//! retained raw positions, no-active teammate clear, and the 5000-ms send gate.
//! List/score/tutorial/projection/name-cache owners remain separate and unbound.
use benilla_protocol::{
    messages::{BattlefieldPositions, BattlefieldStatus},
    SessionEvent,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::client) struct PositionsPoll {
    slots: [Option<BattlefieldStatus>; 3],
    active: Option<(usize, u32)>,
    packet: Option<BattlefieldPositions>,
    last_request: Option<Instant>,
}
impl PositionsPoll {
    /// Exact dependency subset of source BattlefieldQueue::apply_at and the
    /// positions packet handler. Observing these does not complete their other
    /// score, tutorial, status-event or map-projection work.
    pub(in crate::client) fn observe(&mut self, event: &SessionEvent) {
        match event {
            SessionEvent::BattlefieldStatus(status) => {
                let index = status.slot as usize;
                let Some(slot) = self.slots.get_mut(index) else {
                    return;
                };
                if status.map_id == 0 {
                    *slot = None;
                    // Source leaves the active index/map on zero-map clear.
                    self.clear_teammates();
                    return;
                }
                match status.in_progress {
                    Some(_) => self.active = Some((index, status.map_id)),
                    None if self.active.is_some_and(|(i, _)| i == index) => self.active = None,
                    None => {}
                }
                *slot = Some(status.clone());
            }
            SessionEvent::BattlefieldPositions(packet) => self.packet = Some(packet.clone()),
            _ => {}
        }
    }
    fn clear_teammates(&mut self) {
        if let Some(packet) = &mut self.packet {
            packet.players.clear();
        }
    }
    /// Returns the real wire send owed by this call, stamping before the send
    /// exactly as source BattlefieldPositions::request_due(Instant::now()).
    pub(in crate::client) fn request(&mut self, now: Instant) -> bool {
        if self.active.is_none() {
            self.clear_teammates();
            return false;
        }
        let due = self
            .last_request
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_millis(5000));
        if due {
            self.last_request = Some(now);
        }
        due
    }
    pub(in crate::client) fn active(&self) -> bool {
        self.active.is_some()
    }
    pub(in crate::client) fn clear_session(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::BattlefieldPosition;
    fn status(slot: u32, map_id: u32, active: bool) -> SessionEvent {
        SessionEvent::BattlefieldStatus(BattlefieldStatus {
            slot,
            map_id,
            bracket: 0,
            instance_id: 0,
            status: if active { 3 } else { 1 },
            time_ms: None,
            in_progress: active.then_some((0, 0)),
            queued: None,
        })
    }
    fn packet() -> SessionEvent {
        SessionEvent::BattlefieldPositions(BattlefieldPositions {
            players: vec![BattlefieldPosition {
                guid: 7,
                x: 1.,
                y: 2.,
            }],
            carrier: Some(BattlefieldPosition {
                guid: 8,
                x: 3.,
                y: 4.,
            }),
        })
    }
    #[test]
    fn the_idle_poll_clears_only_teammates_and_active_requests_obey_five_seconds() {
        let mut poll = PositionsPoll::default();
        let now = Instant::now();
        poll.observe(&packet());
        assert!(!poll.request(now));
        assert!(poll.packet.as_ref().unwrap().players.is_empty());
        assert!(poll.packet.as_ref().unwrap().carrier.is_some());
        poll.observe(&status(0, 489, true));
        assert!(poll.request(now));
        assert!(!poll.request(now + Duration::from_millis(4999)));
        assert!(poll.request(now + Duration::from_millis(5000)));
        poll.observe(&status(2, 529, false));
        assert!(
            poll.active(),
            "another slot's queued state does not replace the active slot"
        );
        poll.observe(&packet());
        poll.observe(&status(0, 0, false));
        assert!(
            poll.active(),
            "source zero-map clear retains the active index/map"
        );
        assert!(poll.packet.as_ref().unwrap().players.is_empty());
        assert!(poll.packet.as_ref().unwrap().carrier.is_some());
        assert!(poll.request(now + Duration::from_millis(10000)));
        poll.observe(&status(0, 489, false));
        assert!(!poll.active());
        assert!(!poll.request(now + Duration::from_secs(20)));
        poll.observe(&status(3, 489, true));
        assert!(
            !poll.active(),
            "a fourth wire slot is rejected before any write"
        );
        poll.clear_session();
        assert!(poll.packet.is_none());
        assert!(poll.last_request.is_none());
    }
}
