//! Pinned benilla camera channels, seat, water corridor and smart-pivot adapter.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Source pin 7a403d0506fc4958f9aedb1f358d8032e3720240. Camera angular pitch is
//! positive UP internally, as upstream; capture presets retain positive elevation.
use myth::math::EulerRot;
use myth::prelude::{Quat, Vec3};
use serde_json::{json, Value};
#[path = "camera_source/channel.rs"]
mod camera_channel;
#[path = "camera_source/dynamics.rs"]
mod camera_dynamics;
#[path = "camera_source/water.rs"]
mod camera_water;
#[path = "camera_source/collision.rs"]
pub mod collision;
#[path = "camera_follow.rs"]
mod source_follow;
use camera_channel::{Arm, SmoothChannel};
pub use camera_dynamics::SubjectState;
use camera_dynamics::{CameraOptions, HeadBob, SmartPivot, TerrainTilt};
use source_follow::SourceFollow;
pub use source_follow::{command as follow_command, CameraFollowInput};
pub(super) use source_follow::{command as follow_cmd, Style as FollowStyle};

pub const DEFAULT_YAW_DEGREES: f32 = 0.;
pub const DEFAULT_PITCH_DEGREES: f32 = 24.;
pub const DEFAULT_DISTANCE: f32 = 15.;
/// Existing game lens policy; the source controller consumes the actual projection.
pub const FOV_Y_DEGREES: f32 = 55.;
pub const MIN_PITCH_DEGREES: f32 = -89.;
pub const MAX_PITCH_DEGREES: f32 = 89.;
pub const MIN_DISTANCE: f32 = 0.;
pub const MAX_DISTANCE: f32 = 50.;
pub(super) const CAM_PITCH_LIMIT: f32 = 89. * std::f32::consts::PI / 180.;
const MOUSE_RADIANS_PER_PIXEL: f32 = 0.003;
const CAM_RETURN_RATE: f32 = 6.;
/// Source player/state capsule top hemisphere centre, not a head-bone estimate.
pub const SWEEP_HEAD_HEIGHT: f32 = 2.027_777_7 - 1. / 3.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraInput {
    pub drag_pixels: [f32; 2],
    pub zoom_steps: f32,
    pub reset: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    pub eye: Vec3,
    pub target: Vec3,
    pub rotation: Quat,
    pub pivot: Vec3,
    pub fov_y_degrees: f32,
    pub clipped: bool,
}
/// Snapshot facts only. No secondary player/camera-room simulation is stored here.
#[derive(Clone, Copy, Debug)]
pub struct CameraSubject {
    pub feet: Vec3,
    /// Source model framing preset * raw object scale; None holds the last height.
    pub pivot_height: Option<f32>,
    pub movement: SubjectState,
    pub nearclip: f32,
    /// Followed body's source liquid query, not the camera eye's liquid classification.
    pub surface_y: Option<f32>,
}
pub trait CameraCollision {
    fn cast_camera(&self, from: Vec3, movement: Vec3, liquid: bool) -> Option<f32>;
    fn ray_body(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<f32>;
}
pub struct EmptyCollision;
impl CameraCollision for EmptyCollision {
    fn cast_camera(&self, _: Vec3, _: Vec3, _: bool) -> Option<f32> {
        None
    }
    fn ray_body(&self, _: Vec3, _: Vec3, _: f32) -> Option<f32> {
        None
    }
}
#[derive(Clone, Debug, Default)]
struct PivotGlide {
    channel: SmoothChannel,
    seeded: bool,
}
impl PivotGlide {
    fn advance(&mut self, target: Option<f32>, dt: f32) -> f32 {
        if let Some(target) = target {
            if self.seeded {
                self.channel.arm(&Arm::at(target, 1.2));
            } else {
                self.seeded = true;
                self.channel.snap(target);
            }
        }
        self.channel.advance(dt)
    }
}
#[derive(Clone, Debug)]
pub struct CameraRig {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target_distance: f32,
    collision_distance: f32,
    source_follow: SourceFollow,
    follow_input: CameraFollowInput,
    options: CameraOptions,
    pivot: PivotGlide,
    smart_pivot: SmartPivot,
    terrain_tilt: TerrainTilt,
    head_bob: HeadBob,
    subject: SubjectState,
    clipped: bool,
    self_fade_alpha: f32,
    zoom_limit: f32,
}
impl Default for CameraRig {
    fn default() -> Self {
        Self {
            yaw: DEFAULT_YAW_DEGREES.to_radians(),
            pitch: -DEFAULT_PITCH_DEGREES.to_radians(),
            distance: DEFAULT_DISTANCE,
            target_distance: DEFAULT_DISTANCE,
            collision_distance: 0.,
            source_follow: SourceFollow::default(),
            follow_input: Default::default(),
            options: CameraOptions::default(),
            pivot: Default::default(),
            smart_pivot: Default::default(),
            terrain_tilt: Default::default(),
            head_bob: Default::default(),
            subject: Default::default(),
            clipped: false,
            self_fade_alpha: 1.,
            zoom_limit: 15.,
        }
    }
}
impl CameraRig {
    pub fn set_follow_input(&mut self, input: CameraFollowInput) {
        self.follow_input = input;
        self.source_follow.set_input(input);
    }
    pub fn reset_source_follow(&mut self) {
        self.source_follow.reset();
    }
    pub fn facing_yaw(&self) -> f32 {
        self.yaw
    }
    pub fn self_fade_alpha(&self) -> f32 {
        self.self_fade_alpha
    }
    pub fn command_word(&self) -> u32 {
        self.follow_input.command
    }
    pub fn turn_yaw(&mut self, delta: f32) {
        if delta.is_finite() {
            self.yaw += delta;
        }
    }
    pub fn apply_input(&mut self, input: CameraInput) {
        if input.reset {
            let pivot = self.pivot.clone();
            *self = Self::default();
            self.pivot = pivot;
            return;
        }
        let dx = if input.drag_pixels[0].is_finite() {
            input.drag_pixels[0]
        } else {
            0.
        };
        let dy = if input.drag_pixels[1].is_finite() {
            input.drag_pixels[1]
        } else {
            0.
        };
        let d_yaw = -dx * MOUSE_RADIANS_PER_PIXEL;
        self.yaw += d_yaw;
        if dx != 0. || dy != 0. {
            if let Some(dp) = self.smart_pivot.route_pitch(
                -dy * MOUSE_RADIANS_PER_PIXEL,
                d_yaw,
                self.pitch,
                &self.subject,
                self.clipped,
                &self.options,
            ) {
                self.pitch = (self.pitch + dp).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
            }
        }
        if input.zoom_steps.is_finite() && input.zoom_steps != 0. {
            self.target_distance = (self.target_distance - input.zoom_steps)
                .max(0.)
                .min(self.zoom_limit);
        }
    }
    /// Deliberate capture park (source FlyCam::park/CameraControl::park_distance).
    pub fn set_orbit_degrees(&mut self, yaw: f32, pitch: f32, distance: f32) {
        if yaw.is_finite() {
            self.yaw = yaw.to_radians();
        }
        if pitch.is_finite() {
            self.pitch = -pitch
                .clamp(MIN_PITCH_DEGREES, MAX_PITCH_DEGREES)
                .to_radians();
        }
        if distance.is_finite() {
            self.distance = distance.clamp(MIN_DISTANCE, MAX_DISTANCE);
            self.target_distance = self.distance;
        }
    }
    pub fn update_subject(
        &mut self,
        subject: CameraSubject,
        dt: f32,
        collide: &impl CameraCollision,
    ) -> CameraPose {
        // Reject invalid host time at the boundary; do not cap valid long frames.
        let dt = if dt.is_finite() && dt >= 0. { dt } else { 0. };
        self.subject = subject.movement;
        self.target_distance = self.target_distance.min(self.zoom_limit);
        let step = 8.33 * dt;
        self.distance += (self.target_distance - self.distance).clamp(-step, step);
        let live = self.pivot.advance(subject.pivot_height, dt);
        let target = self.pivot.channel.probe().1;
        let (band, depth) = camera_water::classify(subject.surface_y, subject.feet.y, target);
        let corridor = if self.options.water_collision {
            camera_water::corridor(band, depth, live)
        } else {
            camera_water::corridor_off(live)
        };
        let height = camera_water::pivot_height(&corridor, target, live, 1.);
        let head = subject.feet + Vec3::Y * SWEEP_HEAD_HEIGHT.max(corridor.floor);
        let ground_probe = || {
            let origin = subject.feet + Vec3::Y * camera_dynamics::PROBE_LIFT;
            let fwd = Quat::from_rotation_y(subject.movement.facing) * Vec3::NEG_Z;
            let reach = collide
                .ray_body(origin, fwd, camera_dynamics::PROBE_REACH)
                .map_or(camera_dynamics::PROBE_REACH, |h| {
                    h - camera_dynamics::PROBE_BACKOFF
                });
            let ahead = origin + fwd * reach;
            let y = collide
                .ray_body(ahead, Vec3::NEG_Y, camera_dynamics::PROBE_DROP)
                .map_or(ahead.y - camera_dynamics::PROBE_DROP, |h| ahead.y - h);
            (y - subject.feet.y) / reach.abs().max(1e-3)
        };
        self.terrain_tilt.advance(
            ground_probe,
            self.options.terrain_tilt,
            &subject.movement,
            FollowStyle::Smart,
            &self.options,
            dt,
        );
        let freelance = self.follow_input.look_held
            && (self.follow_input.command & follow_cmd::RIGHT_MOUSE != 0);
        let handed = self.terrain_tilt.hand_off(freelance);
        if handed != 0. {
            self.pitch = (self.pitch + handed).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        }
        self.head_bob
            .advance(self.distance, &subject.movement, &self.options, dt);
        if let Some(yaw) = self.source_follow.advance(self.yaw, dt) {
            self.yaw = yaw;
        }
        let bias = self.smart_pivot.bias();
        let arm_pitch =
            (self.pitch + self.terrain_tilt.pitch()).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        let arm_rotation = Quat::from_euler(EulerRot::YXZ, self.yaw, arm_pitch, 0.);
        let rotation = if bias == 0. {
            arm_rotation
        } else {
            Quat::from_euler(EulerRot::YXZ, self.yaw, arm_pitch + bias, 0.)
        };
        let pivot = subject.feet + Vec3::Y * height;
        let seat = pivot - (arm_rotation * Vec3::NEG_Z) * self.distance;
        let boom = seat - head;
        let len = boom.length().max(1e-3);
        let hit = collide.cast_camera(head, boom, self.options.water_collision);
        self.clipped = hit.is_some();
        let open = hit.unwrap_or(len);
        self.collision_distance = if open < self.collision_distance {
            open
        } else {
            let t = 1. - (-CAM_RETURN_RATE * dt).exp();
            self.collision_distance + (open - self.collision_distance) * t
        };
        let seated = head + boom * (self.collision_distance / len).clamp(0., 1.);
        let eye = seated + self.head_bob.offset();
        self.smart_pivot.advance(
            self.pitch,
            &subject.movement,
            self.clipped,
            FollowStyle::Smart,
            &self.options,
            dt,
        );
        self.self_fade_alpha =
            self_model_fade_alpha((seated - pivot).length(), subject.nearclip, 1.8315);
        CameraPose {
            eye,
            target: eye + rotation * Vec3::NEG_Z,
            rotation,
            pivot,
            fov_y_degrees: FOV_Y_DEGREES,
            clipped: self.clipped,
        }
    }
    pub fn stats(&self) -> Value {
        json!({"projection":"perspective","yaw_degrees":self.yaw.to_degrees(),"pitch_degrees":-self.pitch.to_degrees(),"distance":self.distance,"target_distance":self.target_distance,"collision_distance":self.collision_distance,"clipped":self.clipped,"self_fade_alpha":self.self_fade_alpha,"own_model_hidden":(self.self_fade_alpha*255.)as u8==0,"pivot":self.pivot.channel.probe(),"smart_pivot_bias":self.smart_pivot.bias(),"zoom_limit":self.zoom_limit,"source_follow":self.source_follow.stats(),"translation_follow":"source immediate feet + cosine height channel","collision":"source parry sphere0.3 + liquid ray","source_pin":"7a403d0"})
    }
}
fn self_model_fade_alpha(dist: f32, nearclip: f32, window: f32) -> f32 {
    let d = dist - nearclip;
    if d <= 0.00278 {
        return 0.;
    }
    if d >= window {
        return 1.;
    }
    0.5 * (1. - (std::f32::consts::PI * d / window).cos())
}
#[cfg(test)]
#[path = "camera_source/tests.rs"]
mod tests;

fn wrap_angle(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    PI - (PI - angle).rem_euclid(TAU)
}
