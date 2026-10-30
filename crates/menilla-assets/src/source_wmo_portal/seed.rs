//! The current-group down-ray: which room the camera is in, and which flood roots follow.
//!
//! The 1.12 client's per-frame probe (`0x6821f0` → `0x6be250` → `0x6a3f80`) casts 1760 yd down
//! from the eye, and the nearest crossing wins:
//!
//! - Leg A, walking-collision faces (the collision BSP, MOPY mask `0x84`): every non-DETAIL face,
//!   with no orientation filter.
//! - Leg B, portal crossings (`0x6a3f80`): the eye's side of the portal plane picks the group
//!   (`group_a iff (signed_dist ≥ 0) == (side > 0)`). A near-parallel portal (`|denom| < 1e-4`)
//!   counts only within the 0.1 yd snap of its plane (`0x7c22b0`), and a crossing within about
//!   1e-4 of the nearest face hit still wins (`0x80c4f4`).
//! - The terrain race: the WMO hit is dropped only when terrain on the same segment is strictly
//!   nearer (`0x6822a2`; the unreached point query `0x670250` arbitrates alike at `0x670345`, and
//!   the live entity query `0x6703a0` attaches by the same ray, `0x6a8a20`). Terrain above the
//!   eye is off the segment, so a tunnel under a hill stays inside.
//!
//! The verdict is the in-group plus, for a portal win, the across-group: the containing-group set
//! `0xc7cd88`, each flooded as its own root (`0x6b3bd4`–`0x6b3c10`). An exterior winner or no
//! crossing is outside.
//!
//! Deviation: when legs A and B both miss and no terrain lies at or below the eye, Leg C runs the
//! same race over the camera-only faces (DETAIL without NOCAMCOLLIDE), because the 1.12 client
//! blanks the whole building from a pocket floored only with DETAIL faces, as at the Deadmines
//! entrance.

use super::column_grid::ColumnGrid;
use super::{WmoGroupNav, WmoModel, WmoPortalInfo, WmoPortalRef};
pub use benilla_formats::triangle_z_at as floor_z_at;

use super::{
    point_in_poly_2d, portal_poly, EXTERIOR, MAX_FLOOR_DROP, NEAREST_TIE_YD, PORTAL_NEAR_PARALLEL,
    PORTAL_PLANE_SNAP,
};

/// The down-ray's verdict: the camera's group and, when the nearest crossing was a portal, the
/// group across it, both flood roots (the containing-group set `0xc7cd88`). Outside, both are
/// `None`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct DownRaySeeds {
    pub in_group: Option<usize>,
    pub across: Option<usize>,
}

/// The eye's current group, by the module doc's mechanism, over the asset's stored pieces;
/// `terrain_z` is in this model's local space.
pub fn down_ray_seeds(model: &WmoModel, eye: [f32; 3], terrain_z: Option<f32>) -> DownRaySeeds {
    down_ray_seeds_scored(model, eye, terrain_z, None).0
}

/// [`down_ray_seeds`] with the winning hit's depth below the eye, which the placements race on:
/// `0x6be250` shares one fraction across every instance, and an exterior best clears the claim.
/// `shared` is the best depth the earlier placements set: a face must beat it strictly and a
/// portal comes within the tie of it. An exterior winner is outside but keeps its depth; a miss, a
/// hit past the floor drop, a hit the terrain beats and nothing past `shared` have none.
pub fn down_ray_seeds_scored(
    model: &WmoModel,
    eye: [f32; 3],
    terrain_z: Option<f32>,
    shared: Option<f32>,
) -> (DownRaySeeds, Option<f32>) {
    down_ray_pick_scored(
        &model.group_collision_tris,
        &model.group_collision_grids,
        &model.group_camera_only_tris,
        &model.group_nav,
        &model.portal_vertices,
        &model.portal_infos,
        &model.portal_refs,
        eye,
        terrain_z,
        shared,
    )
}

/// [`down_ray_pick_scored`]'s verdict over the pieces a test builds.
#[cfg(test)]
pub fn down_ray_pick(
    tris: &[Vec<[[f32; 3]; 3]>],
    grids: &[Option<ColumnGrid>],
    camera_only_tris: &[Vec<[[f32; 3]; 3]>],
    nav: &[WmoGroupNav],
    portal_vertices: &[[f32; 3]],
    portal_infos: &[WmoPortalInfo],
    portal_refs: &[WmoPortalRef],
    eye: [f32; 3],
    terrain_z: Option<f32>,
) -> DownRaySeeds {
    down_ray_pick_scored(
        tris,
        grids,
        camera_only_tris,
        nav,
        portal_vertices,
        portal_infos,
        portal_refs,
        eye,
        terrain_z,
        None,
    )
    .0
}

/// The eye's current group, by the module doc's mechanism, and the winning hit's depth, as
/// [`down_ray_seeds_scored`] gives it. `terrain_z` is the terrain height under the eye in WMO model
/// space, or `None` where there is none to hit: off the streamed tiles, or a hole cut through the
/// ground into this interior.
fn down_ray_pick_scored(
    tris: &[Vec<[[f32; 3]; 3]>],
    grids: &[Option<ColumnGrid>],
    camera_only_tris: &[Vec<[[f32; 3]; 3]>],
    nav: &[WmoGroupNav],
    portal_vertices: &[[f32; 3]],
    portal_infos: &[WmoPortalInfo],
    portal_refs: &[WmoPortalRef],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    shared: Option<f32>,
) -> (DownRaySeeds, Option<f32>) {
    // Broad phase: the column inside the group's XY bounds, its bottom at or below the eye.
    let in_column = |g: &WmoGroupNav| {
        eye[0] >= g.bbox_min[0]
            && eye[0] <= g.bbox_max[0]
            && eye[1] >= g.bbox_min[1]
            && eye[1] <= g.bbox_max[1]
            && g.bbox_min[2] <= eye[2]
    };

    // Leg A, walking-collision faces: the highest crossing at or below the eye, strictly nearer
    // than the fraction the earlier placements set.
    let mut best_z = shared.map_or(f32::NEG_INFINITY, |d| eye[2] - d);
    let mut best: Option<usize> = None;
    for (gi, g) in nav.iter().enumerate() {
        if !in_column(g) {
            continue;
        }
        // The column index, where the group has one, yields the same faces in the same order.
        let mut consider = |tri: &[[f32; 3]; 3]| {
            if let Some(z) = floor_z_at(tri, eye[0], eye[1]) {
                if z <= eye[2] && z > best_z {
                    best_z = z;
                    best = Some(gi);
                }
            }
        };
        let group_tris = tris.get(gi).map(Vec::as_slice).unwrap_or_default();
        match grids.get(gi).and_then(Option::as_ref) {
            Some(grid) => {
                for i in grid.candidates(eye[0], eye[1]) {
                    if let Some(tri) = group_tris.get(i) {
                        consider(tri);
                    }
                }
            }
            None => group_tris.iter().for_each(&mut consider),
        }
    }

    // Leg B, portal crossings (`0x6a3f80`): the nearest crossing alone, a hit at most the shortest
    // so far kept (`0x6a4111`, so the later of equals), as (z, chosen group, across).
    let mut nearest: Option<(f32, usize, Option<usize>)> = None;
    for (gi, g) in nav.iter().enumerate() {
        if !in_column(g) {
            continue;
        }
        let start = g.ref_start as usize;
        let end = (start + g.ref_count as usize).min(portal_refs.len());
        for r in &portal_refs[start..end] {
            let Some(info) = portal_infos.get(r.portal as usize) else {
                continue;
            };
            let [nx, ny, nz, d] = info.plane;
            let z = if nz.abs() < PORTAL_NEAR_PARALLEL {
                // A vertical doorway: crossed, at the eye, only within the 0.1 yd snap.
                if (nx * eye[0] + ny * eye[1] + nz * eye[2] + d).abs() > PORTAL_PLANE_SNAP {
                    continue;
                }
                eye[2]
            } else {
                let z = -(nx * eye[0] + ny * eye[1] + d) / nz;
                if z > eye[2] {
                    continue; // the crossing is above the eye (t < 0)
                }
                z
            };
            if nearest.is_some_and(|(pz, ..)| z < pz) {
                continue; // farther than the shortest so far
            }
            let Some(verts) = portal_poly(portal_vertices, info) else {
                continue;
            };
            if !point_in_poly_dominant(verts, info.plane, [eye[0], eye[1], z]) {
                continue;
            }
            // The plane-side pick (`0x6a4130..0x6a4159`): the eye's side, oriented by `side`, picks
            // the walked group or the neighbour.
            let d_signed = nx * eye[0] + ny * eye[1] + nz * eye[2] + d;
            let chosen = if (d_signed >= 0.0) == (r.side > 0) {
                gi
            } else {
                r.group as usize
            };
            // A dead neighbour ref (`0xffff`) is no room: leave the crossing to the mirrored ref.
            if nav.get(chosen).is_none() {
                continue;
            }
            let other = if chosen == gi { r.group as usize } else { gi };
            let across = (nav.get(other).is_some() && other != chosen).then_some(other);
            nearest = Some((z, chosen, across));
        }
    }
    // Then raced once against the face best (`0x6be421`-`0x6be434`): taken while `best − z < tie`,
    // strictly, a NaN refused, so a coincident portal wins.
    let mut across: Option<usize> = None;
    if let Some((z, chosen, other)) = nearest {
        if (best_z - z).partial_cmp(&NEAREST_TIE_YD) == Some(std::cmp::Ordering::Less) {
            best_z = z;
            best = Some(chosen);
            across = other;
        }
    }

    // Outside: nothing within the ray, or an exterior winner; the client appends no seeds.
    let Some(in_group) = best else {
        // Leg C, the camera-void fallback (the module doc's deviation): only when both legs missed
        // in every placement and no terrain lies at or below the eye. Leg A's rules; one root, no
        // `across`.
        if shared.is_some() || terrain_z.is_some_and(|tz| tz <= eye[2]) {
            return (DownRaySeeds::default(), None);
        }
        let mut fb_z = f32::NEG_INFINITY;
        let mut fb: Option<usize> = None;
        for (gi, g) in nav.iter().enumerate() {
            if !in_column(g) {
                continue;
            }
            for tri in camera_only_tris.get(gi).into_iter().flatten() {
                if let Some(z) = floor_z_at(tri, eye[0], eye[1]) {
                    if z <= eye[2] && z > fb_z {
                        fb_z = z;
                        fb = Some(gi);
                    }
                }
            }
        }
        let Some(fb) = fb.filter(|_| eye[2] - fb_z <= MAX_FLOOR_DROP) else {
            return (DownRaySeeds::default(), None);
        };
        let named = nav
            .get(fb)
            .is_some_and(|n| n.flags & EXTERIOR == 0)
            .then_some(fb);
        let seeds = DownRaySeeds {
            in_group: named,
            across: None,
        };
        return (seeds, Some(eye[2] - fb_z));
    };
    if eye[2] - best_z > MAX_FLOOR_DROP {
        return (DownRaySeeds::default(), None);
    }
    // The terrain race: terrain above the eye is off the segment; terrain strictly nearer than the
    // WMO hit is open ground, outside; a tie keeps the WMO (the client's strict `<`).
    if terrain_z.is_some_and(|tz| tz <= eye[2] && tz > best_z) {
        return (DownRaySeeds::default(), None);
    }
    let depth = Some(eye[2] - best_z);
    // An exterior winner is outside, its depth kept for the race across placements.
    if nav.get(in_group).is_none_or(|g| g.flags & EXTERIOR != 0) {
        return (DownRaySeeds::default(), depth);
    }
    let seeds = DownRaySeeds {
        in_group: Some(in_group),
        across,
    };
    (seeds, depth)
}

/// The zone-text ray length, the client's `[0x8022cc]` = 1000.0; the render probe's is 1760.
const ZONE_RAY_LEN: f32 = 1000.0;

/// The position-cast indoor predicate, faces only: the CGLight node's down-ray attach `0x6a8a20`
/// casts [`ZONE_RAY_LEN`] down, races terrain against WMO faces with the WMO winning ties
/// (`0x6a8b15`), and classifies the winning group's flags against `outdoor_mask`. The classify
/// `0x6a87f0` has two sinks:
///
/// - zone-text (`[node+0x90]` bit 0): [`EXTERIOR`] alone, so a `0x40`-only street is indoors;
/// - unit lighting (`[node+0xc]`): `EXTERIOR | EXTERIOR_LIT`, the fork on `MOGI & 0x48`
///   (`0x6a880d`, `0x6a8823`).
///
/// The portal leg belongs to the camera's render seed alone: a doorway plane under the eye must
/// not claim the interior. `None` is outdoors; [`down_ray_claim`] keeps an outdoor-class winner.
#[cfg(test)]
pub fn area_down_ray(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
) -> Option<usize> {
    down_ray_claim(tris, bounds, grids, nav, eye, terrain_z, outdoor_mask)
        .and_then(|c| (!c.outdoor).then_some(c.group))
}

/// A position-cast ray's claim on one placement before the outdoor collapse: the winning face's
/// group, its depth, and its outdoor class under the caller's mask.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DownRayClaim {
    pub group: usize,
    /// Depth (yd) of the winning face along the cast. Placements are rigid, so depths compare
    /// across placements: the light chain's one global nearest hit.
    pub depth: f32,
    /// The winning group carries a flag in the caller's `outdoor_mask`.
    pub outdoor: bool,
}

/// `area_down_ray` without the outdoor collapse: the light chain tells an outdoor-class face (a
/// deck) from open terrain.
pub fn down_ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
) -> Option<DownRayClaim> {
    ray_claim(
        tris,
        bounds,
        grids,
        nav,
        eye,
        terrain_z,
        outdoor_mask,
        false,
    )
}

/// The same claim cast upward: the containment lane's retry, and only that. `0x6a8ed0` anchors a
/// GameObject's light node at its world bounding-box centre (`[node+0x5c]`), and that box is the M2
/// header's authored one (`0x713640` copies `MD20+0xB4`, not the collision box `0x713700` copies),
/// which can put a particle-heavy model's anchor 40 yd under its floor. The reference retries
/// 1000 yd upward (`0x6a908d`, `0x6a9093`). No terrain race: a cast up from under a floor cannot
/// lose to the ground below it.
pub fn up_ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    outdoor_mask: u32,
) -> Option<DownRayClaim> {
    ray_claim(tris, bounds, grids, nav, eye, None, outdoor_mask, true)
}

/// The shared body: `up` flips which side of the probe a face must lie on; the nearest in the
/// cast's direction wins.
fn ray_claim(
    tris: &[Vec<[[f32; 3]; 3]>],
    bounds: &[Option<([f32; 3], [f32; 3])>],
    grids: &[Option<ColumnGrid>],
    nav: &[WmoGroupNav],
    eye: [f32; 3],
    terrain_z: Option<f32>,
    outdoor_mask: u32,
    up: bool,
) -> Option<DownRayClaim> {
    // Candidates are per face: the client's query has no bbox, portals or camera (`0x6a8a20`).
    // The broad phase is the AABB of the faces themselves (`group_collision_bounds`), never a
    // group's authored box, which can float above its own floor; so the cull is exact.
    let column_owned = |gi: usize| {
        bounds.get(gi).copied().flatten().is_some_and(|(min, max)| {
            eye[0] >= min[0]
                && eye[0] <= max[0]
                && eye[1] >= min[1]
                && eye[1] <= max[1]
                && if up {
                    max[2] >= eye[2]
                } else {
                    min[2] <= eye[2]
                }
        })
    };
    let mut best_z = if up { f32::INFINITY } else { f32::NEG_INFINITY };
    let mut best: Option<usize> = None;
    for (gi, group_tris) in tris.iter().enumerate() {
        if !column_owned(gi) {
            continue;
        }
        // Narrow phase: the column index, else every face. The index keeps ascending order, so an
        // exact-`z` tie resolves first-wins as the linear scan does.
        let mut consider = |tri: &[[f32; 3]; 3]| {
            if let Some(z) = floor_z_at(tri, eye[0], eye[1]) {
                let ahead = if up { z >= eye[2] } else { z <= eye[2] };
                let nearer = if up { z < best_z } else { z > best_z };
                if ahead && nearer {
                    best_z = z;
                    best = Some(gi);
                }
            }
        };
        match grids.get(gi).and_then(Option::as_ref) {
            Some(grid) => {
                for i in grid.candidates(eye[0], eye[1]) {
                    if let Some(tri) = group_tris.get(i) {
                        consider(tri);
                    }
                }
            }
            None => group_tris.iter().for_each(&mut consider),
        }
    }
    let in_group = best?;
    // Beyond the ray: no claim.
    let depth = if up { best_z - eye[2] } else { eye[2] - best_z };
    if depth > ZONE_RAY_LEN {
        return None;
    }
    // The terrain race: strictly nearer terrain wins the column; a tie keeps the WMO
    // (`0x6a8b15`, `t_wmo <= t_terr`).
    if terrain_z.is_some_and(|tz| tz <= eye[2] && tz > best_z) {
        return None;
    }
    // The winner's class under the caller's law (`0x6a87f0` against `outdoor_mask`).
    let outdoor = nav
        .get(in_group)
        .is_none_or(|g| g.flags & outdoor_mask != 0);
    Some(DownRayClaim {
        group: in_group,
        depth,
        outdoor,
    })
}

/// Point-in-polygon with the plane's dominant axis projected out (the client's `0x7c23e0`), for a
/// point on or near the plane.
fn point_in_poly_dominant(verts: &[[f32; 3]], plane: [f32; 4], p: [f32; 3]) -> bool {
    let (u, v) = dominant_axes(plane);
    point_in_poly_2d(verts.iter().map(|q| (q[u], q[v])), (p[u], p[v]))
}

/// The two axes spanning a plane's dominant-axis projection (drop the normal's largest component).
pub(super) fn dominant_axes(plane: [f32; 4]) -> (usize, usize) {
    let [nx, ny, nz, _] = plane;
    if nx.abs() >= ny.abs() && nx.abs() >= nz.abs() {
        (1, 2)
    } else if ny.abs() >= nz.abs() {
        (0, 2)
    } else {
        (0, 1)
    }
}
