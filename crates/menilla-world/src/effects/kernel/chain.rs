//! SpellChainEffects geometry from pinned benilla `entities/chain_beam.rs`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//! Hosts own endpoint selection and bolt lifetimes; this kernel owns source shape and scroll.
use benilla_formats::ChainEffect;
use menilla_assets::effects::{FxBatch, FxVertex};
use myth::prelude::Vec3;

const SUBDIVISION_FLOOR: f32 = 2.;
const MAX_SUBDIVISIONS: usize = 256;
const ADVECT_KEEP: f32 = 0.75;
const PERP_EPSILON: f32 = 0.001;

fn jitter(rng: &mut u32) -> f32 {
    *rng ^= *rng << 13;
    *rng ^= *rng >> 17;
    *rng ^= *rng << 5;
    (*rng >> 8) as f32 / (1u32 << 24) as f32 * 2. - 1.
}

pub fn advance_scroll(phase: f32, dt: f32, period: f32) -> (f32, f32) {
    if period == 0. {
        return (0., 0.);
    }
    let phase = (phase + dt) % period;
    (phase, -phase / period)
}

pub fn subdivide(a: Vec3, b: Vec3, effect: &ChainEffect, rng: &mut u32, out: &mut Vec<Vec3>) {
    let length = a.distance(b);
    let n = if effect.avg_seg_len > 0. {
        (length / effect.avg_seg_len + SUBDIVISION_FLOOR).trunc() as usize
    } else {
        SUBDIVISION_FLOOR as usize
    }
    .clamp(SUBDIVISION_FLOOR as usize, MAX_SUBDIVISIONS);
    out.clear();
    out.reserve(n + 1);
    for i in 0..=n {
        let point = a.lerp(b, i as f32 / n as f32);
        out.push(if i == 0 || i == n {
            point
        } else {
            point + Vec3::new(jitter(rng), jitter(rng), jitter(rng)) * length * effect.noise_scale
        });
    }
}

pub fn advect(points: &mut Vec<Vec3>, fresh: &[Vec3]) {
    if points.len() == fresh.len() {
        let last = points.len() - 1;
        points[0] = fresh[0];
        points[last] = fresh[last];
        for i in 1..last {
            points[i] = points[i] * ADVECT_KEEP + fresh[i] * (1. - ADVECT_KEEP);
        }
    } else {
        points.clear();
        points.extend_from_slice(fresh);
    }
}

pub fn push_strand(
    batch: &mut FxBatch,
    points: &[Vec3],
    half_width: f32,
    scroll: f32,
    forward: Vec3,
) {
    if points.len() < 2 {
        return;
    }
    let perpendicular = |i: usize| {
        let raw = (points[i + 1] - points[i]).cross(forward);
        if raw.length() > PERP_EPSILON {
            raw.normalize()
        } else {
            raw
        }
    };
    let rail = |i: usize| -> (Vec3, Vec3, f32) {
        if i == 0 || i == points.len() - 1 {
            (points[i], points[i], 0.5)
        } else {
            let off = (perpendicular(i - 1) + perpendicular(i)) * 0.5 * half_width;
            (points[i] + off, points[i] - off, 0.)
        }
    };
    let span = (points.len() - 1) as f32;
    let mut a = rail(0);
    for i in 0..points.len() - 1 {
        let b = rail(i + 1);
        let ua = i as f32 / span + scroll;
        let ub = (i + 1) as f32 / span + scroll;
        let base = batch.vertices.len() as u32;
        for (point, uv) in [
            (a.1, [ua, if a.2 == 0.5 { 0.5 } else { 1. }]),
            (b.1, [ub, if b.2 == 0.5 { 0.5 } else { 1. }]),
            (b.0, [ub, b.2]),
            (a.0, [ua, a.2]),
        ] {
            batch.vertices.push(FxVertex {
                position: point.to_array(),
                uv,
                color: [1.; 4],
            });
        }
        batch
            .indices
            .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        a = b;
    }
}
