//! Pinned benilla-world collision/one_sided.rs, replacing ECS queries by static
//! source collision shapes. Face winding, edge ties, skin and plane order remain.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{velocity_project::project_velocity, Vec3};
use parry3d::{
    bounding_volume::{Aabb, BoundingVolume},
    math::{Pose3, Rot3},
    partitioning::{Bvh, BvhBuildStrategy},
    query::{cast_shapes, contact, ShapeCastOptions, ShapeCastStatus},
    shape::{Capsule as ParryCapsule, Shape, SharedShape, Triangle},
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use web_time::Instant;
#[cfg(test)]
#[path = "collision_cache_tests.rs"]
mod cache_tests;
#[path = "collision_prepared.rs"]
mod prepared;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyAudience {
    Terrain,
    WmoWalk,
    M2,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum BodyShape {
    /// Authored winding. Degenerate faces are skipped by queries.
    /// Clones share immutable faces; use [`Arc::make_mut`] for an edited snapshot.
    Triangles(Arc<Vec<[[f32; 3]; 3]>>),
    /// Original convex physical hull: whole-shape sweep, without a backface gate.
    /// Clones share immutable vertices; use [`Arc::make_mut`] for an edited snapshot.
    ConvexHull(Arc<Vec<[f32; 3]>>),
}
/// Rigid placement of an immutable local-space collider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyPose {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}
impl BodyPose {
    fn pose(self) -> Pose3 {
        Pose3::from_parts(
            Vec3::from_array(self.translation),
            Rot3::from_array(self.rotation),
        )
    }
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
                shape: BodyShape::Triangles(
                    vec![
                        [[-half, 0., -half], [half, 0., half], [half, 0., -half]],
                        [[-half, 0., -half], [-half, 0., half], [half, 0., half]],
                    ]
                    .into(),
                ),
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

#[derive(Clone)]
struct Body {
    source_id: u64,
    shape: SharedShape,
    _prepared: Arc<prepared::PreparedBody>,
    pose: Option<Pose3>,
}
impl Body {
    fn new(mesh: &BodyMesh, prepared: Arc<prepared::PreparedBody>, pose: Option<BodyPose>) -> Self {
        Self {
            source_id: mesh.source_id,
            shape: prepared.shape.clone(),
            _prepared: prepared,
            pose: pose.map(BodyPose::pose),
        }
    }

    fn bounds(&self) -> Aabb {
        self.pose.as_ref().map_or_else(
            || self.shape.compute_local_aabb(),
            |pose| self.shape.compute_aabb(pose),
        )
    }

    fn local_bounds(&self, bounds: Aabb) -> Aabb {
        self.pose.map_or(bounds, |pose| {
            // Cover rounding from rotating the query and the collider's offset.
            let scale = bounds
                .mins
                .abs()
                .max(bounds.maxs.abs())
                .max(pose.translation.abs());
            bounds
                .transform_by(&pose.inverse())
                .loosened(8. * f32::EPSILON * scale.max_element())
        })
    }

    fn world_triangle(&self, triangle: Triangle) -> Triangle {
        self.pose.map_or(triangle, |pose| {
            Triangle::new(pose * triangle.a, pose * triangle.b, pose * triangle.c)
        })
    }
}

/// One immutable collider preparation retained by its actual object owner.
/// The source snapshot stays complete; this pin only avoids preparing the same
/// shared vertex payload again when another object changes.
#[derive(Clone)]
pub struct PreparedBodyShape {
    source: BodyMesh,
    prepared: Option<Arc<prepared::PreparedBody>>,
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    static PARALLEL_OVERLAY_SHAPES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl PreparedBodyShape {
    /// Shapes submitted to the parallel preparation lane by this caller thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn parallel_overlay_shape_count() -> u64 {
        PARALLEL_OVERLAY_SHAPES.get()
    }

    fn shares_payload(&self, mesh: &BodyMesh) -> bool {
        self.source.audience == mesh.audience
            && match (&self.source.shape, &mesh.shape) {
                (BodyShape::Triangles(a), BodyShape::Triangles(b)) => Arc::ptr_eq(a, b),
                (BodyShape::ConvexHull(a), BodyShape::ConvexHull(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
    /// A changed source ID is rebound on the output body, not on its immutable
    /// geometric shape. Face order and vertices must still be the same Arc.
    pub fn for_mesh(mesh: &BodyMesh, previous: Option<&Self>) -> Result<Self, GeometryError> {
        Self::for_mesh_cached(mesh, previous, &mut None)
    }

    /// Prepare one overlay in source order. Already-pinned and empty bodies
    /// never lock the global cache; misses share one lock and weak-entry sweep.
    pub fn for_meshes<'a>(
        meshes: impl IntoIterator<Item = (&'a BodyMesh, Option<&'a Self>)>,
    ) -> Result<Vec<Self>, GeometryError> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            static PARALLEL: OnceLock<bool> = OnceLock::new();
            if *PARALLEL.get_or_init(|| std::env::var("WOW_PARALLEL_BODY_OVERLAY").as_deref() == Ok("1")) {
                return Self::for_meshes_parallel(meshes);
            }
        }
        Self::for_meshes_serial(meshes)
    }

    fn for_meshes_serial<'a>(
        meshes: impl IntoIterator<Item = (&'a BodyMesh, Option<&'a Self>)>,
    ) -> Result<Vec<Self>, GeometryError> {
        let mut cache = None;
        meshes
            .into_iter()
            .map(|(mesh, previous)| Self::for_mesh_cached(mesh, previous, &mut cache))
            .collect()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn for_meshes_parallel<'a>(
        meshes: impl IntoIterator<Item = (&'a BodyMesh, Option<&'a Self>)>,
    ) -> Result<Vec<Self>, GeometryError> {
        use rayon::prelude::*;
        const MIN_MISSES: usize = 16;

        let meshes = meshes.into_iter();
        if meshes.size_hint().1.is_some_and(|upper| upper < MIN_MISSES) {
            return Self::for_meshes_serial(meshes);
        }

        let mut cache = None;
        let mut missing = Vec::new();
        let mut pins: Vec<_> = meshes
            .enumerate()
            .map(|(position, (mesh, previous))| {
                if let Some(pin) = Self::reused_pin(mesh, previous) {
                    return Some(pin);
                }
                let key = prepared::fingerprint(mesh);
                let cache = cache.get_or_insert_with(prepared::cache);
                if let Some(found) = prepared::lookup(cache, key, mesh) {
                    return Some(Self {
                        source: mesh.clone(),
                        prepared: Some(found),
                    });
                }
                missing.push((position, mesh, key));
                None
            })
            .collect();

        // Release the cache before constructing independent shapes. Preserve
        // result order, including which error is returned if multiple builds fail.
        let mut built = if missing.len() >= MIN_MISSES {
            drop(cache.take());
            let built: Vec<_> = missing
                .par_iter()
                .map(|(_, mesh, _)| prepared::build(mesh))
                .collect();
            PARALLEL_OVERLAY_SHAPES.set(Self::parallel_overlay_shape_count() + built.len() as u64);
            cache = Some(prepared::lock_cache());
            Some(built.into_iter())
        } else {
            None
        };

        for (position, mesh, key) in missing {
            let candidate = built.as_mut().and_then(Iterator::next);
            let cache = cache.as_mut().expect("missing pins have a cache");
            // A worker on another overlay or an identical earlier input may
            // have published while the lock was released.
            let shape = if let Some(found) = prepared::lookup(cache, key, mesh) {
                found
            } else {
                let prepared = match candidate {
                    Some(result) => result?,
                    None => prepared::build(mesh)?,
                };
                prepared::publish(cache, key, &prepared);
                prepared
            };
            pins[position] = Some(Self { source: mesh.clone(), prepared: Some(shape) });
        }
        Ok(pins.into_iter().map(|pin| pin.expect("every input has a pin")).collect())
    }

    fn reused_pin(mesh: &BodyMesh, previous: Option<&Self>) -> Option<Self> {
        let prepared = match &mesh.shape {
            BodyShape::Triangles(faces) if faces.is_empty() => None,
            _ => previous.filter(|pin| pin.shares_payload(mesh))?.prepared.clone(),
        };
        Some(Self { source: mesh.clone(), prepared })
    }

    fn for_mesh_cached(
        mesh: &BodyMesh,
        previous: Option<&Self>,
        cache: &mut Option<MutexGuard<'static, prepared::Cache>>,
    ) -> Result<Self, GeometryError> {
        if let Some(pin) = Self::reused_pin(mesh, previous) {
            return Ok(pin);
        }
        let (prepared, _) = prepared::prepare(mesh, cache.get_or_insert_with(prepared::cache))?;
        Ok(Self {
            source: mesh.clone(),
            prepared: Some(prepared),
        })
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyPreparation {
    pub reused_shapes: u64,
    pub built_triangle_meshes: u64,
    pub built_convex_hulls: u64,
    pub shape_preparation: Duration,
    pub top_level_bvh: Duration,
}
fn next_publication() -> u64 {
    static NEXT_PUBLICATION: AtomicU64 = AtomicU64::new(0);
    NEXT_PUBLICATION.fetch_add(1, Ordering::Relaxed)
}

struct BodyLayer {
    bodies: Vec<Body>,
    bvh: OnceLock<Bvh>,
    transport_bounds: Vec<Aabb>,
}
impl BodyLayer {
    fn index(bodies: &[Body]) -> Bvh {
        let bounds: Vec<_> = bodies.iter().map(Body::bounds).collect();
        Bvh::from_leaves(BvhBuildStrategy::Binned, &bounds)
    }

    fn new(bodies: Vec<Body>) -> Arc<Self> {
        Arc::new(Self {
            bvh: OnceLock::from(Self::index(&bodies)),
            bodies,
            transport_bounds: Vec::new(),
        })
    }

    fn moving(bodies: Vec<Body>) -> Arc<Self> {
        // A carrier and its solid doodads move together. The server also sends
        // distant carriers whose hulls no local movement query can reach.
        let transport_bounds = bodies
            .chunk_by(|a, b| a.pose == b.pose)
            .map(|group| {
                group[1..].iter().fold(group[0].bounds(), |bounds, body| {
                    bounds.merged(&body.bounds())
                })
            })
            .collect();
        Arc::new(Self {
            bodies,
            bvh: OnceLock::new(),
            transport_bounds,
        })
    }

    fn query_index(&self, bounds: &Aabb) -> Option<&Bvh> {
        self.bvh.get().or_else(|| {
            self.transport_bounds.iter().any(|area| area.intersects(bounds))
                .then(|| self.bvh.get_or_init(|| Self::index(&self.bodies)))
        })
    }
}
pub struct BodyWorld {
    layers: Vec<Arc<BodyLayer>>,
    // When the resident layers retain their exact order and collider IDs,
    // identify which layers the current overlay added on either side.
    resident_layers: Option<(u64, std::ops::Range<usize>)>,
    resident: bool,
    resident_bounds: Option<[[f32; 2]; 2]>,
    terrain: Option<crate::residency::TerrainResidency>,
    gather: crate::GatherReadiness,
    static_generation: u64,
    world_origin_wow: [f32; 2],
    fingerprint: u64,
    publication: u64,
    preparation: BodyPreparation,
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
        let started = Instant::now();
        let mut preparation = BodyPreparation::default();
        let mut cache = prepared::cache();
        let mut bodies = Vec::new();
        for mesh in &geometry.meshes {
            if matches!(&mesh.shape, BodyShape::Triangles(triangles) if triangles.is_empty()) {
                continue;
            }
            let (prepared, reused) = prepared::prepare(mesh, &mut cache)?;
            if reused {
                preparation.reused_shapes += 1;
            } else {
                match &mesh.shape {
                    BodyShape::Triangles(_) => preparation.built_triangle_meshes += 1,
                    BodyShape::ConvexHull(_) => preparation.built_convex_hulls += 1,
                }
            }
            bodies.push(Body::new(mesh, prepared, None));
        }
        drop(cache);
        preparation.shape_preparation = started.elapsed();
        let started = Instant::now();
        let layer = BodyLayer::new(bodies);
        preparation.top_level_bvh = started.elapsed();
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
        drop(word);
        fingerprint = fingerprint_meshes(fingerprint, &geometry.meshes, &layer.bodies, &[]);
        Ok(Self {
            layers: vec![layer],
            resident_layers: None,
            gather: Default::default(),
            static_generation: 0,
            resident: geometry.resident,
            resident_bounds: geometry.resident_bounds,
            terrain: geometry.terrain_tiles.as_ref().map(|tiles| {
                crate::residency::TerrainResidency::with_tiles(tiles.iter().map(|t| (t[0], t[1])))
            }),
            world_origin_wow: geometry.world_origin_wow,
            fingerprint,
            publication: next_publication(),
            preparation,
        })
    }
    /// Bind this immutable hull snapshot to the streaming state of its own scene.
    pub fn with_gather_readiness(
        mut self,
        readiness: crate::GatherReadiness,
        generation: u64,
    ) -> Self {
        self.gather = readiness;
        self.static_generation = generation;
        self
    }
    /// World-space gather used before accepting another unit's idle fall step.
    pub fn gather_ready(&self, min: [f32; 3], max: [f32; 3], mask: u32) -> bool {
        let [x, y] = self.world_origin_wow;
        self.terrain_resident([y - max[1], x - max[0]], [y - min[1], x - min[0]])
            && self.gather.ready(
                self.terrain.as_ref(), self.static_generation, min, max, mask,
            )
    }
    pub fn preparation_stats(&self) -> BodyPreparation {
        self.preparation
    }
    /// Keep resident colliders, their exact face order and terrain policy, and
    /// append an object's physical colliders in the source enumeration order.
    /// This is the source entity-collider lifecycle, not a lower-detail world.
    pub fn with_appended(
        base: &Arc<Self>,
        meshes: &[BodyMesh],
    ) -> Result<Arc<Self>, GeometryError> {
        if meshes.is_empty() {
            return Ok(base.clone());
        }
        let started = Instant::now();
        let mut cache = prepared::cache();
        let mut preparations = BodyPreparation::default();
        let mut bodies = Vec::new();
        for mesh in meshes {
            if matches!(&mesh.shape, BodyShape::Triangles(faces) if faces.is_empty()) {
                continue;
            }
            let (prepared, reused) = prepared::prepare(mesh, &mut cache)?;
            if reused {
                preparations.reused_shapes += 1;
            } else {
                match &mesh.shape {
                    BodyShape::Triangles(_) => preparations.built_triangle_meshes += 1,
                    BodyShape::ConvexHull(_) => preparations.built_convex_hulls += 1,
                }
            }
            bodies.push(Body::new(mesh, prepared, None));
        }
        drop(cache);
        Ok(base.append(meshes, bodies, &[], preparations, started))
    }
    /// Append the canonical object list using preparations held by those same
    /// owners. Exact source IDs and Arc payloads are checked before use.
    pub fn with_prepared_appended(
        base: &Arc<Self>,
        meshes: &[BodyMesh],
        pins: &[PreparedBodyShape],
    ) -> Result<Arc<Self>, GeometryError> {
        Self::with_positioned_appended(base, meshes, pins, &[])
    }

    /// Append a positioned overlay in mesh order. Each pose binds an
    /// immutable local shape without rebuilding the resident broadphase.
    pub fn with_positioned_appended(
        base: &Arc<Self>,
        meshes: &[BodyMesh],
        pins: &[PreparedBodyShape],
        poses: &[Option<BodyPose>],
    ) -> Result<Arc<Self>, GeometryError> {
        if !poses.is_empty() && poses.len() != meshes.len() {
            return Err(GeometryError(
                "collider placement count differs from source".into(),
            ));
        }
        if meshes.len() != pins.len() {
            return Err(GeometryError(
                "prepared collider count differs from source".into(),
            ));
        }
        if meshes.is_empty() {
            return Ok(base.clone());
        }
        let started = Instant::now();
        let mut bodies = Vec::new();
        let mut preparation = BodyPreparation::default();
        for (index, (mesh, pin)) in meshes.iter().zip(pins).enumerate() {
            if pin.source.source_id != mesh.source_id || !pin.shares_payload(mesh) {
                return Err(GeometryError(
                    "prepared collider does not match its source".into(),
                ));
            }
            if matches!(&mesh.shape, BodyShape::Triangles(faces) if faces.is_empty()) {
                continue;
            }
            // Preparation belongs to the object owner, before this assembly.
            // Every supplied pin is reused here, irrespective of when it was built.
            preparation.reused_shapes += 1;
            let prepared = pin
                .prepared
                .as_ref()
                .ok_or_else(|| GeometryError("missing prepared collider".into()))?;
            let pose = poses.get(index).copied().flatten();
            if let Some(pose) = pose.map(BodyPose::pose) {
                if !pose.translation.is_finite() || !pose.rotation.is_normalized() {
                    return Err(GeometryError(format!(
                        "invalid placement for body {}",
                        mesh.source_id
                    )));
                }
            }
            bodies.push(Body::new(mesh, prepared.clone(), pose));
        }
        Ok(base.append(meshes, bodies, poses, preparation, started))
    }

    fn append(
        &self,
        meshes: &[BodyMesh],
        mut bodies: Vec<Body>,
        poses: &[Option<BodyPose>],
        mut preparation: BodyPreparation,
        started: Instant,
    ) -> Arc<Self> {
        preparation.reused_shapes += self
            .layers
            .iter()
            .map(|layer| layer.bodies.len() as u64)
            .sum::<u64>();
        let fingerprint = fingerprint_meshes(self.fingerprint, meshes, &bodies, poses);
        preparation.shape_preparation = started.elapsed();
        let started = Instant::now();
        let (layers, resident_layers) = if poses.iter().any(Option::is_some) {
            let (kinematic, baked): (Vec<_>, Vec<_>) =
                bodies.into_iter().partition(|body| body.pose.is_some());
            // Avian visits the kinematic tree before the static tree. Keep
            // that precedence for an exact tie between deck and dock.
            let mut layers = Vec::with_capacity(self.layers.len() + 2);
            layers.push(BodyLayer::moving(kinematic));
            layers.extend_from_slice(&self.layers);
            let resident = 1..layers.len();
            if !baked.is_empty() {
                layers.push(BodyLayer::new(baked));
            }
            (layers, Some((self.publication, resident)))
        } else {
            // Keep the established traversal order for baked snapshots.
            let mut merged: Vec<_> = self
                .layers
                .iter()
                .flat_map(|layer| layer.bodies.iter().cloned())
                .collect();
            merged.append(&mut bodies);
            (vec![BodyLayer::new(merged)], None)
        };
        preparation.top_level_bvh = started.elapsed();
        Arc::new(Self {
            layers,
            resident_layers,
            gather: self.gather.clone(),
            static_generation: self.static_generation,
            resident: self.resident,
            resident_bounds: self.resident_bounds,
            terrain: self.terrain.clone(),
            world_origin_wow: self.world_origin_wow,
            fingerprint,
            publication: next_publication(),
            preparation,
        })
    }
    fn candidates<'a>(&'a self, bounds: &'a Aabb) -> impl Iterator<Item = &'a Body> + 'a {
        self.layers.iter().flat_map(move |layer| {
            layer
                .query_index(bounds)
                .into_iter()
                .flat_map(|tree| tree.intersect_aabb(bounds))
                .map(|id| &layer.bodies[id as usize])
        })
    }
    pub fn resident(&self) -> bool {
        self.resident
    }
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
    /// Source collider IDs belong to this immutable publication.
    pub(crate) fn publication(&self) -> u64 {
        self.publication
    }

    /// The stationary mover only casts vertically. Across two overlays, its
    /// support can come from the same immutable base if neither overlay has a
    /// body anywhere in that capsule's column. Include the actual capsule
    /// dimensions so a caller changing shapes must classify it again.
    pub(crate) fn stationary_support_base(
        &self,
        capsule: &Capsule,
        center: Vec3,
        skin: f32,
    ) -> Option<(u64, [f32; 2])> {
        let dimensions = [capsule.shape.radius, capsule.shape.half_height()];
        let Some((base, resident)) = &self.resident_layers else {
            return Some((self.publication, dimensions));
        };
        let mut column = bounds(capsule, center, skin);
        column.mins.y = f32::MIN;
        column.maxs.y = f32::MAX;
        let overlaps = self.layers.iter().enumerate().any(|(index, layer)| {
            !resident.contains(&index)
                && match layer.bvh.get() {
                    Some(tree) => tree.intersect_aabb(&column).next().is_some(),
                    None => layer
                        .transport_bounds
                        .iter()
                        .any(|area| area.intersects(&column)),
                }
        });
        (!overlaps).then_some((*base, dimensions))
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
                .is_none_or(|r| self.gather.terrain_ready(r, min, max))
    }
}

fn fingerprint_meshes(
    mut fingerprint: u64,
    meshes: &[BodyMesh],
    bodies: &[Body],
    poses: &[Option<BodyPose>],
) -> u64 {
    let mut word = |value: u64| {
        for byte in value.to_le_bytes() {
            fingerprint ^= u64::from(byte);
            fingerprint = fingerprint.wrapping_mul(0x100_0000_01b3);
        }
    };
    let mut bodies = bodies.iter();
    let positioned = poses.iter().any(Option::is_some);
    for (index, mesh) in meshes.iter().enumerate() {
        word(mesh.source_id);
        word(mesh.audience as u64);
        if !positioned {
            prepared::hash_shape(&mesh.shape, &mut word);
            continue;
        }
        if matches!(&mesh.shape, BodyShape::Triangles(faces) if faces.is_empty()) {
            word(0);
        } else {
            word(
                bodies
                    .next()
                    .expect("one body per non-empty mesh")
                    ._prepared
                    .shape_digest(),
            );
        }
        if let Some(pose) = poses.get(index).copied().flatten() {
            word(1);
            for value in pose.translation.into_iter().chain(pose.rotation) {
                word(u64::from(value.to_bits()));
            }
        } else {
            word(0);
        }
    }
    fingerprint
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
/// The backface band, 1/36 yd (`[0x7ff9c8]` holds −1/36): `0x632830` drops a facet whose part inside the
/// volume lies wholly more than this behind a leading face along the motion ([`Band`]).
const BACKFACE_BAND: f32 = 1.0 / 36.0;

/// `0x632830`'s all-behind bound (`[0x80dff4]`, −2^-20): a clipped vertex above it is ahead of the
/// face, and the facet is a contact.
const BEHIND_EPS: f32 = f32::from_bits(0xb580_0000);

/// The polygon clip's band (`[0x80dfec]`, 1/720 yd, `0x6318c0`).
const CLIP_EPS: f32 = f32::from_bits(0x3ab6_0b61);

/// The volume's bevel normal, horizontal and vertical parts (`[0x80dfe4]`, `[0x80dfe0]`): the
/// sine and cosine of 61.6°.
const BEVEL_H: f32 = f32::from_bits(0x3f61_3036);
const BEVEL_V: f32 = f32::from_bits(0x3ef3_86a4);

/// The bevels' rise per yard out from the apex, `BEVEL_H / BEVEL_V` (`[0x80c740]`, `0x631c0b`).
const BEVEL_RISE: f32 = f32::from_bits(0x3fec_b91b);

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
/// A plane `n·q + d`, with `q` inside at or below zero, as the reference stores its planes.
#[derive(Clone, Copy)]
struct Plane {
    n: Vec3,
    d: f32,
}

impl Plane {
    fn eval(&self, q: Vec3) -> f32 {
        self.n.dot(q) + self.d
    }

    /// `0x6329e0`: the travel along the unit `dir` after which the plane reaches `q`, negative
    /// behind it; `n·q + d` undivided when `|n·dir|` is below 2^-22.
    fn travel_to(&self, q: Vec3, dir: Vec3) -> f32 {
        let den = self.n.dot(dir);
        if den.abs() < f32::from_bits(0x3480_0000) {
            self.eval(q)
        } else {
            self.eval(q) / den
        }
    }
}

/// A convex polygon of at most 15 vertices, the reference's clip buffer (`0x6318c0`).
#[derive(Clone, Copy)]
struct Poly {
    v: [Vec3; 15],
    len: usize,
}

impl Poly {
    fn triangle(t: [Vec3; 3]) -> Self {
        let mut v = [Vec3::ZERO; 15];
        v[..3].copy_from_slice(&t);
        Self { v, len: 3 }
    }

    fn verts(&self) -> &[Vec3] {
        &self.v[..self.len]
    }

    /// `0x6318c0`: keeps the part inside `plane` with the 1/720 band: wholly inside within the
    /// band is untouched, wholly outside within it is emptied, and a crossing is emitted only
    /// from a vertex more than the band inside. Fewer than three vertices empty it.
    fn clip(&mut self, plane: &Plane) {
        if self.len == 0 {
            return;
        }
        let mut s = [0.0f32; 15];
        for (s, v) in s.iter_mut().zip(self.verts()) {
            *s = -plane.eval(*v);
        }
        let s = &s[..self.len];
        if s.iter().copied().fold(f32::INFINITY, f32::min) > -CLIP_EPS {
            return;
        }
        if s.iter().copied().fold(f32::NEG_INFINITY, f32::max) < CLIP_EPS {
            self.len = 0;
            return;
        }
        let old = self.v;
        let mut out = 0;
        let mut emit = |p: Vec3, out: &mut usize| {
            if *out < 15 {
                self.v[*out] = p;
                *out += 1;
            }
        };
        let cross = |p: usize, c: usize| old[p] + (old[c] - old[p]) * (s[p] / (s[p] - s[c]));
        let mut prev = self.len - 1;
        for cur in 0..self.len {
            // At or above zero is inside, and so is NaN (`0x6319e7`).
            let inside = |s: f32| s.is_nan() || s >= 0.0;
            match (inside(s[prev]), inside(s[cur])) {
                (true, true) => emit(old[cur], &mut out),
                (false, true) => {
                    if s[cur] > CLIP_EPS {
                        emit(cross(prev, cur), &mut out);
                    }
                    emit(old[cur], &mut out);
                }
                (true, false) => {
                    if s[prev] > CLIP_EPS {
                        emit(cross(prev, cur), &mut out);
                    }
                }
                (false, false) => {}
            }
            prev = cur;
        }
        self.len = if out < 3 { 0 } else { out };
    }
}

/// The vertex indices of each volume face, in plane order (`0x631be0`'s index bytes).
const VOLUME_FACES: [&[usize]; 9] = [
    &[1, 2, 6, 5],
    &[3, 4, 8, 7],
    &[2, 3, 7, 6],
    &[4, 1, 5, 8],
    &[5, 6, 7, 8],
    &[0, 1, 2],
    &[0, 3, 4],
    &[0, 2, 3],
    &[0, 4, 1],
];

/// The reference's backface band for one sweep: its moving volume (`0x631440`, `0x631be0`), a box
/// of half-width `r` up to `h` over four 61.6° bevels whose apex is the feet, placed at the
/// capsule's feet with its radius and height, and each leading face's swept prism (`0x632460`,
/// `0x632f80`). Coordinates are relative to the feet, on the world axes.
struct Band {
    planes: [Plane; 9],
    dir: Vec3,
    /// Each leading face's index and prism edge planes; a degenerate prism skips its face.
    leading: [(usize, [Plane; 4], usize); 9],
    count: usize,
    feet: Vec3,
}

impl Band {
    /// The band of `shape` at `center` sweeping `len` along `dir`, floored at 1/36 yd
    /// (`[0x7ff9d0]`) as `0x632ba0` floors its sweep.
    fn new(shape: &Capsule, center: Vec3, dir: Vec3, len: f32) -> Self {
        let aabb = shape.shape.compute_aabb(&Pose3::from_translation(center));
        let r = 0.5 * (aabb.maxs.x - aabb.mins.x).max(aabb.maxs.z - aabb.mins.z);
        let feet = Vec3::new(center.x, aabb.mins.y, center.z);
        Self::of_volume(feet, r, aabb.maxs.y - aabb.mins.y, dir, len)
    }

    /// The band of the volume of half-width `r` and height `h` standing at `feet`.
    fn of_volume(feet: Vec3, r: f32, h: f32, dir: Vec3, len: f32) -> Self {
        let s = dir * len.max(BACKFACE_BAND);
        let (a, b, w) = (BEVEL_H, BEVEL_V, r * BEVEL_RISE);
        let plane = |x, y, z, d| Plane {
            n: Vec3::new(x, y, z),
            d,
        };
        // Local world axes: up is +Y, so the reference's (x, y, z) is our (x, z, y).
        let planes = [
            plane(-1.0, 0.0, 0.0, -r),
            plane(1.0, 0.0, 0.0, -r),
            plane(0.0, 0.0, 1.0, -r),
            plane(0.0, 0.0, -1.0, -r),
            plane(0.0, 1.0, 0.0, -h),
            plane(-a, -b, 0.0, 0.0),
            plane(a, -b, 0.0, 0.0),
            plane(0.0, -b, a, 0.0),
            plane(0.0, -b, -a, 0.0),
        ];
        let corners = [(-r, -r), (-r, r), (r, r), (r, -r)];
        let mut verts = [Vec3::ZERO; 9];
        for (i, (x, z)) in corners.into_iter().enumerate() {
            verts[1 + i] = Vec3::new(x, w, z);
            verts[5 + i] = Vec3::new(x, h, z);
        }
        let mut leading = [(0, [planes[0]; 4], 0); 9];
        let mut count = 0;
        'faces: for (k, face) in VOLUME_FACES.iter().enumerate() {
            // A face leads when `s·n > 0` (`0x6322ff`, `0x632ddd`).
            if planes[k].n.dot(s) <= 0.0 {
                continue;
            }
            let m = face.len();
            let mut prism = [planes[0]; 4];
            for j in 0..m {
                let (a, b) = (verts[face[j]], verts[face[(j + 1) % m]]);
                let c = (b - a).cross(s);
                if c.length_squared() < f32::from_bits(0x3580_0000) {
                    continue 'faces; // an edge along the motion bounds nothing (`0x6325b5`)
                }
                let n = c.normalize();
                let mut p = Plane { n, d: -n.dot(a) };
                // The vertex off the edge: the triangle's next, the quad's previous (`0x632629`).
                let off = verts[face[if m == 3 { (j + 2) % 3 } else { (j + 3) % 4 }]];
                if p.eval(off) > 0.0 {
                    p = Plane { n: -n, d: -p.d };
                }
                prism[j] = p;
            }
            leading[count] = (k, prism, m);
            count += 1;
        }
        Self {
            planes,
            dir,
            leading,
            count,
            feet,
        }
    }

    /// Whether a facet the body overlaps, its vertices relative to [`Self::feet`], is a contact:
    /// some leading face keeps it (`0x632700`, `0x632830`). The facet is clipped to the face's
    /// prism; a clipped vertex ahead of the face keeps it; else it is clipped by the volume's other
    /// planes, and a vertex left within [`BACKFACE_BAND`] behind the face keeps it.
    ///
    /// Deviation: a facet ahead of the face is kept at any distance, where `0x632700` keeps it only
    /// when its distance is at most the sweep length (`0x6327e2`), reset for each face (`0x632324`,
    /// `0x632e15`), the distance being the least of the clipped vertices' `max(t, 0)`
    /// (`0x632888`-`0x63289a`), because the capsule bulges past the volume's bevels (0.2 yd up, a
    /// half-width of 0.305 against 0.108), so a facet the capsule already overlaps is held as a
    /// contact rather than passed through, as before the clip.
    fn keeps(&self, tri: [Vec3; 3]) -> bool {
        self.leading[..self.count].iter().any(|&(k, prism, m)| {
            let mut poly = Poly::triangle(tri);
            for p in &prism[..m] {
                poly.clip(p);
            }
            let face = &self.planes[k];
            let ahead = |poly: &Poly, bound: f32| {
                poly.verts()
                    .iter()
                    .any(|&v| face.travel_to(v, self.dir) > bound)
            };
            if poly.len == 0 {
                return false;
            }
            if ahead(&poly, BEHIND_EPS) {
                return true;
            }
            for (i, p) in self.planes.iter().enumerate() {
                if i != k {
                    poly.clip(p);
                }
            }
            poly.len > 0 && ahead(&poly, -BACKFACE_BAND)
        })
    }

    /// Source geometry is already placed in the host's local world coordinates.
    fn keeps_triangle(&self, tri: &Triangle) -> bool {
        self.keeps([tri.a, tri.b, tri.c].map(|v| v - self.feet))
    }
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
        let band = Band::new(shape, from, dir, len);
        let mut best: Option<BodyHit> = None;
        let mut best_toi = max_toi;
        for body in self.candidates(&swept) {
            if let Some(mesh) = body.shape.as_trimesh() {
                let local = body.local_bounds(swept);
                for tri_id in mesh.bvh().intersect_aabb(&local) {
                    let tri = body.world_triangle(mesh.triangle(tri_id));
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
                        && !band.keeps_triangle(&tri)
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
                    body.pose.as_ref().unwrap_or(&Pose3::IDENTITY),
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
                    let normal = body
                        .pose
                        .map_or(hit.normal1, |pose| pose.rotation * hit.normal1);
                    best = Some(BodyHit {
                        entity: body.source_id,
                        distance: 0.,
                        point1: body.pose.map_or(hit.witness1, |pose| pose * hit.witness1),
                        point2: from + hit.witness2 + dir * hit.time_of_impact,
                        normal1: normal,
                        normal2: hit.normal2,
                        collision_distance: hit.time_of_impact,
                        face_normal: normal,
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
        sweep_len: f32,
        mut callback: impl FnMut(u64, Vec3, Vec3, f32) -> bool,
    ) {
        let Some((dir, _)) = direction(motion) else {
            return;
        };
        let band = Band::new(shape, position, dir, sweep_len);
        let grown = bounds(shape, position, prediction);
        let pose = Pose3::from_translation(position);
        'outer: for body in self.candidates(&grown) {
            if let Some(mesh) = body.shape.as_trimesh() {
                let local = body.local_bounds(grown);
                for tri_id in mesh.bvh().intersect_aabb(&local) {
                    let tri = body.world_triangle(mesh.triangle(tri_id));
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
                    if c.normal1.dot(n) <= 0. || (c.dist < 0. && !band.keeps_triangle(&tri)) {
                        continue;
                    }
                    if !callback(body.source_id, c.point1, c.normal1, c.dist) {
                        break 'outer;
                    }
                }
            } else {
                let Ok(Some(c)) = contact(
                    body.pose.as_ref().unwrap_or(&Pose3::IDENTITY),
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
                (time_left * velocity).length(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn world_with_quad(vertices: [Vec3; 4], indices: [[usize; 3]; 2]) -> BodyWorld {
        BodyWorld::new(&BodyGeometry {
            meshes: vec![BodyMesh {
                source_id: 0,
                audience: BodyAudience::Terrain,
                shape: BodyShape::Triangles(
                    indices
                        .map(|triangle| triangle.map(|i| vertices[i].to_array()))
                        .to_vec()
                        .into(),
                ),
            }],
            resident: true,
            ..Default::default()
        })
        .unwrap()
    }

    // Upstream's feet-overlap fixtures: the volume's bevels retain support even
    // when the flat floor has passed the capsule's leading support plane.
    #[test]
    fn the_band_keeps_support_reached_by_the_volume_bevels() {
        let capsule = Capsule::new(0.4, 1.8);
        let floor = |slope: f32| {
            world_with_quad(
                [
                    Vec3::new(-5., -slope, -5.),
                    Vec3::new(5., slope, -5.),
                    Vec3::new(5., slope, 5.),
                    Vec3::new(-5., -slope, 5.),
                ],
                [[0, 2, 1], [0, 3, 2]],
            )
        };
        for (world, depth) in [(floor(0.5), 0.05), (floor(0.), 0.05), (floor(0.), 0.3)] {
            let center = Vec3::new(0., 0.9 - depth, 0.);
            let hit = world
                .cast_mover(&capsule, center, Vec3::NEG_Y * 0.2, 0.02)
                .expect("the reference volume still reaches the supporting floor");
            assert_eq!(hit.collision_distance, 0.);
            let mut contacts = 0;
            world.for_each_contact(&capsule, center, 0.04, Vec3::NEG_Y, 0.2, |_, _, _, _| {
                contacts += 1;
                true
            });
            assert!(
                contacts > 0,
                "the slide must retain the same supporting plane"
            );
        }
    }

    // Upstream's slanted wall: its far vertices lie ahead, but the portion inside
    // the swept body has passed every leading face by more than 1/36 yard.
    #[test]
    fn the_band_measures_only_the_facet_inside_the_body() {
        let wall = |y: f32, z: f32| Vec3::new(-0.05 + 0.2 * y + 0.1 * z, y, z);
        let world = world_with_quad(
            [
                wall(-1., -10.),
                wall(-1., 10.),
                wall(3., 10.),
                wall(3., -10.),
            ],
            [[0, 1, 2], [0, 2, 3]],
        );
        let capsule = Capsule::new(0.4, 1.8);
        let center = Vec3::new(0., 0.9, 0.);
        assert!(world
            .cast_mover(&capsule, center, Vec3::X * 0.2, 0.02)
            .is_none());
        let mut contacts = 0;
        world.for_each_contact(&capsule, center, 0.04, Vec3::X, 0.2, |_, _, _, _| {
            contacts += 1;
            true
        });
        assert_eq!(contacts, 0, "the passed wall must not become a slide plane");
        let slide = world.slide_mover(
            &capsule,
            center,
            Vec3::X,
            Duration::from_secs_f32(0.2),
            |_| {},
        );
        assert!((slide.position.x - 0.2).abs() < 1e-6);
    }
}
