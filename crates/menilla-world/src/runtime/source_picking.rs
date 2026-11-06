//! Pinned631 `interact/pick.rs` and `target/hover.rs` on resident Myth models.
//! Exact posed triangles precede the normal-inflated retry; only the latter uses
//! priority and the sticky pick. A strictly nearer world trace rejects the result.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    camera::collision::CollisionWorld, pose::MaterialSequence, source_visibility::live_world,
};
use menilla_assets::{
    source_pick::{self, Hit, PickMeshRef},
    DecodedModel, PublishedModel,
};
use myth::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "source_picking/contract_tests.rs"]
mod contract_tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKey {
    Unit(u64),
    Object(u64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    Unit { alive: bool },
    Corpse { lootable: bool },
    Object { interactive: bool },
}
impl PickKind {
    fn priority(self) -> u32 {
        match self {
            Self::Unit { alive: true } => 3,
            Self::Unit { alive: false } => 2,
            Self::Corpse { lootable: true } => 2,
            Self::Corpse { lootable: false } => 0,
            Self::Object { interactive: true } => 1,
            Self::Object { interactive: false } => 0,
        }
    }
}
impl PickKind {
    fn unit_lane(self) -> bool {
        !matches!(self, Self::Object { .. })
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
pub struct PublishedStaticModel<'a> {
    pub root: NodeHandle,
    pub model: &'a PublishedModel,
}
/// Policy belongs to the canonical host. A refused unit stays in the trace.
pub struct SourceCandidate<'a> {
    pub geometry: Candidate<'a>,
    pub mounted: bool,
    pub selectable: bool,
}
impl<'a> From<Candidate<'a>> for SourceCandidate<'a> {
    fn from(geometry: Candidate<'a>) -> Self {
        Self {
            geometry,
            mounted: false,
            selectable: true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PickHit {
    pub key: PickKey,
    pub kind: PickKind,
    pub distance: f32,
    pub refused: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PickOutcome {
    pub unit: Option<PickHit>,
    pub object: Option<PickHit>,
    /// Includes a refused nearer unit, so a caller cannot select through it.
    pub nearest: Option<PickHit>,
    pub world_distance: Option<f32>,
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
        roots: &HashSet<NodeHandle>,
    ) -> Self {
        let mut batches = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if node != root && roots.contains(&node) {
                continue;
            }
            if let Some(view) = scene.node(node) {
                stack.extend_from_slice(view.children());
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
                // Native publication retains model-local vertices for billboard
                // bones as well. It does not detach/rebase a card around pivot.
                let mut streams = PickMeshRef::from(mesh);
                streams.pivot = Vec3::ZERO;
                if scene.skin_binding(node).is_some() {
                    let palette = world_palette(scene, node)?;
                    source_pick::ray_posed_mesh_ref(
                        streams,
                        &palette,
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

/// Read the same skin binding as the GPU, with current local affine overrides.
/// Attached meshes cancel their model transform; detached ones keep their bind
/// snapshot, exactly as Scene::update_skeletons does before the vertex stage.
fn world_palette(scene: &Scene, node: NodeHandle) -> Option<Vec<Mat4>> {
    let binding = scene.skin_binding(node)?;
    let skeleton = scene.skeleton_pool.get(binding.skeleton)?;
    if skeleton.bones.len() != skeleton.inverse_bind_matrices().len() {
        return None;
    }
    let prefix = match binding.bind_mode {
        myth::scene::BindMode::Attached => Affine3A::IDENTITY,
        myth::scene::BindMode::Detached => live_world(scene, node)? * binding.bind_matrix_inv,
    };
    skeleton
        .bones
        .iter()
        .zip(skeleton.inverse_bind_matrices())
        .map(|(bone, inverse)| Some(Mat4::from(prefix * live_world(scene, *bone)? * *inverse)))
        .collect()
}

struct PublishedInstance {
    identity: Weak<benilla_formats::RenderSubmesh>,
    batches: Vec<(usize, NodeHandle)>,
}
impl PublishedInstance {
    fn attach(
        scene: &Scene,
        root: NodeHandle,
        identity: &Arc<benilla_formats::RenderSubmesh>,
        roots: &HashSet<NodeHandle>,
    ) -> Self {
        let mut pending = vec![root];
        let mut batches = Vec::new();
        while let Some(node) = pending.pop() {
            if node != root && roots.contains(&node) {
                continue;
            }
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
            }
            if scene.mesh(node).is_some() {
                if let Some(index) = super::source_batch_index(scene, node) {
                    batches.push((index, node));
                }
            }
        }
        batches.sort_by_key(|(i, _)| *i);
        Self {
            identity: Arc::downgrade(identity),
            batches,
        }
    }
    fn cast(&self, scene: &Scene, model: &PublishedModel, ray: PickRay) -> Option<f32> {
        // Published source batches are WoW-space; Geometry is Myth-space. Borrow
        // their unchanged streams and apply the exact basis once in the matrix.
        let basis = Mat4::from_cols(
            Vec3::NEG_Z.extend(0.),
            Vec3::NEG_X.extend(0.),
            Vec3::Y.extend(0.),
            Vec4::W,
        );
        self.batches
            .iter()
            .filter_map(|(batch, node)| {
                if !visible(scene, *node) || !scene.mesh(*node).is_some_and(|m| m.visible) {
                    return None;
                }
                let mesh = model.source_batch(*batch)?;
                if !source_pick::occludes_pick(true, mesh.blend) {
                    return None;
                }
                let streams = PickMeshRef {
                    positions: &mesh.positions,
                    normals: &mesh.normals,
                    joints: &mesh.joints,
                    weights: &mesh.weights,
                    indices: &mesh.indices,
                    pivot: Vec3::ZERO,
                };
                if scene.skin_binding(*node).is_some() {
                    let palette = world_palette(scene, *node)?
                        .into_iter()
                        .map(|m| m * basis)
                        .collect::<Vec<_>>();
                    source_pick::ray_posed_mesh_ref(
                        streams,
                        &palette,
                        ray.origin,
                        ray.direction,
                        false,
                    )
                } else {
                    source_pick::ray_submesh_ref(
                        streams,
                        live_world(scene, *node)? * Affine3A::from_mat4(basis),
                        ray.origin,
                        ray.direction,
                        false,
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
    published: RefCell<HashMap<NodeHandle, PublishedInstance>>,
    roots: RefCell<HashSet<NodeHandle>>,
}
impl PickState {
    pub fn reset(&self) {
        self.instances.borrow_mut().clear();
        self.model_spheres.borrow_mut().clear();
        self.published.borrow_mut().clear();
        self.roots.borrow_mut().clear();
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
        self.pick_source(
            scene,
            ray,
            world,
            candidates.into_iter().map(SourceCandidate::from),
            statics,
            std::iter::empty(),
        )
        .nearest
        .map(|hit| (hit.key, hit.distance))
    }

    pub fn pick_source<'a>(
        &self,
        scene: &Scene,
        ray: PickRay,
        world: &CollisionWorld,
        candidates: impl IntoIterator<Item = SourceCandidate<'a>>,
        statics: impl IntoIterator<Item = StaticModel<'a>>,
        published_statics: impl IntoIterator<Item = PublishedStaticModel<'a>>,
    ) -> PickOutcome {
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|c| visible(scene, c.geometry.root))
            .collect();
        let statics: Vec<_> = statics.into_iter().collect();
        let published_statics: Vec<_> = published_statics.into_iter().collect();
        let roots: HashSet<_> = candidates
            .iter()
            .map(|c| c.geometry.root)
            .chain(statics.iter().map(|c| c.root))
            .chain(published_statics.iter().map(|c| c.root))
            .collect();
        let mut instances = self.instances.borrow_mut();
        let mut published = self.published.borrow_mut();
        let mut previous_roots = self.roots.borrow_mut();
        if *previous_roots != roots {
            // A separately published attachment/mount owns its own batch ids;
            // its leaves must not also be interpreted as its parent's batches.
            instances.clear();
            published.clear();
            *previous_roots = roots.clone();
        }
        let mut model_spheres = self.model_spheres.borrow_mut();
        let query = self.queries.get().wrapping_add(1);
        self.queries.set(query);
        if query.is_multiple_of(64) {
            instances.retain(|root, i| scene.node(*root).is_some() && i.model.strong_count() > 0);
            published
                .retain(|root, i| scene.node(*root).is_some() && i.identity.strong_count() > 0);
            model_spheres.retain(|_, m| m.model.strong_count() > 0);
        }
        let mut admitted = Vec::new();
        let mut exact = Vec::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let c = &candidate.geometry;
            let radius = model_sphere(&mut model_spheres, c.model);
            if !candidate.mounted && !conservative_admits(scene, c.root, radius, ray) {
                continue;
            }
            let instance = instance(&mut instances, scene, c.root, c.model, radius, &roots);
            if !candidate.mounted && !instance.admits(scene, c.root, c.model, ray) {
                continue;
            }
            admitted.push(index);
            if let Some(distance) = instance.cast(
                scene,
                c.root,
                c.model,
                ray,
                false,
                false,
                c.kind.unit_lane(),
            ) {
                exact.push(Hit {
                    id: index as u64,
                    priority: c.kind.priority(),
                    distance,
                });
            }
        }
        let mut occlusion = world
            .ray_pick(ray.origin, ray.direction, f32::MAX)
            .unwrap_or(f32::INFINITY);
        for c in statics {
            if !visible(scene, c.root)
                || !c
                    .model
                    .meshes
                    .iter()
                    .any(|m| source_pick::occludes_pick(true, m.blend))
            {
                continue;
            }
            let radius = model_sphere(&mut model_spheres, c.model);
            if !conservative_admits(scene, c.root, radius, ray) {
                continue;
            }
            let i = instance(&mut instances, scene, c.root, c.model, radius, &roots);
            if !i.admits(scene, c.root, c.model, ray) {
                continue;
            }
            if let Some(t) = i.cast(scene, c.root, c.model, ray, false, true, false) {
                occlusion = occlusion.min(t);
            }
        }
        for c in published_statics {
            if !visible(scene, c.root) {
                continue;
            }
            let Some(identity) = c.model.source_batch_shared(0) else {
                continue;
            };
            let entry = published
                .entry(c.root)
                .or_insert_with(|| PublishedInstance::attach(scene, c.root, &identity, &roots));
            if !entry.identity.ptr_eq(&Arc::downgrade(&identity)) {
                *entry = PublishedInstance::attach(scene, c.root, &identity, &roots);
            }
            if let Some(t) = entry.cast(scene, c.model, ray) {
                occlusion = occlusion.min(t);
            }
        }
        let lane = |unit: bool, sticky: Option<PickKey>, halo: bool| {
            let in_lane = |i: usize| candidates[i].geometry.kind.unit_lane() == unit;
            source_pick::choose(
                exact.iter().copied().filter(|h| in_lane(h.id as usize)),
                || {
                    if !halo {
                        return Vec::new();
                    }
                    admitted
                        .iter()
                        .copied()
                        .filter(|i| in_lane(*i))
                        .filter_map(|index| {
                            let c = &candidates[index].geometry;
                            if unit && c.model.bones.is_empty() {
                                return None;
                            }
                            let distance = instances[&c.root]
                                .cast(scene, c.root, c.model, ray, true, false, false)?;
                            // Sticky is the logical owner's identity, on EVERY model,
                            // not the first candidate index that happens to match it.
                            Some(Hit {
                                id: index as u64,
                                priority: if sticky == Some(c.key) {
                                    u32::MAX
                                } else {
                                    c.kind.priority()
                                },
                                distance,
                            })
                        })
                        .collect()
                },
                None,
                occlusion,
            )
        };
        let describe = |hit: Hit| {
            let c = &candidates[hit.id as usize];
            PickHit {
                key: c.geometry.key,
                kind: c.geometry.kind,
                distance: hit.distance,
                refused: matches!(c.geometry.kind, PickKind::Unit { .. }) && !c.selectable,
            }
        };
        let unit = lane(true, self.sticky_unit.get(), true).map(describe);
        self.sticky_unit.set(unit.map(|h| h.key));
        // Source GO halo is shut only by a published unit target; a corpse or
        // refused unit occupies a different result slot and does not shut it.
        let unit_target =
            unit.is_some_and(|h| matches!(h.kind, PickKind::Unit { .. }) && !h.refused);
        let object = lane(false, self.sticky_object.get(), !unit_target).map(describe);
        self.sticky_object.set(object.map(|h| h.key));
        let nearest = match (unit, object) {
            (Some(a), Some(b)) => Some(if b.distance < a.distance { b } else { a }),
            (a, b) => a.or(b),
        };
        PickOutcome {
            unit,
            object,
            nearest,
            world_distance: occlusion.is_finite().then_some(occlusion),
        }
    }
}
fn instance<'a>(
    instances: &'a mut HashMap<NodeHandle, Instance>,
    scene: &Scene,
    root: NodeHandle,
    model: &Arc<DecodedModel>,
    radius: Option<f32>,
    roots: &HashSet<NodeHandle>,
) -> &'a Instance {
    let entry = instances
        .entry(root)
        .or_insert_with(|| Instance::attach(scene, root, model, radius, roots));
    if !entry.model.ptr_eq(&Arc::downgrade(model)) {
        *entry = Instance::attach(scene, root, model, radius, roots);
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
