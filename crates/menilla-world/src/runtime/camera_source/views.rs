//! Saved view cells and keyboard axes adapted from pinned benilla 63167449.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    camera_channel::{Arm, Armed, SmoothChannel},
    wrap_angle, CameraRig, CAM_PITCH_LIMIT, MAX_DISTANCE,
};

pub(super) const ACTIVE_VIEW: &str = "cameraView";
const CVARS: [[&str; 3]; 5] = [
    ["cameraDistance", "cameraPitch", "cameraYaw"],
    ["cameraDistanceA", "cameraPitchA", "cameraYawA"],
    ["cameraDistanceB", "cameraPitchB", "cameraYawB"],
    ["cameraDistanceC", "cameraPitchC", "cameraYawC"],
    ["cameraDistanceD", "cameraPitchD", "cameraYawD"],
];
const DEFAULTS: [[&str; 3]; 5] = [
    ["0.0", "0.0", "0.0"],
    ["5.55", "10.0", "0.0"],
    ["5.55", "20.0", "0.0"],
    ["13.88", "30.0", "0.0"],
    ["13.88", "10.0", "0.0"],
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    distance: f32,
    pitch: f32,
    yaw: f32,
}
impl Pose {
    fn read(slot: usize, get: &impl Fn(&str) -> Option<String>) -> Self {
        let value = |field: usize| {
            get(CVARS[slot][field])
                .and_then(|s| s.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .unwrap_or_else(|| DEFAULTS[slot][field].parse().unwrap())
        };
        Self {
            distance: value(0).clamp(0., MAX_DISTANCE),
            pitch: (-value(1).to_radians()).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT),
            yaw: wrap_angle(value(2).to_radians()),
        }
    }

    fn shipped(slot: usize) -> Self {
        Self::read(slot, &|_| None)
    }

    fn writes(self, slot: usize) -> [(&'static str, String); 3] {
        let values = [
            self.distance,
            -self.pitch.to_degrees(),
            self.yaw.to_degrees(),
        ];
        std::array::from_fn(|field| {
            let value = if self == Self::shipped(slot) {
                DEFAULTS[slot][field].to_owned()
            } else {
                format!("{:.6}", values[field])
            };
            (CVARS[slot][field], value)
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct Views {
    slots: [Pose; 5],
    current: usize,
    moved: bool,
    style: i32,
    distance_rate: f32,
    pitch_rate: f32,
    yaw_rate: f32,
    min_time: f32,
    max_time: f32,
    distance: SmoothChannel,
    pitch: SmoothChannel,
    pub flip_yaw: f32,
    pub axes: Axes,
}

impl Default for Views {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(Pose::shipped),
            current: 1,
            moved: true,
            style: 1,
            distance_rate: 8.33,
            pitch_rate: 45.,
            yaw_rate: 180.,
            min_time: 0.1,
            max_time: 2.,
            distance: SmoothChannel::default(),
            pitch: SmoothChannel::angular(),
            flip_yaw: 0.,
            axes: Axes::default(),
        }
    }
}

impl Views {
    pub(super) fn sync(&mut self, get: &impl Fn(&str) -> Option<String>) {
        if let Some(style) = get("cameraViewBlendStyle").and_then(|v| v.parse::<i32>().ok()) {
            self.style = style;
        }
        for (name, value) in [
            ("cameraDistanceSmoothSpeed", &mut self.distance_rate),
            ("cameraPitchSmoothSpeed", &mut self.pitch_rate),
            ("cameraYawSmoothSpeed", &mut self.yaw_rate),
            ("cameraSmoothTimeMin", &mut self.min_time),
            ("cameraSmoothTimeMax", &mut self.max_time),
        ] {
            if let Some(new) = get(name)
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite())
            {
                *value = new;
            }
        }
    }

    pub(super) fn customised(&self) -> bool {
        let live = self.slots[self.current];
        let shipped = Pose::shipped(self.current);
        (live.distance - shipped.distance).abs() >= 0.001
            || (live.pitch - shipped.pitch).abs() >= 0.001
            || live.yaw.rem_euclid(std::f32::consts::TAU) >= 0.001
    }

    fn pitch_target(&self, live: f32) -> f32 {
        if self.pitch.in_flight() {
            let (channel, target) = self.pitch.probe();
            (target + live - channel).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT)
        } else {
            live
        }
    }

    pub(super) fn cancel_pitch(&mut self) {
        self.pitch.snap(self.pitch.live());
    }

    pub(super) fn new_camera(&mut self, pitch: f32) -> f32 {
        let target_pitch = self.pitch_target(pitch);
        self.distance = SmoothChannel::default();
        self.pitch = SmoothChannel::angular();
        self.axes = Axes::default();
        self.flip_yaw = 0.;
        self.moved = true;
        target_pitch
    }
}

fn arm(channel: &mut SmoothChannel, live: f32, target: f32, rate: f32) -> Option<f32> {
    channel.snap(live);
    (channel.arm(&Arm::at(target, rate)) == Armed::Started)
        .then(|| channel.duration())
        .flatten()
}

impl CameraRig {
    /// Current smooth rates are read when a synchronous view verb arms.
    pub fn sync_saved_view_cvars(&mut self, get: &impl Fn(&str) -> Option<String>) {
        self.views.sync(get);
    }

    /// A camera constructor reads the archived view rows once. Live CVar
    /// writes to those rows do not retarget a camera already in use.
    pub fn seed_saved_views(&mut self, get: &impl Fn(&str) -> Option<String>) {
        self.views.slots = std::array::from_fn(|slot| Pose::read(slot, get));
        if let Some(index) = get(ACTIVE_VIEW)
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|v| *v < self.views.slots.len())
        {
            self.views.current = index;
        }
        self.source_follow
            .set_view_customised(self.views.customised());
    }

    /// Select the saved slot (internal zero-based index) over the actual
    /// followed body's facing. Return the CVar write only when index changes.
    pub fn select_saved_view(&mut self, slot: u8, facing: f32) -> Option<(&'static str, String)> {
        let index = usize::from(slot);
        let pose = *self.views.slots.get(index)?;
        if self.scope_fov_scale.is_some() || self.subject.scoped {
            return None;
        }
        let v = &mut self.views;
        let changed = v.current != index;
        let style = if !changed && !v.moved && v.style != 0 {
            2
        } else {
            v.style
        };
        v.current = index;
        v.moved = false;
        self.target_distance = self.distance;
        v.distance.snap(self.distance);
        v.cancel_pitch();
        self.source_follow.cancel();
        self.source_follow.set_view_customised(v.customised());
        self.smart_pivot.stop();
        if style == 1 {
            let distance = arm(
                &mut v.distance,
                self.distance,
                pose.distance,
                v.distance_rate,
            );
            if distance.is_some() {
                self.target_distance = pose.distance;
            }
            let pitch = arm(
                &mut v.pitch,
                self.pitch,
                pose.pitch,
                v.pitch_rate.to_radians(),
            );
            let yaw =
                self.source_follow
                    .arm_view(wrap_angle(self.yaw - facing), pose.yaw, v.yaw_rate);
            let bias = self
                .smart_pivot
                .arm_saved_view(self.options.target_smooth_speed);
            let longest = [distance, pitch, yaw, bias]
                .into_iter()
                .flatten()
                .fold(0., f32::max);
            let time = longest.max(v.min_time).min(v.max_time);
            v.distance.set_duration(time);
            v.pitch.set_duration(time);
            self.source_follow.set_duration(time);
            self.smart_pivot.set_saved_view_duration(time);
        } else if style == 2 {
            self.distance = pose.distance;
            self.target_distance = pose.distance;
            self.collision_distance = pose.distance;
            self.pitch = pose.pitch;
            self.yaw = wrap_angle(facing + pose.yaw);
            self.smart_pivot.home_saved_view();
        }
        changed.then(|| (ACTIVE_VIEW, index.to_string()))
    }

    pub fn scope_fov_scale(&self) -> f32 {
        self.scope_fov_scale.unwrap_or(1.)
    }

    pub fn scope_active(&self) -> bool {
        self.scope_fov_scale.is_some()
    }

    pub fn update_scope_scale(&mut self, scale: f32) {
        if let Some(current) = &mut self.scope_fov_scale {
            *current = scale;
        }
    }

    /// Scope start seats view 0 instantly; removal or arrival seats view 1.
    pub fn scope_view_edge(
        &mut self,
        facing: f32,
        scale: Option<f32>,
    ) -> Option<(&'static str, String)> {
        self.scope_fov_scale = None;
        self.subject.scoped = false;
        let style = std::mem::replace(&mut self.views.style, 2);
        let write = self.select_saved_view(u8::from(scale.is_none()), facing);
        self.views.style = style;
        self.scope_fov_scale = scale;
        write
    }

    /// File stores the target boom before collision and the live base pitch.
    pub fn persistent_pose(&self) -> (f32, f32) {
        (self.target_distance, -self.pitch.to_degrees())
    }

    /// Save target distance and angular targets, independent of collision and flip.
    pub fn save_view(&mut self, slot: u8, facing: f32) -> Vec<(&'static str, String)> {
        let index = usize::from(slot);
        if index >= self.views.slots.len() {
            return Vec::new();
        }
        let pose = Pose {
            distance: self.target_distance,
            pitch: self.views.pitch_target(self.pitch),
            yaw: wrap_angle(
                self.source_follow
                    .target_offset()
                    .unwrap_or(self.yaw - facing),
            ),
        };
        self.views.slots[index] = pose;
        self.source_follow
            .set_view_customised(self.views.customised());
        pose.writes(index).into()
    }

    pub fn reset_saved_view(&mut self, slot: u8, facing: f32) -> Vec<(&'static str, String)> {
        let index = usize::from(slot);
        if index >= self.views.slots.len() {
            return Vec::new();
        }
        let default = Pose::shipped(index);
        self.views.slots[index] = default;
        if index == self.views.current {
            self.select_saved_view(slot, facing);
        }
        self.source_follow
            .set_view_customised(self.views.customised());
        default.writes(index).into()
    }

    pub fn step_saved_view(
        &mut self,
        forward: bool,
        facing: f32,
    ) -> Option<(&'static str, String)> {
        let slot = if forward {
            self.views.current + 1
        } else {
            self.views.current.checked_sub(1)?
        };
        self.select_saved_view(slot as u8, facing)
    }

    pub fn flip_camera_yaw(&mut self, degrees: f32) {
        if degrees.is_finite() {
            self.views.flip_yaw = wrap_angle(self.views.flip_yaw + degrees.to_radians());
        }
    }

    pub fn keyboard_camera_axis(&mut self, axis: usize, start: bool) {
        self.views.axes.apply(axis, start);
    }

    pub fn keyboard_camera_zoom(&mut self, out: bool, yards: f32, speed: f32) {
        self.views.axes.zoom(out, yards, speed);
    }

    pub(super) fn step_view_channels(&mut self, dt: f32) {
        let v = &mut self.views;
        if v.axes.any() {
            v.moved = true;
            let [zoom_in, zoom_out, right, left, up, down] = v.axes.advance(dt);
            let zoom = self.zoom_speed * (zoom_out - zoom_in);
            if zoom != 0. {
                let target = (self.target_distance + zoom).max(0.).min(self.zoom_limit);
                if !v.distance.in_flight() {
                    self.distance = (self.distance + target - self.target_distance)
                        .max(0.)
                        .min(self.zoom_limit);
                }
                self.target_distance = target;
            }
            let yaw = self.look_yaw_speed.to_radians() * (right - left);
            if !self.source_follow.move_target(yaw) {
                self.yaw += yaw;
            }
            let pitch = (self.look_pitch_speed * 0.25).to_radians() * (down - up);
            if pitch != 0. {
                if v.pitch.in_flight() {
                    let (_, target) = v.pitch.probe();
                    v.pitch
                        .retarget((target + pitch).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT));
                } else {
                    self.pitch = (self.pitch + pitch).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
                }
            }
        }
        self.target_distance = self.target_distance.min(self.zoom_limit);
        if v.distance.in_flight() {
            v.distance.retarget(self.target_distance);
            self.distance = v.distance.advance(dt);
        } else {
            let step = self.zoom_speed * dt;
            self.distance += (self.target_distance - self.distance).clamp(-step, step);
        }
        if v.pitch.in_flight() {
            let previous = v.pitch.live();
            let step = v.pitch.advance(dt) - previous;
            self.pitch = (self.pitch + step).clamp(-CAM_PITCH_LIMIT, CAM_PITCH_LIMIT);
        }
    }

    pub(super) fn camera_view_moved(&mut self) {
        self.views.moved = true;
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Axis {
    active: bool,
    stopping: bool,
    fresh: bool,
    queued: Option<f32>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Axes([Axis; 6]);

impl Axes {
    fn apply(&mut self, axis: usize, start: bool) {
        let Some(a) = self.0.get_mut(axis) else {
            return;
        };
        if start {
            a.active = true;
            a.fresh = true;
            a.queued = None;
        } else if a.active {
            a.stopping = true;
        }
    }

    fn zoom(&mut self, out: bool, yards: f32, speed: f32) {
        if !yards.is_finite() || speed <= 0. {
            return;
        }
        let (axis, opposite) = if out { (1, 0) } else { (0, 1) };
        let seconds = (yards / speed * 1000.).trunc() / 1000.;
        self.apply(opposite, false);
        let a = &mut self.0[axis];
        if let Some(left) = a.queued.as_mut() {
            *left += seconds;
        } else {
            self.apply(axis, true);
            self.0[axis].queued = (seconds != 0.).then_some(seconds);
        }
    }

    fn any(&self) -> bool {
        self.0.iter().any(|a| a.active)
    }

    fn advance(&mut self, dt: f32) -> [f32; 6] {
        std::array::from_fn(|axis| {
            let a = &mut self.0[axis];
            if !a.active {
                return 0.;
            }
            let elapsed = if a.fresh { 0. } else { dt };
            a.fresh = false;
            if let Some(left) = a.queued.as_mut() {
                *left -= elapsed;
                a.stopping |= *left <= 0.;
            }
            if a.stopping {
                *a = Axis::default();
            }
            elapsed
        })
    }
}
