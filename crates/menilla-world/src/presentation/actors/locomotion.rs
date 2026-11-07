//! Pinned631 player/gait, body_pose and net/motion/{remote,facing} display laws.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::ActorInput;
use crate::runtime::source_body_facing::{BodyFacing, BodyFacingFrame};
use benilla_protocol::EntityKind;
use menilla_assets::source_creature_animation::{
    move_flags as f,
    select::{ease_strafe_yaw, strafe_body_offset},
    MovementState,
};
use myth::prelude::Quat;

/// Facts from canonical objects/controller/catalogs. This presentation owner
/// never changes a packet orientation, pose, movement mode or controller input.
#[derive(Clone, Copy, Debug, Default)]
pub struct ActorFacingFrame {
    pub active_mover: bool,
    pub steering: bool,
    pub turn_rate: f32,
    pub pitch: f32,
    pub has_spline: bool,
    pub target_position_wow: Option<[f32; 3]>,
    pub self_position_wow: Option<[f32; 3]>,
    pub interacting: bool,
    pub emote_flags: Option<u32>,
    /// Actual canonical remote integration/reconcile step from this frame.
    pub remote_facing_step: Option<f32>,
    /// Source Time<Real> frame step; local heading uses ActorMotionFrame's
    /// virtual delta instead. The native host publishes the existing UiFrame.
    pub real_dt: f32,
    /// Source Embodied is retained when fear removes ActiveMover.
    pub embodied: bool,
    /// Actual cached creature template; a missing answer fails closed.
    pub more_audible: bool,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct ActorFacingReport {
    pub aim: f32,
    pub body_yaw: f32,
    pub yaw_gap: f32,
    pub animation_flags: u32,
    pub facing_step: Option<f32>,
    pub goal: &'static str,
}
pub(super) struct Locomotion {
    local: BodyFacing,
    yaw: f32,
    gap: f32,
    display: Option<[f32; 4]>,
    was_active: bool,
    pub(super) last: Option<ActorFacingReport>,
}
impl Locomotion {
    pub(super) fn new(raw: f32) -> Self {
        Self {
            local: BodyFacing::seeded(raw),
            yaw: raw,
            gap: 0.,
            display: None,
            was_active: false,
            last: None,
        }
    }
    pub(super) fn update(
        &mut self,
        input: ActorInput<'_>,
        facts: ActorFacingFrame,
        movement: MovementState,
        dt: f32,
    ) -> ActorFacingReport {
        let raw = input.orientation;
        let moving = movement.flags & f::ANY_MOVE != 0;
        let mut word = movement.flags;
        let mut step = None;
        let goal;
        if facts.has_spline {
            self.display = None;
            self.yaw = raw;
            goal = "spline";
        } else if facts.active_mover {
            if !self.was_active {
                self.local = BodyFacing::seeded(self.yaw);
            }
            let frame = *self.local.update_final_flags(
                BodyFacingFrame {
                    facing: raw,
                    move_flags: movement.flags,
                    speed: movement.speed,
                    steering: facts.steering,
                    turn_rate: facts.turn_rate,
                    airborne: None,
                },
                dt,
            );
            self.yaw = frame.body_yaw;
            self.gap = frame.yaw_gap;
            word = frame.flags;
            if moving {
                self.display = None;
            }
            goal = "controlled";
        } else if smoothed(input.kind, input.fields.unit_flags()) && !moving {
            let (wanted, source) = display_goal(input, facts);
            goal = source;
            if let Some(hist) = &mut self.display {
                let next = filter_step(self.yaw.rem_euclid(std::f32::consts::TAU), wanted, hist);
                let turned = wrap_pi(next - self.yaw);
                self.yaw = next;
                if turned.abs() > 1e-5 {
                    step = Some(turned);
                }
            } else {
                // Source first governed frame only seeds the empty ring.
                self.display = Some([0.; 4]);
            }
            // Source display pump writes no BodyTwist word. Preserve the last
            // remote gap until its own writer governs this object again.
        } else {
            self.display = None;
            let swimming = movement.flags & f::SWIMMING != 0;
            let offset = if swimming {
                0.
            } else {
                strafe_body_offset(movement.flags)
            };
            self.yaw = if offset != 0. {
                ease_strafe_yaw(self.yaw, raw, offset, facts.real_dt)
            } else {
                raw
            };
            self.gap = wrap_pi(raw - self.yaw);
            step = facts.remote_facing_step;
            goal = "remote";
        }
        self.was_active = facts.active_mover;
        let report = ActorFacingReport {
            aim: raw,
            body_yaw: self.yaw,
            yaw_gap: self.gap,
            animation_flags: word,
            facing_step: step,
            goal,
        };
        self.last = Some(report.clone());
        report
    }
}

pub(super) fn rotation(report: &ActorFacingReport, flags: u32, pitch: f32) -> Quat {
    menilla_assets::source_creature_animation::select::swim_body_rotation(
        report.body_yaw,
        flags,
        pitch,
    )
}
fn smoothed(kind: EntityKind, flags: u32) -> bool {
    kind == EntityKind::Unit || (kind == EntityKind::Player && flags & 0x8 == 0)
}
fn bearing(from: [f32; 3], to: [f32; 3]) -> Option<f32> {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    (dx * dx + dy * dy >= 1e-4).then(|| dy.atan2(dx))
}
fn display_goal(input: ActorInput<'_>, facts: ActorFacingFrame) -> (f32, &'static str) {
    let fields = input.fields;
    if fields.unit_stand_state() != 0
        || fields.unit_flags() & 0x40000 != 0
        || (fields.unit_emote_state() != 0
            && facts
                .emote_flags
                .is_some_and(|flags| flags & benilla_formats::EMOTE_FLAG_INTERACTION == 0))
    {
        return (input.orientation, "raw");
    }
    if fields.unit_target().is_some() {
        let Some(target) = facts.target_position_wow else {
            return (input.orientation, "raw");
        };
        if let Some(goal) = bearing(input.position_wow, target) {
            return (goal, "target");
        }
    }
    if facts.interacting {
        if let Some(goal) = facts
            .self_position_wow
            .and_then(|p| bearing(input.position_wow, p))
        {
            return (goal, "interact");
        }
    }
    (input.orientation, "raw")
}
fn wrap_pi(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    PI - (PI - angle).rem_euclid(TAU)
}
/// Source 600cd0 box filter: one pump per frame, not a dt-derived rate.
fn filter_step(current: f32, goal: f32, hist: &mut [f32; 4]) -> f32 {
    let delta = goal - current;
    if delta.abs() <= 0.01 {
        *hist = [0.; 4];
        return goal.rem_euclid(std::f32::consts::TAU);
    }
    let delta = wrap_pi(delta);
    if delta * hist[0] < 0. {
        hist[0] = 0.;
    }
    let step = if hist[0] == 0. {
        *hist = [delta; 4];
        delta
    } else {
        hist.copy_within(0..3, 1);
        hist[0] = delta;
        let mean = hist.iter().sum::<f32>() * 0.25;
        if mean.abs() > delta.abs() {
            delta
        } else {
            mean
        }
    };
    (current + step * 0.5).rem_euclid(std::f32::consts::TAU)
}

#[cfg(test)]
mod tests;
