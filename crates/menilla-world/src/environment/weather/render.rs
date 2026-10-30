//! Streak, patter and flake geometry pushed each frame from the live pools onto the shared
//! effect stream, in world space except the flakes, which are camera-relative.

// Explicit math names: the parent's prelude glob arrives through `use super::*`, and
// two globs of the same names draw an unused-import warning on non-macOS builds.
use myth::prelude::{Quat, Vec3};

use super::EffectVertex;

use super::pool::{Drop, Patter};
use super::*;

/// Falling-drop streaks: one fixed-size triangle per drop, tilted at the apex only.
pub(super) fn push_streaks(out: &mut Vec<EffectVertex>, drops: &[Drop], tilt: Quat, cam: Vec3) {
    let white = [1.0, 1.0, 1.0, 1.0];
    for d in drops.iter().take(POOL) {
        let anti_vel = -d.vel.normalize_or(Vec3::NEG_Y);
        let to_cam = (cam - d.pos).normalize_or(Vec3::X);
        let right = to_cam.cross(anti_vel).normalize_or(Vec3::X) * STREAK_HALF_W;
        let apex = d.pos + tilt * (anti_vel * STREAK_TAIL);
        for (pos, uv) in [
            (d.pos - right, [0.0, 1.0]),
            (d.pos + right, [1.0, 1.0]),
            (apex, [0.5, 0.0]),
        ] {
            out.push(EffectVertex {
                pos: pos.to_array(),
                uv,
                color: white,
            });
        }
    }
}

/// Ground patters: one camera-facing triangle per splash, stepping across its atlas row.
pub(super) fn push_patters(
    out: &mut Vec<EffectVertex>,
    patters: &[Patter],
    cam_right: Vec3,
    cam_up: Vec3,
) {
    let right = cam_right * PATTER_RIGHT;
    let up = cam_up * PATTER_UP;
    for p in patters.iter().take(GROUND_CAP) {
        let t = (p.age / PATTER_LIFE).clamp(0.0, 1.0);
        let frame = ((t * 4.0) as u32).min(3) as f32;
        let (u0, v0) = (frame * 0.25, f32::from(p.variant) * 0.25);
        // No vertex alpha: the atlas's 4 frames are the animation, its grey-128 ground neutral.
        // The texcoord law (`0x675ac0`): base-left, apex, base-right.
        for (pos, uv) in [
            (p.pos - right, [u0, v0 + 0.25]),
            (p.pos + up, [u0 + 0.125, v0 + 0.043]),
            (p.pos + right, [u0 + 0.25, v0 + 0.25]),
        ] {
            out.push(EffectVertex {
                pos: pos.to_array(),
                uv,
                color: [1.0, 1.0, 1.0, 1.0],
            });
        }
    }
}

/// The camera terms [`push_flakes`] needs to turn a pixel point size into a world-space quad.
pub(super) struct FlakeView {
    pub(super) eye: Vec3,
    /// For a flake's view depth, which the pixel-to-world conversion keys on; the size law keys
    /// on the radial `|flake − eye|`, which differs off-axis.
    pub(super) forward: Vec3,
    pub(super) right: Vec3,
    pub(super) up: Vec3,
    /// `tan(fovY/2) / SNOW_PX_REF_HEIGHT`, world units per era pixel per unit of view depth: a
    /// `px` sprite at depth `z` wants half-extent `px·z·this`. Never the live viewport height.
    pub(super) world_per_px: f32,
}

/// Snow flakes: the point-sprite leg `0x678610` as screen-aligned quads, since wgpu has no point
/// size. Per `snowpoint.bls`: white, alpha `clamp01(t − f1)` while falling and
/// `clamp01(1 − 4·(t − f2))` settled, the whole texture per flake (`GL_COORD_REPLACE`). There is
/// no per-flake size: the 32-byte record has no spare field and none of the 5 spawn draws is one.
pub(super) fn push_flakes(
    out: &mut Vec<EffectVertex>,
    drops: &[Drop],
    settled: &[Patter],
    view: &FlakeView,
) {
    let mut sprite = |center: Vec3, alpha: f32| {
        // Camera-relative (the draw sets `EffectDrawSpec::cam_relative`): a near flake's ~1.6 mm
        // half-extent is 3 f32 ULPs at 5600 yd, so absolute coordinates lose it and flicker.
        let to_flake = center - view.eye;
        let z = to_flake.dot(view.forward);
        if z <= 0.0 {
            return; // behind the eye, where the pixel-to-world map is undefined
        }
        // The size law off the radial distance, then pixels to world at this view depth.
        let px = (SNOW_PX_AT_EYE * (1.0 - SNOW_PX_FALLOFF * to_flake.length()).clamp(0.0, 1.0))
            .max(SNOW_PX_MIN);
        let half = px * z * view.world_per_px;
        let r = view.right * half;
        let u = view.up * half;
        // Perimeter order (bl, br, tr, tl) for the stream's quad-index pattern.
        for (pos, uv) in [
            (to_flake - r - u, [0.0, 1.0]),
            (to_flake + r - u, [1.0, 1.0]),
            (to_flake + r + u, [1.0, 0.0]),
            (to_flake - r + u, [0.0, 0.0]),
        ] {
            out.push(EffectVertex {
                pos: pos.to_array(),
                uv,
                color: [1.0, 1.0, 1.0, alpha],
            });
        }
    };
    for d in drops.iter().take(POOL) {
        sprite(d.pos, (d.age / SNOW_FADE_IN).clamp(0.0, 1.0));
    }
    for s in settled.iter().take(GROUND_CAP) {
        sprite(s.pos, 1.0 - (s.age / SNOW_SETTLE_LIFE).clamp(0.0, 1.0));
    }
}
