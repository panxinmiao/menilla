//! The precip simulation: the drop and patter records, the packet delay line, the ground height
//! cache and the per-kind frame.

use std::collections::HashMap;

use super::*;

/// One falling particle, in Bevy world space (y up).
pub(super) struct Drop {
    pub(super) pos: Vec3,
    pub(super) vel: Vec3,
    /// Ground height (Bevy y) of the drop's current grid cell, re-sampled on each new cell; the
    /// drop dies and may patter there. The reference instead bakes the death once at birth, where
    /// the velocity ray meets the grid (`0x675174` rain, `0x677c2f` snow, both `0x67cb60`).
    pub(super) land_y: f32,
    /// The grid cell `land_y` was sampled for.
    pub(super) cell: (i32, i32),
    /// Seconds since visible, the reference's `t − f1`; a late-replayed record starts at its lag.
    pub(super) age: f32,
}

/// A recorded drop: replays at `at` (`baseTime` plus its record offset) once its packet seals.
struct Pending {
    at: f32,
    drop: Drop,
}

/// One drop packet (`Packet<Drop>`): `baseTime = now + 6144/rate`, stamped at open only
/// (`0x67598c`), is when the batch replays. On the shader leg it draws only from a buffer baked
/// at close (`0x6752b0`, called only from `0x675a97`). A sparse first packet stamps ~100 s out
/// and still replays: the 60 s guard (`0x80ff6c`) bounds the replay span, not the delay.
struct Packet {
    /// The eye at open, set once (`0x678598`, from `0xc7cf20`); [`RETIRE_DIST`] measures from it.
    anchor: Vec3,
    /// `buildTime`, when the packet opened; record offsets are relative to it.
    opened: f32,
    /// `baseTime`, `opened + 6144/rate` at open: the instant replay starts.
    visible_at: f32,
    records: Vec<Pending>,
    /// Records ever pushed; `records` drains on activation, the cap counts this.
    count: u32,
}

/// One ground splash: a camera-facing triangle animated across the 4×4 splash atlas.
pub(super) struct Patter {
    pub(super) pos: Vec3,
    pub(super) age: f32,
    /// Atlas row (0..4 splash variants).
    pub(super) variant: u8,
}

/// One kind's falling and ground layers; its geometry rides the shared effect stream.
#[derive(Default)]
pub(super) struct Pool {
    /// Active drops: falling, drawn, landing.
    pub(super) drops: Vec<Drop>,
    /// The open packet, recording; it draws nothing.
    open: Option<Packet>,
    /// Sealed packets, replaying or waiting for their `baseTime`.
    sealed: Vec<Packet>,
    pub(super) patters: Vec<Patter>,
}

impl Pool {
    /// Records still in the pipeline, open and sealed: the state log's pipe count.
    pub(super) fn pending_len(&self) -> usize {
        self.open.as_ref().map_or(0, |p| p.records.len())
            + self.sealed.iter().map(|p| p.records.len()).sum::<usize>()
    }

    /// Seals the open packet when full, `P/6144` old or past `baseTime` (`0x675a6d`), opens one at
    /// the live rate, and returns its free space and the replay instant of a record made now.
    fn open_for(&mut self, now: f32, rate: f32, close_age: f32, cam: Vec3) -> (usize, f32) {
        if let Some(pk) = &self.open {
            if pk.count >= PACKET_CAP as u32 || now - pk.opened >= close_age || now >= pk.visible_at
            {
                self.seal();
            }
        }
        let pk = self.open.get_or_insert_with(|| Packet {
            anchor: cam,
            opened: now,
            visible_at: now + PACKET_CAP as f32 / rate.max(1.0),
            records: Vec::new(),
            count: 0,
        });
        (
            PACKET_CAP - pk.count as usize,
            pk.visible_at + (now - pk.opened),
        )
    }

    fn seal(&mut self) {
        if let Some(pk) = self.open.take() {
            if !pk.records.is_empty() {
                self.sealed.push(pk);
            }
        }
    }

    /// The type-change cut (`0x67be40`): the open packet is discarded unbaked (`0x6756b2`) and
    /// every sealed one not yet replaying is unlinked (`0x67575a`); replaying ones finish.
    pub(super) fn cut(&mut self, now: f32) {
        self.open = None;
        self.sealed.retain(|p| now > p.visible_at);
    }

    /// The anchor cull ([`RETIRE_DIST`]), run before emission like the active-list walk
    /// (`0x677ff0`): sealed packets by their anchor in 3-D, active drops by their own distance
    /// ([`RETIRE_DROP_SLACK`]). The open packet is not in that list. A discard: no patter is left.
    pub(super) fn retire_far(&mut self, cam: Vec3, kind: WeatherKind) {
        let anchor_r2 = RETIRE_DIST * RETIRE_DIST;
        self.sealed
            .retain(|pk| pk.anchor.distance_squared(cam) <= anchor_r2);
        let (half_xy, z_off) = spawn_box(kind);
        let corner = 2.0f32.mul_add(half_xy * half_xy, z_off * z_off).sqrt();
        let drop_r = RETIRE_DIST + corner + RETIRE_DROP_SLACK;
        self.drops
            .retain(|d| d.pos.distance_squared(cam) <= drop_r * drop_r);
    }
}

/// A lazy cache of the weather ground oracle (`0x67c760` → `0x6b7070`), the max of terrain and
/// the chunk's WMO and doodad hits (`CMapObj::IntersectSegment` `0x6a37b0`, `0x6b7237`), so drops
/// land on roofs. Here one downward ray per cell from the spawn plane; cleared when that plane
/// moves a story (the ray start decides which roofs it sees) or the cache outgrows its bound.
#[derive(Default)]
pub(super) struct HeightCache {
    cells: HashMap<(i32, i32), f32>,
    cast_y: f32,
}

/// The reference's cell stride (`0x80ff98` = 1.0416666).
pub(super) const CELL: f32 = 1.041_666_6;
/// A probe that hits nothing reports ground 200 below the query (`0x67c812`: `refZ − 200`).
const MISS_DEPTH: f32 = 200.0;

impl HeightCache {
    pub(super) fn ground_y(
        &mut self,
        x: f32,
        z: f32,
        cast_from_y: f32,
        ground: &dyn Fn(Vec3, f32) -> Option<f32>,
    ) -> f32 {
        if (self.cast_y - cast_from_y).abs() > 8.0 || self.cells.len() > 20_000 {
            self.cells.clear();
            self.cast_y = cast_from_y;
        }
        let key = Self::key(x, z);
        if let Some(&y) = self.cells.get(&key) {
            return y;
        }
        let cx = (key.0 as f32 + 0.5) * CELL;
        let cz = (key.1 as f32 + 0.5) * CELL;
        let y = ground(Vec3::new(cx, cast_from_y, cz), MISS_DEPTH + 50.0)
            .unwrap_or(cast_from_y - MISS_DEPTH);
        self.cells.insert(key, y);
        y
    }

    /// The grid cell owning an XZ position.
    pub(super) fn key(x: f32, z: f32) -> (i32, i32) {
        ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
    }
}

/// The per-frame record count, `fistp(min(space, quota) − 0.5)` under x87 round-to-nearest-even
/// (`0x6754cc`). The parity is load-bearing: at `space = 1` it is `RNE(0.5) = 0` forever, so a
/// 6143-record packet never fills and seals only at the `P/6144` age.
fn frame_count(space: usize, quota: f32) -> usize {
    ((space as f32).min(quota) - 0.5).round_ties_even().max(0.0) as usize
}

/// One kind's spawn box: the scatter plane's half-extent and the slab's local lift above it.
pub(super) const fn spawn_box(kind: WeatherKind) -> (f32, f32) {
    match kind {
        WeatherKind::Rain => (RAIN_HALF_XY, RAIN_Z_OFF),
        _ => (SNOW_HALF_XY, SNOW_Z_OFF),
    }
}

/// `(spawn, velocity)` from five random draws (`0x677750` snow, `0x674c50` rain), placed by:
///
/// ```text
/// pos = R(α, ĥ×ŷ)·(O − T·V)  +  1.75·W  +  C
/// ```
///
/// `O` is the scatter on the eye plane where the particle arrives (its vertical draw is dead at
/// `0x6777ce`), backed up its velocity by `T = z_off/|V.y|`. `R` ([`WeatherWind::slab`]) leans
/// the offset but not the velocity (`0x677a41` copies position only), so drift is world-fixed.
pub(super) fn spawn_particle(
    kind: WeatherKind,
    w: f32,
    origin: Vec3,
    slab: Quat,
    r: [f32; 5],
) -> (Vec3, Vec3) {
    let (half_xy, z_off) = spawn_box(kind);
    let scatter = Vec3::new(
        (r[0] - 0.5) * 2.0 * half_xy,
        0.0,
        (r[1] - 0.5) * 2.0 * half_xy,
    );
    // `w` is the density. The heading centres on the world-fixed −1.57 (`0x80ffbc`), spread by
    // grade over its full width (`r − 0.5` halves it): rain ±7.5° at grade 1, calm snow 2π.
    let (vy, drift_mag, spread) = match kind {
        WeatherKind::Rain => (
            -(RAIN_VZ_BASE + RAIN_VZ_W * w + RAIN_VZ_RNG * w * r[2]),
            ((2.0 * r[3] - 1.0) + RAIN_DRIFT_BASE) * w + RAIN_DRIFT_EPS,
            RAIN_SPREAD_W * w + RAIN_SPREAD_BIAS,
        ),
        _ => (
            -(SNOW_VZ_BASE + SNOW_VZ_W * w + w * r[2]),
            ((r[3] - 0.5) + SNOW_DRIFT_OFF) * w + SNOW_DRIFT_EPS,
            std::f32::consts::TAU - SNOW_SPREAD_W * w,
        ),
    };
    let heading = DRIFT_AZ_CENTER + (r[4] - 0.5) * spread;
    // `vy` is strictly negative for both kinds, so `T` is positive and finite.
    let vel = wow_azimuth_to_bevy(heading) * drift_mag + Vec3::Y * vy;
    (origin + slab * (scatter - vel * (z_off / -vy)), vel)
}

/// One kind's frame: retire, record, activate sealed packets, integrate, land.
pub(super) fn run_kind(
    pool: &mut Pool,
    kind: WeatherKind,
    weather: &WeatherState,
    wind: &WeatherWind,
    heights: &mut HeightCache,
    ground: &dyn Fn(Vec3, f32) -> Option<f32>,
    rng: &mut u32,
    now: f32,
    dt: f32,
    cam_pos: Vec3,
) {
    let density = weather.density_for(kind);
    let p = match kind {
        WeatherKind::Rain => RAIN_P,
        _ => SNOW_P,
    };
    let z_off = spawn_box(kind).1;
    // Every probe this frame casts from one plane: the tilted slab spreads spawn heights over
    // ~8..46 yd, and the height cache clears whenever the cast height moves 8 yd.
    let cast_plane = cam_pos.y + z_off;

    // ===== retire =====
    pool.retire_far(cam_pos, kind);

    // ===== record =====
    // The emit gate (`0x6754a0`, `0x8015b8` = 1.0): a frame records only when its quota is over
    // 1, so below ~60 drops/s nothing spawns. `REF_FPS_GAIN` is this path's one deviation.
    let rate = weather.density_gain() * p * density * REF_FPS_GAIN;
    let quota = rate * dt.min(DT_CAP);
    if quota > 1.0 {
        let close_age = p / PACKET_CAP as f32;
        let (space, replay_at) = pool.open_for(now, rate, close_age, cam_pos);
        let n = frame_count(space, quota)
            .min(pool_bound(kind).saturating_sub(pool.drops.len() + pool.pending_len()));
        // The volume's origin: the eye led by the wind (`1.75·W + C`, added after the tilt).
        let anchor = cam_pos + wind.vel * WIND_LEAD;
        let origin = Vec3::new(anchor.x, cam_pos.y, anchor.z);
        let w = density;
        for _ in 0..n {
            let r = [
                rand01(rng),
                rand01(rng),
                rand01(rng),
                rand01(rng),
                rand01(rng),
            ];
            let (spawn, vel) = spawn_particle(kind, w, origin, wind.slab, r);
            let land_y = heights.ground_y(spawn.x, spawn.z, cast_plane, ground);
            // Ground at or above the spawn kills it at birth (`0x675051`).
            if land_y >= spawn.y {
                continue;
            }
            let drop = Drop {
                pos: spawn,
                vel,
                land_y,
                cell: HeightCache::key(spawn.x, spawn.z),
                age: 0.0,
            };
            if let Some(pk) = &mut pool.open {
                pk.count += 1;
                pk.records.push(Pending {
                    at: replay_at,
                    drop,
                });
            }
        }
    }

    // ===== activate: sealed packets replay from `baseTime` =====
    // A record whose instant passed while its packet was open appears mid-fall, on its new
    // cell's ground; one that already landed is skipped with no splash.
    let drops = &mut pool.drops;
    for pk in &mut pool.sealed {
        let mut i = 0;
        while i < pk.records.len() {
            if pk.records[i].at <= now {
                let rec = pk.records.swap_remove(i);
                let lag = now - rec.at;
                let mut drop = rec.drop;
                drop.pos += drop.vel * lag;
                drop.age = lag;
                let cell = HeightCache::key(drop.pos.x, drop.pos.z);
                if cell != drop.cell {
                    drop.cell = cell;
                    drop.land_y = heights.ground_y(drop.pos.x, drop.pos.z, cast_plane, ground);
                }
                if drop.pos.y > drop.land_y {
                    drops.push(drop);
                }
            } else {
                i += 1;
            }
        }
    }
    pool.sealed.retain(|pk| !pk.records.is_empty());

    // Rain leaves one patter per landing drop (`0x6754a0`). The reference skips it when the
    // ridden transport's `|v|² > 2` (`0x6755c2`, `mgr+0x5c`), never for running; here the gate
    // always passes, with no transport speed wired. Snow settles and fades over 0.25 s.
    let ground_life = match kind {
        WeatherKind::Rain => PATTER_LIFE,
        _ => SNOW_SETTLE_LIFE,
    };
    let ground_gate = true;

    // ===== integrate + land =====
    // Landing tests the current cell's ground, a max from above: a drop drifting under cover
    // lands on the roof and splashes there, never on the floor below.
    let mut landed: Vec<Patter> = Vec::new();
    {
        pool.drops.retain_mut(|d| {
            d.pos += d.vel * dt;
            d.age += dt;
            let cell = HeightCache::key(d.pos.x, d.pos.z);
            if cell != d.cell {
                d.cell = cell;
                d.land_y = heights.ground_y(d.pos.x, d.pos.z, cast_plane, ground);
            }
            if d.pos.y > d.land_y {
                return true;
            }
            if ground_gate {
                landed.push(Patter {
                    pos: Vec3::new(d.pos.x, d.land_y + 0.02, d.pos.z),
                    age: 0.0,
                    variant: 0, // assigned below (needs the rng)
                });
            }
            false
        });
    }
    for l in &mut landed {
        l.variant = (rand01(rng) * 4.0) as u8 & 3;
    }
    landed.truncate(GROUND_CAP.saturating_sub(pool.patters.len()));
    pool.patters.append(&mut landed);
    pool.patters.retain_mut(|l| {
        l.age += dt;
        l.age < ground_life
    });
}
