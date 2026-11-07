//! Source ui_aura::AuraDurations and HostClock/FrameStep conversion.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::client::clock::{UiClockReading, UiFrame};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct AuraDurations {
    by_slot: HashMap<u8, DurationStamp>,
}
struct DurationStamp {
    total: f64,
    expires_at: f64,
}
impl AuraDurations {
    /// Handle at packet ingress on Time<Real>, not the capped controller clock.
    /// Duration packets update only the expiry array and emit no aura event.
    pub(crate) fn event(&mut self, event: &benilla_protocol::SessionEvent, real_now: f64) -> bool {
        let benilla_protocol::SessionEvent::AuraDuration { slot, remaining_ms } = event else {
            return false;
        };
        self.set(*slot, *remaining_ms, real_now);
        true
    }
    pub(crate) fn set(&mut self, slot: u8, remaining_ms: i32, now: f64) {
        if remaining_ms < 0 && remaining_ms != i32::MIN {
            self.by_slot.remove(&slot);
            return;
        }
        // Source wrapping signed subtraction makes MIN read as 2^31 ms.
        let total = f64::from(remaining_ms.unsigned_abs()) / 1000.0;
        self.by_slot.insert(
            slot,
            DurationStamp {
                total,
                expires_at: now + total,
            },
        );
    }
    pub(crate) fn expiry(&self, slot: u8, stamp_now: f64, script_now: f64) -> f64 {
        self.by_slot
            .get(&slot)
            .map(|stamp| (stamp.total, script_now + (stamp.expires_at - stamp_now)))
            .unwrap_or((0.0, 0.0))
            .1
    }
    pub(crate) fn clear(&mut self) {
        self.by_slot.clear();
    }
}

/// Atomic UI clock pair plus the current real frame sample. Map the expiry
/// onto GetTime at its anchor, so it stays fixed across pre/post-tick reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AuraClock {
    pub frame: UiFrame,
    pub reading: UiClockReading,
}
impl AuraClock {
    pub(crate) fn stamp_now(self) -> f64 {
        let now = self.frame.elapsed.as_secs_f64();
        match self.frame.at.checked_duration_since(self.reading.anchor) {
            Some(behind) => now - behind.as_secs_f64(),
            None => {
                now + self
                    .reading
                    .anchor
                    .duration_since(self.frame.at)
                    .as_secs_f64()
            }
        }
    }
}
