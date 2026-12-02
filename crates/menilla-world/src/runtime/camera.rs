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
#[path = "camera_source/look.rs"]
mod source_look;
#[path = "camera_source/views.rs"]
mod views;
pub use source_look::LookConfig;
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
const CAM_RETURN_RATE: f32 = 6.;
const CAM_PIVOT_FLOOR: f32 = 5. / 6.;
const CAM_PIVOT_CEIL: f32 = 15.;
/// Source player/state capsule top hemisphere centre, not a head-bone estimate.
pub const SWEEP_HEAD_HEIGHT: f32 = 2.027_777_7 - 1. / 3.;

/// Pinned entities/display.rs -> CameraPivot -> player/body_pose.rs. Read the
/// authored source box/attachment, never a posed mesh or a host framing guess.
pub fn model_pivot_height(
    model: &menilla_assets::DecodedModel,
    raw_scale: f32,
    swimming: bool,
) -> Option<f32> {
    let bounds = model
        .source_info
        .as_ref()
        .and_then(|info| info.bounds)
        .or_else(|| {
            serde_json::from_value::<benilla_formats::M2Bounds>(
                model.metadata.get("source_model_bounds")?.clone(),
            )
            .ok()
        })?;
    let mut height = bounds.pivot_z.map_or_else(
        || 0.9 * (bounds.bbox_max[2] - bounds.bbox_min[2]).max(0.),
        |z| z + 0.0972,
    );
    if swimming {
        height -= bounds.swim_pivot_drop;
    }
    Some((height * raw_scale).clamp(CAM_PIVOT_FLOOR, CAM_PIVOT_CEIL))
}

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
    views: views::Views,
    follow_input: CameraFollowInput,
    options: CameraOptions,
    pivot: PivotGlide,
    smart_pivot: SmartPivot,
    terrain_tilt: TerrainTilt,
    head_bob: HeadBob,
    subject: SubjectState,
    scope_fov_scale: Option<f32>,
    clipped: bool,
    self_fade_alpha: f32,
    zoom_limit: f32,
    zoom_distance_max: f32,
    zoom_factor: f32,
    zoom_speed: f32,
    look_yaw_speed: f32,
    look_pitch_speed: f32,
    look_sensitivity: f32,
    look_invert_pitch: bool,
    projection_near: Option<f32>,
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
            views: views::Views::default(),
            follow_input: Default::default(),
            options: CameraOptions::default(),
            pivot: Default::default(),
            smart_pivot: Default::default(),
            terrain_tilt: Default::default(),
            head_bob: Default::default(),
            subject: Default::default(),
            scope_fov_scale: None,
            clipped: false,
            self_fade_alpha: 1.,
            zoom_limit: 15.,
            zoom_distance_max: 15.,
            zoom_factor: 1.,
            zoom_speed: 8.33,
            look_yaw_speed: 180.,
            look_pitch_speed: 90.,
            look_sensitivity: 1.,
            look_invert_pitch: false,
            projection_near: None,
        }
    }
}
/// The swim controller sees the same pivot target and liquid bands as the camera.
#[derive(Clone, Copy, Debug)]
pub struct SwimPitch {
    pub aim: f32,
    pivot_target: f32,
    dive: bool,
    surface: f32,
    submerge: f32,
}
impl SwimPitch {
    /// 0x50ec0b and 0x5104e2 use strict angle windows. A still mouse with
    /// mouselook released only needs the water band at the pivot.
    pub fn levels(&self, surface_y: Option<f32>, feet_y: f32, aim: Option<f32>) -> bool {
        if !self.dive {
            return false;
        }
        match camera_water::classify(surface_y, feet_y, self.pivot_target).0 {
            camera_water::WaterBand::Surface => {
                self.submerge > 0. && aim.is_none_or(|a| -self.submerge < a && a < 0.)
            }
            camera_water::WaterBand::Submerge => {
                self.surface < 0. && aim.is_none_or(|a| 0. < a && a < -self.surface)
            }
            camera_water::WaterBand::Clear => false,
        }
    }
}
impl CameraRig {
    /// Consume the host's live CVar registry. Defaults and interpretation stay
    /// with the source controller, and both native and Web use the same path.
    pub fn sync_cvars(&mut self, get: &impl Fn(&str) -> Option<String>) {
        self.source_follow.sync_cvars(get);
        let read = |name: &str| get(name).and_then(|v| v.parse::<f32>().ok());
        if let Some(v) = read("nearclip").filter(|v| v.is_finite() && *v > 0.) {
            self.projection_near = Some(v);
        }
        if let Some(v) = read("cameraYawMoveSpeed").filter(|v| v.is_finite() && *v > 0.) {
            self.look_yaw_speed = v;
        }
        if let Some(v) = read("cameraPitchMoveSpeed").filter(|v| v.is_finite() && *v > 0.) {
            self.look_pitch_speed = v;
        }
        if let Some(v) = read("mousespeed").filter(|v| v.is_finite()) {
            self.look_sensitivity = v.clamp(0.5, 1.5);
        }
        if let Some(v) = read("mouseInvertPitch") {
            self.look_invert_pitch = v != 0.;
        }
        if let Some(v) = read("cameraDistanceMax").filter(|v| (0. ..=50.).contains(v)) {
            self.zoom_distance_max = v;
        }
        if let Some(v) = read("cameraDistanceMaxFactor") {
            self.zoom_factor = v;
        }
        // camera_zoom.rs's ordered compares map an unordered product to 50.
        let product = self.zoom_distance_max * self.zoom_factor;
        self.zoom_limit = if product < 0. {
            0.
        } else if product < 50. {
            product
        } else {
            50.
        };
        if let Some(v) = read("cameraDistanceMoveSpeed").filter(|v| v.is_finite() && *v >= 0.) {
            self.zoom_speed = v;
        }
        macro_rules! option {
            ($name:literal, $field:ident) => {
                if let Some(v) = read($name).filter(|v| v.is_finite()) {
                    self.options.$field = v;
                }
            };
        }
        macro_rules! enabled {
            ($name:literal, $field:ident) => {
                if let Some(v) = read($name) {
                    self.options.$field = v != 0.;
                }
            };
        }
        enabled!("cameraPivot", pivot);
        enabled!("cameraTerrainTilt", terrain_tilt);
        enabled!("cameraBobbing", bobbing);
        enabled!("cameraWaterCollision", water_collision);
        enabled!("cameraDive", dive);
        option!("cameraSurfacePitch", surface_pitch);
        option!("cameraSubmergePitch", submerge_pitch);
        option!("cameraPivotDXMax", pivot_dx_max);
        option!("cameraPivotDYMin", pivot_dy_min);
        option!("cameraTargetSmoothSpeed", target_smooth_speed);
        option!("cameraGroundSmoothSpeed", ground_smooth_speed);
        option!("cameraTerrainTiltTimeMin", tilt_time_min);
        option!("cameraTerrainTiltTimeMax", tilt_time_max);
        option!("cameraBobbingLRAmplitude", bob_lr_amplitude);
        option!("cameraBobbingUDAmplitude", bob_ud_amplitude);
        option!("cameraBobbingFrequency", bob_frequency);
        option!("cameraBobbingSmoothSpeed", bob_smooth_speed);
    }
    pub fn set_follow_input(&mut self, input: CameraFollowInput) {
        self.follow_input = input;
        self.source_follow.set_input(input);
    }
    pub fn reset_source_follow(&mut self) {
        self.source_follow.reset();
    }
    /// Pinned631 player/camera_saved.rs::rebuild_camera (`0x481b4e` ->
    /// `0x50c0e0`): saved zoom/pitch targets become the new camera's live pose,
    /// yaw comes from Player::facing (the raw aim, never a rendered body offset),
    /// and the camera's own return/height/bias/tilt/bob channels start afresh.
    ///
    pub fn rebuild_ui_camera(&mut self, facing: f32) {
        if facing.is_finite() {
            self.yaw = facing;
        }
        self.distance = self.target_distance;
        self.pitch = self.views.new_camera(self.pitch);
        self.collision_distance = self.target_distance;
        self.source_follow.new_camera();
        self.follow_input = CameraFollowInput::default();
        self.pivot = PivotGlide::default();
        self.smart_pivot = SmartPivot::default();
        self.terrain_tilt = TerrainTilt::default();
        self.head_bob = HeadBob::default();
        self.subject.scoped = false;
        self.scope_fov_scale = None;
    }
    /// A real source freelook entry/leave stops the existing yaw/bias flights.
    /// Native applies this once for each changed controller camera-mode epoch.
    pub fn apply_source_look_edge(&mut self, sticky: bool) {
        self.source_follow.look_edge(sticky);
        self.smart_pivot.stop();
        self.views.cancel_pitch();
    }
    pub fn facing_yaw(&self) -> f32 {
        self.yaw
    }
    /// Source LookConfig::click_travel: the same live rates as camera rotation,
    /// absolute travel per axis before the pitch clamp.
    pub fn click_travel(&self, motion: [f32; 2]) -> [f32; 2] {
        let look = LookConfig {
            invert_pitch: self.look_invert_pitch,
            sensitivity: self.look_sensitivity,
            yaw_speed: self.look_yaw_speed,
            pitch_speed: self.look_pitch_speed,
        };
        [
            (motion[0] * look.yaw_rate()).abs(),
            (motion[1] * look.pitch_rate()).abs(),
        ]
    }
    /// The source SetPitch handoff includes the current smart-pivot bias.
    pub fn movement_pitch(&self) -> f32 {
        self.pitch + self.smart_pivot.bias()
    }
    pub fn swim_pitch(&self) -> SwimPitch {
        SwimPitch {
            aim: self.movement_pitch(),
            pivot_target: self.pivot.channel.probe().1,
            dive: self.options.dive,
            surface: self.options.surface_pitch.to_radians(),
            submerge: self.options.submerge_pitch.to_radians(),
        }
    }
    pub fn self_fade_alpha(&self) -> f32 {
        self.self_fade_alpha
    }
    pub fn projection_near(&self) -> Option<f32> {
        self.projection_near
    }
    pub fn command_word(&self) -> u32 {
        self.follow_input.command
    }
    pub fn turn_yaw(&mut self, delta: f32) {
        if delta.is_finite() {
            self.yaw += delta;
        }
    }
    /// The source movement hand-off seats authored wire angles without resetting
    /// the zoom/height/return clocks as an explicit capture park would.
    pub fn seat_source_angles(&mut self, facing: f32, pitch: Option<f32>) {
        if facing.is_finite() {
            self.yaw = facing;
        }
        if let Some(pitch) = pitch.filter(|v| v.is_finite()) {
            self.pitch = pitch.clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        }
    }
    pub fn apply_input(&mut self, input: CameraInput) {
        if input.reset {
            let pivot = self.pivot.clone();
            let settings = (
                self.options,
                self.zoom_limit,
                self.zoom_distance_max,
                self.zoom_factor,
                self.zoom_speed,
            );
            let look = (
                self.look_yaw_speed,
                self.look_pitch_speed,
                self.look_sensitivity,
                self.look_invert_pitch,
            );
            let follow = self.source_follow.clone();
            let mut views = self.views.clone();
            views.new_camera(0.);
            let projection_near = self.projection_near;
            *self = Self::default();
            self.pivot = pivot;
            self.options = settings.0;
            self.zoom_limit = settings.1;
            self.zoom_distance_max = settings.2;
            self.zoom_factor = settings.3;
            self.zoom_speed = settings.4;
            self.look_yaw_speed = look.0;
            self.look_pitch_speed = look.1;
            self.look_sensitivity = look.2;
            self.look_invert_pitch = look.3;
            self.source_follow = follow;
            self.views = views;
            self.source_follow.reset();
            self.projection_near = projection_near;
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
        let [d_yaw, d_pitch] = LookConfig {
            invert_pitch: self.look_invert_pitch,
            sensitivity: self.look_sensitivity,
            yaw_speed: self.look_yaw_speed,
            pitch_speed: self.look_pitch_speed,
        }
        .rotation([dx, dy]);
        self.yaw += d_yaw;
        if dx != 0. || dy != 0. {
            self.camera_view_moved();
            if let Some(dp) = self.smart_pivot.route_pitch(
                d_pitch,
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
            self.camera_view_moved();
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
            // Explicit parks also seed the login collision arm for zero-time hosts.
            // The next source seat still immediately clips against actual geometry.
            self.collision_distance = self.distance;
        }
    }
    pub fn update_subject(
        &mut self,
        subject: CameraSubject,
        dt: f32,
        collide: &impl CameraCollision,
    ) -> CameraPose {
        self.update_followed_subject(subject, dt, collide, false)
    }

    /// An observed far-sight subject supplies its own boom origin and does not
    /// orbit behind the locally steered body's movement.
    pub fn update_remote_subject(
        &mut self,
        subject: CameraSubject,
        dt: f32,
        collide: &impl CameraCollision,
    ) -> CameraPose {
        self.update_followed_subject(subject, dt, collide, true)
    }

    fn update_followed_subject(
        &mut self,
        mut subject: CameraSubject,
        dt: f32,
        collide: &impl CameraCollision,
        remote: bool,
    ) -> CameraPose {
        // Reject invalid host time at the boundary; do not cap valid long frames.
        let dt = if dt.is_finite() && dt >= 0. { dt } else { 0. };
        subject.movement.scoped |= self.scope_fov_scale.is_some();
        self.subject = subject.movement;
        self.step_view_channels(dt);
        let live = self.pivot.advance(subject.pivot_height, dt);
        let target = self.pivot.channel.probe().1;
        let (band, depth) = camera_water::classify(subject.surface_y, subject.feet.y, target);
        let corridor = if self.options.water_collision {
            camera_water::corridor(band, depth, live)
        } else {
            camera_water::corridor_off(live)
        };
        let height = camera_water::pivot_height(&corridor, target, live, 1.);
        let sweep_height = if remote {
            subject.pivot_height.unwrap_or(1.8)
        } else {
            SWEEP_HEAD_HEIGHT
        };
        let head = subject.feet + Vec3::Y * sweep_height.max(corridor.floor);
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
            if remote {
                FollowStyle::Never
            } else {
                self.source_follow.smooth_style()
            },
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
        let yaw = if remote {
            self.source_follow.advance_view(dt)
        } else {
            self.source_follow.advance(self.yaw, dt)
        };
        if let Some(yaw) = yaw {
            self.yaw = yaw;
        }
        let bias = self.smart_pivot.bias();
        let arm_pitch =
            (self.pitch + self.terrain_tilt.pitch()).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        let view_yaw = self.yaw + self.views.flip_yaw;
        let arm_rotation = Quat::from_euler(EulerRot::YXZ, view_yaw, arm_pitch, 0.);
        let rotation = if bias == 0. {
            arm_rotation
        } else {
            Quat::from_euler(EulerRot::YXZ, view_yaw, arm_pitch + bias, 0.)
        };
        let pivot = subject.feet + Vec3::Y * height;
        let orbit = if subject.movement.scoped { 0. } else { self.distance };
        let seat = pivot - (arm_rotation * Vec3::NEG_Z) * orbit;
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
            if remote {
                FollowStyle::Never
            } else {
                self.source_follow.tracking_style()
            },
            &self.options,
            dt,
        );
        self.self_fade_alpha = if remote {
            1.
        } else {
            self_model_fade_alpha((seated - pivot).length(), subject.nearclip, 1.8315)
        };
        CameraPose {
            eye,
            target: eye + rotation * Vec3::NEG_Z,
            rotation,
            pivot,
            fov_y_degrees: FOV_Y_DEGREES * self.scope_fov_scale(),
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
