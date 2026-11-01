//! Pinned benilla-world collision/one_sided.rs, replacing ECS queries by static
//! source collision shapes. Face winding, edge ties, skin and plane order remain.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{Vec3, velocity_project::project_velocity};
use parry3d::{
    bounding_volume::Aabb,
    math::Pose3,
    partitioning::{Bvh, BvhBuildStrategy},
    query::{ShapeCastOptions, ShapeCastStatus, cast_shapes, contact},
    shape::{Capsule as ParryCapsule, Shape, SharedShape, SupportMap, TriMesh, Triangle},
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyAudience {
    Terrain,
    WmoWalk,
    M2,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum BodyShape {
    /// World-space, authored winding. Degenerate faces are skipped by queries.
    Triangles(Vec<[[f32; 3]; 3]>),
    /// Original convex physical hull: whole-shape sweep, without a backface gate.
    ConvexHull(Vec<[f32; 3]>),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BodyMesh {
    pub source_id: u64,
    pub audience: BodyAudience,
    pub shape: BodyShape,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyGeometry {
    pub meshes: Vec<BodyMesh>,
    /// Real ADT/WMO liquid grids and the player's independent room-query facts.
    pub liquids: crate::liquid_world::LiquidWorld,
    /// False means the world query is incomplete, not an empty world to fall into.
    pub resident: bool,
    /// Local X/Z extent whose terrain gather is complete. None is an explicitly
    /// all-resident scene (for example a global WMO), not a fabricated floor.
    pub resident_bounds: Option<[[f32; 2]; 2]>,
    /// Complete tiles, in the source world_to_tile key. None skips the terrain
    /// leg on a global-WMO map or an explicitly authored arena/fixture.
    pub terrain_tiles: Option<Vec<[i32; 2]>>,
    pub world_origin_wow: [f32; 2],
}
impl BodyGeometry {
    /// Explicit authored flat-arena/fixture geometry. Source scene adapters must
    /// publish their real collision geometry rather than use this as recovery.
    pub fn flat_floor(half: f32) -> Self {
        Self {
            liquids: Default::default(),
            meshes: vec![BodyMesh {
                source_id: 0,
                audience: BodyAudience::Terrain,
                shape: BodyShape::Triangles(vec![
                    [[-half, 0., -half], [half, 0., half], [half, 0., -half]],
                    [[-half, 0., -half], [-half, 0., half], [half, 0., half]],
                ]),
            }],
            resident: true,
            resident_bounds: Some([[-half, -half], [half, half]]),
            terrain_tiles: None,
            world_origin_wow: [0.; 2],
        }
    }
}

#[derive(Debug)]
pub struct GeometryError(pub String);
impl std::fmt::Display for GeometryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for GeometryError {}

pub struct Capsule {
    shape: ParryCapsule,
}
impl Capsule {
    pub fn new(radius: f32, total_height: f32) -> Self {
        assert!(radius > 0. && total_height >= radius * 2.);
        Self {
            shape: ParryCapsule::new_y(total_height * 0.5 - radius, radius),
        }
    }
    pub fn player() -> Self {
        Self::new(crate::mover::CAPSULE_RADIUS, crate::mover::CAPSULE_HEIGHT)
    }
}

struct Body {
    source_id: u64,
    shape: SharedShape,
}
pub struct BodyWorld {
    bodies: Vec<Body>,
    bvh: Bvh,
    resident: bool,
    resident_bounds: Option<[[f32; 2]; 2]>,
    terrain: Option<crate::residency::TerrainResidency>,
    world_origin_wow: [f32; 2],
    fingerprint: u64,
}
impl BodyWorld {
    /// Reuse prepared immutable geometry while a simulation still consumes it.
    /// Weak entries retain neither source triangles nor old runs.
    pub fn shared(geometry: &Arc<BodyGeometry>) -> Result<Arc<Self>, GeometryError> {
        type Cache = Vec<(Weak<BodyGeometry>, Weak<BodyWorld>)>;
        static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
        let mut cache = CACHE.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap();
        cache.retain(|(source, world)| source.strong_count() != 0 && world.strong_count() != 0);
        let key = Arc::downgrade(geometry);
        if let Some(world) = cache
            .iter()
            .find_map(|(source, world)| source.ptr_eq(&key).then(|| world.upgrade()).flatten())
        {
            return Ok(world);
        }
        let world = Arc::new(Self::new(geometry)?);
        cache.push((key, Arc::downgrade(&world)));
        Ok(world)
    }
    pub fn new(geometry: &BodyGeometry) -> Result<Self, GeometryError> {
        let mut bodies = Vec::new();
        for mesh in &geometry.meshes {
            let shape = match &mesh.shape {
                BodyShape::Triangles(triangles) => {
                    if triangles.is_empty() {
                        continue;
                    }
                    let vertices = triangles
                        .iter()
                        .flatten()
                        .map(|p| Vec3::from_array(*p))
                        .collect();
                    let indices = (0..triangles.len())
                        .map(|i| {
                            let i = i as u32 * 3;
                            [i, i + 1, i + 2]
                        })
                        .collect();
                    SharedShape::new(
                        TriMesh::new(vertices, indices)
                            .map_err(|e| GeometryError(format!("body {}: {e}", mesh.source_id)))?,
                    )
                }
                BodyShape::ConvexHull(points) => {
                    let points: Vec<_> = points.iter().map(|p| Vec3::from_array(*p)).collect();
                    SharedShape::convex_hull(&points).ok_or_else(|| {
                        GeometryError(format!("body {} has no convex hull", mesh.source_id))
                    })?
                }
            };
            bodies.push(Body {
                source_id: mesh.source_id,
                shape,
            });
        }
        let bounds: Vec<_> = bodies
            .iter()
            .map(|body| body.shape.compute_local_aabb())
            .collect();
        let bvh = Bvh::from_leaves(BvhBuildStrategy::Binned, &bounds);
        let mut fingerprint = 0xcbf2_9ce4_8422_2325;
        let mut word = |value: u64| {
            for byte in value.to_le_bytes() {
                fingerprint ^= u64::from(byte);
                fingerprint = fingerprint.wrapping_mul(0x100_0000_01b3);
            }
        };
        word(geometry.resident as u64);
        for value in geometry.world_origin_wow {
            word(u64::from(value.to_bits()));
        }
        if let Some([lo, hi]) = geometry.resident_bounds {
            word(1);
            for value in lo.into_iter().chain(hi) {
                word(u64::from(value.to_bits()));
            }
        } else {
            word(0);
        }
        if let Some(tiles) = &geometry.terrain_tiles {
            word(1);
            for tile in tiles {
                word(tile[0] as u64);
                word(tile[1] as u64);
            }
        } else {
            word(0);
        }
        for mesh in &geometry.meshes {
            word(mesh.source_id);
            word(mesh.audience as u64);
            match &mesh.shape {
                BodyShape::Triangles(triangles) => {
                    word(0);
                    word(triangles.len() as u64);
                    for value in triangles.iter().flatten().flatten() {
                        word(u64::from(value.to_bits()));
                    }
                }
                BodyShape::ConvexHull(points) => {
                    word(1);
                    word(points.len() as u64);
                    for value in points.iter().flatten() {
                        word(u64::from(value.to_bits()));
                    }
                }
            }
        }
        Ok(Self {
            bodies,
            bvh,
            resident: geometry.resident,
            resident_bounds: geometry.resident_bounds,
            terrain: geometry.terrain_tiles.as_ref().map(|tiles| {
                crate::residency::TerrainResidency::with_tiles(tiles.iter().map(|t| (t[0], t[1])))
            }),
            world_origin_wow: geometry.world_origin_wow,
            fingerprint,
        })
    }
    pub fn resident(&self) -> bool {
        self.resident
    }
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
    pub fn terrain_resident(&self, min: [f32; 2], max: [f32; 2]) -> bool {
        self.resident
            && self.resident_bounds.is_none_or(|[lo, hi]| {
                min[0] >= lo[0] && min[1] >= lo[1] && max[0] <= hi[0] && max[1] <= hi[1]
            })
    }
    pub(crate) fn source_origin(&self) -> Option<[f32; 2]> {
        self.terrain.as_ref().map(|_| self.world_origin_wow)
    }
    pub(crate) fn source_box_resident(&self, min: [f32; 2], max: [f32; 2]) -> bool {
        self.resident
            && self
                .terrain
                .as_ref()
                .is_none_or(|r| r.box_resident(min, max))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BodyHit {
    pub entity: u64,
    pub distance: f32,
    pub point1: Vec3,
    pub point2: Vec3,
    pub normal1: Vec3,
    pub normal2: Vec3,
    pub collision_distance: f32,
    pub face_normal: Vec3,
}

const FACING_EPS: f32 = f32::from_bits(0xb727_c5ac);
const DOT_EPSILON: f32 = 0.005;
const BACKFACE_BAND: f32 = 1.0 / 36.0;
const EDGE_TIE: f32 = 1.0e-3;

fn direction(v: Vec3) -> Option<(Vec3, f32)> {
    let length = v.length();
    (length > 0. && length.is_finite()).then(|| (v / length, length))
}
fn bounds(shape: &Capsule, position: Vec3, growth: f32) -> Aabb {
    let aabb = shape.shape.compute_aabb(&Pose3::from_translation(position));
    Aabb::new(
        aabb.mins - Vec3::splat(growth),
        aabb.maxs + Vec3::splat(growth),
    )
}
fn behind_the_band(tri: &Triangle, pose: &Pose3, shape: &Capsule, dir: Vec3) -> bool {
    let lead = shape.shape.support_point(pose, dir).dot(dir);
    [tri.a, tri.b, tri.c]
        .into_iter()
        .map(|v| v.dot(dir) - lead)
        .fold(f32::MIN, f32::max)
        < -BACKFACE_BAND
}

impl BodyWorld {
    pub fn cast_mover(
        &self,
        shape: &Capsule,
        from: Vec3,
        movement: Vec3,
        skin_width: f32,
    ) -> Option<BodyHit> {
        let (dir, len) = direction(movement).unwrap_or((Vec3::X, 0.));
        let max_toi = len + skin_width;
        let a0 = bounds(shape, from, skin_width);
        let a1 = bounds(shape, from + movement, skin_width);
        let swept = Aabb::new(a0.mins.min(a1.mins), a0.maxs.max(a1.maxs));
        let pose = Pose3::from_translation(from);
        let mut best: Option<BodyHit> = None;
        let mut best_toi = max_toi;
        for id in self.bvh.intersect_aabb(&swept) {
            let body = &self.bodies[id as usize];
            if let Some(mesh) = body.shape.as_trimesh() {
                for tri_id in mesh.bvh().intersect_aabb(&swept) {
                    let tri = mesh.triangle(tri_id);
                    let Some(n) = tri.normal() else {
                        continue;
                    };
                    if n.dot(dir) > FACING_EPS {
                        continue;
                    }
                    let Ok(Some(hit)) = cast_shapes(
                        &Pose3::IDENTITY,
                        Vec3::ZERO,
                        &tri,
                        &pose,
                        dir,
                        &shape.shape,
                        ShapeCastOptions {
                            max_time_of_impact: best_toi + EDGE_TIE,
                            target_distance: 0.,
                            stop_at_penetration: false,
                            compute_impact_geometry_on_penetration: true,
                        },
                    ) else {
                        continue;
                    };
                    if hit.status == ShapeCastStatus::PenetratingOrWithinTargetDist
                        && behind_the_band(&tri, &pose, shape, dir)
                    {
                        continue;
                    }
                    let tie = best.as_ref().is_some_and(|b| {
                        (hit.time_of_impact - best_toi).abs() <= EDGE_TIE
                            && !n.abs_diff_eq(b.face_normal, 1e-4)
                    });
                    if hit.time_of_impact < best_toi || tie {
                        let earlier = hit.time_of_impact < best_toi;
                        let found = BodyHit {
                            entity: body.source_id,
                            distance: 0.,
                            point1: hit.witness1,
                            point2: hit.witness2 + dir * hit.time_of_impact,
                            normal1: hit.normal1,
                            normal2: hit.normal2,
                            collision_distance: hit.time_of_impact,
                            face_normal: n,
                        };
                        let mut won = match (earlier, best) {
                            (true, _) | (_, None) => found,
                            (false, Some(b)) => b,
                        };
                        if tie {
                            won.face_normal = won.normal1;
                        }
                        best_toi = best_toi.min(hit.time_of_impact);
                        best = Some(won);
                    }
                }
            } else {
                let Ok(Some(hit)) = cast_shapes(
                    &Pose3::IDENTITY,
                    Vec3::ZERO,
                    body.shape.as_ref(),
                    &pose,
                    dir,
                    &shape.shape,
                    ShapeCastOptions {
                        max_time_of_impact: best_toi,
                        target_distance: 0.,
                        stop_at_penetration: false,
                        compute_impact_geometry_on_penetration: true,
                    },
                ) else {
                    continue;
                };
                if hit.time_of_impact < best_toi {
                    best_toi = hit.time_of_impact;
                    best = Some(BodyHit {
                        entity: body.source_id,
                        distance: 0.,
                        point1: hit.witness1,
                        point2: from + hit.witness2 + dir * hit.time_of_impact,
                        normal1: hit.normal1,
                        normal2: hit.normal2,
                        collision_distance: hit.time_of_impact,
                        face_normal: hit.normal1,
                    });
                }
            }
        }
        best.map(|mut hit| {
            hit.distance = if max_toi == 0. {
                0.
            } else {
                let dot = dir.dot(-hit.normal1).max(DOT_EPSILON);
                (hit.collision_distance - skin_width / dot).max(0.)
            };
            hit
        })
    }

    fn for_each_contact(
        &self,
        shape: &Capsule,
        position: Vec3,
        prediction: f32,
        motion: Vec3,
        mut callback: impl FnMut(u64, Vec3, Vec3, f32) -> bool,
    ) {
        let Some((dir, _)) = direction(motion) else {
            return;
        };
        let grown = bounds(shape, position, prediction);
        let pose = Pose3::from_translation(position);
        'outer: for id in self.bvh.intersect_aabb(&grown) {
            let body = &self.bodies[id as usize];
            if let Some(mesh) = body.shape.as_trimesh() {
                for tri_id in mesh.bvh().intersect_aabb(&grown) {
                    let tri = mesh.triangle(tri_id);
                    let Some(n) = tri.normal() else {
                        continue;
                    };
                    if n.dot(dir) > FACING_EPS {
                        continue;
                    }
                    let Ok(Some(c)) =
                        contact(&Pose3::IDENTITY, &tri, &pose, &shape.shape, prediction)
                    else {
                        continue;
                    };
                    if c.normal1.dot(n) <= 0.
                        || (c.dist < 0. && behind_the_band(&tri, &pose, shape, dir))
                    {
                        continue;
                    }
                    if !callback(body.source_id, c.point1, c.normal1, c.dist) {
                        break 'outer;
                    }
                }
            } else {
                let Ok(Some(c)) = contact(
                    &Pose3::IDENTITY,
                    body.shape.as_ref(),
                    &pose,
                    &shape.shape,
                    prediction,
                ) else {
                    continue;
                };
                if !callback(body.source_id, c.point1, c.normal1, c.dist) {
                    break 'outer;
                }
            }
        }
    }
}

pub struct SlideHit<'a> {
    pub normal: &'a mut Vec3,
    pub position: &'a mut Vec3,
    pub velocity: &'a mut Vec3,
}
pub struct SlideOutput {
    pub position: Vec3,
    pub projected_velocity: Vec3,
}
impl BodyWorld {
    /// Avian 0.6.1 defaults and benilla's gated one-sided slide, with no depenetration.
    pub fn slide_mover(
        &self,
        shape: &Capsule,
        shape_position: Vec3,
        mut velocity: Vec3,
        delta_time: Duration,
        mut on_hit: impl FnMut(SlideHit<'_>),
    ) -> SlideOutput {
        let mut position = shape_position;
        let mut time_left = delta_time.as_secs_f32();
        let skin_width = 0.01;
        for _ in 0..4 {
            let sweep = time_left * velocity;
            let Some((vel_dir, distance)) = direction(sweep) else {
                break;
            };
            if distance < 1e-4 {
                break;
            }
            let Some(hit) = self.cast_mover(shape, position, sweep, skin_width) else {
                position += sweep;
                break;
            };
            time_left -= time_left * (hit.distance / distance);
            position += vel_dir * hit.distance;
            let mut first_normal = hit.normal1;
            on_hit(SlideHit {
                normal: &mut first_normal,
                position: &mut position,
                velocity: &mut velocity,
            });
            let mut planes = vec![first_normal];
            let motion = velocity;
            self.for_each_contact(
                shape,
                position,
                skin_width * 2.,
                motion,
                |_, _, mut normal, _| {
                    for existing in planes.iter_mut() {
                        if normal.dot(*existing) >= 0.996_194_7 {
                            if normal.dot(velocity) < existing.dot(velocity) {
                                *existing = normal;
                            }
                            return true;
                        }
                    }
                    if planes.len() >= 20 {
                        return false;
                    }
                    on_hit(SlideHit {
                        normal: &mut normal,
                        position: &mut position,
                        velocity: &mut velocity,
                    });
                    planes.push(normal);
                    true
                },
            );
            velocity = project_velocity(velocity, &planes);
        }
        SlideOutput {
            position,
            projected_velocity: velocity,
        }
    }
}
