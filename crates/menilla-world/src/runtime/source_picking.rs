//! Pinned 03b99f4 `interact/pick.rs` and `target/hover.rs` on resident Myth models.
//! Exact posed triangles precede the normal-inflated retry; only the latter uses
//! priority and the sticky pick. A strictly nearer world trace rejects the result.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    camera::collision::CollisionWorld, pose::MaterialSequence, source_visibility::live_world,
};
use menilla_assets::{
    source_pick::{self, Hit, PickMeshRef},
    DecodedModel,
};
use myth::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKey {
    Unit(u64),
    Object(u64),
}
#[derive(Clone, Copy)]
pub enum PickKind {
    Unit { alive: bool },
    Object { interactive: bool },
}
impl PickKind {
    fn priority(self) -> u32 {
        match self {
            Self::Unit { alive: true } => 3,
            Self::Unit { alive: false } => 2,
            Self::Object { interactive: true } => 1,
            Self::Object { interactive: false } => 0,
        }
    }
}
pub struct Candidate<'a> {
    pub key: PickKey,
    pub kind: PickKind,
    pub root: NodeHandle,
    pub model: &'a Arc<DecodedModel>,
}
pub struct StaticModel<'a> {
    pub root: NodeHandle,
    pub model: &'a Arc<DecodedModel>,
}
#[derive(Clone, Copy)]
pub struct PickRay {
    pub origin: Vec3,
    pub direction: Vec3,
}

/// Physical pixels and the *same frame's* eye/unjittered projection. This is the
/// Myth equivalent of viewport_to_world; DPI conversion belongs to the host.
pub fn screen_ray(
    eye: Vec3,
    view_projection: Mat4,
    pixel: [f32; 2],
    size: (u32, u32),
) -> Option<PickRay> {
    if size.0 == 0
        || size.1 == 0
        || !eye.is_finite()
        || !view_projection.is_finite()
        || !pixel.iter().all(|v| v.is_finite())
        || pixel[0] < 0.
        || pixel[1] < 0.
        || pixel[0] > size.0 as f32
        || pixel[1] > size.1 as f32
    {
        return None;
    }
    let h = view_projection.inverse()
        * Vec4::new(
            pixel[0] / size.0 as f32 * 2. - 1.,
            1. - pixel[1] / size.1 as f32 * 2.,
            0.5,
            1.,
        );
    if !h.is_finite() || h.w.abs() < 1e-8 {
        return None;
    }
    Some(PickRay {
        origin: eye,
        direction: (h.truncate() / h.w - eye).try_normalize()?,
    })
}

struct Instance {
    model: Weak<DecodedModel>,
    batches: Vec<(usize, NodeHandle)>,
    bones: Vec<Option<NodeHandle>>,
    sequence: Option<MaterialSequence>,
    bounds: Option<(Vec3, Vec3)>,
    conservative_radius: Option<f32>,
}
impl Instance {
    fn attach(
        scene: &Scene,
        root: NodeHandle,
        model: &Arc<DecodedModel>,
        conservative_radius: Option<f32>,
    ) -> Self {
        let mut nodes = HashMap::new();
        let mut batches = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let Some(view) = scene.node(node) {
                stack.extend_from_slice(view.children());
            }
            if let Some(name) = scene.name(node) {
                nodes.insert(name.to_owned(), node);
            }
            if scene.mesh(node).is_some() {
                if let Some(batch) = super::source_batch_index(scene, node) {
                    batches.push((batch, node));
                }
            }
        }
        batches.sort_by_key(|(batch, _)| *batch);
        let bounds = read_bounds(&model.metadata["bounds"]);
        Self {
            model: Arc::downgrade(model),
            batches,
            bones: model
                .bones
                .iter()
                .map(|bone| nodes.get(&bone.name).copied())
                .collect(),
            sequence: super::pose::material_sequence_reader(scene, root),
            bounds,
            conservative_radius,
        }
    }
    fn admits(&self, scene: &Scene, root: NodeHandle, model: &DecodedModel, ray: PickRay) -> bool {
        let Some(world) = live_world(scene, root) else {
            return false;
        };
        let (scale, _, _) = world.to_scale_rotation_translation();
        if let Some(clip) = self
            .sequence
            .as_ref()
            .and_then(|read| read())
            .and_then(|(seq, _)| {
                model
                    .source_rig
                    .as_ref()?
                    .animations
                    .iter()
                    .find(|clip| clip.seq_index == seq)
            })
        {
            if clip.bounds_radius > 0. {
                let center =
                    world.transform_point3(menilla_assets::wow_to_myth(clip.bounds_center));
                return source_pick::sphere_admits(
                    ray.origin,
                    ray.direction,
                    center,
                    clip.bounds_radius * scale.abs().max_element(),
                );
            }
            return true;
        }
        conservative_admits(scene, root, self.conservative_radius, ray)
    }
    fn cast(
        &self,
        scene: &Scene,
        root: NodeHandle,
        model: &DecodedModel,
        ray: PickRay,
        inflate: bool,
        opaque_only: bool,
        skinless_unit: bool,
    ) -> Option<f32> {
        if !visible(scene, root) {
            return None;
        }
        if skinless_unit && model.bones.is_empty() {
            let (a, b) = self.bounds?;
            let world = live_world(scene, root)?;
            // The upstream skinless-unit leg declares its render bound as the
            // pick surface. A rig missing a skin stream never reaches this leg.
            let inv = world.inverse();
            return ray_box(
                inv.transform_point3(ray.origin),
                inv.transform_vector3(ray.direction),
                a,
                b,
            );
        }
        let palette: Option<Vec<Mat4>> = (!model.bones.is_empty())
            .then(|| {
                self.bones
                    .iter()
                    .zip(&model.bones)
                    .map(|(node, bone)| {
                        Some(Mat4::from(live_world(scene, (*node)?)?) * bone.inverse_bind)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        self.batches
            .iter()
            .filter_map(|&(batch, node)| {
                if !visible(scene, node) || !scene.mesh(node).is_some_and(|mesh| mesh.visible) {
                    return None;
                }
                let mesh = model.meshes.get(batch)?;
                if opaque_only && !source_pick::occludes_pick(true, mesh.blend) {
                    return None;
                }
                let streams = PickMeshRef::from(mesh);
                if mesh.billboard.is_none() && !mesh.joints.is_empty() {
                    source_pick::ray_posed_mesh_ref(
                        streams,
                        palette.as_deref()?,
                        ray.origin,
                        ray.direction,
                        inflate,
                    )
                } else {
                    source_pick::ray_submesh_ref(
                        streams,
                        live_world(scene, node)?,
                        ray.origin,
                        ray.direction,
                        inflate,
                    )
                }
            })
            .min_by(f32::total_cmp)
    }
}

/// Generational instance links are collected once; cold geometry stays owned by
/// the asset payload. Queries skin only ray-admitted candidates, never the scene.
#[derive(Default)]
pub struct PickState {
    instances: RefCell<HashMap<NodeHandle, Instance>>,
    model_spheres: RefCell<HashMap<usize, ModelSphere>>,
    sticky_unit: Cell<Option<PickKey>>,
    sticky_object: Cell<Option<PickKey>>,
    queries: Cell<u32>,
}
impl PickState {
    pub fn reset(&self) {
        self.instances.borrow_mut().clear();
        self.model_spheres.borrow_mut().clear();
        self.sticky_unit.set(None);
        self.sticky_object.set(None);
    }
    pub fn pick<'a>(
        &self,
        scene: &Scene,
        ray: PickRay,
        world: &CollisionWorld,
        candidates: impl IntoIterator<Item = Candidate<'a>>,
        statics: impl IntoIterator<Item = StaticModel<'a>>,
    ) -> Option<(PickKey, f32)> {
        let mut instances = self.instances.borrow_mut();
        let mut model_spheres = self.model_spheres.borrow_mut();
        let query = self.queries.get().wrapping_add(1);
        self.queries.set(query);
        if query.is_multiple_of(64) {
            instances.retain(|&root, instance| {
                scene.node(root).is_some() && instance.model.strong_count() > 0
            });
            model_spheres.retain(|_, sphere| sphere.model.strong_count() > 0);
        }
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|candidate| visible(scene, candidate.root))
            .collect();
        let mut admitted = Vec::new();
        let mut exact = Vec::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let radius = model_sphere(&mut model_spheres, candidate.model);
            if !conservative_admits(scene, candidate.root, radius, ray) {
                continue;
            }
            let instance = instance(
                &mut instances,
                scene,
                candidate.root,
                candidate.model,
                radius,
            );
            if !instance.admits(scene, candidate.root, candidate.model, ray) {
                continue;
            }
            admitted.push(index);
            if let Some(distance) = instance.cast(
                scene,
                candidate.root,
                candidate.model,
                ray,
                false,
                false,
                matches!(candidate.kind, PickKind::Unit { .. }),
            ) {
                exact.push(Hit {
                    id: index as u64,
                    priority: candidate.kind.priority(),
                    distance,
                });
            }
        }
        // Source occlusion is compared after the unbounded object pick. Reuse
        // the retained terrain/WMO BVH, then only opaque drawn map-doodad batches.
        let mut occlusion = world
            .ray_pick(ray.origin, ray.direction, f32::MAX)
            .unwrap_or(f32::INFINITY);
        for model in statics {
            if !visible(scene, model.root)
                || !model
                    .model
                    .meshes
                    .iter()
                    .any(|m| source_pick::occludes_pick(true, m.blend))
            {
                continue;
            }
            let radius = model_sphere(&mut model_spheres, model.model);
            if !conservative_admits(scene, model.root, radius, ray) {
                continue;
            }
            let instance = instance(&mut instances, scene, model.root, model.model, radius);
            if !instance.admits(scene, model.root, model.model, ray) {
                continue;
            }
            if let Some(distance) =
                instance.cast(scene, model.root, model.model, ray, false, true, false)
            {
                occlusion = occlusion.min(distance);
            }
        }
        let choose_lane = |unit: bool, sticky: Option<PickKey>, halo_enabled: bool| {
            let in_lane =
                |index: usize| matches!(candidates[index].kind, PickKind::Unit { .. }) == unit;
            let previous = candidates
                .iter()
                .position(|c| Some(c.key) == sticky)
                .map(|i| i as u64);
            source_pick::choose(
                exact.iter().copied().filter(|hit| in_lane(hit.id as usize)),
                || {
                    if !halo_enabled {
                        return Vec::new();
                    }
                    admitted
                        .iter()
                        .copied()
                        .filter(|&i| in_lane(i))
                        .filter_map(|index| {
                            let c = &candidates[index];
                            // Skinless unit bounds participate only in the exact leg upstream.
                            if unit && c.model.bones.is_empty() {
                                return None;
                            }
                            let distance = instances[&c.root]
                                .cast(scene, c.root, c.model, ray, true, false, false)?;
                            Some(Hit {
                                id: index as u64,
                                priority: c.kind.priority(),
                                distance,
                            })
                        })
                        .collect()
                },
                previous,
                occlusion,
            )
        };
        // Preserve the fixed upstream host order and its explicit split-pick
        // limitation: unit exact/halo first, then GO exact; a unit suppresses
        // only the GO halo. The final hover/cursor takes the nearer, unit at tie.
        let unit = choose_lane(true, self.sticky_unit.get(), true);
        self.sticky_unit
            .set(unit.map(|hit| candidates[hit.id as usize].key));
        let object = choose_lane(false, self.sticky_object.get(), unit.is_none());
        self.sticky_object
            .set(object.map(|hit| candidates[hit.id as usize].key));
        let hit = match (unit, object) {
            (Some(unit), Some(object)) => Some(if object.distance < unit.distance {
                object
            } else {
                unit
            }),
            (unit, object) => unit.or(object),
        };
        hit.map(|hit| (candidates[hit.id as usize].key, hit.distance))
    }
}
fn instance<'a>(
    instances: &'a mut HashMap<NodeHandle, Instance>,
    scene: &Scene,
    root: NodeHandle,
    model: &Arc<DecodedModel>,
    radius: Option<f32>,
) -> &'a Instance {
    let entry = instances
        .entry(root)
        .or_insert_with(|| Instance::attach(scene, root, model, radius));
    if !entry.model.ptr_eq(&Arc::downgrade(model)) {
        *entry = Instance::attach(scene, root, model, radius);
    }
    entry
}
struct ModelSphere {
    // The weak allocation identity prevents an address reused for another
    // model from inheriting a stale radius. It retains no geometry allocation.
    model: Weak<DecodedModel>,
    radius: Option<f32>,
}
fn model_sphere(
    spheres: &mut HashMap<usize, ModelSphere>,
    model: &Arc<DecodedModel>,
) -> Option<f32> {
    let key = Arc::as_ptr(model) as usize;
    let entry = spheres.entry(key).or_insert_with(|| ModelSphere {
        model: Arc::downgrade(model),
        radius: conservative_radius(model),
    });
    if !entry.model.ptr_eq(&Arc::downgrade(model)) {
        *entry = ModelSphere {
            model: Arc::downgrade(model),
            radius: conservative_radius(model),
        };
    }
    entry.radius
}
fn conservative_radius(model: &DecodedModel) -> Option<f32> {
    let (a, b) = read_bounds(&model.metadata["bounds"])?;
    let mut radius = a.abs().max(b.abs()).length();
    if let Some(rig) = &model.source_rig {
        for clip in rig.animations.iter() {
            // An unauthored sequence sphere bypasses broad rejection upstream.
            // Neither a bind box nor another clip may replace that missing fact.
            if !clip.bounds_radius.is_finite() || clip.bounds_radius <= 0. {
                return None;
            }
            let center = Vec3::from(clip.bounds_center);
            if !center.is_finite() {
                return None;
            }
            radius = radius.max(center.length() + clip.bounds_radius);
        }
    }
    (radius.is_finite() && radius > 0.).then_some(radius)
}
fn conservative_admits(scene: &Scene, root: NodeHandle, radius: Option<f32>, ray: PickRay) -> bool {
    let Some(radius) = radius else {
        return true;
    };
    let Some(world) = live_world(scene, root) else {
        return false;
    };
    let (scale, _, _) = world.to_scale_rotation_translation();
    // Includes the source retry's one-model-unit normal halo. This cheap,
    // payload-shared gate runs before collecting any instance nodes or bones.
    source_pick::sphere_admits(
        ray.origin,
        ray.direction,
        world.translation.into(),
        (radius + 1.) * scale.abs().max_element(),
    )
}

fn visible(scene: &Scene, root: NodeHandle) -> bool {
    let mut next = Some(root);
    while let Some(node) = next {
        let Some(view) = scene.node(node) else {
            return false;
        };
        if !view.visible {
            return false;
        }
        next = view.parent();
    }
    true
}
fn read_bounds(value: &serde_json::Value) -> Option<(Vec3, Vec3)> {
    let a = Vec3::from(serde_json::from_value::<[f32; 3]>(value["min"].clone()).ok()?);
    let b = Vec3::from(serde_json::from_value::<[f32; 3]>(value["max"].clone()).ok()?);
    (a.is_finite() && b.is_finite() && a.cmple(b).all()).then_some((a, b))
}
fn ray_box(origin: Vec3, direction: Vec3, min: Vec3, max: Vec3) -> Option<f32> {
    let inv = direction.recip();
    let a = (min - origin) * inv;
    let b = (max - origin) * inv;
    let near = a.min(b).max_element();
    let far = a.max(b).min_element();
    (far >= near.max(0.)).then_some(near.max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Retained from the Game's moving-camera bug fixture. It exercises the
    // actual shared projection API rather than keeping a Game-side ray copy.
    #[test]
    fn moving_camera_ray_uses_the_same_pose_as_unprojection() {
        let mut camera = Camera::new_perspective(55., 16. / 9., 0.05);
        let previous_eye = Vec3::new(0., 4., 12.);
        let previous_target = Vec3::ZERO;
        let previous =
            Affine3A::from_mat4(Mat4::look_at_rh(previous_eye, previous_target, Vec3::Y).inverse());
        camera.update_view_projection(&previous);
        let old_vp = camera.unjittered_view_projection_matrix();
        let size = (1920, 1080);
        for i in 1..=120 {
            let offset = i as f32 / 120.;
            let eye = previous_eye + Vec3::new(offset * 1.2, 0., -offset * 2.);
            let target = previous_target + Vec3::new(offset * 0.4, 0., -offset * 2.);
            let world = Affine3A::from_mat4(Mat4::look_at_rh(eye, target, Vec3::Y).inverse());
            let vp = camera.unjittered_view_projection_for_world(&world).unwrap();
            let hit = target + Vec3::new(1., 1., -5.);
            let projected = vp * hit.extend(1.);
            let ndc = projected.truncate() / projected.w;
            let pixel = [
                (ndc.x + 1.) * size.0 as f32 * 0.5,
                (1. - ndc.y) * size.1 as f32 * 0.5,
            ];
            let ray = screen_ray(eye, vp, pixel, size).unwrap();
            assert!(
                (hit - ray.origin).cross(ray.direction).length() < 0.002,
                "frame {i}"
            );
            assert!(ray_box(
                ray.origin,
                ray.direction,
                hit - Vec3::splat(0.3),
                hit + Vec3::splat(0.3)
            )
            .is_some());
            if i == 120 {
                let wrong = screen_ray(eye, old_vp, pixel, size).unwrap();
                assert!(ray_box(
                    eye,
                    wrong.direction,
                    hit - Vec3::splat(0.3),
                    hit + Vec3::splat(0.3)
                )
                .is_none());
            }
        }
    }
}
