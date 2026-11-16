//! Player/body liquid audience, independent of a renderer or camera claim.
//! Pinned source_wmo_portal/{body,seed,terrain,runtime}.rs and benilla world_point.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::liquid::{
    self, LiquidClaim, LiquidSource, PlacementId, PlacementTransform, WaterChunkInfo, WmoPool,
    WmoRoom,
};
use benilla_formats::{environment::RegionEnvironment, LiquidKind};
use glam::{Affine3A, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LiquidWorld {
    origin: [f32; 3],
    // Resident query payloads are immutable between publications. A cloned
    // body snapshot shares them independently of its dynamic collider list.
    surfaces: Arc<Vec<WaterChunkInfo>>,
    terrain: Arc<Vec<Terrain>>,
    terrain_tiles: Arc<std::collections::BTreeMap<[i32; 2], Vec<usize>>>,
    models: Arc<Vec<RoomModel>>,
    placements: Arc<Vec<RoomPlacement>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Terrain {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    holes: u16,
    tile: [i32; 2],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RoomGroup {
    flags: u32,
    triangles: Vec<[[f32; 3]; 3]>,
    grid: Option<crate::room_column::ColumnGrid>,
    bounds: Option<([f32; 3], [f32; 3])>,
    flooded: Option<LiquidKind>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RoomModel {
    groups: Vec<RoomGroup>,
    bounds: Option<([f32; 3], [f32; 3])>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RoomPlacement {
    id: PlacementId,
    model: usize,
    transform: PlacementTransform,
}

/// Only the authoritative player's cache. It is not serialized into snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiquidSubject {
    previous: Option<(Vec3, LiquidClaim)>,
}

fn axis(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[1], p[2], -p[0])
}
fn wow(p: Vec3) -> [f32; 3] {
    [-p.z, -p.x, p.y]
}
fn bounds(triangles: impl Iterator<Item = [[f32; 3]; 3]>) -> Option<([f32; 3], [f32; 3])> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for triangle in triangles {
        for p in triangle {
            any = true;
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
    }
    any.then_some((lo, hi))
}
impl LiquidWorld {
    /// Preparation retains model/group/placement order and the original wet grids.
    /// `origin` is absolute source-render XYZ; queries accept region-local XYZ.
    pub fn prepare(environment: &RegionEnvironment, origin: [f32; 3]) -> Self {
        let mut surfaces = environment
            .adt_liquids
            .iter()
            .map(|l| {
                liquid::wet_footprint(
                    &l.mesh,
                    &PlacementTransform::IDENTITY,
                    LiquidSource::AdtChunk,
                )
            })
            .collect::<Vec<_>>();
        let models = environment
            .wmo_models
            .iter()
            .map(|model| {
                let groups = model
                    .groups
                    .iter()
                    .map(|group| match group {
                        Some(g) => RoomGroup {
                            flags: g.nav.flags,
                            grid: crate::room_column::ColumnGrid::build(
                                g.walking_triangles.len(),
                                |i| {
                                    let (lo, hi) = bounds(std::iter::once(g.walking_triangles[i]))
                                        .expect("one triangle");
                                    ([lo[0], lo[1]], [hi[0], hi[1]])
                                },
                            ),
                            triangles: g.walking_triangles.clone(),
                            bounds: bounds(g.walking_triangles.iter().copied()),
                            flooded: (g.nav.group_liquid != benilla_formats::NO_GROUP_LIQUID)
                                .then(|| LiquidKind::from_nibble((g.nav.group_liquid & 0xf) as u8))
                                .flatten(),
                        },
                        None => RoomGroup {
                            flags: 0,
                            triangles: Vec::new(),
                            grid: None,
                            bounds: None,
                            flooded: None,
                        },
                    })
                    .collect::<Vec<_>>();
                let bounds = bounds(groups.iter().flat_map(|g| g.triangles.iter().copied()));
                RoomModel { groups, bounds }
            })
            .collect::<Vec<_>>();
        let mut placements = Vec::new();
        for placement in &environment.wmo_placements {
            let model = &environment.wmo_models[placement.model as usize];
            let transform = PlacementTransform {
                translation: Vec3::from_array(placement.transform.translation),
                rotation: Quat::from_array(placement.transform.rotation),
                scale: Vec3::from_array(placement.transform.scale),
            };
            let has_instance = (!model.portal_refs.is_empty() && !model.portal_infos.is_empty())
                || model.wmo_id != 0;
            for (group, g) in model.groups.iter().enumerate() {
                let Some(g) = g else { continue };
                if let Some(mesh) = &g.liquid {
                    let owner = has_instance.then_some(WmoRoom {
                        instance: placement.id,
                        group: group as u16,
                    });
                    surfaces.push(liquid::wet_footprint(
                        mesh,
                        &transform,
                        LiquidSource::WmoGroup(WmoPool::new(owner, &transform, g.bounds.as_ref())),
                    ));
                }
            }
            if has_instance {
                placements.push(RoomPlacement {
                    id: placement.id,
                    model: placement.model as usize,
                    transform,
                });
            }
        }
        let mut terrain_tiles = std::collections::BTreeMap::<[i32; 2], Vec<usize>>::new();
        for (i, g) in environment.terrain.iter().enumerate() {
            terrain_tiles.entry(g.tile).or_default().push(i);
        }
        Self {
            origin,
            surfaces: surfaces.into(),
            models: models.into(),
            placements: placements.into(),
            terrain_tiles: terrain_tiles.into(),
            terrain: environment
                .terrain
                .iter()
                .map(|g| Terrain {
                    positions: g.positions.clone(),
                    indices: g.indices.clone(),
                    holes: g.holes,
                    tile: g.tile,
                })
                .collect::<Vec<_>>()
                .into(),
        }
    }
    pub fn surface_count(&self) -> usize {
        self.surfaces.len()
    }
    pub fn surfaces(&self) -> &[WaterChunkInfo] {
        &self.surfaces
    }
    pub fn origin(&self) -> [f32; 3] {
        self.origin
    }
    pub fn surface_at(
        &self,
        local: [f32; 3],
        subject: &mut LiquidSubject,
        reach: f32,
    ) -> Option<f32> {
        let absolute = Vec3::from_array(local) + Vec3::from_array(self.origin);
        let claim = if let Some((at, claim)) = subject
            .previous
            .filter(|(at, _)| at.distance_squared(absolute) < 0.25 * 0.25)
        {
            let _ = at;
            claim
        } else {
            let room = self
                .room_at(absolute, 0.)
                .or_else(|| self.room_at(absolute, reach.max(2.)));
            let claim = room.map_or(LiquidClaim::Outdoors, |(room, flooded)| {
                LiquidClaim::Inside { room, flooded }
            });
            subject.previous = Some((absolute, claim));
            claim
        };
        liquid::liquid_at(self.surfaces.iter(), wow(absolute), claim)
            .map(|hit| hit.surface_z - self.origin[1])
    }
    /// A stroke resamples the landing grid with this frame's same player room claim.
    pub fn surface_in_claim(&self, local: [f32; 3], subject: &LiquidSubject) -> Option<f32> {
        let absolute = Vec3::from_array(local) + Vec3::from_array(self.origin);
        let claim = subject
            .previous
            .map_or(LiquidClaim::Unknown, |(_, claim)| claim);
        liquid::liquid_at(self.surfaces.iter(), wow(absolute), claim)
            .map(|hit| hit.surface_z - self.origin[1])
    }
    fn room_at(&self, feet: Vec3, rise: f32) -> Option<(WmoRoom, Option<LiquidKind>)> {
        let probe = feet + Vec3::Y * (0.1 + rise);
        let terrain = self.terrain_height(wow(probe));
        let mut best: Option<(f32, WmoRoom, bool, Option<LiquidKind>)> = None;
        for placement in self.placements.iter() {
            let model = &self.models[placement.model];
            let t = placement.transform;
            let inverse =
                Affine3A::from_scale_rotation_translation(t.scale, t.rotation, t.translation)
                    .inverse();
            let eye = wow(inverse.transform_point3(probe));
            let column = |bounds: Option<([f32; 3], [f32; 3])>| {
                bounds.is_some_and(|(lo, hi)| {
                    eye[0] >= lo[0]
                        && eye[0] <= hi[0]
                        && eye[1] >= lo[1]
                        && eye[1] <= hi[1]
                        && lo[2] <= eye[2]
                })
            };
            if !column(model.bounds) {
                continue;
            }
            let terrain_local = terrain.map(|height| {
                wow(inverse.transform_point3(Vec3::new(probe.x, height, probe.z)))[2]
            });
            let mut hit: Option<(f32, usize)> = None;
            for (index, group) in model.groups.iter().enumerate() {
                if !column(group.bounds) {
                    continue;
                }
                let mut consider = |triangle: &[[f32; 3]; 3]| {
                    if let Some(z) = benilla_formats::triangle_z_at(triangle, eye[0], eye[1]) {
                        if z <= eye[2] && hit.is_none_or(|(previous, _)| z > previous) {
                            hit = Some((z, index));
                        }
                    }
                };
                if let Some(grid) = &group.grid {
                    for i in grid.candidates(eye[0], eye[1]) {
                        if let Some(triangle) = group.triangles.get(i) {
                            consider(triangle);
                        }
                    }
                } else {
                    for triangle in &group.triangles {
                        consider(triangle);
                    }
                }
            }
            let Some((z, index)) = hit else { continue };
            let depth = eye[2] - z;
            if depth > 1000. || terrain_local.is_some_and(|height| height <= eye[2] && height > z) {
                continue;
            }
            let group = &model.groups[index];
            if best.as_ref().is_none_or(|(d, ..)| depth < *d) {
                best = Some((
                    depth,
                    WmoRoom {
                        instance: placement.id,
                        group: index as u16,
                    },
                    group.flags & 0x8 != 0,
                    group.flooded,
                ));
            }
        }
        best.filter(|(_, _, outdoors, _)| !*outdoors)
            .map(|(_, room, _, flooded)| (room, flooded))
    }
    fn terrain_height(&self, p: [f32; 3]) -> Option<f32> {
        let (tx, ty) = benilla_formats::world_to_tile(p[0], p[1]);
        let ids = self.terrain_tiles.get(&[tx as i32, ty as i32])?;
        if ids.len() == 256 {
            let nw = *self.terrain[*ids.first()?].positions.first()?;
            let row = (nw[0] - p[0]) / benilla_formats::CHUNK_SIZE;
            let col = (nw[1] - p[1]) / benilla_formats::CHUNK_SIZE;
            if (0. ..16.).contains(&row) && (0. ..16.).contains(&col) {
                return terrain_height(&self.terrain[ids[row as usize * 16 + col as usize]], p);
            }
        }
        ids.iter()
            .find_map(|&i| terrain_height(&self.terrain[i], p))
    }
}
fn terrain_height(t: &Terrain, p: [f32; 3]) -> Option<f32> {
    let nw = *t.positions.first()?;
    let south = (nw[0] - p[0]) / benilla_formats::TILE_SIZE * 16.;
    let east = (nw[1] - p[1]) / benilla_formats::TILE_SIZE * 16.;
    if !(0. ..=1.).contains(&south) || !(0. ..=1.).contains(&east) {
        return None;
    }
    let sample = |tri: [[f32; 3]; 3]| {
        let [a, b, c] = tri.map(axis);
        let n = (b - a).cross(c - a).normalize_or_zero();
        if n.dot(Vec3::NEG_Y) > f32::from_bits(0xb727_c5ac) {
            None
        } else {
            benilla_formats::triangle_z_at(&tri, p[0], p[1])
        }
    };
    if t.positions.len() == 145 {
        let row = ((south * 8.) as u32).min(7);
        let col = ((east * 8.) as u32).min(7);
        if t.holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
            return None;
        }
        let tl = (row * 17 + col) as usize;
        let (tr, bl, br, ctr) = (tl + 1, tl + 17, tl + 18, (row * 17 + 9 + col) as usize);
        let p = |i| t.positions[i];
        return [
            [p(ctr), p(tl), p(bl)],
            [p(ctr), p(bl), p(br)],
            [p(ctr), p(br), p(tr)],
            [p(ctr), p(tr), p(tl)],
        ]
        .into_iter()
        .find_map(sample);
    }
    t.indices.as_chunks::<3>().0.iter().find_map(|tri| {
        sample([
            *t.positions.get(tri[0] as usize)?,
            *t.positions.get(tri[1] as usize)?,
            *t.positions.get(tri[2] as usize)?,
        ])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_storeys() -> LiquidWorld {
        let floor = |height| {
            let triangles = vec![
                [[-5., -5., height], [5., -5., height], [5., 5., height]],
                [[-5., -5., height], [5., 5., height], [-5., 5., height]],
            ];
            RoomGroup {
                flags: 0,
                bounds: bounds(triangles.iter().copied()),
                triangles,
                grid: None,
                flooded: None,
            }
        };
        let groups = vec![floor(3.), floor(8.)];
        LiquidWorld {
            models: vec![RoomModel {
                bounds: bounds(groups.iter().flat_map(|g| g.triangles.iter().copied())),
                groups,
            }]
            .into(),
            placements: vec![RoomPlacement {
                id: PlacementId(5),
                model: 0,
                transform: PlacementTransform::IDENTITY,
            }]
            .into(),
            ..Default::default()
        }
    }

    #[test]
    fn body_reach_retries_above_an_embedded_origin_without_claiming_upper_storey() {
        let world = two_storeys();
        let mut short = LiquidSubject::default();
        world.surface_at([0.; 3], &mut short, 2.);
        assert!(matches!(short.previous, Some((_, LiquidClaim::Outdoors))));
        let mut tall = LiquidSubject::default();
        world.surface_at([0.; 3], &mut tall, 4.);
        assert!(matches!(
            tall.previous,
            Some((
                _,
                LiquidClaim::Inside {
                    room: WmoRoom {
                        instance: PlacementId(5),
                        group: 0
                    },
                    ..
                }
            ))
        ));
        // A successful first pass is never replaced by the higher retry.
        let mut above_floor = LiquidSubject::default();
        world.surface_at([0., 3., 0.], &mut above_floor, 10.);
        assert!(matches!(
            above_floor.previous,
            Some((
                _,
                LiquidClaim::Inside {
                    room: WmoRoom {
                        instance: PlacementId(5),
                        group: 0
                    },
                    ..
                }
            ))
        ));
    }

    #[test]
    fn liquid_snapshots_keep_value_serde_and_detach_edited_room_placements() {
        let original = two_storeys();
        let snapshot = serde_json::to_value(&original).unwrap();
        assert!(snapshot["surfaces"].is_array() && snapshot["terrain"].is_array());
        assert!(snapshot["terrain_tiles"].is_object());
        assert!(snapshot["models"].is_array() && snapshot["placements"].is_array());
        let restored: LiquidWorld = serde_json::from_value(snapshot.clone()).unwrap();
        assert_eq!(restored, original);
        let mut edited = original.clone();
        Arc::make_mut(&mut edited.placements)[0]
            .transform
            .translation
            .x += 30.;
        let mut standing = LiquidSubject::default();
        original.surface_at([0.; 3], &mut standing, 4.);
        assert!(matches!(
            standing.previous,
            Some((_, LiquidClaim::Inside { .. }))
        ));
        let mut moved = LiquidSubject::default();
        edited.surface_at([0.; 3], &mut moved, 4.);
        assert!(matches!(moved.previous, Some((_, LiquidClaim::Outdoors))));
        assert_eq!(serde_json::to_value(&original).unwrap(), snapshot);
        assert_ne!(edited, original);
    }
}
