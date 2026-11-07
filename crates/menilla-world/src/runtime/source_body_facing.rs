//! Source player/flags.rs -> player/gait.rs -> player/body_pose.rs heading owner.
//! Hosts supply mover facts; this state never advances movement or simulation.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_assets::source_creature_animation::{
    move_flags as flags,
    select::{ease_strafe_yaw, strafe_body_offset},
};

const STATIONARY_CHASE_RATE: f32 = 8.;

/// Netted local axes, after the host's input/locomotion rules. A mouse turn has
/// already become strafe or absolute facing before reaching this source seam.
pub fn command_flags(forward: f32, strafe: f32, turn: f32, walking: bool) -> u32 {
    let mut word = 0;
    if forward > 0. {
        word |= flags::FORWARD;
    }
    if forward < 0. {
        word |= flags::BACKWARD;
    }
    if strafe < 0. {
        word |= flags::STRAFE_LEFT;
    }
    if strafe > 0. {
        word |= flags::STRAFE_RIGHT;
    }
    if turn > 0. {
        word |= flags::TURN_LEFT;
    }
    if turn < 0. {
        word |= flags::TURN_RIGHT;
    }
    if walking {
        word |= flags::WALK_MODE;
    }
    word
}

#[derive(Clone, Copy, Debug)]
pub struct AirborneFrame {
    /// Identity of the authoritative accepted takeoff, including a same-frame relaunch.
    pub sequence: u64,
    /// Frozen horizontal mover momentum; a standstill arc may acquire one nudge.
    pub horizontal_velocity: [f32; 2],
    pub falling_far: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct BodyFacingFrame {
    pub facing: f32,
    /// Live command/mode word before the airborne pose-direction substitution.
    pub move_flags: u32,
    pub speed: f32,
    /// Held keyboard turn or mouse facing, not whether the body actually turned.
    pub steering: bool,
    /// The authoritative mover's own turn rate, rad/s.
    pub turn_rate: f32,
    pub airborne: Option<AirborneFrame>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BodyFacingOutput {
    pub aim: f32,
    pub body_yaw: f32,
    pub yaw_gap: f32,
    pub flags: u32,
    pub speed: f32,
    pub airborne_dirs: u32,
}

#[derive(Clone, Copy, Debug)]
struct AirLatch {
    sequence: u64,
    directions: u32,
    had_momentum: bool,
}

#[derive(Default)]
pub struct BodyFacing {
    initialized: bool,
    air: Option<AirLatch>,
    output: BodyFacingOutput,
}

impl BodyFacing {
    /// A newly constructed rendered body starts at its constructor facing.
    pub fn seeded(facing: f32) -> Self {
        let mut state = Self::default();
        state.initialized = true;
        state.output.body_yaw = facing;
        state.output.aim = facing;
        state
    }
    pub fn output(&self) -> &BodyFacingOutput {
        &self.output
    }

    pub fn update(&mut self, frame: BodyFacingFrame, dt: f32) -> &BodyFacingOutput {
        if !self.initialized {
            self.initialized = true;
            self.output.body_yaw = frame.facing;
        }
        let dt = if dt.is_finite() && dt >= 0. { dt } else { 0. };
        self.output.aim = frame.facing;
        self.output.speed = frame.speed;
        let swimming = frame.move_flags & flags::SWIMMING != 0;
        let airborne = frame.airborne.is_some() && !swimming;
        let mut word = frame.move_flags & !(flags::FALLING | flags::FALLING_FAR);
        if let Some(arc) = frame.airborne.filter(|_| !swimming) {
            let has_momentum = arc.horizontal_velocity.iter().any(|v| *v != 0.);
            match &mut self.air {
                Some(latch) if latch.sequence == arc.sequence => {
                    // flags::this_frame seeds on air_nudged. Hosts with the
                    // source's one-nudge arc expose that edge as 0 -> momentum.
                    if !latch.had_momentum && has_momentum {
                        latch.directions = word & flags::ANY_MOVE;
                    }
                    latch.had_momentum |= has_momentum;
                }
                _ => {
                    self.air = Some(AirLatch {
                        sequence: arc.sequence,
                        directions: word & flags::ANY_MOVE,
                        had_momentum: has_momentum,
                    })
                }
            }
            let directions = self
                .air
                .as_ref()
                .expect("airborne latch installed")
                .directions;
            word = (word & !flags::ANY_MOVE) | directions | flags::FALLING;
            if arc.falling_far {
                word |= flags::FALLING_FAR;
            }
            self.output.airborne_dirs = directions;
        } else {
            self.air = None;
            self.output.airborne_dirs = 0;
        }

        self.drive_heading(frame, word, airborne, dt)
    }

    /// Native canonical AnimationMotion already owns takeoff/one-nudge direction
    /// latching. Consume its final pose word without constructing a second arc.
    pub fn update_final_flags(&mut self, frame: BodyFacingFrame, dt: f32) -> &BodyFacingOutput {
        if !self.initialized {
            *self = Self::seeded(frame.facing);
        }
        let dt = if dt.is_finite() && dt >= 0. { dt } else { 0. };
        self.output.aim = frame.facing;
        self.output.speed = frame.speed;
        self.air = None;
        let airborne =
            frame.move_flags & flags::FALLING != 0 && frame.move_flags & flags::SWIMMING == 0;
        self.output.airborne_dirs = if airborne {
            frame.move_flags & flags::ANY_MOVE
        } else {
            0
        };
        self.drive_heading(frame, frame.move_flags, airborne, dt)
    }

    fn drive_heading(
        &mut self,
        frame: BodyFacingFrame,
        mut word: u32,
        airborne: bool,
        dt: f32,
    ) -> &BodyFacingOutput {
        let swimming = word & flags::SWIMMING != 0;
        // Pinned gait::drive_body_heading; source easing and sign-fold helpers
        // already belong to menilla-assets and are shared without another copy.
        let moving = word & flags::ANY_MOVE != 0;
        let offset = if swimming {
            0.
        } else {
            strafe_body_offset(word)
        };
        let mut body_step = 0.;
        if swimming {
            self.output.body_yaw = frame.facing;
        } else if offset != 0. {
            self.output.body_yaw = ease_strafe_yaw(self.output.body_yaw, frame.facing, offset, dt);
        } else if moving || airborne {
            self.output.body_yaw = frame.facing;
        } else {
            let delta = wrap_pi(frame.facing - self.output.body_yaw);
            let mut step = (delta.abs() - std::f32::consts::FRAC_PI_2).max(0.);
            if !frame.steering {
                step += dt * frame.turn_rate * STATIONARY_CHASE_RATE;
            }
            body_step = step.min(delta.abs()).copysign(delta);
            self.output.body_yaw = wrap_pi(self.output.body_yaw + body_step);
        }
        if !swimming && !moving && !airborne {
            word &= !(flags::TURN_LEFT | flags::TURN_RIGHT);
            if body_step > 1e-5 {
                word |= flags::TURN_LEFT;
            } else if body_step < -1e-5 {
                word |= flags::TURN_RIGHT;
            }
        }
        self.output.flags = word;
        // body_pose::drive writes the counter-twist after the rendered heading.
        self.output.yaw_gap = wrap_pi(frame.facing - self.output.body_yaw);
        &self.output
    }
}

fn wrap_pi(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    PI - (PI - angle).rem_euclid(TAU)
}
