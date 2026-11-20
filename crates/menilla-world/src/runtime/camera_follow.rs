//! Edge-armed camera yaw return from pinned benilla player/camera.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! The input command word is deliberately separate from movement flags: a
//! blocked mover or W+S still holds camera commands, and jumping is not an edge.
//! Ordinary mouse pitch is retained. This channel only returns yaw; the source's
//! optional terrain tilt, collision pivot bias and saved-view system are separate.
use serde_json::{json, Value};

/// Pinned InputControl command bits, before directional netting/remapping.
pub mod command {
    pub const RIGHT_MOUSE: u32 = 0x1;
    pub const LEFT_MOUSE: u32 = 0x2;
    pub const FORWARD: u32 = 0x10;
    pub const BACKWARD: u32 = 0x20;
    pub const STRAFE_LEFT: u32 = 0x40;
    pub const STRAFE_RIGHT: u32 = 0x80;
    pub const TURN_LEFT: u32 = 0x100;
    pub const TURN_RIGHT: u32 = 0x200;
    pub const AUTORUN: u32 = 0x1000;
    pub const TRACK: u32 = 0x100000;
    pub const FEAR: u32 = 0x2000_0000;
    pub(super) const MOVE_BITS: u32 = FORWARD | BACKWARD | AUTORUN;
    pub(super) const STRAFE_BITS: u32 = STRAFE_LEFT | STRAFE_RIGHT;
    pub(super) const TURN_BITS: u32 = TURN_LEFT | TURN_RIGHT;
    pub(super) const ARM_EDGES: u32 =
        MOVE_BITS | STRAFE_BITS | TURN_BITS | RIGHT_MOUSE | LEFT_MOUSE | TRACK | FEAR;
}

/// Once per displayed frame, before CameraRig::update. Facing is authoritative
/// core aim yaw, not the rendered body's strafe yaw or the velocity bearing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraFollowInput {
    pub facing: f32,
    pub command: u32,
    pub look_held: bool,
    /// False while input is suspended (modal, focus loss, or unavailable subject).
    pub enabled: bool,
}

const EPS: f32 = 0.001;
const TIME_MIN: f32 = 0.1;
const TIME_MAX: f32 = 2.;
const YAW_SPEED: f32 = 180.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Never,
    Smart,
    Always,
}

impl Style {
    fn from_cvar(value: u8) -> Self {
        match value {
            0 | 3 => Self::Never,
            2 => Self::Always,
            _ => Self::Smart,
        }
    }

    fn row(self, state: State) -> (f32, f32) {
        match self {
            Self::Never => (0., 0.),
            Self::Always => (0., 1.),
            Self::Smart => match state {
                State::Idle | State::Stop => (0., 0.),
                State::Track | State::Fear => (0.4, 10.),
                State::Move | State::Strafe | State::Turn => (0., 1.),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Fear,
    Turn,
    Strafe,
    Move,
    Track,
    Stop,
    Idle,
}

fn classify(word: u32, stopping: bool) -> State {
    use command::*;
    // Order is the source's priority scan, including raw RMB before strafe.
    if word & FEAR != 0 {
        State::Fear
    } else if word & (TURN_BITS | RIGHT_MOUSE) != 0 {
        State::Turn
    } else if word & STRAFE_BITS != 0 {
        State::Strafe
    } else if word & MOVE_BITS != 0 || word & (RIGHT_MOUSE | LEFT_MOUSE) == RIGHT_MOUSE | LEFT_MOUSE
    {
        State::Move
    } else if word & TRACK != 0 {
        State::Track
    } else if stopping {
        State::Stop
    } else {
        State::Idle
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    style: Style,
    tracking_style: Style,
    yaw_speed: f32,
    view_customised: bool,
    custom_view_smoothing: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            style: Style::from_cvar(1),
            tracking_style: Style::from_cvar(1),
            yaw_speed: YAW_SPEED,
            view_customised: false,
            custom_view_smoothing: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Arm {
    from: f32,
    to: f32,
    duration: f32,
    delay: f32,
    elapsed: f32,
    memo: (f32, f32),
    view: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SourceFollow {
    config: Config,
    last_command: Option<u32>,
    input: CameraFollowInput,
    arm: Option<Arm>,
    sticky: bool,
    state: State,
    arms: u64,
    cancellations: u64,
}

impl Default for SourceFollow {
    fn default() -> Self {
        Self {
            config: Config::default(),
            last_command: None,
            input: CameraFollowInput::default(),
            arm: None,
            sticky: false,
            state: State::Idle,
            arms: 0,
            cancellations: 0,
        }
    }
}

impl SourceFollow {
    pub(super) fn sync_cvars(&mut self, get: &impl Fn(&str) -> Option<String>) {
        let style = |name| {
            get(name).and_then(|v| v.parse::<f32>().ok()).map(|v| {
                if v == 0. || v == 3. {
                    Style::Never
                } else if v == 2. {
                    Style::Always
                } else {
                    Style::Smart
                }
            })
        };
        if let Some(value) = style("cameraSmoothStyle") {
            self.config.style = value;
        }
        if let Some(value) = style("cameraSmoothTrackingStyle") {
            self.config.tracking_style = value;
        }
        if let Some(value) = get("cameraYawSmoothSpeed").and_then(|v| v.parse::<f32>().ok()) {
            if value.is_finite() && value >= 0. {
                self.config.yaw_speed = value;
            }
        }
        if let Some(value) = get("cameraCustomViewSmoothing").and_then(|v| v.parse::<f32>().ok()) {
            self.config.custom_view_smoothing = value != 0.;
        }
    }

    pub(super) fn tracking_style(&self) -> Style {
        self.config.tracking_style
    }

    pub(super) fn smooth_style(&self) -> Style {
        self.config.style
    }

    pub(super) fn set_input(&mut self, input: CameraFollowInput) {
        self.input = input;
    }

    pub(super) fn reset(&mut self) {
        self.last_command = Some(self.input.command);
        self.cancel();
    }

    /// Pinned631 CameraControl::new_camera: FollowRig's descriptor and sticky
    /// mode belong to the destroyed camera; its CVar configuration does not.
    pub(super) fn new_camera(&mut self) {
        let config = self.config;
        *self = Self {
            config,
            ..Self::default()
        };
    }

    pub(super) fn look_edge(&mut self, sticky: bool) {
        self.sticky = sticky;
        self.cancel();
    }

    pub(super) fn cancel(&mut self) {
        if self.arm.take().is_some() {
            self.cancellations += 1;
        }
    }

    pub(super) fn set_view_customised(&mut self, customised: bool) {
        self.config.view_customised = customised;
    }

    pub(super) fn arm_view(&mut self, offset: f32, to: f32, rate: f32) -> Option<f32> {
        let from = to + super::wrap_angle(offset - to);
        let gap = (to - from).abs();
        if gap < EPS {
            return None;
        }
        let duration = gap / rate.to_radians().max(EPS);
        self.arm = Some(Arm {
            from,
            to,
            duration,
            delay: 0.,
            elapsed: 0.,
            memo: (0., 1.),
            view: true,
        });
        Some(duration)
    }

    pub(super) fn set_duration(&mut self, duration: f32) {
        if let Some(arm) = &mut self.arm {
            arm.duration = duration;
        }
    }

    pub(super) fn move_target(&mut self, step: f32) -> bool {
        if let Some(arm) = &mut self.arm {
            arm.to += step;
            true
        } else {
            false
        }
    }

    pub(super) fn target_offset(&self) -> Option<f32> {
        self.arm.map(|arm| arm.to)
    }

    pub(super) fn advance_view(&mut self, dt: f32) -> Option<f32> {
        if self.arm.is_some_and(|arm| arm.view) {
            self.advance_arm(self.input.facing, dt)
        } else {
            None
        }
    }

    /// 0x510960 arms on a command edge; 0x50f160 advances the saved descriptor.
    /// Held input does not keep refreshing its start or turn it into a yaw chase.
    pub(super) fn advance(&mut self, yaw: f32, dt: f32) -> Option<f32> {
        let input = self.input;
        let previous = self.last_command.replace(input.command);
        if !input.enabled || !input.facing.is_finite() || !yaw.is_finite() || input.look_held {
            if !input.look_held
                && input.facing.is_finite()
                && yaw.is_finite()
                && self.arm.is_some_and(|arm| arm.view)
            {
                return self.advance_view(dt);
            }
            self.cancel();
            self.state = classify(input.command, false);
            return None;
        }
        if let Some(previous) = previous.filter(|p| (*p ^ input.command) & command::ARM_EDGES != 0)
        {
            let stopping = (previous & !input.command)
                & (command::MOVE_BITS | command::STRAFE_BITS | command::TURN_BITS)
                != 0;
            self.state = classify(input.command, stopping);
            self.arm(input, yaw);
        }
        self.advance_arm(input.facing, dt)
    }

    fn advance_arm(&mut self, facing: f32, dt: f32) -> Option<f32> {
        let arm = self.arm.as_mut()?;
        arm.elapsed += dt;
        let time = arm.elapsed - arm.delay;
        if time < 0. {
            return None;
        }
        let phase = time / arm.duration.max(f32::EPSILON);
        let offset = if phase >= 1. {
            let target = arm.to;
            self.arm = None;
            target
        } else {
            let weight = (1. - (std::f32::consts::PI * phase).cos()) * 0.5;
            arm.from + (arm.to - arm.from) * weight
        };
        Some(super::wrap_angle(facing + offset))
    }

    fn arm(&mut self, input: CameraFollowInput, yaw: f32) {
        if self.sticky || (self.config.view_customised && !self.config.custom_view_smoothing) {
            return;
        }
        let style = if input.command & (command::TRACK | command::FEAR) != 0 {
            self.config.tracking_style
        } else {
            self.config.style
        };
        let (delay, factor) = style.row(self.state);
        if factor == 0. {
            self.cancel();
            return;
        }
        let to = 0.;
        let from = super::wrap_angle(yaw - input.facing);
        let gap = (to - from).abs();
        if gap < EPS {
            return;
        }
        // Equivalent input edges must not stretch an existing return forever.
        if self.arm.is_some_and(|a| {
            a.to == to && (a.memo.0 - delay).abs() < EPS && (a.memo.1 - factor).abs() < EPS
        }) {
            return;
        }
        let rate = self.config.yaw_speed.to_radians().max(EPS);
        self.arm = Some(Arm {
            from,
            to,
            duration: (gap / rate * factor).clamp(TIME_MIN, TIME_MAX),
            delay,
            elapsed: 0.,
            memo: (delay, factor),
            view: false,
        });
        self.arms += 1;
    }

    pub(super) fn stats(&self) -> Value {
        json!({"enabled":true,"input_enabled":self.input.enabled,"command":self.input.command,
            "look_held":self.input.look_held,"facing":self.input.facing,
            "style":format!("{:?}",self.config.style),"state":format!("{:?}",self.state),
            "active":self.arm.is_some(),"arms":self.arms,"cancellations":self.cancellations,
            "yaw_speed_degrees":self.config.yaw_speed,"duration_bounds":[TIME_MIN,TIME_MAX],
            "transition":self.arm.map(|a|json!({"from":a.from,"to":a.to,"duration":a.duration,
                "delay":a.delay,"elapsed":a.elapsed})),
            "pitch_policy":"retain ordinary mouse pitch; no invented default-pitch return",
            "law":"input edge -> facing-relative cosine descriptor; held input never rearms"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_PI_2, PI};

    fn frame(rig: &mut SourceFollow, word: u32, yaw: f32, dt: f32) -> f32 {
        rig.set_input(CameraFollowInput {
            facing: 0.,
            command: word,
            look_held: false,
            enabled: true,
        });
        rig.advance(yaw, dt).unwrap_or(yaw)
    }

    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "{a} != {b}");
    }

    #[test]
    fn smart_release_stays_parked_until_a_driving_edge() {
        for drive in [
            command::FORWARD,
            command::BACKWARD,
            command::STRAFE_LEFT,
            command::STRAFE_RIGHT,
            command::TURN_LEFT,
            command::TURN_RIGHT,
            command::FORWARD | command::BACKWARD,
        ] {
            let mut rig = SourceFollow::default();
            rig.set_input(CameraFollowInput {
                command: command::LEFT_MOUSE,
                look_held: true,
                enabled: true,
                ..Default::default()
            });
            assert!(rig.advance(FRAC_PI_2, 0.1).is_none());
            close(frame(&mut rig, 0, FRAC_PI_2, 1.), FRAC_PI_2);
            let mid = frame(&mut rig, drive, FRAC_PI_2, 0.25);
            close(mid, PI / 4.);
            close(frame(&mut rig, drive, mid, 0.25), 0.);
            assert_eq!(rig.arms, 1);
        }
    }

    #[test]
    fn moving_mouse_release_starts_a_fresh_cosine_and_pitch_is_not_an_edge() {
        let mut rig = SourceFollow::default();
        frame(&mut rig, 0, FRAC_PI_2, 0.);
        let mid = frame(&mut rig, command::FORWARD, FRAC_PI_2, 0.1);
        assert!(mid < FRAC_PI_2);
        rig.set_input(CameraFollowInput {
            command: command::FORWARD | command::LEFT_MOUSE,
            look_held: true,
            enabled: true,
            ..Default::default()
        });
        assert!(rig.advance(mid, 0.5).is_none());
        assert!(rig.arm.is_none());
        let released = frame(&mut rig, command::FORWARD, FRAC_PI_2, 0.1);
        assert!(released < FRAC_PI_2 && released > 0.);
        let elapsed = rig.arm.unwrap().elapsed;
        // Source PitchUp/Down (0x400/0x800), jumping and walk mode do not
        // belong to ARM_EDGES; unrelated command bits cannot re-arm the yaw.
        frame(&mut rig, command::FORWARD | 0x400 | 0x800, released, 0.1);
        close(rig.arm.unwrap().elapsed, elapsed + 0.1);
        assert_eq!(rig.arms, 2);
        frame(&mut rig, 0, released, 0.1);
        assert!(rig.arm.is_none(), "Stop cancels the active Smart return");
    }

    #[test]
    fn held_input_and_equivalent_edges_never_restart_the_descriptor() {
        let mut rig = SourceFollow::default();
        frame(&mut rig, 0, FRAC_PI_2, 0.);
        let first = frame(&mut rig, command::FORWARD, FRAC_PI_2, 0.1);
        let second = frame(
            &mut rig,
            command::FORWARD | command::STRAFE_LEFT,
            first,
            0.1,
        );
        close(rig.arm.unwrap().elapsed, 0.2);
        assert_eq!(
            rig.arms, 1,
            "same delay/factor memo is not restarted by a direction edge"
        );
        close(frame(&mut rig, command::FORWARD, second, 0.3), 0.);
        close(frame(&mut rig, command::FORWARD, 0.4, 1.), 0.4);
        assert!(rig.arm.is_none(), "a held key is not a perpetual chase");
    }

    #[test]
    fn tracking_waits_four_tenths_and_uses_the_two_second_ceiling() {
        let mut rig = SourceFollow::default();
        frame(&mut rig, 0, FRAC_PI_2, 0.);
        close(frame(&mut rig, command::TRACK, FRAC_PI_2, 0.3), FRAC_PI_2);
        let arm = rig.arm.unwrap();
        close(arm.delay, 0.4);
        close(arm.duration, 2.);
        let half = frame(&mut rig, command::TRACK, FRAC_PI_2, 1.1);
        close(half, PI / 4.);
        close(frame(&mut rig, command::TRACK, half, 1.), 0.);
        rig.config.style = Style::Always;
        rig.config.tracking_style = Style::Never;
        frame(&mut rig, 0, FRAC_PI_2, 0.);
        close(
            frame(&mut rig, command::TRACK | command::FORWARD, FRAC_PI_2, 1.),
            FRAC_PI_2,
        );
        assert!(
            rig.arm.is_none(),
            "tracking style wins even when Move wins the state priority"
        );
    }

    #[test]
    fn source_state_priority_uses_commands_not_velocity_or_airborne_flags() {
        assert_eq!(
            classify(command::FEAR | command::TURN_LEFT, false),
            State::Fear
        );
        assert_eq!(
            classify(command::RIGHT_MOUSE | command::STRAFE_LEFT, false),
            State::Turn
        );
        assert_eq!(
            classify(command::STRAFE_LEFT | command::FORWARD, false),
            State::Strafe
        );
        assert_eq!(
            classify(command::FORWARD | command::BACKWARD, false),
            State::Move
        );
        assert_eq!(classify(command::TRACK, false), State::Track);
        assert_eq!(classify(0, true), State::Stop);
        assert_eq!(classify(0, false), State::Idle);
        // Movement FALLING 0x2000 is not a camera command: a jump alone cannot
        // steal the free view, and live airborne momentum does not drive return.
        assert_eq!(classify(0x2000, false), State::Idle);
    }

    #[test]
    fn shortest_arc_floor_rate_and_frame_partition_match_source() {
        let run = |step: f32| {
            let mut rig = SourceFollow::default();
            frame(&mut rig, 0, FRAC_PI_2, 0.);
            let mut yaw = FRAC_PI_2;
            for _ in 0..(0.25 / step).round() as u32 {
                yaw = frame(&mut rig, command::FORWARD, yaw, step);
            }
            yaw
        };
        close(run(1. / 60.), run(1. / 120.));
        let mut rig = SourceFollow::default();
        frame(&mut rig, 0, 5_f32.to_radians(), 0.);
        let half = frame(&mut rig, command::FORWARD, 5_f32.to_radians(), 0.05);
        close(half, 2.5_f32.to_radians());
        close(rig.arm.unwrap().duration, TIME_MIN);
        let mut seam = SourceFollow::default();
        seam.set_input(CameraFollowInput {
            facing: 179_f32.to_radians(),
            enabled: true,
            ..Default::default()
        });
        seam.advance(-179_f32.to_radians(), 0.);
        seam.input.command = command::FORWARD;
        let yaw = seam.advance(-179_f32.to_radians(), 0.05).unwrap();
        close(super::super::wrap_angle(yaw - PI), 0.);
        let mut slow = SourceFollow {
            config: Config {
                yaw_speed: 90.,
                ..Default::default()
            },
            ..Default::default()
        };
        frame(&mut slow, 0, FRAC_PI_2, 0.);
        frame(&mut slow, command::FORWARD, FRAC_PI_2, 0.);
        close(slow.arm.unwrap().duration, 1.);
    }

    #[test]
    fn never_always_sticky_custom_views_and_focus_have_source_gates() {
        assert_eq!(Style::from_cvar(3), Style::Never);
        assert_eq!(Style::from_cvar(255), Style::Smart);
        for (style, returns) in [
            (Style::Smart, false),
            (Style::Always, true),
            (Style::Never, false),
        ] {
            let mut rig = SourceFollow {
                config: Config {
                    style,
                    ..Default::default()
                },
                ..Default::default()
            };
            frame(&mut rig, command::LEFT_MOUSE, FRAC_PI_2, 0.);
            let yaw = frame(&mut rig, 0, FRAC_PI_2, 1.);
            close(yaw, if returns { 0. } else { FRAC_PI_2 });
        }
        for sticky in [true, false] {
            let mut rig = SourceFollow {
                sticky,
                config: Config {
                    view_customised: !sticky,
                    ..Default::default()
                },
                ..Default::default()
            };
            frame(&mut rig, 0, FRAC_PI_2, 0.);
            close(frame(&mut rig, command::FORWARD, FRAC_PI_2, 1.), FRAC_PI_2);
        }
        let mut rig = SourceFollow::default();
        frame(&mut rig, 0, FRAC_PI_2, 0.);
        frame(&mut rig, command::FORWARD, FRAC_PI_2, 0.1);
        rig.input.enabled = false;
        assert!(rig.advance(FRAC_PI_2, 0.1).is_none());
        assert!(rig.arm.is_none());
        rig.input.enabled = true;
        assert!(
            rig.advance(FRAC_PI_2, 0.1).is_none(),
            "focus return with unchanged word cannot replay stale input"
        );
    }
}
