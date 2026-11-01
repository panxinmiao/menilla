//! Source per-body room queries and draw election, independent of camera-room ownership.
//! Pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! wmo_portal/interior.rs, room_vis.rs and exterior_cull.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::runtime::terrain_z_local;
use super::seed::{down_ray_claim, up_ray_claim, DownRayClaim};
use super::visibility::{scene_window_frustum, ExteriorGate};
use super::*;
use std::collections::BTreeMap;

const POSITION_PROBE_LIFT: f32 = 0.1;
pub const ROOM_UNDER_FLOOR_TOLERANCE: f32 = 2.0;
const UNIT_ROOM_RESAMPLE_DIST_SQ: f32 = 0.25 * 0.25;

/// Pinned interior::track_unit_interiors retry reach, measured from the structural
/// body's origin to its transformed authored bound centre, never its posed box.
pub fn room_probe_reach(world_from_local: &Affine3A, bound: Option<&Aabb>) -> f32 {
    let pos = Vec3::from(world_from_local.translation);
    bound
        .map(|bound| {
            world_from_local
                .transform_point3(Vec3::from(bound.center))
                .y
                - pos.y
        })
        .unwrap_or(0.0)
        .max(ROOM_UNDER_FLOOR_TOLERANCE)
}

// Retain the source's shared nearest-claim loop; the body room path below uses
// only DownRay. Containment remains the distinct light-attachment lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightAttach {
    DownRay,
    Containment,
}

pub fn room_at(
    wmos: &[WmoModel],
    instances: &[(PlacementId, WmoPortalInstance)],
    terrain_height: &dyn Fn(Vec3) -> Option<f32>,
    feet_world: Vec3,
    reach: f32,
) -> Option<WmoRoom> {
    room_cast(wmos, instances, terrain_height, feet_world, 0.0)
        .or_else(|| room_cast(wmos, instances, terrain_height, feet_world, reach))
}

fn room_cast(
    wmos: &[WmoModel],
    instances: &[(PlacementId, WmoPortalInstance)],
    terrain_height: &dyn Fn(Vec3) -> Option<f32>,
    feet_world: Vec3,
    rise: f32,
) -> Option<WmoRoom> {
    let probe_world = feet_world + Vec3::Y * (POSITION_PROBE_LIFT + rise);
    let placements: Vec<(PlacementId, &WmoPortalInstance)> =
        instances.iter().map(|(id, inst)| (*id, inst)).collect();
    nearest_claim(
        wmos,
        &placements,
        terrain_height,
        probe_world,
        LightAttach::DownRay,
        EXTERIOR,
    )
    .filter(|(claim, ..)| !claim.outdoor)
    .map(|(claim, _, _, _, instance)| WmoRoom {
        instance,
        group: claim.group as u16,
    })
}

pub(super) type NearestClaim<'m, 'a, K> = (
    DownRayClaim,
    &'m WmoModel,
    &'a WmoPortalInstance,
    [f32; 3],
    K,
);

/// An attach ray's one global nearest hit (`0x6a8a20`, `0x6a8840`): each placement's claim from
/// `probe_world`, classified under `mask`, the nearest across placements winning.
pub(super) fn nearest_claim<'m, 'a, K: Copy>(
    wmos: &'m [WmoModel],
    instances: &[(K, &'a WmoPortalInstance)],
    terrain_height: &dyn Fn(Vec3) -> Option<f32>,
    probe_world: Vec3,
    attach: LightAttach,
    mask: u32,
) -> Option<NearestClaim<'m, 'a, K>> {
    let terrain = terrain_height(probe_world);
    let mut best: Option<NearestClaim<'m, 'a, K>> = None;
    // The containment lane's upward retry (`0x6a9093`, +1000 yd) runs only when the whole downward
    // pass found nothing, so no claim is arbitrated against one cast the other way.
    for retry_up in [false, true] {
        if retry_up && (best.is_some() || !matches!(attach, LightAttach::Containment)) {
            break;
        }
        for (key, inst) in instances.iter().copied() {
            let Some(model) = wmos.get(inst.model as usize) else {
                continue;
            };
            let local_from_world = inst.world_from_local.inverse();
            let probe_local = render_to_wow(local_from_world.transform_point3(probe_world));
            if !column_in_collision_bounds(model.collision_bounds, probe_local, retry_up) {
                continue; // no face of this building can own the probe column
            }
            let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, probe_world, z));
            let claim = if retry_up {
                up_ray_claim(
                    &model.group_collision_tris,
                    &model.group_collision_bounds,
                    &model.group_collision_grids,
                    &model.group_nav,
                    probe_local,
                    mask,
                )
            } else {
                down_ray_claim(
                    &model.group_collision_tris,
                    &model.group_collision_bounds,
                    &model.group_collision_grids,
                    &model.group_nav,
                    probe_local,
                    terrain_local,
                    mask,
                )
            };
            let Some(claim) = claim else {
                continue;
            };
            if best.as_ref().is_none_or(|(b, ..)| claim.depth < b.depth) {
                best = Some((claim, model, inst, probe_local, key));
            }
        }
    }
    best
}

fn column_in_collision_bounds(
    bounds: Option<([f32; 3], [f32; 3])>,
    probe: [f32; 3],
    up: bool,
) -> bool {
    bounds.is_some_and(|(min, max)| {
        probe[0] >= min[0]
            && probe[0] <= max[0]
            && probe[1] >= min[1]
            && probe[1] <= max[1]
            // The cast's own half-space: a downward ray hits nothing in a building wholly above the
            // probe, an upward one nothing in a building wholly below it.
            && if up { max[2] >= probe[2] } else { min[2] <= probe[2] }
    })
}

pub fn room_visible(
    visible: &[bool],
    nav: &[WmoGroupNav],
    refs: &[WmoPortalRef],
    group: u16,
) -> bool {
    let vis = |g: usize| visible.get(g).copied().unwrap_or(true);
    if vis(group as usize) {
        return true;
    }
    let Some(n) = nav.get(group as usize) else {
        return true;
    };
    let Some(hops) = refs.get(n.ref_start as usize..(n.ref_start as usize + n.ref_count as usize))
    else {
        return true;
    };
    hops.iter().any(|r| vis(r.group as usize))
}

/// Source UnitWmoRoom data without an ECS entity. A host only stores this after
/// a successful geometry query; missing required data is not an outdoor claim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitRoomClaim {
    room: Option<WmoRoom>,
    at: Vec3,
    generation: u32,
}
impl UnitRoomClaim {
    pub fn room(&self) -> Option<WmoRoom> {
        self.room
    }
    pub fn sampled_at(&self) -> Vec3 {
        self.at
    }
    pub fn generation(&self) -> u32 {
        self.generation
    }
    pub(super) fn reusable(&self, at: Vec3, generation: u32) -> bool {
        self.generation == generation && at.distance_squared(self.at) < UNIT_ROOM_RESAMPLE_DIST_SQ
    }
    pub(super) fn sampled(room: Option<WmoRoom>, at: Vec3, generation: u32) -> Self {
        Self {
            room,
            at,
            generation,
        }
    }
}

/// Whole-body election is distinct from model submesh visibility. The source
/// classifies every body's own feet; it never borrows the camera's room.
pub struct BodyVisibilityFrame<'a> {
    environment: &'a PreparedEnvironment,
    instances: BTreeMap<PlacementId, &'a PlacementPvs>,
    gate: ExteriorGate,
    full_view: Option<Frustum>,
}
impl<'a> BodyVisibilityFrame<'a> {
    pub fn new(
        environment: &'a PreparedEnvironment,
        camera: &'a CameraVerdict,
        clip: Option<Mat4>,
    ) -> Self {
        Self {
            environment,
            instances: camera.placements.iter().map(|p| (p.id, p)).collect(),
            gate: ExteriorGate::build(&camera.windows, clip),
            full_view: clip.and_then(|clip| scene_window_frustum([-1., -1., 1., 1.], &clip)),
        }
    }
    /// None means no WorldUnit bound: the source does not own that root. For a
    /// model not yet resolved the caller explicitly supplies an origin point.
    pub fn body(
        &self,
        room: Option<WmoRoom>,
        world_from_local: &Affine3A,
        bound: Option<&Aabb>,
    ) -> Option<bool> {
        let bound = bound?;
        let in_view = self
            .full_view
            .as_ref()
            .is_none_or(|f| f.intersects_obb(bound, world_from_local, true, true));
        Some(match room {
            Some(room) => {
                let room_admitted = self
                    .instances
                    .get(&room.instance)
                    .zip(self.environment.body_model(room.instance))
                    .is_none_or(|(inst, model)| {
                        room_visible(
                            &inst.visible,
                            &model.group_nav,
                            &model.portal_refs,
                            room.group,
                        )
                    });
                room_admitted && in_view
            }
            None => match &self.gate {
                ExteriorGate::Open => in_view,
                ExteriorGate::Windows(_) => self.gate.admits(world_from_local, Some(bound)),
            },
        })
    }
}
