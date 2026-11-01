//! Pinned player/camera.rs LookConfig shared by rotation and click travel.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
#[derive(Clone, Copy, Debug)]
pub struct LookConfig {
    pub invert_pitch: bool,
    pub sensitivity: f32,
    pub yaw_speed: f32,
    pub pitch_speed: f32,
}
impl Default for LookConfig {
    fn default() -> Self {
        Self {
            invert_pitch: false,
            sensitivity: 1.,
            yaw_speed: 180.,
            pitch_speed: 90.,
        }
    }
}
impl LookConfig {
    /// Retain the fixed upstream's raw-device scale deviation from OS pixel units.
    pub fn yaw_rate(self) -> f32 {
        self.yaw_speed * (0.003 / 180.) * self.sensitivity
    }
    pub fn pitch_rate(self) -> f32 {
        self.pitch_speed * (0.003 / 90.) * self.sensitivity
    }
    pub fn rates(self) -> [f32; 2] {
        [self.yaw_rate(), self.pitch_rate()]
    }
    pub fn rotation(self, motion: [f32; 2]) -> [f32; 2] {
        [
            -motion[0] * self.yaw_rate(),
            -motion[1] * self.pitch_rate() * if self.invert_pitch { -1. } else { 1. },
        ]
    }
}
