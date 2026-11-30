//! Fixed benilla player/mover.rs, with only backend query/state bindings replaced.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use crate::collision::{BodyHit, BodyWorld, Capsule};
use crate::{
    fall_step, Vec3, FALL_FAR_DROP, FALL_FAR_TIME, JUMP_SPEED, STEP_SLOPE_RATIO, STEP_SNAP_SLACK,
    TERMINAL_FALL_SPEED as TERMINAL_VELOCITY,
};
use std::time::Duration;
pub const CAPSULE_RADIUS: f32 = 1.0 / 3.0;
pub const CAPSULE_HEIGHT: f32 = 2.027_777_7;
pub const FEATHER_TERMINAL_VELOCITY: f32 = 7.0;
pub const FOOT_CONE_HEIGHT: f32 = CAPSULE_RADIUS * STEP_SLOPE_RATIO;
pub const GROUND_COS: f32 = 0.642_788;
pub const GROUND_PROBE: f32 = 0.2;
pub const HOVER_CLIMB_RATE: f32 = 7.0;
pub const HOVER_HEIGHT: f32 = 1.0;
pub const LAND_PROBE: f32 = 0.05;
pub const SKIN_WIDTH: f32 = 0.02;
pub const STEP_UP_HEIGHT: f32 = 1.0;
pub const STEP_UP_ADVANCE_PER_YARD: f32 = 1.191_753_6;
pub const WATER_WALK_PITCH_FLOOR: f32 = -0.645_771_8;
pub const WEDGE_MIN_FALL: f32 = 1.0;
pub const WEDGE_STALL_RATIO: f32 = 0.15;
pub const WEDGE_STILL_FRAMES: u8 = 3;
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MoveModes {
    pub rooted: bool,
    pub water_walking: bool,
    pub feather_fall: bool,
    pub hover: bool,
}
/// Cached ground classification for a stationary body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestingSupport {
    position: Vec3,
    ground: Option<u64>,
    publication: u64,
    stationary_base: Option<(u64, [f32; 2])>,
}

impl RestingSupport {
    /// The resting position and surface identity used by consumer replay fingerprints.
    pub const fn position_and_ground(&self) -> (Vec3, Option<u64>) {
        (self.position, self.ground)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MoverState {
    pub pos: Vec3,
    pub vel_y: f32,
    pub horiz_vel: Vec3,
    pub modes: MoveModes,
    pub mover_pitch: f32,
    pub swimming: bool,
    pub settling: bool,
    pub airborne_prev: bool,
    pub airborne_since: Option<f32>,
    pub rest: Option<RestingSupport>,
    pub steep_support: bool,
    pub wedged: bool,
    pub wedge_still: u8,
    pub launch_vz: f32,
    pub arc_dirs_set: bool,
    pub knock_arc: bool,
    pub jump_zspeed: f32,
    pub fall_start_y: f32,
    pub fall_far: bool,
}
#[derive(Clone, Copy, Debug)]
pub enum Sweep {
    Fall { drop: f32 },
    Swim,
    Walk,
}
pub(super) fn may_resolve(world: &BodyWorld, feet: Vec3, travel: Vec3, sweep: Sweep) -> bool {
    if let Some(origin) = world.source_origin() {
        let p = [origin[0] - feet.z, origin[1] - feet.x, feet.y];
        let d = [-travel.z, -travel.x, travel.y];
        let (lo, hi) = swept_coordinates(p, d, sweep);
        world.source_box_resident(lo, hi)
    } else {
        let (lo, hi) = swept_xz(feet, travel, sweep);
        world.terrain_resident(lo, hi)
    }
}

/// player/edge.rs swept_xy under the orthogonal WoW-to-Myth horizontal basis.
/// The query audience supplies residency independently of collision face holes.
pub fn swept_xz(feet: Vec3, travel: Vec3, sweep: Sweep) -> ([f32; 2], [f32; 2]) {
    swept_coordinates(
        [feet.x, feet.z, feet.y],
        [travel.x, travel.z, travel.y],
        sweep,
    )
}
fn swept_coordinates(p: [f32; 3], d: [f32; 3], sweep: Sweep) -> ([f32; 2], [f32; 2]) {
    const TAN_50: f32 = 1.191_753_6;
    const SKIN: f32 = 1.0 / 720.0;
    const MIN_TRAVEL: f32 = 1.0 / 1_048_576.0;
    let r = CAPSULE_RADIUS;
    let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let u = if dist < MIN_TRAVEL {
        [0.; 3]
    } else {
        [d[0] / dist, d[1] / dist, d[2] / dist]
    };
    let mut lo = [p[0] - r, p[1] - r];
    let mut hi = [p[0] + r, p[1] + r];
    let sweep_by = |lo: &mut [f32; 2], hi: &mut [f32; 2], m: [f32; 2]| {
        for i in 0..2 {
            lo[i] = lo[i].min(lo[i] + m[i]);
            hi[i] = hi[i].max(hi[i] + m[i]);
        }
    };
    let cover = |lo: &mut [f32; 2], hi: &mut [f32; 2], c: [f32; 2], w: f32| {
        for i in 0..2 {
            lo[i] = lo[i].min(c[i] - w);
            hi[i] = hi[i].max(c[i] + w);
        }
    };
    match sweep {
        Sweep::Fall { drop } => {
            sweep_by(&mut lo, &mut hi, [u[0] * dist, u[1] * dist]);
            let t = -TAN_50 * (u[2] * dist - drop);
            if t > 0. {
                for i in 0..2 {
                    lo[i] -= t;
                    hi[i] += t;
                }
            }
        }
        Sweep::Walk => {
            let g = (STEP_UP_HEIGHT * TAN_50).max(r + SKIN);
            sweep_by(&mut lo, &mut hi, [u[0] * (g + dist), u[1] * (g + dist)]);
            let half = dist * 0.5;
            cover(
                &mut lo,
                &mut hi,
                [p[0] + u[0] * half, p[1] + u[1] * half],
                r * std::f32::consts::SQRT_2 + half,
            );
        }
        Sweep::Swim => {
            let half = dist * 0.5;
            cover(
                &mut lo,
                &mut hi,
                [p[0] + u[0] * half, p[1] + u[1] * half],
                half + r * std::f32::consts::SQRT_2,
            );
        }
    }
    for i in 0..2 {
        lo[i] -= SKIN;
        hi[i] += SKIN;
    }
    (lo, hi)
}
/// The trace-mask arm `0x6315f0` as a predicate: the liquid surface [`step`] may stand on this
/// frame, or `None`. Its three gates, in the reference's order:
/// - `water_walking` (`0x631610`) ORs the two ADT liquid layers into the walk trace's class mask
///   (`0x63162e`), which is the whole of the flag: the surface is swept geometry at its raw Z.
/// - `!swimming` (`0x631617`): the swim trace takes the same layers as a bound above (`0x6320fe`),
///   so the grant does not eject a swimmer, who stands on the water once the depth compare ends
///   SWIMMING under `0.75·h − 1/36` (`0x6030c0`). Levitate still lands a swimmer on the water:
///   the hover grant jumps the body first (`0x61a620`), clearing SWIMMING.
/// - `mover_pitch` strictly above [`WATER_WALK_PITCH_FLOOR`] (`0x63161e`): aiming lower drops the
///   layers and sinks the body into the swim, the reference's way back into the water.
pub fn water_floor(
    water_walking: bool,
    swimming: bool,
    mover_pitch: f32,
    surface_y: Option<f32>,
) -> Option<f32> {
    (water_walking && !swimming && mover_pitch > WATER_WALK_PITCH_FLOOR)
        .then_some(surface_y)
        .flatten()
}

/// What [`step`] decided, for the move flags and the wire that follow it in `control`.
pub struct Outcome {
    /// The settle hold while the world streams in after a teleport: frozen, gravity off.
    pub held: bool,
    /// Supported and not rising this frame.
    pub grounded: bool,
    /// A jump took off this frame.
    pub jumped: bool,
    /// The take-off was a knockback's, which also sets [`Self::jumped`]; the wire answers it with
    /// `CMSG_MOVE_KNOCK_BACK_ACK` alone. `MSG_MOVE_JUMP`'s one emission site is the jump arm
    /// (`0x615ed1`), and vmangos flags a JUMP this fast as `CHEAT_TYPE_OVERSPEED_JUMP`, the jump
    /// check it does not exempt during a knockback (`MovementAnticheat.cpp:650`).
    pub knocked: bool,
    /// The standstill-jump air nudge fired, which re-seeds the frozen airborne direction flags.
    pub air_nudged: bool,
    /// The walkable floor's collider: the snap's hit when it ran, else the classify's. Standing on
    /// a transport's collider attaches the mover to its frame.
    pub ground: Option<u64>,
    /// The world query gate refused the step (`source player/edge`): nothing resolved, the speeds and
    /// the fall clock hold, and the frame's time is reported skipped (`0x634154` → `0x615ae0`).
    pub gated: bool,
}

/// Advance the player mover one frame, writing its position and velocities.
pub fn step(
    player: &mut MoverState,
    dt: f32,
    world: &BodyWorld,
    capsule: &Capsule,
    moving: bool,
    dir: Vec3,
    speed: f32,
    want_jump: bool,
    wire_jump: bool,
    knockback: Option<Vec3>,
    water_floor: Option<f32>,
    nudge_speed: f32,
) -> Outcome {
    let input_horiz = if moving {
        dir.normalize() * speed
    } else {
        Vec3::ZERO
    };
    let half_h = Vec3::Y * (CAPSULE_HEIGHT * 0.5);
    let mut center = player.pos + half_h;
    let cast = |from: Vec3, disp: Vec3| world.cast_mover(capsule, from, disp, SKIN_WIDTH);
    let probe_down = |c: Vec3, dist: f32| cast(c, Vec3::NEG_Y * dist);
    let terminal = if player.modes.feather_fall {
        FEATHER_TERMINAL_VELOCITY
    } else {
        TERMINAL_VELOCITY
    };

    // No direction or fall bit (`0x200f`): the substep loop resolves nothing (`0x634100`), so a
    // body standing where its last step left it neither collides, classifies nor starts a fall.
    // `SetPitch` aimed under the water-walk floor starts that fall itself (`0x7c6f70`).
    let dives = player.modes.water_walking
        && !player.swimming
        && player.mover_pitch <= WATER_WALK_PITCH_FLOOR;
    let idle = !player.settling
        && !moving
        && !want_jump
        && !wire_jump
        && knockback.is_none()
        && !player.airborne_prev
        && !dives;
    // A carrier can publish every tick on another part of the map. Reuse dry,
    // stationary support only when both capsules see the same resident layers.
    let dry_idle = idle
        && water_floor.is_none()
        && player.modes == MoveModes::default()
        && !player.swimming
        && !player.steep_support
        && !player.wedged
        && player.airborne_since.is_none()
        && player.vel_y == 0.
        && player.horiz_vel == Vec3::ZERO;
    if let Some(rest) = player.rest.filter(|rest| {
        idle && rest.position == player.pos
            && (rest.publication == world.publication()
                || (dry_idle
                    && rest.stationary_base.is_some_and(|base| {
                        world.stationary_support_base(capsule, center, SKIN_WIDTH) == Some(base)
                    })))
    }) {
        player.rest = Some(RestingSupport {
            publication: world.publication(),
            ..rest
        });
        player.vel_y = 0.0;
        player.horiz_vel = Vec3::ZERO;
        return Outcome {
            held: false,
            grounded: true,
            jumped: false,
            knocked: false,
            air_nudged: false,
            ground: rest.ground,
            gated: false,
        };
    }
    player.rest = None;

    // The world query gate for a body falling into the frame, whose mode at the substep loop is
    // FALLING: a refused query leaves it hanging before anything could land it, its speed and fall
    // clock kept. A knockback is a command ahead of the loop, so it is flown and gated below; the
    // settle hold and a root run no substep (`0x634100`). The air nudge is a command too
    // (`0x7c6afc`), so it shapes the box and takes effect in the hang.
    if player.airborne_prev && knockback.is_none() && !player.settling && !player.modes.rooted {
        let nudge = (moving && !player.arc_dirs_set).then(|| dir.normalize_or_zero() * nudge_speed);
        let (_, mean_vy) = fall_step(player.vel_y, dt, terminal);
        let sweep = Sweep::Fall {
            drop: -mean_vy * dt,
        };
        let horiz = nudge.unwrap_or(player.horiz_vel);
        if !may_resolve(world, player.pos, horiz * dt, sweep) {
            if nudge.is_some() {
                player.horiz_vel = horiz;
                player.arc_dirs_set = true;
            }
            return Outcome {
                held: false,
                grounded: false,
                jumped: false,
                knocked: false,
                air_nudged: nudge.is_some(),
                ground: None,
                gated: true,
            };
        }
    }

    // Airborne, the ground reach tightens to [`LAND_PROBE`] so the arc ends where the slide meets
    // the floor. A hovering body rests [`HOVER_HEIGHT`] up, so every ground reach grows by it.
    let hover_offset = if player.modes.hover {
        HOVER_HEIGHT
    } else {
        0.0
    };
    let base_reach = if player.airborne_since.is_some() {
        LAND_PROBE
    } else {
        GROUND_PROBE
    };
    let ground_reach = hover_offset + base_reach;
    let classify = probe_down(center, ground_reach);
    // Walkable by the face's own normal, the world record the settle reads (`0x636ecf`), never the
    // contact: a body resting on a stair's nosing touches its edge.
    let on_walkable = classify
        .as_ref()
        .is_some_and(|h| h.face_normal.y >= GROUND_COS);
    // Water walking makes the liquid surface ground (`0x63162e`). Liquid is queried here, not
    // swept, so the classify asks the plane too, or a water-walker reads airborne and coasts. The
    // reach includes the hover offset: the finalize probe (`0x636e45` → `0x632ba0` → `0x631e70`)
    // measures to the water, so hover rests a yard over it. Feet under the surface count too.
    let on_water = water_floor.is_some_and(|s| center.y - half_h.y - s <= ground_reach);
    let mut ground_entity = if on_walkable {
        classify.map(|h| h.entity)
    } else {
        None
    };
    // The settle hold after a teleport or login: the world streams in over several frames, so the
    // body is frozen with gravity off. The terrain streamer releases it on the destination's
    // residency, never on ground contact, which a flyer or a swimmer never makes.
    let held = player.settling;
    // Rooted, nothing moves the body: `SetRoot` (`0x7c7340`) clears FALLING (`0x7c6290`) and the
    // direction bits, so the dispatcher (`0x634040`) skips the fall integrator (`0x635b00`) and the
    // walk resolver returns on a step under `2^-20`. A root caught mid-air hangs until `ClearRoot`
    // (`0x7c7370`) starts the fall (`0x7c61c0`, which refuses while rooted, `0x7c61d6`).
    let anchored = !held && player.modes.rooted;
    // A body part-way up a foot cone stands: the straight-down probe sees only the riser it rides,
    // and the ride is re-certified every frame it continues.
    let on_floor =
        !held && (on_walkable || on_water || player.steep_support) && player.vel_y <= 0.0;

    // The wedge rest holds until real ground takes over or its support goes; its reach stays
    // [`LAND_PROBE`], plus the hover offset.
    if player.wedged
        && (on_floor || held || probe_down(center, LAND_PROBE + hover_offset).is_none())
    {
        player.wedged = false;
    }
    let grounded = on_floor || player.wedged;

    let mut jumped = false;
    let mut knocked = false;
    if held || anchored {
        // Frozen by the settle hold or the root: no gravity, no momentum. A knockback here is
        // dropped, not deferred, and `knocked` stays false so no ack goes out; the reference drops
        // one under root too (`0x615c71`), and vmangos sends none to a rooted unit.
        player.vel_y = 0.0;
        player.horiz_vel = Vec3::ZERO;
    } else if let Some(launch) = knockback {
        // The knockback: the server aims the jump and we fly it, both axes absolute in world XY
        // whatever the facing or keys; `MSG_MOVE_FALL_LAND` ends it, and with it vmangos's
        // knockback grace (`MovementAnticheat.cpp:698`). Hover refuses only the keyboard jump
        // (`0x7c623a`), and
        // vmangos's gate tests stun, root and a live spline, never FALLING (`Unit.cpp:10192`).
        player.vel_y = launch.y;
        player.launch_vz = launch.y;
        player.horiz_vel = Vec3::new(launch.x, 0.0, launch.z);
        player.wedged = false;
        player.steep_support = false;
        jumped = true;
        knocked = true;
        // The launch plants FORWARD in the direction nibble (`0x617a18`) whatever its speed, so
        // even a vertical knockback never steers, and `knock_arc` keeps FORWARD on the wire.
        player.arc_dirs_set = true;
        player.knock_arc = true;
    } else if grounded {
        player.vel_y = 0.0;
        // Hover refuses the keyboard jump silently, the first test in `CMovement::Jump`
        // (`0x7c623a`): the key's replay passes `Jump(1)` (`0x615eba`) and drops a refusal
        // (`0x615ec5`), so no `MSG_MOVE_JUMP` and no retry. `wire_jump` is `Jump(0)`, which skips
        // the test (`0x7c6236`), so a hover grant can launch the hovering body. The mount flourish
        // is diverted upstream in `control` (`0x60dea0`), so hover does not gate it.
        if (want_jump && !player.modes.hover) || wire_jump {
            player.vel_y = JUMP_SPEED;
            player.launch_vz = JUMP_SPEED;
            player.wedged = false;
            player.steep_support = false;
            jumped = true;
            // A moving jump is locked to its momentum; a standing one may steer once.
            player.arc_dirs_set = moving;
        }
    } else if !player.airborne_prev {
        // A step-off: `StartFalling(0)` launches at exactly 0, which the wire tail sends and the
        // FALLINGFAR legs split on; the nibble seeds from the keys.
        player.launch_vz = 0.0;
        player.arc_dirs_set = moving;
    }

    // The fall step runs on every airborne frame, the take-off's included: the reference evaluates
    // its arc in closed form from `t = 0` at `StartFalling`. Feather fall swaps only the terminal
    // speed (`0x7c5d20`). `vel_y` keeps the end-of-step speed that the next frame and the wire
    // read; `fall_mean_vy` is the exact rate to move at ([`fall_step`]).
    let mut fall_mean_vy = player.vel_y;
    // The speed the commands left, which a refused substep keeps.
    let vel_y_cmd = player.vel_y;
    if !held && !anchored && (jumped || !grounded) {
        let (end_vy, mean_vy) = fall_step(player.vel_y, dt, terminal);
        player.vel_y = end_vy;
        fall_mean_vy = mean_vy;
    }
    let mut air_nudged = false;
    // The `!anchored` terms keep a body rooted mid-jump stopped dead instead of coasting.
    if knocked {
        // The launch owns both axes: a knockback from standing is still `grounded` this frame, and
        // the walk arm would hand the horizontal back to the keys.
    } else if grounded && !anchored {
        player.horiz_vel = input_horiz;
    } else if !held && !anchored && moving && !player.arc_dirs_set {
        // Air control: one nudge for a jump taken standing, re-seeding the airborne direction
        // flags. The reference opens it only while the direction nibble (`+0x40 & 0xf`) is clear
        // (`0x7c6afc`, guarding the `arg = 1` openers of `0x7c5a20`/`0x7c5c20`); `nudge_speed` is
        // the live `min(walk, run)` (`0x7c4c90(1)`).
        player.horiz_vel = dir.normalize_or_zero() * nudge_speed;
        air_nudged = true;
        // The press sets the nibble, so there is no second steer.
        player.arc_dirs_set = true;
    }

    // The gate for a body that was not falling: a take-off, a step-off or a knockback enters the
    // substep loop FALLING, a walk with its direction bits; a still, grounded body runs none.
    let falling = jumped || !grounded;
    if !held && !anchored && (knocked || !player.airborne_prev) && (falling || moving) {
        let sweep = if falling {
            Sweep::Fall {
                drop: -fall_mean_vy * dt,
            }
        } else {
            Sweep::Walk
        };
        if !may_resolve(world, player.pos, player.horiz_vel * dt, sweep) {
            player.vel_y = vel_y_cmd;
            player.airborne_prev = falling;
            return Outcome {
                held: false,
                grounded: !falling,
                jumped,
                knocked,
                air_nudged,
                ground: if falling { None } else { ground_entity },
                gated: true,
            };
        }
    }

    let pre_move = center;
    if !held && !anchored && grounded && !jumped {
        let g = grounded_step(
            world,
            capsule,
            center,
            player.horiz_vel,
            Duration::from_secs_f32(dt),
            Support {
                rise: STEP_UP_HEIGHT,
                offset: hover_offset,
                water: water_floor,
                steep: player.steep_support,
            },
        );
        // Only this mover has a fall to elect, so it spends the no-floor drop (`pos.z -= achieved`
        // at `0x636e52`) and a ledge's first fall frame starts lower. A walk frame that went
        // nowhere writes the `stup` report (`source player/step_probe`).
        let resolved = g.center - Vec3::Y * g.unsupported.unwrap_or(0.0);
        center = resolved;
        player.steep_support = g.steep_support;
        if let Some(e) = g.ground {
            ground_entity = Some(e);
        }
    } else {
        let velocity = if held || anchored {
            Vec3::ZERO
        } else {
            player.horiz_vel + Vec3::Y * fall_mean_vy
        };
        center = airborne_step(
            world,
            capsule,
            center,
            velocity,
            Duration::from_secs_f32(dt),
        );
        player.steep_support = false;
    }
    // The wedge rest: falling, yet achieving under [`WEDGE_STALL_RATIO`] of gravity's intent for
    // [`WEDGE_STILL_FRAMES`] frames, is a capsule pinched between steep faces with no way down
    // (a tree trunk's funnel), so it lands there.
    if !held
        && !anchored
        && !grounded
        && !jumped
        && player.vel_y < -WEDGE_MIN_FALL
        && (pre_move.y - center.y) < -player.vel_y * dt * WEDGE_STALL_RATIO
    {
        player.wedge_still += 1;
        if player.wedge_still >= WEDGE_STILL_FRAMES {
            player.wedged = true;
            player.wedge_still = 0;
            player.vel_y = 0.0;
        }
    } else {
        player.wedge_still = 0;
    }
    // The detecting frame is grounded, so the landing (`MSG_MOVE_FALL_LAND`) goes out this frame.
    let mut grounded = grounded || player.wedged;

    // The water floor, after the slide: a body landing on water crosses more than [`LAND_PROBE`]
    // in a frame. Down is the reference's snap with its hover arm, `z − max(L − 1, 0)`
    // (`0x636e52`, `0x636e74`), yielding to a walkable collider, the nearer floor; up is the
    // rate-limited climb below (`0x636fa1`). The one push up is ours: the body may not end the
    // frame under the surface, which the reference's swept surface never lets it reach, and only
    // a body that is not rising is caught, so a hover launch under the waterline flies clear.
    // `SetPitch`'s standstill dive kick (`0x7c6f70`) is the idle gate's `dives`: the frame
    // resolves, and with the layers dropped the body sinks.
    let lift_from = center.y;
    if let Some(surface) = water_floor {
        let feet = center.y - half_h.y;
        let rest = surface + hover_offset;
        if feet < surface && player.vel_y <= 0.0 {
            center.y = surface + half_h.y;
            player.vel_y = 0.0;
            player.wedged = false;
            grounded = true;
        } else if !on_walkable && feet > rest && feet - surface <= ground_reach {
            center.y = rest + half_h.y;
            player.vel_y = 0.0;
            player.wedged = false;
            grounded = true;
        }
    }

    // The hover climb, the walk resolver's second pass (`0x636fa1`-`0x6370f1`), which a root's
    // early return skips too. The water is one more floor under it, nearest wins.
    if hover_offset > 0.0 && !held && !anchored {
        let solid = probe_down(center, HOVER_HEIGHT + CAPSULE_HEIGHT).map(|h| h.distance);
        let water = water_floor.map(|s| (center.y - half_h.y - s).max(0.0));
        if let Some(clearance) = [solid, water].into_iter().flatten().reduce(f32::min) {
            if clearance < HOVER_HEIGHT {
                center.y += (HOVER_HEIGHT - clearance).min(HOVER_CLIMB_RATE * dt);
                player.vel_y = player.vel_y.max(0.0); // climbing, not falling
            }
        }
    }
    // The water and hover lifts run on idle frames too, so a lifting body is not yet at rest.
    let lifted = center.y != lift_from;

    let previous_position = player.pos;
    player.pos = center - half_h;

    // The mover's own airborne record: a launch frame counts though the body still stands, or the
    // next frame reads as a fresh step-off and re-seeds the arc.
    player.airborne_prev = !held && !anchored && (jumped || !grounded);
    let ground = if grounded && !held {
        ground_entity
    } else {
        None
    };
    player.rest = (grounded && !held && !jumped && !lifted).then(|| RestingSupport {
        position: player.pos,
        ground,
        publication: world.publication(),
        stationary_base: (dry_idle && on_walkable && previous_position == player.pos)
            .then(|| world.stationary_support_base(capsule, center, SKIN_WIDTH))
            .flatten(),
    });
    Outcome {
        held,
        grounded,
        jumped,
        knocked,
        air_nudged,
        ground,
        gated: false,
    }
}

/// The body facts [`grounded_step`] cannot work out for itself, passed in by its caller.
#[derive(Clone, Copy)]
pub struct Support {
    /// The rise budget, the reference's `H` (`0x617430`), which also scales the certify reach:
    /// [`STEP_UP_HEIGHT`] for a player body, `source player/CREATURE_STEP_UP_HEIGHT` for a creature
    /// (`0x5fa550`'s false leg).
    pub rise: f32,
    /// How far above the floor the body rests: `source player/HOVER_HEIGHT` while hovering, else 0.
    pub offset: f32,
    /// The liquid floor this frame (Bevy Y), [`water_floor`]'s answer. Liquid is queried, not
    /// swept, so every ground question asks this plane as well as the sweep, where the reference's
    /// one masked trace sees both (`0x63162e`).
    pub water: Option<f32>,
    /// The support entering the frame is a certified steep contact, the reference's `0x4000000`,
    /// which opens the step-down's deep reach.
    pub steep: bool,
}

impl Default for Support {
    /// A player body on an ordinary frame.
    fn default() -> Self {
        Self {
            rise: STEP_UP_HEIGHT,
            offset: 0.0,
            water: None,
            steep: false,
        }
    }
}

/// What one [`grounded_step`] resolved.
pub struct GroundedStep {
    /// The resolved capsule centre.
    pub center: Vec3,
    /// The walkable floor's collider the snap settled onto; `None` keeps what the caller believed.
    pub ground: Option<u64>,
    /// The height (yd) this frame's pop or cone ride gained.
    pub climb: Option<f32>,
    /// On a certified steep contact, the reference's `0x4000000`: riding a cone up, or following a
    /// surface down off a ledge. The caller keeps it grounded until a walkable floor takes over.
    pub steep_support: bool,
    /// For the trace: the snap's reach and the `(distance, normal.y)` it found.
    pub snap: Option<(f32, Option<(f32, f32)>)>,
    /// The no-floor drop, when the snap found nothing and no ride is in progress; not in
    /// [`Self::center`]. The reference drops by it, then elects a fall (`0x636e52`), so only
    /// [`step`], which has a fall to elect, spends it. The open-loop creature and remote callers
    /// hold the server's pose instead, since spending it would ratchet them down through the world.
    pub unsupported: Option<f32>,
}

/// One grounded walk step against the world: step-up, slide, then the step-down snap. The
/// reference runs every mover through one controller (`0x616620`, whose local-player compare at
/// `0x6166a9` gates only a timing budget) and reads a grounded mover's Z off the surface
/// (`0x633840`, `0x6367b0`), so our mover, the remote dead-reckon and the creature path clamp all
/// walk through here; airborne and swimming frames do not.
pub fn grounded_step(
    world: &BodyWorld,
    capsule: &Capsule,
    center: Vec3,
    horiz_vel: Vec3,
    dt: std::time::Duration,
    support: Support,
) -> GroundedStep {
    let surface_offset = support.offset;
    let cast = |from: Vec3, disp: Vec3| world.cast_mover(capsule, from, disp, SKIN_WIDTH);
    let speed = horiz_vel.length();
    let attempt = if speed > 1.0e-6 {
        let travel = speed * dt.as_secs_f32();
        // The look-ahead is this frame's travel; the advance is the body's certify reach,
        // `rise · tan 50°`, or the travel when a long frame covers more.
        step_up(
            &cast,
            center,
            horiz_vel / speed,
            travel,
            travel.max(support.rise * STEP_UP_ADVANCE_PER_YARD),
            support.rise,
        )
    } else {
        StepAttempt {
            contact: None,
            verdict: StepVerdict::NoFace,
        }
    };
    // The regime (`0x631be0`, `0x635c00`): the reference's solid is a cone below
    // [`FOOT_CONE_HEIGHT`] and a box above it, so a certified obstacle whose blocking edge sits
    // inside the cone is ridden up the 61.6° skirt, and one above it pops. The certification is
    // the gate, since a wall's capsule contact also sits in the band; and the edge is measured,
    // not the certified rise, which grows with the advance.
    let ride_to = match (attempt.verdict, attempt.contact) {
        (StepVerdict::Commit { landed, .. }, Some((p, _)))
            if p.y - (center.y - CAPSULE_HEIGHT * 0.5) <= FOOT_CONE_HEIGHT =>
        {
            Some(landed.y)
        }
        _ => None,
    };
    // The pop is a rise in place, never a lunge: the reference's certify distance is only a sweep
    // length (`ebx` at `0x636193`, fed to `0x632ba0` alone), its walk resolver writes position
    // only relatively (`0x6367b0`-`0x637140`), and the certified arm rises `(0, 0, H)`
    // (`0x635d5b`) before `0x63694d` resumes the heading. The snap then reaches past the rise, as
    // the reference keeps `0x4000000` set until its settle has sized the probe (`0x636edf`).
    let popped = match attempt.verdict {
        StepVerdict::Commit { up, .. } if ride_to.is_none() => Some(up),
        _ => None,
    };
    let start = center + Vec3::Y * popped.unwrap_or(0.0);
    let mut rode = false;
    let out = world.slide_mover(capsule, start, horiz_vel, dt, |hit| {
        if let Some(ride) = walkable_ride_velocity(*hit.normal, *hit.velocity) {
            *hit.velocity = ride;
            return;
        }
        // The skirt, on a certified low edge only, up to the certification's landing height;
        // the snap takes back any overshoot.
        if ride_to.is_some_and(|ceiling| hit.position.y < ceiling) {
            if let Some(up) = foot_cone_ride(*hit.normal, *hit.velocity) {
                *hit.velocity = up;
                rode = true;
                return;
            }
        }
        if let Some(followed) = steep_contact_shear(*hit.normal, *hit.velocity) {
            *hit.velocity = followed;
        }
    });
    let mut slid = out.position;
    // The step-down snap, the reference's step-vs-fall election (`0x6367b0`): it reaches
    // `travel · slope + slack` below, plus `H` on a steep support (`0x636dfc`) or a pop, plus the
    // hover offset (`0x633e35`), and settles only onto a walkable floor. A deeper drop is a fall,
    // and a body at rest reaches only the slack, so it falls instead of being pulled down.
    let d = slid - start;
    let reach = d.x.hypot(d.z) * STEP_SLOPE_RATIO
        + STEP_SNAP_SLACK
        + if support.steep || popped.is_some() {
            support.rise
        } else {
            0.0
        }
        + surface_offset;
    let hit = cast(slid, Vec3::NEG_Y * reach);
    // The water is one more candidate within the same reach, flat, nearest wins, as in the
    // reference's one masked trace; with no entity it keeps the caller's support.
    let water = support.water.and_then(|s| {
        let d = slid.y - CAPSULE_HEIGHT * 0.5 - s;
        (d <= reach).then_some(d.max(0.0))
    });
    let floor = match (hit, water) {
        (Some(h), Some(w)) if w < h.distance => Some((w, 1.0, None)),
        // The face's own normal classifies the floor, as the settle reads the record (`0x636ecf`).
        (Some(h), _) => Some((h.distance, h.face_normal.y, Some(h.entity))),
        (None, Some(w)) => Some((w, 1.0, None)),
        (None, None) => None,
    };
    let snap = Some((reach, floor.map(|(d, n, _)| (d, n))));
    let mut ground = None;
    let mut steep_support = false;
    let mut unsupported = None;
    // A ride's height is earned. The reference's cone rests on the edge it climbs, but our capsule
    // hangs clear of a vertical riser and the snap would find the floor it is leaving, so mid-ride
    // only a floor above the ride's start may end it.
    let ride_rise = (slid.y - start.y).max(0.0);
    // The descent is capped at a cone's worth a frame, which the reference's finalize is not: it
    // descends the whole sweep before classifying (`0x636e45`-`0x636e52`), but its foot cone keeps
    // the skirt on the edge, so each sweep is short and the descent comes out at the cone's slope.
    // Our capsule hangs clear and would spend the whole drop at once; the cap ports the cone's
    // effect. A steep landing stays grounded with the steep bit set, as the reference's multipass
    // returns (`0x636f21`), and the deep reach keeps the ground in sight.
    let cone_reach = d.x.hypot(d.z) * STEP_SLOPE_RATIO + STEP_SNAP_SLACK;
    if let Some((distance, normal_y, entity)) = floor {
        let drop = (distance - surface_offset).max(0.0);
        let walkable = normal_y >= GROUND_COS;
        if !(rode && walkable && drop >= ride_rise) {
            slid.y -= drop.min(cone_reach);
            if drop > cone_reach {
                // Further down than a cone's worth but in sight: a step-down in progress, so stay
                // grounded with the deep reach open and finish it over the next frames.
                steep_support = true;
            } else if walkable {
                ground = entity;
            } else {
                // Support is earned by descending, not by touching: within reach alone would perch
                // a motionless body on a steep bank.
                steep_support = drop > STEP_SNAP_SLACK;
            }
        }
    } else if !rode {
        // Nothing in sight: the reference still descends the whole sweep, then elects a fall.
        // Measured here under the same cap, and spent only by a caller with a fall to elect; a
        // ride is exempt, since mid-ride the body hangs clear by design.
        unsupported = Some((reach - surface_offset).max(0.0).min(cone_reach));
    }
    GroundedStep {
        center: slid,
        climb: (rode || popped.is_some()).then_some(slid.y - center.y),
        // A ride or a pop that found no walkable floor is held up by the edge it climbs.
        steep_support: ((rode || popped.is_some()) && ground.is_none()) || steep_support,
        ground,
        snap,
        unsupported,
    }
}

/// One airborne step against the world: the arc's slide alone, with steep faces sheared
/// ([`steep_contact_shear`]); gravity owns the height and the next ground probe the landing.
/// Shared with the remote dead-reckon's arcs ([`crate::net::motion::remote`]).
pub fn airborne_step(
    world: &BodyWorld,
    capsule: &Capsule,
    center: Vec3,
    velocity: Vec3,
    dt: std::time::Duration,
) -> Vec3 {
    world
        .slide_mover(capsule, center, velocity, dt, |hit| {
            if let Some(followed) = steep_contact_shear(*hit.normal, *hit.velocity) {
                *hit.velocity = followed;
            }
        })
        .position
}

/// The overhang line, just below zero: an axis-aligned wall's normal has `y = ±0` by rounding, and
/// both signs must read as a wall.
const OVERHANG_EPS: f32 = -1.0e-4;

/// A face the mover meets side-on: too steep to stand on, not a ceiling.
fn is_steep_face(ny: f32) -> bool {
    (OVERHANG_EPS..GROUND_COS).contains(&ny)
}

/// The ride up a walkable slope: keep the horizontal velocity and set the vertical so the motion
/// lies in the plane. The reference's walk step is a horizontal distance (`0x6367b0`), so no
/// walkable slope slows or bends it, where a plane clip would cut it to `h·cos²θ`.
fn walkable_ride_velocity(n: Vec3, v: Vec3) -> Option<Vec3> {
    if n.y < GROUND_COS || v.dot(n) >= 0.0 {
        return None;
    }
    // `n.y ≥ cos 50°` keeps the division safe; a prior facet's vertical is replaced, not stacked.
    Some(Vec3::new(v.x, -(v.x * n.x + v.z * n.z) / n.y, v.z))
}

/// The foot cone's ride: the reference's solid is a box over a cone whose bevels rise
/// `radius · 1.8494` from the foot (`0x631440`), so a low edge meets the skirt and the slide runs
/// the body up it. The lift is `0x635c00`'s `1.8494 · cosθ · len`, the closing speed times the
/// slope, and it sets the vertical rather than adding to it. Whether the body may climb at all is
/// the caller's certification, since a tall wall's contact sits in the cone band too.
fn foot_cone_ride(n: Vec3, v: Vec3) -> Option<Vec3> {
    if !is_steep_face(n.y) {
        return None;
    }
    // Steepness bounds the horizontal part below by sin 50°, so the normalize is safe.
    let h = Vec3::new(n.x, 0.0, n.z).normalize();
    let into = -(v.x * h.x + v.z * h.z);
    if into <= 0.0 {
        return None;
    }
    Some(Vec3::new(v.x, into * STEP_SLOPE_RATIO, v.z))
}

/// The steep-contact response: a horizontal push-out, the descent untouched. The reference's
/// `0x635090` writes only an x/y push-out along the normal's horizontal part (the vertical is
/// zeroed at `0x635166`), which `0x635600` adds to `Δx`/`Δy` alone, so
/// `v' = v − (v·n)/|n_h|² · n_h`. No contact can add lift, and a fall along a steep face keeps its
/// full rate, sliding down it faster than an orthogonal clip would. [`is_steep_face`] bounds
/// `|n_h|` below by `sin 50°`, so the reference's degeneracy guard is not needed.
fn steep_contact_shear(n: Vec3, v: Vec3) -> Option<Vec3> {
    if !is_steep_face(n.y) {
        return None;
    }
    let vn = v.dot(n);
    // A contact the motion is leaving is not this response's business.
    if vn >= 0.0 {
        return None;
    }
    let h = Vec3::new(n.x, 0.0, n.z);
    Some(v - (vn / h.length_squared()) * h)
}

/// What one step-up attempt decided; `source player/step_probe` reads it back off each rung it tries.
#[derive(Clone, Copy, Debug)]
pub enum StepVerdict {
    /// Nothing steep and opposing within the look-ahead: not a step-up frame.
    NoFace,
    /// The rise found no headroom above the capsule.
    NoHeadroom,
    /// The settle probe found no floor at all under the advanced point.
    NoFloor { up: f32, fwd: f32 },
    /// The settle found a floor, but one too steep to stand on (`ny` under [`GROUND_COS`]).
    SteepFloor {
        up: f32,
        fwd: f32,
        dist: f32,
        ny: f32,
    },
    /// The maneuver gained no height (a graze, a too-tall wall, a pinch's gap floor): the plain
    /// slide keeps the frame.
    NetZero {
        up: f32,
        fwd: f32,
        dist: f32,
        ny: f32,
        dy: f32,
    },
    /// Certified: the obstacle can be cleared, by a ride or a pop of `up` ([`grounded_step`]).
    /// `landed` is the settle's floor a full advance downrange, for the trace only.
    Commit {
        landed: Vec3,
        up: f32,
        fwd: f32,
        dy: f32,
    },
}

impl std::fmt::Display for StepVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            StepVerdict::NoFace => write!(f, "no opposing face"),
            StepVerdict::NoHeadroom => write!(f, "up=0.00 NO-HEADROOM -> slide"),
            StepVerdict::NoFloor { up, fwd } => {
                write!(f, "up={up:.2} fwd={fwd:.2} down=miss NO-FLOOR -> slide")
            }
            StepVerdict::SteepFloor { up, fwd, dist, ny } => write!(
                f,
                "up={up:.2} fwd={fwd:.2} down=(d={dist:.2} ny={ny:+.2}) STEEP-FLOOR -> slide"
            ),
            StepVerdict::NetZero {
                up,
                fwd,
                dist,
                ny,
                dy,
            } => write!(
                f,
                "up={up:.2} fwd={fwd:.2} down=(d={dist:.2} ny={ny:+.2}) dy={dy:+.3} NET-ZERO -> slide"
            ),
            StepVerdict::Commit { up, fwd, dy, .. } => {
                write!(f, "up={up:.2} fwd={fwd:.2} dy={dy:+.3} -> COMMIT")
            }
        }
    }
}

/// One step-up attempt: the face that triggered it and the verdict.
pub struct StepAttempt {
    /// The face's contact point and authored normal; `None` when there was nothing to step.
    pub contact: Option<(Vec3, Vec3)>,
    pub verdict: StepVerdict,
}

/// The step-up certification, a standard kinematic-controller probe rather than the reference
/// resolver's: against a steep opposing face within `look`, rise by the free headroom (at most
/// `rise`), advance by `advance` along the input, and settle by the snap's reach onto a walkable
/// floor that is higher. A graze or a wall taller than `rise` lands no higher, and a pinch between
/// trunks only on steep faces, so none commits and the plain slide keeps the frame.
/// `source player/step_probe` sweeps `advance` to find where a step would clear.
pub fn step_up(
    cast: &impl Fn(Vec3, Vec3) -> Option<BodyHit>,
    center: Vec3,
    dir_h: Vec3,
    look: f32,
    advance: f32,
    rise: f32,
) -> StepAttempt {
    let none = |verdict| StepAttempt {
        contact: None,
        verdict,
    };
    // A steep face opposing the motion within `look`. The reference has no
    // incidence gate; a graze nets zero in the settle.
    let Some(ahead) = cast(center, dir_h * look) else {
        return none(StepVerdict::NoFace);
    };
    // The trigger reads the authored face normal (`0x6334e6`). Benilla 641f188a admits
    // outward-leaning risers (`0x63352b`) and rejects faces tilted down by over 50 degrees.
    let n = ahead.face_normal;
    if n.y >= GROUND_COS || n.y < -GROUND_COS || n.dot(dir_h) >= 0.0 {
        return none(StepVerdict::NoFace);
    }
    let at = |verdict| StepAttempt {
        contact: Some((ahead.point1, n)),
        verdict,
    };

    // Rise: the free headroom, at most `rise`.
    let up = cast(center, Vec3::Y * rise).map_or(rise, |h| h.distance);
    if up < 1e-3 {
        return at(StepVerdict::NoHeadroom);
    }
    // Advance: along the input dir, swept at the raised height.
    let raised = center + Vec3::Y * up;
    let fwd = cast(raised, dir_h * advance).map_or(advance, |h| h.distance);
    let over = raised + dir_h * fwd;
    // Settle: the rise undone plus the snap's reach, onto a walkable floor only.
    let reach = up + advance * STEP_SLOPE_RATIO + STEP_SNAP_SLACK;
    let Some(down) = cast(over, Vec3::NEG_Y * reach) else {
        return at(StepVerdict::NoFloor { up, fwd });
    };
    // The floor's class is the face's own normal, as the probe reads the world record's `n.z`
    // (`0x636592`), never the contact: settling on a stair's nosing touches an edge, whose contact
    // normal is a steep slant though the face under it is a tread.
    let (dist, ny) = (down.distance, down.face_normal.y);
    if ny < GROUND_COS {
        return at(StepVerdict::SteepFloor { up, fwd, dist, ny });
    }
    let landed = over + Vec3::NEG_Y * dist;
    let dy = landed.y - center.y;
    // Commit only a landing that gained height: a net-zero one belongs to the slide, whose
    // deflection is what sliding along a fence is.
    if dy <= 0.05 {
        return at(StepVerdict::NetZero {
            up,
            fwd,
            dist,
            ny,
            dy,
        });
    }
    at(StepVerdict::Commit {
        landed,
        up,
        fwd,
        dy,
    })
}

/// This frame's arc edges, read by the flag word and the wire stream.
pub struct ArcEdges {
    /// A first airborne frame or a fresh jump, a same-frame land and relaunch included.
    pub new_arc: bool,
    /// The arc landed this frame: send `MSG_MOVE_FALL_LAND`.
    pub landed: bool,
}

impl MoverState {
    /// A frame the world query gate refused (`source player/edge`): only the resolvers advance the fall
    /// clock (`+0x78`), so the arc's start moves on by `dt`, and the wire `fall_time` and the
    /// FALLINGFAR timer leg hold through the hang.
    pub fn skip_arc_time(&mut self, dt: f32) {
        if let Some(t0) = self.airborne_since.as_mut() {
            *t0 += dt;
        }
    }

    /// Advances the arc; call once per non-swim frame, after the mover wrote `pos` and `vel_y`.
    /// `launch_y` is the pre-step feet Y, the true takeoff height.
    ///
    /// A new arc (a first airborne frame, or any `jumped`, which the mover raises only when
    /// grounded) snapshots the fall clock, the launch speed (`StartFalling`'s `+0xa0`: the jump
    /// speed, or exactly 0 for a step-off's `StartFalling(0)`) and the launch height (`+0x7c`),
    /// and clears the far latch. The height is `launch_y`, not the post-step `pos.y` a tick
    /// higher, which would read a flat jump's descent as a far fall.
    ///
    /// FALLINGFAR (`0x633240`) splits on the launch speed: a jump latches [`FALL_FAR_DROP`] below
    /// its launch, a step-off after [`FALL_FAR_TIME`] airborne; only a landing clears it.
    pub fn advance_airborne_arc(
        &mut self,
        airborne: bool,
        jumped: bool,
        now: f32,
        launch_y: f32,
    ) -> ArcEdges {
        let was_airborne = self.airborne_since.is_some();
        let new_arc = airborne && (!was_airborne || jumped);
        if new_arc {
            self.airborne_since = Some(now);
            // `launch_vz`, not `vel_y`, which the mover has already moved one `g·dt` down. The
            // reference writes `+0xa0` once, in `StartFalling`, and the jump tail sends it all arc.
            self.jump_zspeed = if jumped { self.launch_vz } else { 0.0 };
            self.fall_start_y = launch_y;
            self.fall_far = false;
        } else if !airborne {
            self.airborne_since = None;
            // The reference's `StopFalling` edge: the arc's steer nibble and knockback go with it.
            self.arc_dirs_set = false;
            self.knock_arc = false;
        }
        if airborne {
            let far = if self.jump_zspeed != 0.0 {
                self.pos.y <= self.fall_start_y - FALL_FAR_DROP
            } else {
                self.airborne_since
                    .is_some_and(|t0| now - t0 >= FALL_FAR_TIME)
            };
            if far {
                self.fall_far = true;
            }
        }
        ArcEdges {
            new_arc,
            // A same-frame relaunch stays airborne and streams a JUMP. A root ends the arc in
            // mid-air (`SetRoot`'s `StopFalling`) with no land packet (`0x602df3 test ah,0x10`
            // before opcode `0xc9`), which would hand vmangos `Player::HandleFall` the whole fall
            // clock; the release is a fresh arc, `ClearRoot`'s `StartFalling(0)`.
            landed: !airborne && was_airborne && !self.modes.rooted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyAudience, BodyGeometry, BodyMesh, BodyShape};

    // The kerb fixture with upward treads and an authored riser.
    fn kerb(riser: [f32; 2]) -> BodyWorld {
        let profile = [(-2., 0.), (riser[0], 0.), (riser[1], 0.28), (3., 0.28)];
        let mut triangles = Vec::new();
        for pair in profile.windows(2) {
            let [(x0, y0), (x1, y1)] = [pair[0], pair[1]];
            let (a, b, c, d) = ([x0, y0, -3.], [x1, y1, -3.], [x1, y1, 3.], [x0, y0, 3.]);
            triangles.extend([[a, c, b], [a, d, c]]);
        }
        BodyWorld::new(&BodyGeometry {
            meshes: vec![BodyMesh {
                source_id: 0,
                audience: BodyAudience::Terrain,
                shape: BodyShape::Triangles(triangles.into()),
            }],
            resident: true,
            ..Default::default()
        })
        .unwrap()
    }

    fn walk_over_kerb(world: &BodyWorld) -> Vec3 {
        let capsule = Capsule::player();
        let mut center = Vec3::new(-1., CAPSULE_HEIGHT * 0.5, 0.);
        let mut support = Support::default();
        for _ in 0..30 {
            let result = grounded_step(
                world,
                &capsule,
                center,
                Vec3::X * 7.,
                Duration::from_secs_f32(1. / 60.),
                support,
            );
            center = result.center;
            support.steep = result.steep_support;
        }
        center
    }

    #[test]
    fn source_capsule_climbs_the_original_kerb_via_grounded_step_and_snap() {
        let center = walk_over_kerb(&kerb([0.29, 0.446]));
        assert!(
            center.x > 1.5,
            "the source kerb must not become an impassable wall"
        );
        assert!((center.y - CAPSULE_HEIGHT * 0.5 - 0.28).abs() < 0.03);
    }

    #[test]
    fn source_capsule_climbs_a_sill_whose_riser_leans_out() {
        // The Thelsamar inn's 0.28 yd riser has an up-normal component near -0.063.
        let center = walk_over_kerb(&kerb([0.29, 0.2723]));
        assert!(center.x > 1.5, "the body stalled at the sill: {center:?}");
        assert!((center.y - CAPSULE_HEIGHT * 0.5 - 0.28).abs() < 0.03);
    }

    #[test]
    fn an_authored_ceiling_blocks_the_full_capsule_and_the_arc_lands_again() {
        let mut geometry = BodyGeometry::flat_floor(10.);
        geometry.meshes.push(BodyMesh {
            source_id: 1,
            audience: BodyAudience::WmoWalk,
            shape: BodyShape::Triangles(
                vec![
                    [[-4., 2.2, -4.], [4., 2.2, -4.], [4., 2.2, 4.]],
                    [[-4., 2.2, -4.], [4., 2.2, 4.], [-4., 2.2, 4.]],
                ]
                .into(),
            ),
        });
        let world = BodyWorld::new(&geometry).unwrap();
        let capsule = Capsule::player();
        let mut player = MoverState::default();
        let mut peak = 0_f32;
        let mut landed = false;
        for frame in 0..90 {
            let launch_y = player.pos.y;
            let out = step(
                &mut player,
                1. / 60.,
                &world,
                &capsule,
                false,
                Vec3::ZERO,
                7.,
                frame == 0,
                false,
                None,
                None,
                2.5,
            );
            let edges = player.advance_airborne_arc(
                player.airborne_prev,
                out.jumped,
                frame as f32 / 60.,
                launch_y,
            );
            peak = peak.max(player.pos.y);
            landed |= edges.landed;
        }
        assert!(
            peak > 0.05 && peak < 0.2,
            "the head must meet the ceiling at actual capsule height"
        );
        assert!(landed);
        assert!(!player.airborne_prev);
    }

    #[test]
    fn an_incomplete_world_holds_the_existing_fall_and_its_clock() {
        let world = BodyWorld::new(&BodyGeometry::default()).unwrap();
        let capsule = Capsule::player();
        let mut player = MoverState {
            pos: Vec3::new(0., 10., 0.),
            vel_y: -2.,
            airborne_prev: true,
            airborne_since: Some(0.),
            ..Default::default()
        };
        for frame in 1..=30 {
            let out = step(
                &mut player,
                1. / 60.,
                &world,
                &capsule,
                false,
                Vec3::ZERO,
                7.,
                false,
                false,
                None,
                None,
                2.5,
            );
            assert!(out.gated);
            player.skip_arc_time(1. / 60.);
            let launch_y = player.pos.y;
            player.advance_airborne_arc(true, false, frame as f32 / 60., launch_y);
        }
        assert_eq!(player.pos.y, 10.);
        assert_eq!(player.vel_y, -2.);
        assert!(!player.fall_far);
    }

    #[test]
    fn an_idle_mover_rechecks_support_when_the_collider_id_is_reassigned() {
        let mut geometry = BodyGeometry::flat_floor(10.);
        let previous = BodyWorld::new(&geometry).unwrap();
        geometry.meshes[0].source_id = 1;
        geometry.meshes.push(BodyMesh {
            source_id: 0,
            audience: BodyAudience::WmoWalk,
            shape: BodyShape::Triangles(
                vec![[[20., 0., 20.], [20., 0., 22.], [22., 0., 20.]]].into(),
            ),
        });
        let current = BodyWorld::new(&geometry).unwrap();
        let capsule = Capsule::player();
        let mut player = MoverState {
            pos: Vec3::new(0.25, 0., 0.),
            ..Default::default()
        };
        let idle = |player: &mut MoverState, world: &BodyWorld| {
            step(
                player,
                1. / 60.,
                world,
                &capsule,
                false,
                Vec3::ZERO,
                7.,
                false,
                false,
                None,
                None,
                2.5,
            )
        };

        assert_eq!(idle(&mut player, &previous).ground, Some(0));
        assert!(player.rest.is_some());
        assert_eq!(idle(&mut player, &previous).ground, Some(0));
        let resting_position = player.pos;
        let base = std::sync::Arc::new(previous);
        let mut deck = BodyGeometry::flat_floor(2.).meshes.remove(0);
        deck.source_id = 3;
        let pin = crate::collision::PreparedBodyShape::for_mesh(&deck, None).unwrap();
        let carrier = |x: f32| {
            BodyWorld::with_positioned_appended(
                &base,
                std::slice::from_ref(&deck),
                std::slice::from_ref(&pin),
                &[Some(crate::collision::BodyPose {
                    translation: [x, 0., 0.],
                    rotation: [0., 0., 0., 1.],
                })],
            )
            .unwrap()
        };
        let far = carrier(80.);
        let parked = player.rest.unwrap();
        assert!(parked.stationary_base.is_some());
        assert_eq!(idle(&mut player, &far).ground, Some(0));
        assert_eq!(player.rest.unwrap().stationary_base, parked.stationary_base);
        assert_eq!(player.rest.unwrap().publication, far.publication());
        let mut hovering = player.clone();
        hovering.modes.hover = true;
        let mut reclassified = hovering.clone();
        reclassified.rest = None;
        idle(&mut reclassified, &base);
        idle(&mut hovering, &base);
        assert_eq!(hovering.pos, reclassified.pos);
        assert!(hovering.pos.y > resting_position.y);
        let alongside = carrier(0.);
        let mut oracle = player.clone();
        oracle.rest = None;
        assert_eq!(
            idle(&mut player, &alongside).ground,
            idle(&mut oracle, &alongside).ground
        );
        assert_eq!(player.rest.unwrap().publication, alongside.publication());
        assert!(player.rest.unwrap().stationary_base.is_none());
        assert_eq!(idle(&mut player, &far).ground, Some(0));
        assert_eq!(player.rest.unwrap().publication, far.publication());
        assert_eq!(idle(&mut player, &current).ground, Some(1));
        assert!(player.pos.distance(resting_position) < 1e-5);
        assert_eq!(idle(&mut player, &current).ground, Some(1));
    }

    #[test]
    fn source_tile_gate_checks_the_missing_neighbour_after_absolute_wow_rebase() {
        let mut geometry = BodyGeometry::flat_floor(10.);
        geometry.world_origin_wow = [-9064., -130.];
        geometry.terrain_tiles = Some(vec![[32, 48]]);
        let world = BodyWorld::new(&geometry).unwrap();
        assert!(may_resolve(&world, Vec3::ZERO, Vec3::ZERO, Sweep::Walk));
        assert!(!may_resolve(&world, Vec3::ZERO, Vec3::Z * 5., Sweep::Walk));
        geometry.terrain_tiles.as_mut().unwrap().push([32, 49]);
        let world = BodyWorld::new(&geometry).unwrap();
        assert!(may_resolve(&world, Vec3::ZERO, Vec3::Z * 5., Sweep::Walk));
    }
}
