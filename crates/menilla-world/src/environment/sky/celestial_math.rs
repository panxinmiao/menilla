//! Pinned sun/follow.rs pure glare/quad math; source terrain-only occlusion approximation retained.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use myth::prelude::*;
pub const SUN_SIZE: f32 = 0.0833;
pub const GLARE_DIST: f32 = 12.0;
pub const FLARE_RAY_SAMPLES: u32 = 48;
pub const FLARE_RAY_RANGE: f32 = 2800.0;
pub const SUN_FLARE_RISE: f32 = 4.0;
pub const MOON_FLARE_RISE: f32 = f32::from_bits(0x4041_f07c);
pub const FLARE_FALL: f32 = f32::from_bits(0x3fc1_f07c);
pub const FLARE_FRACTION_GRID: u32 = 4;
pub const FLARE_CELLS: u32 = FLARE_FRACTION_GRID * FLARE_FRACTION_GRID;
pub const FLARE_RAYS_PER_FRAME: u32 = 2;
fn quantize(v: f32, n: f32) -> f32 {
    (v * n).round() / n
}
pub fn view_lerp(cam_forward: Vec3, to_body: Vec3) -> f32 {
    ((cam_forward.dot(to_body) - 0.7) / 0.3).clamp(0.0, 1.0)
}

pub fn horizon_gate(to_body: Vec3) -> f32 {
    let t = (to_body.y / 0.035).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn flare_slew(current: f32, target: f32, rise: f32, fall: f32, dt: f32) -> f32 {
    current + (target - current).clamp(-fall * dt, rise * dt)
}

pub fn disc_span(dir_y: f32, size: f32) -> Vec4 {
    let elev = dir_y.clamp(-1.0, 1.0).asin();
    let half = (0.5 * size).atan();
    Vec4::new((elev - half).sin(), (elev + half).sin(), 0.0, 0.0)
}

pub fn quant_span(v: Vec4) -> Vec4 {
    Vec4::new(quantize(v.x, 4096.0), quantize(v.y, 4096.0), v.z, v.w)
}

pub fn flare_ray_clear(
    height_under: impl Fn(Vec3) -> Option<f32>,
    cam_pos: Vec3,
    dir: Vec3,
) -> bool {
    for i in 1..=FLARE_RAY_SAMPLES {
        let s = i as f32 / FLARE_RAY_SAMPLES as f32;
        let p = cam_pos + dir * (FLARE_RAY_RANGE * s * s);
        if height_under(p).is_some_and(|ground| ground > p.y) {
            return false;
        }
    }
    true
}

pub fn flare_visible_fraction(
    height_under: impl Fn(Vec3) -> Option<f32>,
    cam_pos: Vec3,
    dir: Vec3,
    half: f32,
) -> f32 {
    let clear = (0..FLARE_CELLS)
        .filter(|&c| flare_cell_clear(&height_under, cam_pos, dir, half, c))
        .count();
    clear as f32 / FLARE_CELLS as f32
}

pub fn flare_cell_clear(
    height_under: impl Fn(Vec3) -> Option<f32>,
    cam_pos: Vec3,
    dir: Vec3,
    half: f32,
    cell: u32,
) -> bool {
    // Any orthonormal frame across the quad works: the probe is symmetric.
    let right = dir.cross(Vec3::Y).normalize_or_zero();
    let right = if right == Vec3::ZERO { Vec3::X } else { right };
    let up = right.cross(dir);
    let n = FLARE_FRACTION_GRID;
    let u = ((cell / n) as f32 + 0.5) / n as f32 - 0.5;
    let v = ((cell % n) as f32 + 0.5) / n as f32 - 0.5;
    let d = (dir + right * (u * 2.0 * half) + up * (v * 2.0 * half)).normalize();
    flare_ray_clear(&height_under, cam_pos, d)
}

pub fn flare_mask_update(
    mask: &mut u16,
    cursor: &mut u32,
    cells: u32,
    clear_of: impl Fn(u32) -> bool,
) -> f32 {
    for _ in 0..cells {
        let c = *cursor % FLARE_CELLS;
        let bit = 1u16 << c;
        if clear_of(c) {
            *mask |= bit;
        } else {
            *mask &= !bit;
        }
        *cursor = (c + 1) % FLARE_CELLS;
    }
    f32::from(mask.count_ones() as u16) / FLARE_CELLS as f32
}

pub fn submersion_glare_fade(depth: f32) -> f32 {
    1.0 - (depth * 0.1).clamp(0.0, 1.0)
}

pub fn celestial_alpha_seed(bcc: f32) -> Option<f32> {
    (bcc > 0.0).then(|| (255.0 * (1.0 - bcc.min(1.0))).floor() / 255.0)
}
#[derive(Default)]
pub struct FlareGate {
    env: f32,
    mask: u16,
    cursor: u32,
    primed: bool,
}
impl FlareGate {
    pub fn envelope(
        &mut self,
        dt: f32,
        cam_pos: Vec3,
        dir: Vec3,
        dn: f32,
        occ1: f32,
        half: f32,
        rise: f32,
        submerged_depth: f32,
        camera_interior: bool,
        enabled: bool,
        height_under: impl Fn(Vec3) -> Option<f32>,
    ) -> f32 {
        let base = dn * horizon_gate(dir) * occ1 * submersion_glare_fade(submerged_depth);
        let target = if base > 0.0 && !camera_interior && enabled {
            let cells = if self.primed {
                FLARE_RAYS_PER_FRAME
            } else {
                FLARE_CELLS
            };
            self.primed = true;
            let fraction = flare_mask_update(&mut self.mask, &mut self.cursor, cells, |c| {
                flare_cell_clear(&height_under, cam_pos, dir, half, c)
            });
            base * fraction
        } else {
            self.primed = false;
            0.0
        };
        self.env = flare_slew(self.env, target, rise, FLARE_FALL, dt);
        self.env
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    /// Height oracle: a flat plain at WoW z = 0, with a 30-unit ridge crest everywhere more than
    /// 300 horizontal units out.
    fn ridge(p: Vec3) -> Option<f32> {
        Some(if Vec2::new(p.x, p.z).length() > 300.0 {
            30.0
        } else {
            0.0
        })
    }

    #[test]
    fn flare_slew_is_asymmetric_linear_and_never_overshoots() {
        // Rising at the sun's 4.0/s: 0.1 s covers exactly 0.4.
        assert!((flare_slew(0.0, 1.0, SUN_FLARE_RISE, FLARE_FALL, 0.1) - 0.4).abs() < 1e-6);
        // Falling is the shared slower 1.5152/s regardless of the rise rate passed.
        let fell = flare_slew(1.0, 0.0, SUN_FLARE_RISE, FLARE_FALL, 0.1);
        assert!((fell - (1.0 - FLARE_FALL * 0.1)).abs() < 1e-6);
        // Never overshoots: a big step lands exactly on the target.
        assert_eq!(flare_slew(0.9, 1.0, SUN_FLARE_RISE, FLARE_FALL, 1.0), 1.0);
        assert_eq!(flare_slew(0.1, 0.0, SUN_FLARE_RISE, FLARE_FALL, 1.0), 0.0);
        // The moon rises slower than the sun (100/33 ≈ 3.03/s vs 4.0/s).
        assert!(MOON_FLARE_RISE < SUN_FLARE_RISE && (MOON_FLARE_RISE - 100.0 / 33.0).abs() < 1e-4);
    }

    #[test]
    fn flare_ray_blocked_by_a_ridge_but_not_by_open_sky() {
        let cam = Vec3::new(0.0, 2.0, 0.0); // eye 2 units above the plain
        let low = Vec3::new(1.0, 0.01, 0.0).normalize(); // grazes under the 30-unit crest
        let high = Vec3::new(1.0, 1.0, 0.0).normalize(); // 45°, well over it
        assert!(!flare_ray_clear(ridge, cam, low));
        assert!(flare_ray_clear(ridge, cam, high));
        // No terrain in any column (open ocean / unstreamed) is never an occluder.
        assert!(flare_ray_clear(|_| None, cam, low));
    }

    #[test]
    fn flare_fraction_is_partial_on_a_half_hidden_disc() {
        // The ridge crest (30 units at 300+ out, eye at 2) blocks rays under ≈5.4° of elevation.
        let cam = Vec3::new(0.0, 2.0, 0.0);
        let dir = |deg: f32| {
            let e = deg.to_radians();
            Vec3::new(e.cos(), e.sin(), 0.0)
        };
        let half = 2.0_f32.to_radians();
        assert_eq!(flare_visible_fraction(ridge, cam, dir(12.0), half), 1.0);
        assert_eq!(flare_visible_fraction(ridge, cam, dir(1.0), half), 0.0);
        // Straddling the crest, partly visible (`0x7e5220`: half hidden, about half the flare).
        let frac = flare_visible_fraction(ridge, cam, dir(5.4), half);
        assert!(
            (0.25..=0.75).contains(&frac),
            "straddling the crest: expected a partial fraction, got {frac}"
        );
    }

    /// Priming reads the full march's fraction, and a whole drip cycle over an unchanged scene
    /// lands back on it.
    #[test]
    fn flare_mask_drip_converges_to_the_full_march() {
        let cam = Vec3::new(0.0, 2.0, 0.0);
        let e = 5.4_f32.to_radians();
        let dir = Vec3::new(e.cos(), e.sin(), 0.0); // straddles the ridge crest: a partial mask
        let half = 2.0_f32.to_radians();
        let full = flare_visible_fraction(ridge, cam, dir, half);
        assert!((0.0..1.0).contains(&full), "oracle must be partial: {full}");
        let (mut mask, mut cursor) = (0u16, 0u32);
        let march = |c| flare_cell_clear(ridge, cam, dir, half, c);
        let primed = flare_mask_update(&mut mask, &mut cursor, FLARE_CELLS, march);
        assert_eq!(primed, full, "priming = the full march in one call");
        let mut last = primed;
        for _ in 0..(FLARE_CELLS / FLARE_RAYS_PER_FRAME) {
            last = flare_mask_update(&mut mask, &mut cursor, FLARE_RAYS_PER_FRAME, march);
        }
        assert_eq!(last, full, "a full drip cycle re-derives the same fraction");
        assert_eq!(cursor, 0, "the cursor wrapped exactly once");
    }

    #[test]
    fn disc_span_feeds_the_per_vertex_fade_regimes() {
        // Elevated: above the ~1.9° fade band (sin ≈ 1/30), so both edges take the colour alpha.
        let up = disc_span(30_f32.to_radians().sin(), 0.0833);
        assert!(up.x > 1.0 / 30.0 && up.y > up.x, "elevated: above the band");
        // A 2× setting sun 2° up: bottom edge below the horizon, top edge above the band.
        let setting = disc_span(2_f32.to_radians().sin(), 0.1667);
        assert!(setting.x < 0.0, "setting: bottom edge under the horizon");
        assert!(setting.y > 1.0 / 30.0, "setting: top edge above the band");
        // The span brackets the body symmetrically in elevation.
        let mid = disc_span(0.0, 0.1);
        assert!((mid.x + mid.y).abs() < 1e-6);
    }

    #[test]
    fn weather_seed_is_gated_and_byte_quantized() {
        assert_eq!(celestial_alpha_seed(0.0), None);
        // Full storm: the seed zeroes every body alpha.
        assert_eq!(celestial_alpha_seed(1.0), Some(0.0));
        // Half density: floor(255·0.5) = 127, the byte floor, not a smooth 0.5.
        let half = celestial_alpha_seed(0.5).unwrap();
        assert!((half - 127.0 / 255.0).abs() < 1e-6);
    }
}
