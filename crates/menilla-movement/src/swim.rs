//! Fixed benilla 03b99f4 player/swim.rs and controller.rs, backend bindings only.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Hosts supply source liquid ownership, actual input/clock and commit outcomes.
use crate::{
    BodyWorld, Capsule, Vec3,
    mover::{
        self, CAPSULE_HEIGHT, GROUND_COS, GROUND_PROBE, MoverState, Outcome, SKIN_WIDTH, Sweep,
    },
};
use std::time::Duration;
pub const SWIM_SPEED: f32 = 4.722_222;
pub const SWIM_BACK_SPEED: f32 = 2.5;
pub const SWIM_JUMP_SPEED: f32 = 9.096_748;
#[derive(Clone, Copy, Debug)]
pub struct SwimSpeeds {
    pub forward: f32,
    pub backward: f32,
}
impl Default for SwimSpeeds {
    fn default() -> Self {
        Self {
            forward: SWIM_SPEED,
            backward: SWIM_BACK_SPEED,
        }
    }
}
pub const PITCH_CLAMP: f32 = 89. * std::f32::consts::PI / 180.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Control {
    pub mouse_pitch: Option<f32>,
    pub right_mouse: bool,
    pub pitch_up: bool,
    pub pitch_down: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SwimState {
    pub pitch_keys: Option<bool>,
    pub pitch_latch: bool,
    pub pitch: f32,
    pub stroke_speed: f32,
    pub liquid_surface: Option<f32>,
}
pub fn enter_depth(height: f32) -> f32 {
    0.75 * height
}
pub fn exit_depth(height: f32) -> f32 {
    enter_depth(height) - 1. / 36.
}
pub fn update_swimming(
    player: &mut MoverState,
    state: &mut SwimState,
    surface: Option<f32>,
    height: f32,
    now: f32,
) -> bool {
    let was = player.swimming;
    player.swimming = surface.is_some_and(|surface| {
        let depth = surface - player.pos.y;
        if was {
            depth >= exit_depth(height)
        } else {
            let hop_blocked = player.vel_y > 0.
                && player
                    .airborne_since
                    .is_some_and(|t0| now - t0 < player.jump_zspeed / (2. * crate::GRAVITY));
            depth > enter_depth(height) && !hop_blocked
        }
    });
    if was && !player.swimming {
        player.mover_pitch = 0.;
        state.pitch_keys = None;
    }
    player.swimming
}
pub fn pitch_emitter(state: &mut SwimState, control: Control, may_turn: bool, swimming: bool) {
    if !may_turn {
        if std::mem::take(&mut state.pitch_latch) && swimming {
            state.pitch_keys = None;
        }
        return;
    }
    if !swimming || control.right_mouse {
        return;
    }
    match (i32::from(control.pitch_up) - i32::from(control.pitch_down)).signum() {
        0 => {
            if std::mem::take(&mut state.pitch_latch) {
                state.pitch_keys = None;
            }
        }
        sign if !state.pitch_latch => {
            state.pitch_keys = Some(sign > 0);
            state.pitch_latch = true;
        }
        _ => {}
    }
}
pub fn integrate_pitch_keys(
    player: &mut MoverState,
    state: &SwimState,
    turn_rate: f32,
    moving: bool,
    dt: f32,
) {
    if let Some(up) = state.pitch_keys {
        let rate = turn_rate * if moving { 0.75 } else { 1. };
        let step = if up { rate } else { -rate } * dt;
        player.mover_pitch = (player.mover_pitch + step)
            .clamp(-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2);
    }
}
pub fn hand_off_pitch(player: &mut MoverState, state: &mut SwimState, aim: f32) {
    player.mover_pitch = aim.clamp(-PITCH_CLAMP, PITCH_CLAMP);
    state.pitch_keys = None;
    state.pitch_latch = false;
}
fn outcome(grounded: bool, jumped: bool, gated: bool) -> Outcome {
    Outcome {
        held: false,
        grounded,
        jumped,
        knocked: false,
        air_nudged: false,
        ground: None,
        gated,
    }
}
pub fn breach_step(
    player: &mut MoverState,
    dt: f32,
    world: &BodyWorld,
    capsule: &Capsule,
) -> Outcome {
    player.vel_y = SWIM_JUMP_SPEED;
    player.launch_vz = SWIM_JUMP_SPEED;
    player.arc_dirs_set = player.horiz_vel.length_squared() > 0.;
    player.knock_arc = false;
    let sweep = Sweep::Fall {
        drop: -player.vel_y * dt,
    };
    player.airborne_prev = true;
    if !mover::may_resolve(world, player.pos, player.horiz_vel * dt, sweep) {
        return outcome(false, true, true);
    }
    let half = Vec3::Y * (CAPSULE_HEIGHT * 0.5);
    let out = world.slide_mover(
        capsule,
        player.pos + half,
        player.horiz_vel + Vec3::Y * player.vel_y,
        Duration::from_secs_f32(dt),
        |_| {},
    );
    player.pos = out.position - half;
    outcome(false, true, false)
}
fn cap_redirect(input: Vec3, cap: f32, heading: Vec3) -> (Vec3, Option<f32>) {
    if input.y <= 0. || input.y <= cap {
        return (input, None);
    }
    let speed = input.length();
    // At the pitch clamp cos(π/2) rounds slightly negative in f32.
    let level = Vec3::new(input.x, 0., input.z);
    let level = if level.length() > speed * 1.0e-4 {
        level.normalize()
    } else {
        heading
    };
    let level_speed = (speed * speed - cap * cap).max(0.).sqrt();
    (
        level * level_speed + Vec3::Y * cap,
        Some(cap.atan2(level_speed)),
    )
}
pub fn drive_step(
    player: &mut MoverState,
    state: &mut SwimState,
    dt: f32,
    world: &BodyWorld,
    capsule: &Capsule,
    surface: Option<f32>,
    height: f32,
    basis: (Vec3, Vec3),
    amounts: (f32, f32),
    speeds: SwimSpeeds,
    surface_at: impl Fn(Vec3) -> Option<f32>,
) -> Outcome {
    let (sp, cp) = player.mover_pitch.sin_cos();
    let direction =
        ((basis.0 * cp + Vec3::Y * sp) * amounts.0 + basis.1 * amounts.1).normalize_or_zero();
    let speed = if amounts.0 < 0. {
        speeds.backward.min(speeds.forward)
    } else {
        speeds.forward
    };
    state.stroke_speed = if direction == Vec3::ZERO { 0. } else { speed };
    state.pitch = player.mover_pitch;
    let stroke = direction * speed;
    if stroke != Vec3::ZERO && !mover::may_resolve(world, player.pos, stroke * dt, Sweep::Swim) {
        player.vel_y = 0.;
        player.airborne_prev = false;
        return outcome(false, false, true);
    }
    let half = Vec3::Y * (CAPSULE_HEIGHT * 0.5);
    let center = player.pos + half;
    let rest_line = surface.unwrap_or(player.pos.y);
    let cap = if dt > 0. {
        ((rest_line - enter_depth(height) - player.pos.y) / dt).max(0.)
    } else {
        f32::INFINITY
    };
    let heading = (basis.0 * amounts.0 + basis.1 * amounts.1).normalize_or_zero();
    let (velocity, pitch) = cap_redirect(stroke, cap, heading);
    let out = world.slide_mover(
        capsule,
        center,
        velocity,
        Duration::from_secs_f32(dt),
        |_| {},
    );
    let mut center = out.position;
    if stroke != Vec3::ZERO {
        if let Some(current) = surface_at(center - half) {
            let excess = (center.y - half.y - (current - enter_depth(height))).max(0.);
            if excess > 0. {
                let drop = world
                    .cast_mover(capsule, center, Vec3::NEG_Y * excess, SKIN_WIDTH)
                    .map_or(excess, |hit| hit.distance.min(excess));
                center.y -= drop;
            }
        }
    }
    player.pos = center - half;
    player.vel_y = 0.;
    player.horiz_vel = Vec3::new(velocity.x, 0., velocity.z);
    player.airborne_prev = false;
    player.rest = None;
    if let Some(pitch) = pitch {
        state.pitch = pitch;
    }
    let grounded = world
        .cast_mover(capsule, center, Vec3::NEG_Y * GROUND_PROBE, SKIN_WIDTH)
        .is_some_and(|hit| hit.normal1.y >= GROUND_COS);
    outcome(grounded, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_hysteresis_stops_pitch_but_opposite_keys_wait_for_zero() {
        let mut player = MoverState::default();
        let mut state = SwimState::default();
        assert!(!update_swimming(
            &mut player,
            &mut state,
            Some(enter_depth(CAPSULE_HEIGHT)),
            CAPSULE_HEIGHT,
            0.
        ));
        assert!(update_swimming(
            &mut player,
            &mut state,
            Some(enter_depth(CAPSULE_HEIGHT) + 0.01),
            CAPSULE_HEIGHT,
            0.
        ));
        pitch_emitter(
            &mut state,
            Control {
                pitch_up: true,
                ..Default::default()
            },
            true,
            true,
        );
        pitch_emitter(
            &mut state,
            Control {
                pitch_down: true,
                ..Default::default()
            },
            true,
            true,
        );
        assert_eq!(state.pitch_keys, Some(true));
        pitch_emitter(&mut state, Control::default(), true, true);
        pitch_emitter(
            &mut state,
            Control {
                pitch_down: true,
                ..Default::default()
            },
            true,
            true,
        );
        assert_eq!(state.pitch_keys, Some(false));
        assert!(update_swimming(
            &mut player,
            &mut state,
            Some(exit_depth(CAPSULE_HEIGHT) + 0.001),
            CAPSULE_HEIGHT,
            0.
        ));
        player.mover_pitch = 0.4;
        assert!(!update_swimming(
            &mut player,
            &mut state,
            Some(exit_depth(CAPSULE_HEIGHT) - 0.001),
            CAPSULE_HEIGHT,
            0.
        ));
        assert_eq!(player.mover_pitch, 0.);
        assert_eq!(state.pitch_keys, None);
    }

    #[test]
    fn capped_stroke_keeps_full_speed_idle_depth_and_breach_seed() {
        let world = BodyWorld::new(&crate::BodyGeometry::flat_floor(100.)).unwrap();
        let capsule = Capsule::player();
        let mut player = MoverState {
            pos: Vec3::new(0., 5. - enter_depth(CAPSULE_HEIGHT), 0.),
            mover_pitch: std::f32::consts::FRAC_PI_2,
            swimming: true,
            ..Default::default()
        };
        let mut state = SwimState::default();
        let before = player.pos;
        let dt = 1. / 60.;
        let out = drive_step(
            &mut player,
            &mut state,
            dt,
            &world,
            &capsule,
            Some(5.),
            CAPSULE_HEIGHT,
            (Vec3::NEG_Z, Vec3::X),
            (1., 0.),
            SwimSpeeds::default(),
            |_| Some(5.),
        );
        assert!(!out.gated);
        assert!((player.pos.y - before.y).abs() < 1e-5);
        assert!((player.pos - before - Vec3::NEG_Z * SWIM_SPEED * dt).length() < 1e-5);
        assert_eq!(state.pitch, 0.);
        let before = player.pos;
        drive_step(
            &mut player,
            &mut state,
            dt,
            &world,
            &capsule,
            Some(5.),
            CAPSULE_HEIGHT,
            (Vec3::NEG_Z, Vec3::X),
            (0., 0.),
            SwimSpeeds::default(),
            |_| Some(5.),
        );
        assert_eq!(player.pos, before);
        player.swimming = false;
        let out = breach_step(&mut player, dt, &world, &capsule);
        assert!(out.jumped);
        assert_eq!(player.vel_y, SWIM_JUMP_SPEED);
        assert!((player.pos.y - before.y - SWIM_JUMP_SPEED * dt).abs() < 1e-5);
    }
}
