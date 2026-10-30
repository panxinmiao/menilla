//! Backend replacement for benilla-world::WorldCollision camera/ground queries.
//! Uses the exact pinned Avian 0.6.1 Parry 0.26.1 shape cast options, radius and
//! ray filters. No ray-stepped terrain, fabricated edge wall or boom backoff.
use super::CameraCollision;
use myth::prelude::Vec3;
use parry3d::{
    bounding_volume::Aabb,
    math::{Pose3, Vec3 as PVec3},
    query::{cast_shapes, Ray, RayCast, ShapeCastOptions},
    shape::{Ball, TriMesh},
};

pub const CAMERA_PROBE_RADIUS: f32 = 0.3;
pub struct CollisionWorld {
    solid: Option<TriMesh>,
    body: Option<TriMesh>,
    water: Option<TriMesh>,
    pub counts: [usize; 3],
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
    pub fn new(
        solid: Vec<[Vec3; 3]>,
        body: Vec<[Vec3; 3]>,
        water: Vec<[Vec3; 3]>,
    ) -> anyhow::Result<Self> {
        let counts = [solid.len(), body.len(), water.len()];
        Ok(Self {
            solid: mesh(solid)?,
            body: mesh(body)?,
            water: mesh(water)?,
            counts,
        })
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
        let solid = self
            .solid
            .as_ref()
            .and_then(|mesh| {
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
            })
            .map(|h| {
                if distance == 0. {
                    0.
                } else {
                    h.time_of_impact.max(0.)
                }
            });
        // Unlike solids the source water leg is a radius-free, two-sided segment.
        let water = if liquid && length.is_finite() && length > 0. {
            self.water.as_ref().and_then(|mesh| {
                mesh.cast_local_ray(&Ray::new(p(from), p(movement / length)), length, true)
            })
        } else {
            None
        };
        match (solid, water) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
    fn ray_body(&self, origin: Vec3, direction: Vec3, max_distance: f32) -> Option<f32> {
        let mesh = self.body.as_ref()?;
        let ray = Ray::new(p(origin), p(direction));
        let end = p(origin + direction * max_distance);
        let swept = Aabb::new(ray.origin.min(end), ray.origin.max(end));
        let mut best = None;
        let mut best_toi = max_distance;
        for id in mesh.bvh().intersect_aabb(&swept) {
            let triangle = mesh.triangle(id);
            let Some(normal) = triangle.normal() else {
                continue;
            };
            if normal.dot(ray.dir) > f32::from_bits(0xb727_c5ac) {
                continue;
            }
            let Some(hit) = triangle.cast_local_ray_and_get_normal(&ray, best_toi, true) else {
                continue;
            };
            if hit.time_of_impact < best_toi {
                best_toi = hit.time_of_impact;
                best = Some(best_toi);
            }
        }
        best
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
    }
    #[test]
    fn source_ignores_outward_origin_penetration_but_keeps_inward_contact() {
        let world = CollisionWorld::new(plane(5.), vec![], vec![]).unwrap();
        assert_eq!(world.cast_camera(Vec3::Z * 4.9, Vec3::NEG_Z, false), None);
        assert!(world.cast_camera(Vec3::Z * 4.9, Vec3::Z, false).is_some());
    }
}
