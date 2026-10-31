//! GroundFxDecal projection adapted from pinned benilla ground_fx.rs and decal.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//! Only source-qualified ground quads use this path. The receiver's original ADT
//! triangles are clipped, so the draw remains exactly coplanar with the terrain.
use super::{FxBatch, FxVertex};
use myth::prelude::Vec2;
use myth::prelude::Vec3;

pub type Receivers<'a> = dyn Fn(Vec2, Vec2) -> Vec<[[f32; 3]; 3]> + 'a;

#[derive(Clone, Copy)]
struct Frame {
    center: Vec3,
    sin: f32,
    cos: f32,
    half_x: f32,
    half_z: f32,
    vertical: f32,
}

impl Frame {
    fn fit(corners: &[Vec3; 4]) -> Option<Self> {
        let center = corners.iter().copied().sum::<Vec3>() * 0.25;
        let ex = (corners[1] - corners[0] + corners[3] - corners[2]) * 0.5;
        let ez = (corners[2] - corners[0] + corners[3] - corners[1]) * 0.5;
        let (half_x, half_z) = (
            Vec3::new(ex.x, 0., ex.z).length() * 0.5,
            Vec3::new(ez.x, 0., ez.z).length() * 0.5,
        );
        if half_x < 1e-3 || half_z < 1e-3 {
            return None;
        }
        Some(Self {
            center,
            sin: -ex.z / (2. * half_x),
            cos: ex.x / (2. * half_x),
            half_x,
            half_z,
            vertical: 2. * half_x.max(half_z),
        })
    }
    fn local(&self, p: Vec3) -> Vec3 {
        let d = p - self.center;
        Vec3::new(
            d.x * self.cos - d.z * self.sin,
            d.y,
            d.z * self.cos + d.x * self.sin,
        )
    }
}

fn bilerp<const N: usize>(corners: &[[f32; N]; 4], s: f32, t: f32) -> [f32; N] {
    std::array::from_fn(|i| {
        let a = corners[0][i] + (corners[1][i] - corners[0][i]) * s;
        let b = corners[2][i] + (corners[3][i] - corners[2][i]) * s;
        a + (b - a) * t
    })
}

// Sutherland-Hodgman in the posed rectangle's frame, matching upstream's six
// projection-box planes. Intersections stay on the receiver triangle plane.
fn clip(tri: [Vec3; 3], frame: &Frame) -> ([Vec3; 9], usize) {
    let planes: [&dyn Fn(Vec3) -> f32; 6] = [
        &|p| frame.half_x - frame.local(p).x,
        &|p| frame.local(p).x + frame.half_x,
        &|p| frame.half_z - frame.local(p).z,
        &|p| frame.local(p).z + frame.half_z,
        &|p| frame.vertical - frame.local(p).y,
        &|p| frame.local(p).y + frame.vertical,
    ];
    let mut poly = [Vec3::ZERO; 9];
    let mut next = [Vec3::ZERO; 9];
    poly[..3].copy_from_slice(&tri);
    let mut len = 3;
    for distance in planes {
        let mut out = 0;
        for i in 0..len {
            let (a, b) = (poly[i], poly[(i + 1) % len]);
            let (da, db) = (distance(a), distance(b));
            if da >= 0. {
                next[out] = a;
                out += 1;
            }
            if (da >= 0.) != (db >= 0.) {
                next[out] = a + (b - a) * (da / (da - db));
                out += 1;
            }
        }
        std::mem::swap(&mut poly, &mut next);
        len = out;
        if len < 3 {
            break;
        }
    }
    (poly, len)
}

pub fn project(batch: &mut FxBatch, order: [usize; 4], receivers: &Receivers<'_>) -> bool {
    let mut corners = order.map(|i| Vec3::from(batch.vertices[i].position));
    let mut uvs = order.map(|i| batch.vertices[i].uv);
    let mut colors = order.map(|i| batch.vertices[i].color);
    let mut lighting = batch.lighting.as_ref().map(|light| {
        (
            order.map(|i| light.normals.get(i).copied().unwrap_or([0.; 3])),
            order.map(|i| light.points.get(i).copied().unwrap_or([0.; 3])),
        )
    });
    let ex = corners[1] - corners[0] + corners[3] - corners[2];
    let ez = corners[2] - corners[0] + corners[3] - corners[1];
    // Keep UVs paired with the same corners while fitting a right-handed XZ frame.
    if ez.z * ex.x - ez.x * ex.z < 0. {
        corners.swap(0, 2);
        corners.swap(1, 3);
        uvs.swap(0, 2);
        uvs.swap(1, 3);
        colors.swap(0, 2);
        colors.swap(1, 3);
        if let Some((normals, points)) = &mut lighting {
            normals.swap(0, 2);
            normals.swap(1, 3);
            points.swap(0, 2);
            points.swap(1, 3);
        }
    }
    batch.vertices.clear();
    batch.indices.clear();
    if let Some(light) = &mut batch.lighting {
        light.normals.clear();
        light.points.clear();
    }
    let Some(frame) = Frame::fit(&corners) else {
        return false;
    };
    let (min, max) = corners.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(min, max), p| (min.min(*p), max.max(*p)),
    );
    for receiver in receivers(Vec2::new(min.x, min.z), Vec2::new(max.x, max.z)) {
        let (poly, n) = clip(receiver.map(Vec3::from), &frame);
        for k in 1..n.saturating_sub(1) {
            for p in [poly[0], poly[k], poly[k + 1]] {
                let local = frame.local(p);
                let s = (local.x + frame.half_x) / (2. * frame.half_x);
                let t = (local.z + frame.half_z) / (2. * frame.half_z);
                let mut color = bilerp(&colors, s, t);
                // Upstream's ledge fade: full through a quarter-slab, zero at its edge.
                color[3] *=
                    ((frame.vertical - local.y.abs()) / (0.75 * frame.vertical)).clamp(0., 1.);
                batch.indices.push(batch.vertices.len() as u32);
                batch.vertices.push(FxVertex {
                    position: p.to_array(),
                    uv: bilerp(&uvs, s, t),
                    color,
                });
                if let (Some(light), Some((normals, points))) = (&mut batch.lighting, &lighting) {
                    light.normals.push(bilerp(normals, s, t));
                    light.points.push(bilerp(points, s, t));
                }
            }
        }
    }
    // Pinned benilla sky_order::Rung::DECAL_RASTER. Depth testing stays enabled;
    // only raster coplanarity is biased, no vertex is lifted away from its surface.
    batch.depth_bias = 32768;
    !batch.vertices.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clips_slope_without_moving_vertices_off_receiver_plane() {
        let frame = Frame {
            center: Vec3::ZERO,
            sin: 0.,
            cos: 1.,
            half_x: 1.,
            half_z: 1.,
            vertical: 2.,
        };
        let tri = [
            Vec3::new(-2., -1., -2.),
            Vec3::new(2., 1., -2.),
            Vec3::new(0., 0., 2.),
        ];
        let (poly, n) = clip(tri, &frame);
        assert!(n >= 3);
        for p in &poly[..n] {
            assert!((p.y - p.x * 0.5).abs() < 1e-6);
            assert!(p.x.abs() <= 1.00001 && p.z.abs() <= 1.00001);
        }
    }
    #[test]
    fn rejects_a_receiver_outside_the_vertical_slab() {
        let frame = Frame {
            center: Vec3::ZERO,
            sin: 0.,
            cos: 1.,
            half_x: 1.,
            half_z: 1.,
            vertical: 2.,
        };
        let (_, n) = clip(
            [
                Vec3::new(-1., 3., -1.),
                Vec3::new(1., 3., -1.),
                Vec3::new(0., 3., 1.),
            ],
            &frame,
        );
        assert!(n < 3);
    }
}
