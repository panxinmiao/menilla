//! Pinned631 lighting::WorldTime value, published by the session's GameTime.
//! Source: benilla 63167449d89a65dfc4f62400cacb1bbf54d9f1ff,
//! benilla-world/src/lighting/mod.rs and benilla-app/src/net/game_time.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

/// One source time-of-day sample. The host owns its clock and publishes this
/// value after the frame's network ingress and game-clock tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldTime {
    /// Whole game minute for Light.dbc's half-minute bands.
    pub minute: u32,
    /// Fractional game minute for directional and celestial curves.
    pub minute_f: f32,
    /// Continuous calendar day for moon02's phase.
    pub day: f64,
    /// Whether the server has supplied the clock's time.
    pub live: bool,
}

impl Default for WorldTime {
    fn default() -> Self {
        Self {
            minute: 720,
            minute_f: 720.,
            day: 0.5,
            live: false,
        }
    }
}
