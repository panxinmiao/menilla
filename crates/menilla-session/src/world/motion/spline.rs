//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Source server-authored spline kernels, in unconverted WoW coordinates.
use benilla_protocol::{CreateSpline, MonsterMoveFacing};
use std::time::{Duration, Instant};
/// A server-dictated path (`SMSG_MONSTER_MOVE`) in raw WoW coordinates, walked at constant speed
/// over `duration` from `start`; present only while the unit is on it.
#[derive(Debug, Clone)]
pub struct Spline {
    pub points: Vec<[f32; 3]>,
    pub start: Instant,
    pub duration: Duration,
    /// The server's spline id, echoed in `CMSG_MOVE_SPLINE_DONE` when the spline drives our own
    /// body; the server accepts only its newest id (vmangos `MovementHandler.cpp:807`).
    pub id: u32,
    /// The `FLYING` bit was clear: the 1.12 client zeroes the spline's Δz (`0x616cec`) and takes Z
    /// from the terrain, so [`ground_clamp_creatures`] re-grounds this unit. Flying keeps its Z.
    pub grounded: bool,
    /// `SPLINEFLAG_RUNMODE`: the 1.12 client's commit `0x7c6a50` passes it to
    /// `CMovement::SetRunMode` (`0x7c71c0`, from `0x7c6ac2`), so a spline without it sets
    /// `MOVEFLAG_WALK_MODE`. The client movement controller reads this for its own body.
    /// A creature's gait comes from [`Spline::speed`].
    pub run_mode: bool,
    /// The transport of a deck path (`SMSG_MONSTER_MOVE_TRANSPORT`), whose points are deck-local:
    /// sampled into the rider's [`crate::transport::TransportRider`] pose, never terrain-clamped.
    pub deck: Option<u64>,
    /// The packet's final facing, kept on the path as the setters `0x618840` (point), `0x618870`
    /// (target) and `0x6188a0` (angle) keep it on the spline once `0x6187a0` installs one, and
    /// resolved only where the path ends (`0x61a882`): the path writes its tangent until then.
    /// `None` leaves the last leg's direction. The server sets its own orientation there too
    /// (vmangos `MoveSpline.cpp:45-49`).
    pub final_facing: MonsterMoveFacing,
}

impl Spline {
    /// Average speed in yd/s (path length over duration). The creature animation driver uses it
    /// to pick Walk or Run.
    pub fn speed(&self) -> f32 {
        let length: f32 = self
            .points
            .windows(2)
            .map(|w| {
                let (dx, dy, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]);
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .sum();
        length / self.duration.as_secs_f32().max(1e-3)
    }

    /// Elapsed over duration, clamped to `0..=1`; the inspector's motion line reads it.
    pub fn elapsed_frac(&self) -> f32 {
        (Instant::now()
            .saturating_duration_since(self.start)
            .as_secs_f32()
            / self.duration.as_secs_f32().max(1e-3))
        .clamp(0.0, 1.0)
    }

    /// Raw-WoW position, facing (`None` when vertical) and pitch `asin(dz/len)` at `now`, at
    /// constant speed. Segments are located by chord length here in both modes; the reference
    /// uses the chord on a ground path only and a flying segment's Catmull-Rom length in 20 steps
    /// (`0x454320`, `0x453760`). The evaluator `0x4541b0` lerps a ground path and runs a uniform
    /// Catmull-Rom (`0x453580`) on a flying one.
    pub fn sample(&self, now: Instant) -> ([f32; 3], Option<f32>, f32) {
        let pts = self.points.as_slice();
        if pts.len() < 2 {
            return (pts.first().copied().unwrap_or([0.0; 3]), None, 0.0);
        }
        let seg = |a: [f32; 3], b: [f32; 3]| {
            let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
            (dx * dx + dy * dy + dz * dz).sqrt()
        };
        let lengths: Vec<f32> = pts.windows(2).map(|w| seg(w[0], w[1])).collect();
        let total: f32 = lengths.iter().sum();
        if total <= f32::EPSILON {
            return (pts[0], None, 0.0);
        }
        let frac = (now.saturating_duration_since(self.start).as_secs_f32()
            / self.duration.as_secs_f32().max(1e-3))
        .clamp(0.0, 1.0);
        let mut want = frac * total;
        for (i, &len) in lengths.iter().enumerate() {
            if want <= len || i + 1 == lengths.len() {
                let t = if len > f32::EPSILON {
                    (want / len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (pos, dir) = if self.grounded {
                    let (a, b) = (pts[i], pts[i + 1]);
                    let pos = [
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ];
                    let dir = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    (pos, dir)
                } else {
                    catmull_rom(pts, i, t)
                };
                let (dx, dy, dz) = (dir[0], dir[1], dir[2]);
                let facing = (dx * dx + dy * dy > 1e-6).then(|| dy.atan2(dx));
                let dlen = (dx * dx + dy * dy + dz * dz).sqrt();
                let pitch = if dlen > f32::EPSILON {
                    (dz / dlen).clamp(-1.0, 1.0).asin()
                } else {
                    0.0
                };
                return (pos, facing, pitch);
            }
            want -= len;
        }
        (*pts.last().unwrap(), None, 0.0)
    }

    /// The flying `(pitch, bank)` in radians (`0x7c5490`'s flying branch): pitch is the tangent's
    /// climb; bank is `2·sign(cross)·acos(t̂·d̂)` between the XY tangent and the XY direction to
    /// the point 1000 ms ahead (`0x7c5623`; 0 under the `2.384e-7` eps), snapped to ±π past ±π/2,
    /// unsmoothed. The lean direction (a left turn rolls left) is inferred: its use is untraced.
    pub fn flight_attitude(&self, now: Instant) -> (f32, f32) {
        let (pos, facing, pitch) = self.sample(now);
        let Some(f) = facing else {
            return (pitch, 0.0);
        };
        let (look, ..) = self.sample(now + Duration::from_millis(1000));
        let (dx, dy) = (look[0] - pos[0], look[1] - pos[1]);
        let dlen = (dx * dx + dy * dy).sqrt();
        if dlen <= 2.384e-7 {
            return (pitch, 0.0);
        }
        let (tx, ty) = (f.cos(), f.sin());
        let (ux, uy) = (dx / dlen, dy / dlen);
        let dot = (tx * ux + ty * uy).clamp(-1.0, 1.0);
        let cross = tx * uy - ty * ux;
        let theta = if cross < 0.0 { -dot.acos() } else { dot.acos() } * 2.0;
        let bank = if theta < -std::f32::consts::FRAC_PI_2 {
            -std::f32::consts::PI
        } else if theta >= std::f32::consts::FRAC_PI_2 {
            std::f32::consts::PI
        } else {
            theta
        };
        (pitch, bank)
    }
}

/// Uniform Catmull-Rom position and `d/du` tangent on `pts[i] → pts[i+1]` at `u ∈ [0,1]`, the
/// ends duplicated as the 1.12 client stores them (`0x601d30`, `0x601e66`), so the curve passes
/// every waypoint.
fn catmull_rom(pts: &[[f32; 3]], i: usize, u: f32) -> ([f32; 3], [f32; 3]) {
    let p0 = pts[i.saturating_sub(1)];
    let p1 = pts[i];
    let p2 = pts[i + 1];
    let p3 = pts[(i + 2).min(pts.len() - 1)];
    let (u2, u3) = (u * u, u * u * u);
    let mut pos = [0.0f32; 3];
    let mut dir = [0.0f32; 3];
    for a in 0..3 {
        // The standard uniform C-R basis: p(u) = ½·(2P₁ + (−P₀+P₂)u + (2P₀−5P₁+4P₂−P₃)u² +
        // (−P₀+3P₁−3P₂+P₃)u³); dir is its analytic d/du.
        let c1 = p2[a] - p0[a];
        let c2 = 2.0 * p0[a] - 5.0 * p1[a] + 4.0 * p2[a] - p3[a];
        let c3 = -p0[a] + 3.0 * p1[a] - 3.0 * p2[a] + p3[a];
        pos[a] = 0.5 * (2.0 * p1[a] + c1 * u + c2 * u2 + c3 * u3);
        dir[a] = 0.5 * (c1 + 2.0 * c2 * u + 3.0 * c3 * u2);
    }
    (pos, dir)
}

/// The [`Spline`] for one `SMSG_MONSTER_MOVE` along `path` (`[start, …, endpoint]`), or `None`
/// for a stop, a zero duration or a path under two points.
pub(super) fn monster_move_spline(
    path: Vec<[f32; 3]>,
    spline_id: u32,
    stop: bool,
    duration_ms: u32,
    flying: bool,
    run_mode: bool,
    final_facing: MonsterMoveFacing,
    deck: Option<u64>,
    now: Instant,
) -> Option<Spline> {
    if stop || duration_ms == 0 || path.len() < 2 {
        return None;
    }
    Some(Spline {
        points: path,
        start: now,
        duration: Duration::from_millis(u64::from(duration_ms)),
        id: spline_id,
        // `grounded` also picks the sampler (lerp or Catmull-Rom); the clamp skips a deck path on
        // `deck`.
        grounded: !flying,
        run_mode,
        deck,
        final_facing,
    })
}

/// A monster move's stop (type 1) 3 yd or more from where its unit stands, as the path the
/// reference runs it as: the squared distance against `[0x80c5bc]` = 9.0 (`0x6019be`), then one
/// leg from the unit to the stop point (`0x601aca`-`0x601b68`) at 4× the unit's run speed
/// (`[0x80306c]` at `0x601f49`), over `len / speed · 1000` ms, rounded and at least 1
/// (`0x601f9d`-`0x601fcc`). `None` for a nearer stop, which leaves the unit where it stands
/// (`0x6019df` → `0x618750`), and for a speed of 2^-20 or less (`[0x8026bc]` at `0x601f8c`).
pub(super) fn far_stop(from: [f32; 3], to: [f32; 3], run: f32) -> Option<(Vec<[f32; 3]>, u32)> {
    let d = [0, 1, 2].map(|i| f64::from(to[i]) - f64::from(from[i]));
    let squared = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
    if squared.is_nan() || squared < 9.0 {
        return None; // NaN included: `0x6019ca` reads it as near
    }
    let speed = f64::from(run) * 4.0;
    if speed.is_nan() || speed <= f64::from(2.0f32.powi(-20)) {
        return None;
    }
    // Stored as a float before the integer store (`0x601fac`-`0x601fb2`).
    let ms = ((squared.sqrt() / speed * 1000.0) as f32).round_ties_even();
    let duration = if ms <= 1.0 { 1 } else { ms as u32 };
    Some((vec![from, to], duration))
}

/// The [`Spline`] a unit is already riding in its create block, back-dated by
/// [`CreateSpline::time_passed_ms`]; `None` for a degenerate path, a zero duration, a finished
/// ride, or anything under `WOW_CREATE_SPLINE=off`.
pub(super) fn create_spline(spline: CreateSpline, now: Instant) -> Option<Spline> {
    if !create_spline_enabled() || ridden(&spline) {
        return None;
    }
    let passed = Duration::from_millis(u64::from(spline.time_passed_ms));
    Some(Spline {
        points: spline.path,
        // `checked_sub`: a spline older than the monotonic clock's origin would panic on `-`.
        start: now.checked_sub(passed).unwrap_or(now),
        duration: Duration::from_millis(u64::from(spline.duration_ms)),
        id: spline.id,
        grounded: !spline.flying,
        run_mode: spline.run_mode,
        // The create block's spline tail names no transport; its path is in world coordinates.
        deck: None,
        final_facing: spline.facing,
    })
}

/// A create's path with nothing left to ride: a finished ride, a zero duration or a lone point.
fn ridden(spline: &CreateSpline) -> bool {
    spline.duration_ms == 0 || spline.path.len() < 2 || spline.time_passed_ms >= spline.duration_ms
}

/// Where a create's ridden path ([`create_spline`] declines it) ends: the reference installs any
/// path the block carries (`0x619371` → `0x619387`), whose next tick finds it at its end
/// (`0x7c5490`, u = 1), stops the mover (`0x61a863`), places it at the last point from 3 yd
/// (`0x61a874` → [`snap_from_three_yards`]) and writes the end facing (`0x61a882`-`0x61a8db`).
/// The last point, and the heading the follower leaves there (its tangent, `0x7c5490`), which a
/// found final facing overrides. `None` for a path still being ridden, an empty one, and every
/// path under `WOW_CREATE_SPLINE=off`, a lever that drops the path whole.
pub(super) fn ridden_create_path(
    spline: &CreateSpline,
    now: Instant,
) -> Option<([f32; 3], Option<f32>)> {
    if !create_spline_enabled() || !ridden(spline) || spline.path.is_empty() {
        return None;
    }
    let path = Spline {
        points: spline.path.clone(),
        start: now,
        duration: Duration::ZERO,
        id: spline.id,
        grounded: !spline.flying,
        run_mode: spline.run_mode,
        deck: None,
        final_facing: spline.facing,
    };
    let (end, leg, _) = path.sample(now + Duration::from_secs(1));
    Some((end, leg))
}

/// `0x616d60`: `point` replaces `at` when it lies 3 yd or more off, NaN included; a nearer one
/// leaves `at`.
pub(super) fn snap_from_three_yards(at: [f32; 3], point: [f32; 3]) -> [f32; 3] {
    let d = [0, 1, 2].map(|i| f64::from(point[i]) - f64::from(at[i]));
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 9.0 {
        at
    } else {
        point
    }
}

/// `WOW_CREATE_SPLINE=off` drops every create-block spline, freezing a unit at first sight until
/// its next `SMSG_MONSTER_MOVE`: an A/B lever for [`create_spline`].
fn create_spline_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var("WOW_CREATE_SPLINE").is_ok_and(|v| matches!(v.as_str(), "off" | "0"))
    })
}
