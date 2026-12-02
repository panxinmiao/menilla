//! Pure source locomotion and jump/fall math, in yards, seconds and radians.
//! Hosts own input gates, clocks, collision, mutable arc state and events.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0

pub mod collision;
pub mod input;
pub mod liquid;
pub mod liquid_world;
pub mod room_column;
pub mod swim;
pub mod mover;
mod residency;
mod gather;
pub use gather::GatherReadiness;
mod velocity_project;
pub use collision::{BodyAudience, BodyGeometry, BodyMesh, BodyShape, BodyWorld, Capsule};
pub use parry3d::math::Vec3;
pub use residency::TerrainResidency;

pub const JUMP_SPEED: f32 = 7.955_547;
pub const GRAVITY: f32 = 19.291_105;
pub const TERMINAL_FALL_SPEED: f32 = 60.148_003;
pub const RUN_BACK_RATIO: f32 = 4.5 / 7.0;
pub const WALK_RATIO: f32 = 2.5 / 7.0;
pub const TURN_RATE: f32 = std::f32::consts::PI;
pub const TURN_RATE_MOVING: f32 = 0.75;
pub const FALL_FAR_DROP: f32 = 0.111_11;
pub const FALL_FAR_TIME: f32 = 0.5;
pub const STEP_SLOPE_RATIO: f32 = 1.849_399;
pub const STEP_SNAP_SLACK: f32 = 0.027_777_8;

#[derive(Clone, Copy, Debug, Default)]
pub struct LocomotionInput {
    pub facing: f32,
    pub forward: f32,
    pub strafe: f32,
    pub turn: f32,
    pub walking: bool,
    pub airborne: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocomotionStep {
    pub facing: f32,
    /// World X/Z direction times the gait/run-speed ratio. Yaw zero faces -Z.
    pub movement: [f32; 2],
}

pub fn wrap_yaw(yaw: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    // Preserve already-normalized setter values, including exact default zero.
    if yaw > -PI && yaw <= PI {
        yaw
    } else {
        PI - (PI - yaw).rem_euclid(TAU)
    }
}

fn normalized([x, z]: [f32; 2]) -> [f32; 2] {
    let len = (x * x + z * z).sqrt();
    if len > 1e-6 && len.is_finite() {
        [x / len, z / len]
    } else {
        [0., 0.]
    }
}

/// Fixed benilla controller order: turn first, rotate the local axes, normalize,
/// then select walking before backward speed. Input gates stay with the host.
pub fn locomotion_step(input: LocomotionInput, dt: f32) -> LocomotionStep {
    let mut facing = input.facing;
    let translating = input.forward != 0.0 || input.strafe != 0.0;
    if input.turn != 0.0 {
        let rate = TURN_RATE
            * if translating || input.airborne {
                TURN_RATE_MOVING
            } else {
                1.0
            };
        facing = wrap_yaw(facing + input.turn * rate * dt);
    }
    let (sin, cos) = facing.sin_cos();
    let ratio = if input.walking {
        WALK_RATIO
    } else if input.forward < 0.0 {
        RUN_BACK_RATIO
    } else {
        1.0
    };
    let [x, z] = normalized([
        -sin * input.forward + cos * input.strafe,
        -cos * input.forward + -sin * input.strafe,
    ]);
    LocomotionStep {
        facing,
        movement: [x * ratio, z * ratio],
    }
}

/// A standing jump may latch one later heading at the default min(walk, run)
/// speed. The host owns the one-shot latch and retains a moving launch's momentum.
pub fn air_nudge(direction: [f32; 2], run_speed: f32) -> [f32; 2] {
    let [x, z] = normalized(direction);
    let speed = run_speed * WALK_RATIO;
    [x * speed, z * speed]
}

/// Exact end velocity and mean velocity. Split a step at terminal speed rather
/// than clamping its mean, preserving the source's closed-form displacement.
pub fn fall_step(v0: f32, dt: f32, terminal: f32) -> (f32, f32) {
    let unclamped = v0 - GRAVITY * dt;
    if unclamped >= -terminal {
        return (unclamped, 0.5 * (v0 + unclamped));
    }
    if v0 <= -terminal {
        return (-terminal, -terminal);
    }
    let t_c = (v0 + terminal) / GRAVITY;
    let displacement = 0.5 * (v0 - terminal) * t_c - terminal * (dt - t_c);
    (-terminal, displacement / dt)
}

/// The host supplies the source airborne clock, which starts on the first
/// airborne frame. Jump arcs use the distance leg; step-off falls use time.
pub fn falling_far(launch_speed: f32, launch_y: f32, feet_y: f32, air_time: f32) -> bool {
    if launch_speed != 0.0 {
        feet_y <= launch_y - FALL_FAR_DROP
    } else {
        air_time >= FALL_FAR_TIME
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gait_priority_and_facing_precede_world_direction() {
        let back = LocomotionInput {
            forward: -1.,
            ..Default::default()
        };
        assert_eq!(locomotion_step(back, 0.).movement, [0., RUN_BACK_RATIO]);
        let step = locomotion_step(
            LocomotionInput {
                walking: true,
                ..back
            },
            0.,
        );
        assert_eq!(step.movement, [0., WALK_RATIO]);
        let step = locomotion_step(
            LocomotionInput {
                forward: 1.,
                turn: 1.,
                ..Default::default()
            },
            2. / 3.,
        );
        assert!((step.facing - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
        assert!((step.movement[0] + 1.).abs() < 1e-6);
        assert!(step.movement[1].abs() < 1e-6);
    }

    #[test]
    fn a_partial_terminal_step_accelerates_then_coasts_and_fall_modes_stay_distinct() {
        let (velocity, mean) = fall_step(-59., 0.2, TERMINAL_FALL_SPEED);
        assert_eq!(velocity, -TERMINAL_FALL_SPEED);
        assert!((mean - -59.977_203).abs() < 2e-5);
        assert!(falling_far(JUMP_SPEED, 10., 9.8, 0.));
        assert!(!falling_far(JUMP_SPEED, 10., 10., 1.));
        assert!(!falling_far(0., 10., 0., 0.49));
        assert!(falling_far(0., 10., 10., 0.5));
    }
}
