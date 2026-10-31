//! Geometry particles from pinned benilla's `particles/{model,sim}.rs`.
//! A geometry-model emitter draws that model per particle, never an atlas quad.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0

use super::{batch, emit, pose, FxBatch, FxBlend, FxFrame, FxVertex, Mesh, Particle, Pool};
use benilla_formats::{ModelBlend, ParticleEmitterDef};
use myth::prelude::{Mat4, Quat, Vec3};

// Pinned benilla model.rs: simulated excess particles do not acquire model instances.
pub const MAX_DRAW_PARTICLES: usize = 128;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Geometry {
    pub path: String,
    pub meshes: Vec<Mesh>,
}

/// Our emitter matrix maps raw WoW coordinates into Myth. The reference's placement
/// maps already-converted model coordinates, so remove the basis before decomposing.
pub fn frame_rotation(transform: Mat4) -> Quat {
    (transform * pose::basis().inverse())
        .to_scale_rotation_translation()
        .1
        .normalize()
}

/// Source 0x7b2420. X uses min+U*range; Y/Z use (1+U)*range, ignoring min.
/// Angular velocity is stored in the model's converted body frame, not world axes.
pub fn birth(
    anchored: bool,
    min: Vec3,
    max: Vec3,
    random_sign: bool,
    transform: Mat4,
    rng: &mut u32,
) -> (Quat, Vec3) {
    let range = max - min;
    let mut angular = Vec3::new(
        min.x + emit::rand01(rng) * range.x,
        (1.0 + emit::rand01(rng)) * range.y,
        (1.0 + emit::rand01(rng)) * range.z,
    );
    if random_sign {
        for axis in [&mut angular.x, &mut angular.y, &mut angular.z] {
            if emit::next_u32(rng) & 1 == 0 {
                *axis = -*axis;
            }
        }
    }
    let r90 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let rotation = if anchored {
        frame_rotation(transform) * r90
    } else {
        r90
    };
    (rotation, pose::basis().transform_vector3(angular))
}

/// Source 0x7b28e0: right-multiply a body-frame Rodrigues step, not world spin.
pub fn integrate(rotation: &mut Quat, angular_velocity: Vec3, dt: f32) {
    let theta = angular_velocity.length();
    if theta > 1e-4 {
        *rotation =
            (*rotation * Quat::from_axis_angle(angular_velocity / theta, theta * dt)).normalize();
    }
}

pub fn placement_in_space(p: &Particle, transform: Mat4, model_space: bool, size: f32, store: Mat4) -> Mat4 {
    let (position, rotation) = if model_space {
        (
            transform.transform_point3(p.position),
            frame_rotation(transform) * p.rotation,
        )
    } else {
        (
            store.transform_point3(p.position),
            store.to_scale_rotation_translation().1 * p.rotation,
        )
    };
    Mat4::from_scale_rotation_translation(Vec3::splat(size), rotation, position)
}
#[cfg(test)]
fn placement(p: &Particle, transform: Mat4, model_space: bool, size: f32) -> Mat4 { placement_in_space(p, transform, model_space, size, Mat4::IDENTITY) }


/// Static child geometry: its material/UVs and topology, tinted by the particle.
/// As in benilla model.rs, no child M2Color/alpha/UV animation loop runs here.
pub fn draw_mesh(mesh: &Mesh, transform: Mat4, rgba: [f32; 4]) -> FxBatch {
    let source = &mesh.source;
    let blend = if source.additive {
        FxBlend::Add
    } else {
        match source.blend {
            ModelBlend::Opaque => FxBlend::Opaque,
            ModelBlend::AlphaTest => FxBlend::AlphaKey,
            ModelBlend::Blend => FxBlend::Alpha,
            ModelBlend::Mod => FxBlend::Multiply,
            ModelBlend::Mod2x => FxBlend::Mod2x,
        }
    };
    let mut out = batch(mesh.texture, blend);
    out.depth_write = !source.no_depth_write;
    out.depth_test = !source.no_depth_test;
    out.two_sided = source.two_sided;
    out.wrap_u = source.wrap_x;
    out.wrap_v = source.wrap_y;
    let world = transform * pose::basis();
    out.vertices = source
        .positions
        .iter()
        .enumerate()
        .map(|(i, &position)| {
            let tint = source.vertex_colors.get(i).copied().unwrap_or([1.0; 4]);
            FxVertex {
                position: world.transform_point3(Vec3::from(position)).to_array(),
                uv: source.uvs.get(i).copied().unwrap_or([0.0; 2]),
                color: std::array::from_fn(|c| tint[c] * rgba[c]),
            }
        })
        .collect();
    out.indices = source.indices.clone();
    out
}

pub fn append(geometry: &Geometry, def: &ParticleEmitterDef, pool: &Pool, transform: Mat4, eye: Vec3, light: Option<&super::lighting::SourceEffectFrame>, frame: &mut FxFrame) {
    append_in_space(geometry, def, &pool.particles, Mat4::IDENTITY, transform, eye, light, frame)
}
pub fn append_in_space(
    geometry: &Geometry,
    def: &ParticleEmitterDef,
    particles: &[Particle],
    storage: Mat4,
    transform: Mat4,
    eye: Vec3,
    light: Option<&super::lighting::SourceEffectFrame>,
    frame: &mut FxFrame,
) {
    let scale = if def.scale_size_by_instance() {
        (transform * pose::basis().inverse())
            .x_axis
            .truncate()
            .length()
            .max(1e-4)
    } else {
        1.0
    };
    let mut instances: Vec<_> = particles
        .iter()
        .take(MAX_DRAW_PARTICLES)
        .map(|p| {
            let life = def.over_life.sample(p.age / p.life);
            (
                placement_in_space(
                    p,
                    transform,
                    def.model_space(),
                    life.size * scale,
                    storage,
                ),
                life.color,
            )
        })
        .collect();
    // Each translucent model instance sorts on its own depth in benilla. Keep
    // equal-distance particles stable, and each model's authored submesh order.
    instances.sort_by(|(a, _), (b, _)| {
        b.w_axis
            .truncate()
            .distance_squared(eye)
            .total_cmp(&a.w_axis.truncate().distance_squared(eye))
    });
    for (matrix, color) in instances {
        for mesh in &geometry.meshes {
            let mut draw = draw_mesh(mesh, matrix, if light.is_some() { [1.; 4] } else { color });
            if light.is_some() {
                super::lighting::geometry_light(
                    &mut draw,
                    &mesh.source,
                    matrix * pose::basis(),
                    color,
                    light,
                );
                if let Some(l) = &mut draw.lighting {
                    l.texture1 = mesh.stage1_texture;
                }
            }
            if !draw.vertices.is_empty() && !draw.indices.is_empty() {
                frame.batches.push(draw);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::RenderSubmesh;

    fn particle(position: Vec3, rotation: Quat) -> Particle {
        Particle {
            position,
            velocity: Vec3::ZERO,
            age: 0.0,
            life: 2.0,
            phase: 0,
            fresh: true,
            rotation,
            angular_velocity: Vec3::ZERO,
        }
    }

    #[test]
    fn geometry_birth_basis_converts_once_and_retains_world_orientation() {
        let yaw = Quat::from_rotation_y(0.7);
        let transform =
            Mat4::from_scale_rotation_translation(Vec3::splat(2.0), yaw, Vec3::new(10.0, 3.0, 5.0))
                * pose::basis();
        let (rotation, angular) = birth(
            true,
            Vec3::new(5.0, 100.0, 200.0),
            Vec3::new(5.0, 100.0, 200.0),
            false,
            transform,
            &mut 7,
        );
        let expected = yaw * Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!((rotation * Vec3::X).abs_diff_eq(expected * Vec3::X, 1e-5));
        // Zero Y/Z ranges stay zero despite nonzero minima; X survives basis conversion.
        assert!(angular.abs_diff_eq(Vec3::new(0.0, 0.0, -5.0), 1e-5));
        let p = particle(Vec3::new(6.0, 7.0, 8.0), rotation);
        let moved = Mat4::from_rotation_y(2.0) * transform;
        assert!(placement(&p, transform, false, 1.0)
            .abs_diff_eq(placement(&p, moved, false, 1.0), 1e-5));
    }

    #[test]
    fn model_space_geometry_rides_live_frame_without_scaling_size_twice() {
        let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let p = particle(Vec3::new(1.0, 2.0, 3.0), rotation);
        let transform = Mat4::from_scale_rotation_translation(
            Vec3::splat(3.0),
            Quat::from_rotation_y(0.4),
            Vec3::new(10.0, 20.0, 30.0),
        ) * pose::basis();
        let matrix = placement(&p, transform, true, 2.0);
        assert!(matrix
            .w_axis
            .truncate()
            .abs_diff_eq(transform.transform_point3(p.position), 1e-5));
        assert!((matrix.x_axis.truncate().length() - 2.0).abs() < 1e-5);
        let expected = Quat::from_rotation_y(0.4) * rotation;
        assert!(matrix
            .transform_vector3(Vec3::X)
            .abs_diff_eq(expected * Vec3::X * 2.0, 1e-5));
    }

    #[test]
    fn geometry_tumbles_in_body_frame_with_frame_rate_independent_rotation() {
        let initial = Quat::from_rotation_z(0.4);
        let angular = Vec3::new(1.0, 2.0, 3.0);
        let expected = initial * Quat::from_axis_angle(angular.normalize(), angular.length());
        for frames in [30, 60, 144] {
            let mut rotation = initial;
            for _ in 0..frames {
                integrate(&mut rotation, angular, 1.0 / frames as f32);
            }
            assert!((rotation * Vec3::X).abs_diff_eq(expected * Vec3::X, 1e-5));
        }
    }

    #[test]
    fn geometry_draw_retains_child_topology_uvs_material_and_particle_tint() {
        let mesh = Mesh {
            source: RenderSubmesh {
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
                uvs: vec![[0.2, 0.3], [0.8, 0.4], [0.5, 0.9]],
                indices: vec![0, 1, 2],
                vertex_colors: vec![[0.5, 1.0, 0.25, 0.75]; 3],
                blend: ModelBlend::AlphaTest,
                no_depth_write: false,
                no_depth_test: true,
                two_sided: false,
                wrap_x: false,
                wrap_y: true,
                ..RenderSubmesh::default()
            },
            texture: 17,
            stage1_texture: None,
            ground_corners: None,
        };
        let draw = draw_mesh(&mesh, Mat4::from_translation(Vec3::Y), [0.4, 0.8, 0.6, 0.5]);
        assert_eq!(
            draw.vertices.len(),
            3,
            "must draw authored triangles, not four-corner cards"
        );
        assert_eq!(draw.indices, vec![0, 1, 2]);
        assert_eq!((draw.texture, draw.blend), (17, FxBlend::AlphaKey));
        assert!(draw.depth_write && !draw.depth_test && !draw.two_sided);
        assert!(!draw.wrap_u && draw.wrap_v);
        assert_eq!(draw.vertices[1].uv, [0.8, 0.4]);
        assert_eq!(draw.vertices[0].color, [0.2, 0.8, 0.15, 0.375]);
        assert!(Vec3::from(draw.vertices[1].position).abs_diff_eq(Vec3::new(0.0, 1.0, -1.0), 1e-5));
    }
}
