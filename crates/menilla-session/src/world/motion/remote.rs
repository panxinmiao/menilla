//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Source relay apply/ballistic/reconciliation math. The object's pose is canonical;
//! no second mutable copy is kept in RemoteMotion.
use super::relay::{PendingMove, RelayChain};
use super::{move_flags, ObjectPose};
use benilla_protocol::{JumpInfo, MoveSpeeds};
const GRAVITY: f32 = menilla_movement::GRAVITY;
const TERMINAL_VELOCITY: f32 = menilla_movement::TERMINAL_FALL_SPEED;
const RECONCILE_TOL_SQ: f32 = 7.716e-4;
const FACING_DEAD_ZONE: f32 = 9.5367e-7;

pub(super) fn wrap_pi(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    PI - (PI - angle).rem_euclid(TAU)
}
#[derive(Clone, Debug)]
pub(super) struct RemoteMotion {
    pub flags: u32,
    pub pitch: f32,
    pub speed: f32,
    pub vertical_velocity: f32,
    pub jump_xy_vel: [f32; 2],
    pub fall_start: Option<FallHeight>,
    pub pending: std::collections::VecDeque<PendingMove>,
    pub relay: RelayChain,
    pub last_apply_ms: f64,
    pub last_apply_pos: [f32; 3],
    pub fired_at_ms: Option<f64>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FallHeight {
    pub(super) world_z: f32,
    /// The transport's guid and the deck-local z.
    pub(super) aboard: Option<(u64, f32)>,
}

impl FallHeight {
    /// The start height an airborne status puts on its mover: the pose's height raised by the
    /// arc's drop over the status's fall time, `z + D(ms)` (`0x7c6490` → `0x7c5f30`, stored at
    /// `0x7c64b2`; the same at `0x61a7dc`), the launch speed and the cap the status's own. Aboard,
    /// the deck-local height rises by the same drop (`0x7c6900`).
    pub(super) fn airborne(
        position: [f32; 3],
        transport: Option<&benilla_protocol::TransportPose>,
        jump: Option<JumpInfo>,
        fall_time: u32,
        feather: bool,
    ) -> Self {
        let drop = fall_drop(jump.map_or(0.0, |j| j.zspeed), fall_time, feather);
        Self {
            world_z: position[2] + drop,
            aboard: transport.map(|t| (t.guid, t.pos.z + drop)),
        }
    }

    /// The drop from `self` down to `landing`. Aboard one transport at both ends it is the deck
    /// frame's, where a rider's `+0x7c` lives (`0x7c6900` re-seats it from the local pose), so a
    /// moving lift adds nothing. Otherwise it is the world's: a takeoff aboard reads the deck at
    /// takeoff, where the reference's leave (`0x7c6790`) maps `+0x7c` by the deck at the leave.
    fn drop_to(self, landing: Self) -> f32 {
        match (self.aboard, landing.aboard) {
            (Some((from, start)), Some((to, end))) if from == to => start - end,
            _ => self.world_z - landing.world_z,
        }
    }
}

pub(super) fn reconcile_lerp(
    mut pos: [f32; 3],
    predicted: [f32; 3],
    target: [f32; 3],
    swimming: bool,
    dt: f32,
    remaining_s: f32,
) -> [f32; 3] {
    let d = [
        predicted[0] - target[0],
        predicted[1] - target[1],
        predicted[2] - target[2],
    ];
    let dist_sq = d[0] * d[0] + d[1] * d[1] + if swimming { d[2] * d[2] } else { 0.0 };
    if dist_sq < RECONCILE_TOL_SQ {
        return pos;
    }
    let f = dt / (dt + remaining_s);
    for (p, t) in pos.iter_mut().zip(target) {
        *p += (t - *p) * f;
    }
    pos
}

pub(super) fn facing_lerp(orientation: f32, target: f32, dt: f32, remaining_s: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let mut d = (target - orientation) % TAU;
    if d > PI {
        d -= TAU;
    } else if d < -PI {
        d += TAU;
    }
    if d.abs() < FACING_DEAD_ZONE {
        return orientation;
    }
    orientation + d * (dt / (dt + remaining_s))
}

pub(super) fn jump_seed(jump: Option<JumpInfo>, fall_time: u32, feather: bool) -> (f32, [f32; 2]) {
    let terminal = if feather {
        menilla_movement::mover::FEATHER_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    };
    match jump {
        Some(j) => {
            let t = fall_time as f32 / 1000.0;
            let vertical = (-j.zspeed - GRAVITY * t).max(-terminal);
            (
                vertical,
                [j.cos_angle * j.xy_speed, j.sin_angle * j.xy_speed],
            )
        }
        None => (0.0, [0.0, 0.0]),
    }
}

pub(super) fn fall_drop(zspeed: f32, fall_time: u32, feather: bool) -> f32 {
    let terminal = if feather {
        menilla_movement::mover::FEATHER_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    };
    let t = fall_time as f32 * 0.001;
    // `fall_step` is up-positive: its mean times `t` is the rise, the drop's negative.
    let (_, mean) = menilla_movement::fall_step(-zspeed, t, terminal);
    -mean * t
}

pub(super) fn fall_arc_step(
    was_falling: bool,
    now_falling: bool,
    fall_start: Option<FallHeight>,
    packet: FallHeight,
) -> (Option<FallHeight>, Option<f32>) {
    match (was_falling, now_falling) {
        (false, true) => (Some(packet), None), // takeoff
        (true, true) => (Some(packet), None),  // still airborne: re-derived
        (true, false) => (None, fall_start.map(|start| start.drop_to(packet))), // landing edge
        (false, false) => (None, None),        // grounded
    }
}
impl RemoteMotion {
    pub(super) fn advance(
        &self,
        pose: ObjectPose,
        speeds: MoveSpeeds,
        dt: f32,
    ) -> ([f32; 3], f32, f32, f32) {
        // Airborne, the direction and turn flags are ignored.
        if self.flags & move_flags::FALLING != 0 {
            let mut pos = pose.position;
            pos[0] += self.jump_xy_vel[0] * dt;
            pos[1] += self.jump_xy_vel[1] * dt;
            // The local mover's own fall step. `SAFE_FALL` is inside the server-authored merge
            // mask, so this word is the one `0x7c5d23` tests.
            let terminal = if self.flags & move_flags::SAFE_FALL != 0 {
                menilla_movement::mover::FEATHER_TERMINAL_VELOCITY
            } else {
                TERMINAL_VELOCITY
            };
            let (vertical, mean_vy) =
                menilla_movement::fall_step(self.vertical_velocity, dt, terminal);
            pos[2] += mean_vy * dt;
            let speed = self.jump_xy_vel[0].hypot(self.jump_xy_vel[1]);
            return (pos, pose.orientation, vertical, speed);
        }

        // `TURN_LEFT` raises the facing.
        let mut turn = 0.0f32;
        if self.flags & move_flags::TURN_LEFT != 0 {
            turn += 1.0;
        }
        if self.flags & move_flags::TURN_RIGHT != 0 {
            turn -= 1.0;
        }
        let orientation = pose.orientation + turn * speeds.turn_rate * dt;

        // Swimming, the forward axis is pitched: `0x7c5880` writes `(cosY cosP, sinY cosP, sinP)`;
        // the strafe axis stays level.
        let swimming = self.flags & move_flags::SWIMMING != 0;
        let (hp, vp) = if swimming {
            (self.pitch.cos(), self.pitch.sin())
        } else {
            (1.0, 0.0)
        };
        let (fwd, left) = (
            [orientation.cos(), orientation.sin()],
            [-orientation.sin(), orientation.cos()],
        );
        let mut fwd_amt = 0.0f32;
        if self.flags & move_flags::FORWARD != 0 {
            fwd_amt += 1.0;
        }
        if self.flags & move_flags::BACKWARD != 0 {
            fwd_amt -= 1.0;
        }
        let mut left_amt = 0.0f32;
        if self.flags & move_flags::STRAFE_LEFT != 0 {
            left_amt += 1.0;
        }
        if self.flags & move_flags::STRAFE_RIGHT != 0 {
            left_amt -= 1.0;
        }
        let dx = fwd_amt * fwd[0] * hp + left_amt * left[0];
        let dy = fwd_amt * fwd[1] * hp + left_amt * left[1];
        let dz = fwd_amt * vp;

        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        // `GetCurrentSpeed` (`0x7c4c90`), shared with the local controller; its walk arm
        // (`0x7c4d11`) comes before the run arm (`0x7c4d1d`), so a walking backpedal is a walk.
        let base = super::current_speed(&speeds, self.flags);
        let mut pos = pose.position;
        let speed = if len > 1.0e-4 {
            let step = base * dt / len; // normalized
            pos[0] += dx * step;
            pos[1] += dy * step;
            pos[2] += dz * step;
            base
        } else {
            0.0
        };
        // A swimmer's vertical is in the pitched axis, not a persisted velocity.
        (pos, orientation, 0.0, speed)
    }
}
