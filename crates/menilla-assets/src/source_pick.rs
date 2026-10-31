//! CPU picking from pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240.
//! `benilla-world/src/interact/pick.rs` and `benilla-app/src/target/hover.rs`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Inputs have already undergone the publisher's coordinate/pivot bake. A
//! missing skin stream is a miss, never an invitation to substitute a box.
use glam::{Affine3A, Mat4, Vec3};

/// Resident render streams, not an inferred collision hull.
#[derive(Clone, Debug, Default)]
pub struct PickMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

/// Borrow the resident source streams without copying geometry on a mouse move.
#[derive(Clone, Copy)]
pub struct PickMeshRef<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub joints: &'a [[u16; 4]],
    pub weights: &'a [[f32; 4]],
    pub indices: &'a [u32],
    /// Billboard render forms are centred on their authored pivot at publication.
    pub pivot: Vec3,
}
impl<'a> From<&'a PickMesh> for PickMeshRef<'a> {
    fn from(mesh: &'a PickMesh) -> Self {
        Self {
            positions: &mesh.positions,
            normals: &mesh.normals,
            joints: &mesh.joints,
            weights: &mesh.weights,
            indices: &mesh.indices,
            pivot: Vec3::ZERO,
        }
    }
}
impl<'a> From<&'a benilla_formats::RenderSubmesh> for PickMeshRef<'a> {
    fn from(mesh: &'a benilla_formats::RenderSubmesh) -> Self {
        Self {
            positions: &mesh.positions,
            normals: &mesh.normals,
            joints: &mesh.joints,
            weights: &mesh.weights,
            indices: &mesh.indices,
            pivot: mesh
                .billboard
                .as_ref()
                .map_or(Vec3::ZERO, |card| crate::wow_to_myth(card.pivot)),
        }
    }
}

/// The original two-sided Möller–Trumbore test. Local rays need not be unit.
pub fn ray_triangle(origin: Vec3, dir: Vec3, tri: &[Vec3; 3]) -> Option<f32> {
    let (e1, e2) = (tri[1] - tri[0], tri[2] - tri[0]);
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-8 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - tri[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t >= 0.0).then_some(t)
}

/// Source ray_submesh after the publisher's WoW-axis and billboard-pivot bake.
pub fn ray_submesh(
    mesh: &PickMesh,
    world: Affine3A,
    origin: Vec3,
    dir: Vec3,
    inflate: bool,
) -> Option<f32> {
    ray_submesh_ref(mesh.into(), world, origin, dir, inflate)
}

pub fn ray_submesh_ref(
    mesh: PickMeshRef<'_>,
    world: Affine3A,
    origin: Vec3,
    dir: Vec3,
    inflate: bool,
) -> Option<f32> {
    if inflate && mesh.normals.len() != mesh.positions.len() {
        return None;
    }
    let inverse = world.inverse();
    let local_origin = inverse.transform_point3(origin);
    let local_dir = inverse.transform_vector3(dir);
    let pos = |i: u32| {
        let p = Vec3::from(*mesh.positions.get(i as usize)?) - mesh.pivot;
        Some(if inflate {
            p + Vec3::from(mesh.normals[i as usize])
        } else {
            p
        })
    };
    mesh.indices
        .chunks_exact(3)
        .filter_map(|t| {
            ray_triangle(
                local_origin,
                local_dir,
                &[pos(t[0])?, pos(t[1])?, pos(t[2])?],
            )
        })
        .fold(None::<f32>, |acc, t| Some(acc.map_or(t, |a| a.min(t))))
}

/// Source ray_posed_mesh, with Bevy attribute access replaced by typed streams.
pub fn ray_posed_mesh(
    mesh: &PickMesh,
    palette: &[Mat4],
    origin: Vec3,
    dir: Vec3,
    inflate: bool,
) -> Option<f32> {
    ray_posed_mesh_ref(mesh.into(), palette, origin, dir, inflate)
}

pub fn ray_posed_mesh_ref(
    mesh: PickMeshRef<'_>,
    palette: &[Mat4],
    origin: Vec3,
    dir: Vec3,
    inflate: bool,
) -> Option<f32> {
    if mesh.joints.len() != mesh.positions.len()
        || mesh.weights.len() != mesh.positions.len()
        || (inflate && mesh.normals.len() != mesh.positions.len())
    {
        return None;
    }
    let world: Vec<Vec3> = mesh
        .positions
        .iter()
        .enumerate()
        .zip(mesh.joints.iter().zip(mesh.weights))
        .map(|((i, p), (j, w))| {
            let mut m = Mat4::ZERO;
            for k in 0..4 {
                if w[k] > 0.0 {
                    if let Some(mk) = palette.get(j[k] as usize) {
                        m += *mk * w[k];
                    }
                }
            }
            let mut out = (m * Vec3::from(*p).extend(1.)).truncate();
            if inflate {
                out += m.transform_vector3(Vec3::from(mesh.normals[i]));
            }
            out
        })
        .collect();
    mesh.indices
        .chunks_exact(3)
        .filter_map(|t| {
            // Decode validates these indices; retaining a checked read prevents a
            // malformed transport record from making input handling panic.
            ray_triangle(
                origin,
                dir,
                &[
                    *world.get(t[0] as usize)?,
                    *world.get(t[1] as usize)?,
                    *world.get(t[2] as usize)?,
                ],
            )
        })
        .fold(None::<f32>, |acc, t| Some(acc.map_or(t, |a| a.min(t))))
}

/// Playing-sequence sphere broad phase. A zero/absent authored radius bypasses
/// this optimization, including for halo; no fabricated idle-box rejection.
pub fn sphere_admits(origin: Vec3, dir: Vec3, centre: Vec3, radius: f32) -> bool {
    if !(radius > 0.) {
        return true;
    }
    let along = (centre - origin).dot(dir).max(0.);
    (centre - origin - dir * along).length_squared() <= radius * radius
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub id: u64,
    pub priority: u32,
    pub distance: f32,
}

/// Original update_hover pass ordering. Iterator order is the host's stable
/// candidate order; strict distance comparisons keep the first equal hit.
pub fn choose(
    exact: impl IntoIterator<Item = Hit>,
    halo: impl FnOnce() -> Vec<Hit>,
    previous: Option<u64>,
    occlusion: f32,
) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    for hit in exact {
        if best.is_none_or(|old| hit.distance < old.distance) {
            best = Some(hit);
        }
    }
    if best.is_none() {
        for mut hit in halo() {
            if previous == Some(hit.id) {
                hit.priority = u32::MAX;
            }
            if best.is_none_or(|old| {
                hit.priority > old.priority
                    || (hit.priority == old.priority && hit.distance < old.distance)
            }) {
                best = Some(hit);
            }
        }
    }
    best.filter(|hit| !(occlusion < hit.distance))
}

/// Only static map-doodad opaque batches participate in the world trace.
pub fn occludes_pick(static_doodad: bool, blend: benilla_formats::ModelBlend) -> bool {
    static_doodad && blend == benilla_formats::ModelBlend::Opaque
}

#[cfg(test)]
#[path = "source_pick/reference_fixtures.rs"]
mod reference_fixtures;
