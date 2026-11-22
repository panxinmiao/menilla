//! Backend replacement for benilla-world::WorldCollision camera/ground queries.
//! Uses the exact pinned Avian 0.6.1 Parry 0.26.1 shape cast options, radius and
//! ray filters. No ray-stepped terrain, fabricated edge wall or boom backoff.
use super::CameraCollision;
use myth::prelude::{Affine3A, Quat, Vec3};
use parry3d::{
    bounding_volume::{Aabb, BoundingVolume},
    math::{Pose3, Vec3 as PVec3},
    query::{cast_shapes, Ray, RayCast, ShapeCastOptions},
    shape::{Ball, Shape, TriMesh},
};
use std::sync::Arc;

pub const CAMERA_PROBE_RADIUS: f32 = 0.3;
pub struct CollisionWorld {
    base: Option<Arc<CollisionWorld>>,
    solid: Option<TriMesh>,
    body: Option<TriMesh>,
    // Physical doodad hulls support body probes, never mouse occlusion.
    m2_body: Option<TriMesh>,
    water: Option<TriMesh>,
    pieces: Arc<Vec<PositionedGoCameraPiece>>,
    pub counts: [usize; 3],
}

/// Prepared GO geometry in its owner-selected frame, with scale already baked.
/// Camera solids and one-sided body probes retain their separate audiences.
pub(crate) struct PreparedGoCameraPiece {
    camera: Option<TriMesh>,
    body: Option<TriMesh>,
    counts: [usize; 2],
}
impl PreparedGoCameraPiece {
    pub(crate) fn new(camera: Vec<[Vec3; 3]>, body: Vec<[Vec3; 3]>) -> anyhow::Result<Self> {
        let counts = [camera.len(), body.len()];
        Ok(Self {
            camera: mesh(camera)?,
            body: mesh(body)?,
            counts,
        })
    }
}
struct PositionedGoCameraPiece {
    prepared: Arc<PreparedGoCameraPiece>,
    inverse_rotation: Quat,
    translation: Vec3,
}

impl PositionedGoCameraPiece {
    fn local_ray(&self, origin: Vec3, direction: Vec3) -> (Vec3, Vec3) {
        let origin = origin - self.translation;
        if self.inverse_rotation == Quat::IDENTITY {
            return (origin, direction);
        }
        (
            self.inverse_rotation * origin,
            self.inverse_rotation * direction,
        )
    }
}

fn p(v: Vec3) -> PVec3 {
    PVec3::from_array(v.to_array())
}
fn mesh(triangles: Vec<[Vec3; 3]>) -> anyhow::Result<Option<TriMesh>> {
    if triangles.is_empty() {
        return Ok(None);
    }
    let count = triangles.len();
    let vertices = triangles.into_iter().flatten().map(p).collect();
    let indices = (0..count)
        .map(|i| {
            let i = i as u32 * 3;
            [i, i + 1, i + 2]
        })
        .collect();
    Ok(Some(TriMesh::new(vertices, indices).map_err(|e| {
        anyhow::anyhow!("source camera collider: {e}")
    })?))
}
impl CollisionWorld {
    /// Reuse the resident ADT/WMO receiver BVH. Separate camera, water and body
    /// doodad hulls do not belong to the pinned GroundDecalSurface audience.
    pub(crate) fn visit_decal_receivers(
        &self,
        min: Vec3,
        max: Vec3,
        visit: &mut (impl FnMut([Vec3; 3]) + ?Sized),
    ) {
        if let Some(base) = &self.base {
            base.visit_decal_receivers(min, max, visit);
        }
        if let Some(body) = &self.body {
            let bounds = Aabb::new(p(min), p(max));
            let mut ids: Vec<_> = body.bvh().intersect_aabb(&bounds).collect();
            ids.sort_unstable();
            for id in ids {
                let tri = body.triangle(id);
                visit([tri.a, tri.b, tri.c].map(|p| Vec3::from_array(p.to_array())));
            }
        }
    }

    /// Mouse world trace (`target/hover.rs::OcclusionTrace`), not the one-sided
    /// character-ground query. The body audience contains terrain and authored
    /// WMO walk-bake faces; water and camera-only faces are not pick occluders.
    /// Static doodads contribute their opaque render batches in source_picking.
    pub fn ray_pick(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<f32> {
        if !origin.is_finite()
            || !direction.is_finite()
            || max_distance.is_nan()
            || max_distance < 0.
            || direction.length_squared() == 0.
        {
            return None;
        }
        let local = self.body.as_ref().and_then(|mesh| {
            mesh.cast_local_ray(&Ray::new(p(origin), p(direction)), max_distance, true)
        });
        nearer(
            local,
            self.base
                .as_ref()
                .and_then(|base| base.ray_pick(origin, direction, max_distance)),
        )
    }

    /// Build the source query audiences from resident raw geometry. Host static
    /// meshes have already applied their placement and source collision filter;
    /// camera-only WMO faces must never leak into the body audience.
    pub fn from_environment(
        environment: Option<&benilla_formats::environment::RegionEnvironment>,
        origin: Vec3,
        camera_statics: &[[Vec3; 3]],
        body_statics: &[[Vec3; 3]],
    ) -> anyhow::Result<Self> {
        let mut solid = camera_statics.to_vec();
        let mut body = Vec::new();
        let mut water = Vec::new();
        let Some(raw) = environment else {
            let mut world = Self::new(solid, body, water)?;
            world.m2_body = mesh(body_statics.to_vec())?;
            world.counts[1] += body_statics.len();
            return Ok(world);
        };
        raw.validate_transport()?;
        let at = |point| menilla_assets::wow_to_myth(point) - origin;
        for chunk in &raw.terrain {
            for indices in chunk.indices.as_chunks::<3>().0 {
                let triangle = indices.map(|i| at(chunk.positions[i as usize]));
                solid.push(triangle);
                body.push(triangle);
            }
        }
        for liquid in &raw.adt_liquids {
            for indices in liquid.mesh.indices.as_chunks::<3>().0 {
                water.push(indices.map(|i| at(liquid.mesh.positions[i as usize])));
            }
        }
        for instance in &raw.wmo_placements {
            let model = &raw.wmo_models[instance.model as usize];
            let transform = instance.transform;
            let world = Affine3A::from_scale_rotation_translation(
                Vec3::from_array(transform.scale),
                Quat::from_array(transform.rotation),
                Vec3::from_array(transform.translation) - origin,
            );
            let placed = |point| world.transform_point3(menilla_assets::wow_to_myth(point));
            for group in model.groups.iter().flatten() {
                body.extend(
                    group
                        .walking_triangles
                        .iter()
                        .map(|triangle| triangle.map(placed)),
                );
                if let Some(liquid) = &group.liquid {
                    for indices in liquid.indices.as_chunks::<3>().0 {
                        water.push(indices.map(|i| placed(liquid.positions[i as usize])));
                    }
                }
            }
        }
        let mut world = Self::new(solid, body, water)?;
        world.m2_body = mesh(body_statics.to_vec())?;
        world.counts[1] += body_statics.len();
        Ok(world)
    }

    pub fn new(
        solid: Vec<[Vec3; 3]>,
        body: Vec<[Vec3; 3]>,
        water: Vec<[Vec3; 3]>,
    ) -> anyhow::Result<Self> {
        let counts = [solid.len(), body.len(), water.len()];
        Ok(Self {
            base: None,
            solid: mesh(solid)?,
            body: mesh(body)?,
            m2_body: None,
            water: mesh(water)?,
            pieces: Arc::default(),
            counts,
        })
    }

    /// Reuse the resident terrain/WMO/M2/water BVHs; only canonical GO hulls
    /// enter this new overlay. World mouse occlusion never reads those hulls.
    pub fn with_dynamic(
        base: Arc<Self>,
        camera: &[[Vec3; 3]],
        body: &[[Vec3; 3]],
    ) -> anyhow::Result<Self> {
        let mut world = Self::new(camera.to_vec(), Vec::new(), Vec::new())?;
        world.m2_body = mesh(body.to_vec())?;
        world.counts = [
            base.counts[0] + camera.len(),
            base.counts[1] + body.len(),
            base.counts[2],
        ];
        world.base = Some(base);
        Ok(world)
    }

    pub(crate) fn with_prepared_dynamic(
        base: Arc<Self>,
        pieces: impl IntoIterator<Item = Arc<PreparedGoCameraPiece>>,
    ) -> Self {
        Self::with_positioned_dynamic(
            base,
            pieces
                .into_iter()
                .map(|piece| (piece, Quat::IDENTITY, Vec3::ZERO)),
        )
    }

    /// Position a shared GO BVH with a unit quaternion and origin-relative
    /// translation in Myth axes. A rigid change keeps local query distances,
    /// the camera probe radius and one-sided body tests in world units.
    pub(crate) fn with_positioned_dynamic(
        base: Arc<Self>,
        pieces: impl IntoIterator<Item = (Arc<PreparedGoCameraPiece>, Quat, Vec3)>,
    ) -> Self {
        let mut counts = base.counts;
        let pieces = pieces
            .into_iter()
            .map(|(prepared, rotation, translation)| {
                counts[0] += prepared.counts[0];
                counts[1] += prepared.counts[1];
                PositionedGoCameraPiece {
                    prepared,
                    inverse_rotation: rotation.inverse(),
                    translation,
                }
            })
            .collect();
        Self {
            base: Some(base),
            solid: None,
            body: None,
            m2_body: None,
            water: None,
            pieces: Arc::new(pieces),
            counts,
        }
    }
}
impl CameraCollision for CollisionWorld {
    fn cast_camera(&self, from: Vec3, movement: Vec3, liquid: bool) -> Option<f32> {
        // Avian Dir3::new_and_length fallback: invalid/zero movement casts +X at t=0.
        let length = movement.length();
        let (direction, distance) = if length.is_finite() && length > 0. {
            (movement / length, length)
        } else {
            (Vec3::X, 0.)
        };
        let mut solid = self
            .solid
            .as_ref()
            .and_then(|mesh| cast_camera_mesh(mesh, from, direction, distance));
        // Retain canonical GO order and test each broadphase in the mesh's
        // own frame before the same TriMesh/Ball narrow query.
        for piece in self.pieces.iter() {
            let Some(mesh) = &piece.prepared.camera else {
                continue;
            };
            let (from, direction) = piece.local_ray(from, direction);
            if camera_piece_admits(mesh, from, direction, distance) {
                solid = nearer(solid, cast_camera_mesh(mesh, from, direction, distance));
            }
        }
        // Unlike solids the source water leg is a radius-free, two-sided segment.
        let water = if liquid && length.is_finite() && length > 0. {
            self.water.as_ref().and_then(|mesh| {
                mesh.cast_local_ray(&Ray::new(p(from), p(movement / length)), length, true)
            })
        } else {
            None
        };
        nearer(
            nearer(solid, water),
            self.base
                .as_ref()
                .and_then(|base| base.cast_camera(from, movement, liquid)),
        )
    }
    fn ray_body(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<f32> {
        let (ray, swept) = body_sweep(origin, direction, max_distance);
        let mut best_toi = max_distance;
        for mesh in self.body.iter().chain(self.m2_body.iter()) {
            cast_body_mesh(mesh, &ray, &swept, &mut best_toi);
        }
        for piece in self.pieces.iter() {
            let Some(mesh) = &piece.prepared.body else {
                continue;
            };
            let (origin, direction) = piece.local_ray(origin, direction);
            let (ray, swept) = body_sweep(origin, direction, max_distance);
            if body_piece_admits(mesh, &swept) {
                cast_body_mesh(mesh, &ray, &swept, &mut best_toi);
            }
        }
        nearer(
            (best_toi < max_distance).then_some(best_toi),
            self.base
                .as_ref()
                .and_then(|base| base.ray_body(origin, direction, max_distance)),
        )
    }
}

fn body_sweep(origin: Vec3, direction: Vec3, max_distance: f32) -> (Ray, Aabb) {
    let ray = Ray::new(p(origin), p(direction));
    let end = p(origin + direction * max_distance);
    let swept = Aabb::new(ray.origin.min(end), ray.origin.max(end));
    (ray, swept)
}

fn cast_body_mesh(mesh: &TriMesh, ray: &Ray, swept: &Aabb, best_toi: &mut f32) {
    for id in mesh.bvh().intersect_aabb(swept) {
        let triangle = mesh.triangle(id);
        let Some(normal) = triangle.normal() else {
            continue;
        };
        if normal.dot(ray.dir) > f32::from_bits(0xb727_c5ac) {
            continue;
        }
        let Some(hit) = triangle.cast_local_ray_and_get_normal(ray, *best_toi, true) else {
            continue;
        };
        if hit.time_of_impact < *best_toi {
            *best_toi = hit.time_of_impact;
        }
    }
}

fn cast_camera_mesh(mesh: &TriMesh, from: Vec3, direction: Vec3, distance: f32) -> Option<f32> {
    cast_shapes(
        &Pose3::IDENTITY,
        PVec3::ZERO,
        mesh,
        &Pose3::from_translation(p(from)),
        p(direction),
        &Ball::new(CAMERA_PROBE_RADIUS),
        ShapeCastOptions {
            max_time_of_impact: distance,
            target_distance: 0.,
            stop_at_penetration: false,
            compute_impact_geometry_on_penetration: true,
        },
    )
    .ok()
    .flatten()
    .map(|hit| {
        if distance == 0. {
            0.
        } else {
            hit.time_of_impact.max(0.)
        }
    })
}

fn camera_piece_admits(mesh: &TriMesh, from: Vec3, direction: Vec3, distance: f32) -> bool {
    if !from.is_finite() || !direction.is_finite() || !distance.is_finite() {
        return true;
    }
    // Same Minkowski AABB leg as Parry's composite-shape cast, including
    // origin penetration. Both the sweep and the mesh are in the same frame.
    let bounds = mesh.compute_local_aabb();
    let probe = Ball::new(CAMERA_PROBE_RADIUS).compute_aabb(&Pose3::from_translation(p(from)));
    let shift = -probe.center();
    let margin = probe.half_extents();
    let expanded = Aabb::new(bounds.mins + shift - margin, bounds.maxs + shift + margin);
    if !expanded.mins.is_finite() || !expanded.maxs.is_finite() {
        return true;
    }
    expanded
        .cast_local_ray(&Ray::new(PVec3::ZERO, p(direction)), distance, true)
        .is_some()
}

fn body_piece_admits(mesh: &TriMesh, swept: &Aabb) -> bool {
    let bounds = mesh.compute_local_aabb();
    if !swept.mins.is_finite()
        || !swept.maxs.is_finite()
        || !bounds.mins.is_finite()
        || !bounds.maxs.is_finite()
    {
        return true;
    }
    bounds.intersects(swept)
}

fn nearer(a: Option<f32>, b: Option<f32>) -> Option<f32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn plane(z: f32) -> Vec<[Vec3; 3]> {
        vec![
            [
                Vec3::new(-10., -10., z),
                Vec3::new(10., -10., z),
                Vec3::new(10., 10., z),
            ],
            [
                Vec3::new(-10., -10., z),
                Vec3::new(10., 10., z),
                Vec3::new(-10., 10., z),
            ],
        ]
    }
    #[test]
    fn source_solid_radius_and_water_ray_have_distinct_contact_planes() {
        let solid = CollisionWorld::new(plane(5.), vec![], vec![]).unwrap();
        let water = CollisionWorld::new(vec![], vec![], plane(5.)).unwrap();
        assert!((solid.cast_camera(Vec3::ZERO, Vec3::Z * 10., true).unwrap() - 4.7).abs() < 1e-5);
        assert!((water.cast_camera(Vec3::ZERO, Vec3::Z * 10., true).unwrap() - 5.).abs() < 1e-5);
        assert_eq!(water.cast_camera(Vec3::ZERO, Vec3::Z * 10., false), None);
    }
    #[test]
    fn source_camera_sweep_keeps_walking_backface_distinction() {
        let world = CollisionWorld::new(plane(5.), plane(5.), vec![]).unwrap();
        assert!(world
            .cast_camera(Vec3::ZERO, Vec3::Z * 10., false)
            .is_some());
        assert_eq!(world.ray_body(Vec3::ZERO, Vec3::Z, 10.), None);
        assert!((world.ray_body(Vec3::Z * 10., Vec3::NEG_Z, 10.).unwrap() - 5.).abs() < 1e-5);
        // Mouse occlusion is a two-sided world trace, unlike walking support.
        assert_eq!(world.ray_pick(Vec3::ZERO, Vec3::Z, 10.), Some(5.));
        assert_eq!(world.ray_pick(Vec3::Z * 10., Vec3::NEG_Z, 10.), Some(5.));
        let water = CollisionWorld::new(vec![], vec![], plane(5.)).unwrap();
        assert_eq!(water.ray_pick(Vec3::ZERO, Vec3::Z, 10.), None);
        let hull = plane(5.);
        let doodad = CollisionWorld::from_environment(None, Vec3::ZERO, &hull, &hull).unwrap();
        assert_eq!(doodad.ray_body(Vec3::Z * 10., Vec3::NEG_Z, 10.), Some(5.));
        assert_eq!(doodad.ray_pick(Vec3::ZERO, Vec3::Z, 10.), None);
    }
    #[test]
    fn source_ignores_outward_origin_penetration_but_keeps_inward_contact() {
        let world = CollisionWorld::new(plane(5.), vec![], vec![]).unwrap();
        assert_eq!(world.cast_camera(Vec3::Z * 4.9, Vec3::NEG_Z, false), None);
        assert!(world.cast_camera(Vec3::Z * 4.9, Vec3::Z, false).is_some());
    }
    #[test]
    fn go_overlay_matches_full_camera_and_support_but_stays_out_of_mouse_world_mask() {
        let base = Arc::new(CollisionWorld::new(plane(8.), plane(8.), plane(7.)).unwrap());
        for distance in [5., 12.] {
            let go = plane(distance);
            let overlay = CollisionWorld::with_dynamic(base.clone(), &go, &go).unwrap();
            let mut solid = plane(8.);
            solid.extend(go.clone());
            let mut full = CollisionWorld::new(solid, plane(8.), plane(7.)).unwrap();
            full.m2_body = mesh(go).unwrap();
            for (from, movement) in [
                (Vec3::ZERO, Vec3::Z * 15.),
                (Vec3::Z * 15., Vec3::NEG_Z * 15.),
                (Vec3::ZERO, Vec3::ZERO),
            ] {
                for liquid in [false, true] {
                    assert_eq!(
                        overlay.cast_camera(from, movement, liquid),
                        full.cast_camera(from, movement, liquid)
                    );
                }
                assert_eq!(
                    overlay.ray_body(from, Vec3::NEG_Z, 20.),
                    full.ray_body(from, Vec3::NEG_Z, 20.)
                );
                assert_eq!(
                    overlay.ray_pick(from, Vec3::Z, 20.),
                    base.ray_pick(from, Vec3::Z, 20.)
                );
            }
        }
        let removed = CollisionWorld::with_dynamic(base.clone(), &[], &[]).unwrap();
        assert!(Arc::ptr_eq(removed.base.as_ref().unwrap(), &base));
        assert_eq!(
            removed.cast_camera(Vec3::ZERO, Vec3::Z * 15., false),
            base.cast_camera(Vec3::ZERO, Vec3::Z * 15., false)
        );
    }

    #[test]
    fn positioned_go_queries_track_pose_with_camera_radius_and_one_sided_body_hits() {
        let base = Arc::new(CollisionWorld::new(vec![], vec![], vec![]).unwrap());
        let faces = plane(3.);
        let piece = Arc::new(PreparedGoCameraPiece::new(faces.clone(), faces.clone()).unwrap());
        let rotation = Quat::from_rotation_y(0.73) * Quat::from_rotation_x(0.61);
        let translation = Vec3::new(27., -3.5, 14.);
        let place = |local| rotation * local + translation;
        let direction = rotation * Vec3::Z;
        let placed: Vec<_> = faces
            .into_iter()
            .map(|triangle| triangle.map(place))
            .collect();
        let baked = CollisionWorld::with_dynamic(base.clone(), &placed, &placed).unwrap();
        let positioned = CollisionWorld::with_positioned_dynamic(
            base.clone(),
            [(piece.clone(), rotation, translation)],
        );
        let moved = CollisionWorld::with_positioned_dynamic(
            base,
            [(piece, rotation, translation + rotation * (Vec3::X * 40.))],
        );

        let before = place(Vec3::new(1., -1., 0.));
        let after = before + direction * 6.;
        let edge = place(Vec3::new(10.2, 0., 0.));
        let radius = CAMERA_PROBE_RADIUS;
        let face_contact = 3. - radius;
        let edge_contact = 3. - (radius * radius - 0.2 * 0.2).sqrt();
        // The sphere must hit the plane and its edge at the geometric contact
        // distances, within the solver's tolerance across coordinate frames.
        for (from, expected) in [(before, face_contact), (edge, edge_contact)] {
            let hit = positioned.cast_camera(from, direction * 6., false).unwrap();
            assert!((hit - expected).abs() < 0.001, "{hit} vs {expected}");
            assert_eq!(moved.cast_camera(from, direction * 6., false), None);
        }
        let hit = positioned.ray_body(after, -direction, 6.).unwrap();
        assert!((hit - 3.).abs() < 1e-4);
        assert!((hit - baked.ray_body(after, -direction, 6.).unwrap()).abs() < 1e-4);
        assert_eq!(positioned.ray_body(before, direction, 6.), None);
        assert_eq!(
            positioned.ray_body(edge + direction * 6., -direction, 6.),
            None
        );
        assert_eq!(positioned.ray_pick(before, direction, 6.), None);
        assert_eq!(moved.ray_body(after, -direction, 6.), None);

        let moved_after = after + rotation * (Vec3::X * 40.);
        assert!((moved.ray_body(moved_after, -direction, 6.).unwrap() - 3.).abs() < 1e-4);
    }

    #[test]
    fn prepared_go_pieces_keep_overlap_affine_penetration_and_old_snapshot_queries() {
        let base = Arc::new(CollisionWorld::new(plane(12.), plane(12.), plane(8.)).unwrap());
        let first = plane(5.);
        let affine = Affine3A::from_scale_rotation_translation(
            Vec3::new(2., 0.75, 1.3),
            Quat::from_rotation_y(0.2),
            Vec3::new(-4., 1., 2.),
        );
        let second: Vec<_> = plane(5.)
            .into_iter()
            .map(|tri| tri.map(|p| affine.transform_point3(p)))
            .collect();
        let source = [first.clone(), second, first];
        let pieces: Vec<_> = source
            .iter()
            .map(|faces| {
                Arc::new(PreparedGoCameraPiece::new(faces.clone(), faces.clone()).unwrap())
            })
            .collect();
        let prepared = CollisionWorld::with_prepared_dynamic(base.clone(), pieces);
        let merged: Vec<_> = source.into_iter().flatten().collect();
        let full = CollisionWorld::with_dynamic(base.clone(), &merged, &merged).unwrap();
        assert_eq!(prepared.counts, full.counts);
        for from in [
            Vec3::ZERO,
            Vec3::Z * 4.9,
            Vec3::Z * 5.,
            Vec3::Z * 20.,
            Vec3::X * 100.,
        ] {
            for movement in [Vec3::Z * 20., Vec3::NEG_Z * 20., Vec3::X * 20., Vec3::ZERO] {
                for liquid in [false, true] {
                    assert_eq!(
                        prepared.cast_camera(from, movement, liquid),
                        full.cast_camera(from, movement, liquid)
                    );
                }
            }
            for direction in [Vec3::Z, Vec3::NEG_Z, Vec3::X, Vec3::NEG_Y] {
                for reach in [0., 5., 20.] {
                    assert_eq!(
                        prepared.ray_body(from, direction, reach),
                        full.ray_body(from, direction, reach)
                    );
                }
                assert_eq!(
                    prepared.ray_pick(from, direction, 20.),
                    base.ray_pick(from, direction, 20.)
                );
            }
        }
        let removed = CollisionWorld::with_prepared_dynamic(base, []);
        assert_eq!(removed.cast_camera(Vec3::ZERO, Vec3::Z * 10., false), None);
        assert!(prepared
            .cast_camera(Vec3::ZERO, Vec3::Z * 10., false)
            .is_some());
    }
}
