//! Pinned631 `interact/pick.rs` and `target/hover.rs` on resident Myth models.
//! Exact posed triangles precede the normal-inflated retry; only the latter uses
//! priority and the sticky pick. A strictly nearer world trace rejects the result.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    camera::collision::CollisionWorld, pose::MaterialSequence, source_visibility::LiveWorlds,
};
use menilla_assets::{
    source_pick::{self, Hit, PickMeshRef},
    DecodedModel, PublishedModel,
};
use myth::prelude::*;
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, Weak},
};
#[cfg(any(test, feature = "rdg-profile"))]
use web_time::Instant;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "source_picking/contract_tests.rs"]
mod contract_tests;
mod ownership;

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

/// Prepared beside the final actor geometry, before publication on the host.
/// Keeping that exact Arc prevents a mutable/COW model from borrowing old bounds.
pub(crate) struct PreparedPickModel {
    model: Arc<DecodedModel>,
    envelopes: Box<[source_pick::PickEnvelope]>,
}
impl PreparedPickModel {
    pub(crate) fn new(model: Arc<DecodedModel>) -> Self {
        let envelopes = model
            .meshes
            .iter()
            .map(|mesh| {
                let mut streams = PickMeshRef::from(mesh);
                // Decoded/native streams keep model-local billboard positions.
                streams.pivot = Vec3::ZERO;
                source_pick::PickEnvelope::new(streams)
            })
            .collect();
        Self { model, envelopes }
    }
    pub(crate) fn envelopes_for(
        &self,
        model: &Arc<DecodedModel>,
    ) -> Option<&[source_pick::PickEnvelope]> {
        Arc::ptr_eq(&self.model, model).then_some(self.envelopes.as_ref())
    }
}

/// Last actual query only; coarse phase clocks/counters are absent from ordinary
/// builds. Exact entity casts retain mixed candidate order; choose spans include
/// their lane's halo work, while the three occlusion spans run at most once.
#[cfg(any(test, feature = "rdg-profile"))]
#[derive(Clone, Copy, Debug, Default)]
pub struct PickEnvelopeDiagnostics {
    pub query_serial: u64,
    /// None when coarse/owned execution has not collected the global query roots.
    pub query_root_count: Option<u64>,
    pub native_owned_queries: u64,
    pub native_owned_fallback: u64,
    /// Per-query 0/1, not a symmetric-difference size or cumulative counter.
    pub roots_changed: u64,
    pub full_clear_instances: u64,
    pub full_clear_published: u64,
    pub decoded_attach_cold: u64,
    pub decoded_attach_rebind: u64,
    pub published_attach_cold: u64,
    pub published_attach_rebind: u64,
    pub decoded_batches: u64,
    pub decoded_envelopes: u64,
    pub decoded_rejects: u64,
    pub published_batches: u64,
    pub published_envelopes: u64,
    pub published_rejects: u64,
    pub setup_ns: u64,
    pub entity_casts_ns: u64,
    pub unit_choose_ns: u64,
    pub object_choose_ns: u64,
    pub world_occlusion_ns: u64,
    pub static_occlusion_ns: u64,
    pub published_occlusion_ns: u64,
    pub occlusion_queries: u64,
}
#[cfg(any(test, feature = "rdg-profile"))]
fn record_phase(
    counter: &Cell<PickEnvelopeDiagnostics>,
    started: Instant,
    phase: fn(&mut PickEnvelopeDiagnostics) -> &mut u64,
) {
    let mut value = counter.get();
    *phase(&mut value) = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    counter.set(value);
}
#[cfg(any(test, feature = "rdg-profile"))]
fn record_envelope(
    counter: &Cell<PickEnvelopeDiagnostics>,
    published: bool,
    tested: bool,
    rejected: bool,
) {
    let mut value = counter.get();
    if published {
        value.published_batches += 1;
        value.published_envelopes += u64::from(tested);
        value.published_rejects += u64::from(rejected);
    } else {
        value.decoded_batches += 1;
        value.decoded_envelopes += u64::from(tested);
        value.decoded_rejects += u64::from(rejected);
    }
    counter.set(value);
}
#[cfg(any(test, feature = "rdg-profile"))]
fn record_attach(counter: &Cell<PickEnvelopeDiagnostics>, published: bool, rebind: bool) {
    let mut value = counter.get();
    let count = match (published, rebind) {
        (false, false) => &mut value.decoded_attach_cold,
        (false, true) => &mut value.decoded_attach_rebind,
        (true, false) => &mut value.published_attach_cold,
        (true, true) => &mut value.published_attach_rebind,
    };
    *count = count.saturating_add(1);
    counter.set(value);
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
/// Periodic hover consumes target facts only. A ground trace was not requested,
/// so its absence must never masquerade as a full click's missing world hit.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TargetPickOutcome {
    pub unit: Option<PickHit>,
    pub object: Option<PickHit>,
    pub nearest: Option<PickHit>,
}
impl From<PickOutcome> for TargetPickOutcome {
    fn from(value: PickOutcome) -> Self {
        Self {
            unit: value.unit,
            object: value.object,
            nearest: value.nearest,
        }
    }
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
    batches: Option<Vec<(usize, NodeHandle)>>,
    sequence: Option<MaterialSequence>,
    owned_identity: Weak<()>,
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
            batches: Some(batches),
            sequence: super::pose::material_sequence_reader(scene, root),
            owned_identity: Weak::new(),
            bounds,
            conservative_radius,
        }
    }
    fn admits(
        &self,
        worlds: &mut LiveWorlds<'_>,
        root: NodeHandle,
        model: &DecodedModel,
        ray: PickRay,
    ) -> bool {
        let Some(world) = worlds.world(root) else {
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
        conservative_admits(worlds, root, self.conservative_radius, ray)
    }
    fn cast(
        &self,
        scene: &Scene,
        worlds: &mut LiveWorlds<'_>,
        root: NodeHandle,
        model: &DecodedModel,
        ray: PickRay,
        inflate: bool,
        opaque_only: bool,
        skinless_unit: bool,
        envelopes: Option<&[source_pick::PickEnvelope]>,
        owned: Option<crate::interior::BoundPickParts<'_>>,
        #[cfg(any(test, feature = "rdg-profile"))] diagnostics: &Cell<PickEnvelopeDiagnostics>,
    ) -> Option<f32> {
        if !visible(scene, root) {
            return None;
        }
        if skinless_unit && model.bones.is_empty() {
            let (a, b) = self.bounds?;
            let world = worlds.world(root)?;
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
        visible_batches(scene, owned, self.batches.as_deref().unwrap_or_default())
            .filter_map(|(batch, node)| {
                let mesh = model.meshes.get(batch)?;
                // The texture unit's hit-test flag also applies to posed parts, before
                // computing their palette or testing the exact and inflated triangles.
                if mesh.no_hit_test || (opaque_only && !source_pick::occludes_pick(true, mesh.blend)) {
                    return None;
                }
                // Native publication retains model-local vertices for billboard
                // bones as well. It does not detach/rebase a card around pivot.
                let mut streams = PickMeshRef::from(mesh);
                streams.pivot = Vec3::ZERO;
                let envelope = envelopes.and_then(|bounds| bounds.get(batch));
                if scene.skin_binding(node).is_some() {
                    let palette = world_palette(scene, worlds, node)?;
                    let rejected = envelope.is_some_and(|bounds| {
                        !bounds.admits_posed(&palette, ray.origin, ray.direction, inflate)
                    });
                    #[cfg(any(test, feature = "rdg-profile"))]
                    record_envelope(diagnostics, false, envelope.is_some(), rejected);
                    if rejected {
                        return None;
                    }
                    source_pick::ray_posed_mesh_ref(
                        streams,
                        &palette,
                        ray.origin,
                        ray.direction,
                        inflate,
                    )
                } else {
                    let world = worlds.world(node)?;
                    let rejected = envelope.is_some_and(|bounds| {
                        !bounds.admits_rigid(world, ray.origin, ray.direction, inflate)
                    });
                    #[cfg(any(test, feature = "rdg-profile"))]
                    record_envelope(diagnostics, false, envelope.is_some(), rejected);
                    if rejected {
                        return None;
                    }
                    source_pick::ray_submesh_ref(streams, world, ray.origin, ray.direction, inflate)
                }
            })
            .min_by(f32::total_cmp)
    }
}

fn visible_batches<'a>(
    scene: &'a Scene,
    owned: Option<crate::interior::BoundPickParts<'a>>,
    fallback: &'a [(usize, NodeHandle)],
) -> impl Iterator<Item = (usize, NodeHandle)> + 'a {
    let ordinary = if owned.is_some() { &[][..] } else { fallback };
    owned.into_iter().flat_map(move |parts| parts.visible_batches(scene))
        .chain(ordinary.iter().copied().filter(move |&(_, node)| {
            scene.mesh(node).is_some_and(|mesh| mesh.visible)
        }))
        .filter(move |&(_, node)| visible(scene, node))
}

/// Read the same skin binding as the GPU, with current local affine overrides.
/// Attached meshes cancel their model transform; detached ones keep their bind
/// snapshot, exactly as Scene::update_skeletons does before the vertex stage.
fn world_palette(
    scene: &Scene,
    worlds: &mut LiveWorlds<'_>,
    node: NodeHandle,
) -> Option<Vec<Mat4>> {
    let binding = scene.skin_binding(node)?;
    let skeleton = scene.skeleton_pool.get(binding.skeleton)?;
    if skeleton.bones.len() != skeleton.inverse_bind_matrices().len() {
        return None;
    }
    let prefix = match binding.bind_mode {
        myth::scene::BindMode::Attached => Affine3A::IDENTITY,
        myth::scene::BindMode::Detached => worlds.world(node)? * binding.bind_matrix_inv,
    };
    skeleton
        .bones
        .iter()
        .zip(skeleton.inverse_bind_matrices())
        .map(|(bone, inverse)| Some(Mat4::from(prefix * worlds.world(*bone)? * *inverse)))
        .collect()
}

struct PublishedInstance {
    identity: Weak<benilla_formats::RenderSubmesh>,
    batches: Vec<(usize, NodeHandle)>,
    native_logical: bool,
}
impl PublishedInstance {
    fn attach(
        scene: &Scene,
        root: NodeHandle,
        identity: &Arc<benilla_formats::RenderSubmesh>,
        foreign: impl Fn(NodeHandle) -> bool,
    ) -> Self {
        let mut pending = vec![root];
        let mut batches = Vec::new();
        while let Some(node) = pending.pop() {
            if node != root && foreign(node) {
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
            native_logical: false,
        }
    }
    fn cast(
        &self,
        scene: &Scene,
        worlds: &mut LiveWorlds<'_>,
        model: &PublishedModel,
        ray: PickRay,
        owned:Option<crate::interior::BoundPickParts<'_>>,
        #[cfg(any(test, feature = "rdg-profile"))] diagnostics: &Cell<PickEnvelopeDiagnostics>,
    ) -> Option<f32> {
        // Published source batches are WoW-space; Geometry is Myth-space. Borrow
        // their unchanged streams and apply the exact basis once in the matrix.
        let basis = Mat4::from_cols(
            Vec3::NEG_Z.extend(0.),
            Vec3::NEG_X.extend(0.),
            Vec3::Y.extend(0.),
            Vec4::W,
        );
        visible_batches(scene, owned, &self.batches)
            .filter_map(|(batch, node)| {
                let mesh = model.source_batch(batch)?;
                if mesh.no_hit_test || !source_pick::occludes_pick(true, mesh.blend) {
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
                let envelope = model.source_pick_envelope(batch);
                if scene.skin_binding(node).is_some() {
                    let palette = world_palette(scene, worlds, node)?
                        .into_iter()
                        .map(|m| m * basis)
                        .collect::<Vec<_>>();
                    let rejected = envelope.is_some_and(|bounds| {
                        !bounds.admits_posed(&palette, ray.origin, ray.direction, false)
                    });
                    #[cfg(any(test, feature = "rdg-profile"))]
                    record_envelope(diagnostics, true, envelope.is_some(), rejected);
                    if rejected {
                        return None;
                    }
                    source_pick::ray_posed_mesh_ref(
                        streams,
                        &palette,
                        ray.origin,
                        ray.direction,
                        false,
                    )
                } else {
                    let world = worlds.world(node)? * Affine3A::from_mat4(basis);
                    let rejected = envelope.is_some_and(|bounds| {
                        !bounds.admits_rigid(world, ray.origin, ray.direction, false)
                    });
                    #[cfg(any(test, feature = "rdg-profile"))]
                    record_envelope(diagnostics, true, envelope.is_some(), rejected);
                    if rejected {
                        return None;
                    }
                    source_pick::ray_submesh_ref(streams, world, ray.origin, ray.direction, false)
                }
            })
            .min_by(f32::total_cmp)
    }
}

/// Generational instance links are collected once; cold geometry stays owned by
/// the asset payload. Queries skin only ray-admitted candidates, never the scene.
#[derive(Default)]
pub struct PickState {
    ownership: RefCell<ownership::VerifiedOwners>,
    instances: RefCell<HashMap<NodeHandle, Instance>>,
    model_spheres: RefCell<HashMap<usize, ModelSphere>>,
    sticky_unit: Cell<Option<PickKey>>,
    sticky_object: Cell<Option<PickKey>>,
    queries: Cell<u32>,
    published: RefCell<HashMap<NodeHandle, PublishedInstance>>,
    roots: RefCell<HashSet<NodeHandle>>,
    indexed_static_roots: RefCell<Option<Arc<HashSet<NodeHandle>>>>,
    #[cfg(any(test, feature = "rdg-profile"))]
    envelope_diagnostics: Cell<PickEnvelopeDiagnostics>,
}
impl PickState {
    #[cfg(any(test, feature = "rdg-profile"))]
    pub fn envelope_diagnostics(&self) -> PickEnvelopeDiagnostics {
        self.envelope_diagnostics.get()
    }
    pub fn reset(&self) {
        self.ownership.take();
        self.instances.borrow_mut().clear();
        self.model_spheres.borrow_mut().clear();
        self.published.borrow_mut().clear();
        self.roots.borrow_mut().clear();
        self.indexed_static_roots.borrow_mut().take();
        self.sticky_unit.set(None);
        self.sticky_object.set(None);
        #[cfg(any(test, feature = "rdg-profile"))]
        self.envelope_diagnostics.set(PickEnvelopeDiagnostics {
            query_serial: self.envelope_diagnostics.get().query_serial,
            ..Default::default()
        });
    }
    /// An actual target-only query may finish before world/static setup when
    /// every current candidate fails the exact same conservative gate used below.
    /// A mounted or unauthored-radius candidate always keeps the legacy path.
    pub(crate) fn try_target_broad_miss(
        &self,
        scene: &Scene,
        ray: PickRay,
        candidates: &[SourceCandidate<'_>],
    ) -> bool {
        #[cfg(any(test, feature = "rdg-profile"))]
        let started = Instant::now();
        let mut worlds = LiveWorlds::new(scene);
        let mut spheres = self.model_spheres.borrow_mut();
        for candidate in candidates {
            if candidate.mounted {
                return false;
            }
            let c = &candidate.geometry;
            if !visible(scene, c.root) {
                continue;
            }
            let radius = model_sphere(&mut spheres, c.model);
            if conservative_admits(&mut worlds, c.root, radius, ray) {
                return false;
            }
        }
        // No lane can publish a winner, including the one-unit halo. Do not
        // reset unrelated instance/root caches or advance the world's revision.
        self.sticky_unit.set(None);
        self.sticky_object.set(None);
        let query = self.queries.get().wrapping_add(1);
        self.queries.set(query);
        if query.is_multiple_of(64) {
            self.instances
                .borrow_mut()
                .retain(|root, i| scene.node(*root).is_some() && i.model.strong_count() > 0);
            self.published
                .borrow_mut()
                .retain(|root, i| scene.node(*root).is_some() && i.identity.strong_count() > 0);
            spheres.retain(|_, model| model.model.strong_count() > 0);
        }
        #[cfg(any(test, feature = "rdg-profile"))]
        self.envelope_diagnostics.set(PickEnvelopeDiagnostics {
            query_serial: self.envelope_diagnostics.get().query_serial.wrapping_add(1),
            setup_ns: started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            ..Default::default()
        });
        true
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
        self.pick_source_with_prepared(
            scene,
            ray,
            world,
            candidates,
            statics,
            published_statics,
            |_| None,
        )
    }

    /// Host-owned immutable actor descriptors are optional. External candidates
    /// keep the original cast, including additional worn/mount roots.
    pub(crate) fn pick_source_with_prepared<'a>(
        &self,
        scene: &Scene,
        ray: PickRay,
        world: &CollisionWorld,
        candidates: impl IntoIterator<Item = SourceCandidate<'a>>,
        statics: impl IntoIterator<Item = StaticModel<'a>>,
        published_statics: impl IntoIterator<Item = PublishedStaticModel<'a>>,
        prepared: impl Fn(&Candidate<'a>) -> Option<&'a [source_pick::PickEnvelope]>,
    ) -> PickOutcome {
        self.pick_source_impl(
            scene,
            ray,
            world,
            candidates,
            statics,
            published_statics,
            prepared,
            true,
            None,
        )
    }

    #[cfg(test)]
    pub(crate) fn pick_targets_with_prepared<'a>(
        &self,
        scene: &Scene,
        ray: PickRay,
        world: &CollisionWorld,
        candidates: impl IntoIterator<Item = SourceCandidate<'a>>,
        statics: impl IntoIterator<Item = StaticModel<'a>>,
        published_statics: impl IntoIterator<Item = PublishedStaticModel<'a>>,
        prepared: impl Fn(&Candidate<'a>) -> Option<&'a [source_pick::PickEnvelope]>,
    ) -> TargetPickOutcome {
        self.pick_source_impl(
            scene,
            ray,
            world,
            candidates,
            statics,
            published_statics,
            prepared,
            false,
            None,
        )
        .into()
    }

    pub(crate) fn pick_source_with_native<'a>(&self, scene:&Scene, ray:PickRay, world:&CollisionWorld,
        candidates:impl IntoIterator<Item=SourceCandidate<'a>>,
        prepared:impl Fn(&Candidate<'a>)->Option<&'a [source_pick::PickEnvelope]>,
        native:NativePickSources<'a,'_>) -> PickOutcome {
        self.pick_source_impl(scene,ray,world,candidates,std::iter::empty(),std::iter::empty(),prepared,true,Some(native))
    }
    pub(crate) fn pick_targets_with_native<'a>(
        &self, scene: &Scene, ray: PickRay, world: &CollisionWorld,
        candidates: impl IntoIterator<Item=SourceCandidate<'a>>,
        prepared: impl Fn(&Candidate<'a>)->Option<&'a [source_pick::PickEnvelope]>,
        native: NativePickSources<'a,'_>,
    ) -> TargetPickOutcome {
        self.pick_source_impl(scene,ray,world,candidates,std::iter::empty(),
            std::iter::empty(),prepared,false,Some(native)).into()
    }
    fn pick_source_impl<'a>(
        &self,
        scene: &Scene,
        ray: PickRay,
        world: &CollisionWorld,
        candidates: impl IntoIterator<Item = SourceCandidate<'a>>,
        statics: impl IntoIterator<Item = StaticModel<'a>>,
        published_statics: impl IntoIterator<Item = PublishedStaticModel<'a>>,
        prepared: impl Fn(&Candidate<'a>) -> Option<&'a [source_pick::PickEnvelope]>,
        need_world_distance: bool,
        native: Option<NativePickSources<'a,'_>>,
    ) -> PickOutcome {
        #[cfg(any(test, feature = "rdg-profile"))]
        let setup_started = Instant::now();
        // Current local TRS/affine overrides remain authoritative. Shared
        // ancestors live only for this immutable Scene borrow and this query.
        let mut worlds = LiveWorlds::new(scene);
        #[cfg(any(test, feature = "rdg-profile"))]
        self.envelope_diagnostics.set(PickEnvelopeDiagnostics {
            query_serial: self.envelope_diagnostics.get().query_serial.wrapping_add(1),
            ..Default::default()
        });
        let candidates: Vec<_> = candidates
            .into_iter()
            .filter(|c| visible(scene, c.geometry.root))
            .collect();
        let mut roots: HashSet<_> = candidates.iter().map(|c| c.geometry.root).collect();
        let owned = native.as_ref().filter(|_| !need_world_distance).and_then(|source| {
            let parts = candidates.iter().map(|candidate| {
                let geometry = &candidate.geometry;
                let parts = (source.parts)(geometry)?;
                Some((parts, parts.identity()?))
            }).collect::<Option<Vec<_>>>()?;
            self.ownership.borrow_mut().validate(scene, source.rooms, &roots, &candidates, &parts)
                .then_some(parts)
        });
        let native_active = owned.is_some();
        #[cfg(any(test, feature = "rdg-profile"))]
        {
            let mut value=self.envelope_diagnostics.get();
            value.native_owned_queries=u64::from(native_active);
            value.native_owned_fallback=u64::from(native.is_some() && !native_active);
            self.envelope_diagnostics.set(value);
        }
        let statics: Vec<_> = statics.into_iter().collect();
        let published_statics: Vec<_> = if native.is_some() && !native_active {
            (native.as_ref().unwrap().published)()
        } else { published_statics.into_iter().collect() };
        if !native_active {
            roots.extend(statics.iter().map(|c| c.root));
            roots.extend(published_statics.iter().map(|c| c.root));
        }
        #[cfg(any(test, feature = "rdg-profile"))]
        {
            let mut value = self.envelope_diagnostics.get();
            value.query_root_count = (!native_active).then_some(roots.len() as u64);
            self.envelope_diagnostics.set(value);
        }
        let mut instances = self.instances.borrow_mut();
        let mut published = self.published.borrow_mut();
        let mut previous_roots = self.roots.borrow_mut();
        let mut previous_static_roots = self.indexed_static_roots.borrow_mut();
        if !native_active && (previous_static_roots.take().is_some() || *previous_roots != roots) {
            // A separately published attachment/mount owns its own batch ids;
            // its leaves must not also be interpreted as its parent's batches.
            #[cfg(any(test, feature = "rdg-profile"))]
            {
                let mut value = self.envelope_diagnostics.get();
                value.roots_changed = 1;
                value.full_clear_instances = instances.len() as u64;
                value.full_clear_published = published.len() as u64;
                self.envelope_diagnostics.set(value);
            }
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
        #[cfg(any(test, feature = "rdg-profile"))]
        record_phase(&self.envelope_diagnostics, setup_started, |d| {
            &mut d.setup_ns
        });
        #[cfg(any(test, feature = "rdg-profile"))]
        let casts_started = Instant::now();
        let mut admitted = Vec::new();
        let mut exact = Vec::new();
        for (index, candidate) in candidates.iter().enumerate() {
            let c = &candidate.geometry;
            let radius = model_sphere(&mut model_spheres, c.model);
            if !candidate.mounted && !conservative_admits(&mut worlds, c.root, radius, ray) {
                continue;
            }
            let owned_candidate = owned.as_ref().map(|parts| &parts[index]);
            let instance = if let Some((_, identity)) = owned_candidate {
                native_instance(&mut instances,scene,c.root,c.model,radius,
                    identity,
                    #[cfg(any(test, feature = "rdg-profile"))] &self.envelope_diagnostics)
            } else {
                instance(&mut instances, scene, c.root, c.model, radius, &roots,
                    #[cfg(any(test, feature = "rdg-profile"))] &self.envelope_diagnostics)
            };
            if !candidate.mounted && !instance.admits(&mut worlds, c.root, c.model, ray) {
                continue;
            }
            admitted.push(index);
            if let Some(distance) = instance.cast(
                scene,
                &mut worlds,
                c.root,
                c.model,
                ray,
                false,
                false,
                c.kind.unit_lane(),
                prepared(c),
                owned_candidate.map(|(parts, _)| *parts),
                #[cfg(any(test, feature = "rdg-profile"))]
                &self.envelope_diagnostics,
            ) {
                exact.push(Hit {
                    id: index as u64,
                    priority: c.kind.priority(),
                    distance,
                });
            }
        }
        #[cfg(any(test, feature = "rdg-profile"))]
        record_phase(&self.envelope_diagnostics, casts_started, |d| {
            &mut d.entity_casts_ns
        });
        let mut trace = |worlds: &mut LiveWorlds<'_>,
                     instances: &mut HashMap<NodeHandle, Instance>,
                     published: &mut HashMap<NodeHandle, PublishedInstance>,
                     model_spheres: &mut HashMap<usize, ModelSphere>| {
            let indexed = if native_active {
                native.as_ref().and_then(|source| source.indexed_published).and_then(|build| build())
            } else {
                None
            };
            let lazy_published = (native_active && indexed.is_none())
                .then(|| (native.as_ref().unwrap().published)());
            let published_statics = indexed
                .as_ref()
                .map(|result| result.visible.as_slice())
                .or(lazy_published.as_deref())
                .unwrap_or(&published_statics);
            let static_roots = indexed.as_ref().map(|result| &result.roots);
            let lazy_roots;
            let roots = if native_active {
                lazy_roots = roots.iter().copied().chain(statics.iter().map(|c| c.root))
                    .chain(published_statics.iter().filter(|_| static_roots.is_none()).map(|c| c.root))
                    .collect::<HashSet<_>>();
                let static_scope_changed = match (previous_static_roots.as_ref(), static_roots) {
                    (Some(previous), Some(current)) => !Arc::ptr_eq(previous, current),
                    (None, None) => false,
                    _ => true,
                };
                #[cfg(any(test, feature = "rdg-profile"))]
                {
                    let mut value = self.envelope_diagnostics.get();
                    let count = static_roots.map_or(lazy_roots.len(), |statics| {
                        statics.len() + lazy_roots.iter().filter(|root| !statics.contains(*root)).count()
                    });
                    value.query_root_count = Some(count as u64);
                    self.envelope_diagnostics.set(value);
                }
                if static_scope_changed || *previous_roots != lazy_roots {
                    #[cfg(any(test, feature = "rdg-profile"))]
                    {
                        let mut value = self.envelope_diagnostics.get();
                        value.roots_changed = 1;
                        value.full_clear_instances =
                            instances.values().filter(|i| i.batches.is_some()).count() as u64;
                        value.full_clear_published = published.len() as u64;
                        self.envelope_diagnostics.set(value);
                    }
                    // Exact native leaves are independent of the static root set.
                    instances.retain(|_, i| i.batches.is_none());
                    published.clear();
                    *previous_roots = lazy_roots.clone();
                    *previous_static_roots = static_roots.cloned();
                }
                &lazy_roots
            } else {
                &roots
            };
            trace_occlusion(
                scene,
                ray,
                world,
                &statics,
                published_statics,
                roots,
                static_roots.map(Arc::as_ref),
                worlds,
                instances,
                published,
                model_spheres,
                native.as_ref(),
                #[cfg(any(test, feature = "rdg-profile"))]
                &self.envelope_diagnostics,
            )
        };
        // Keep full/press-time world_distance and its existing evaluation order.
        let mut occlusion = need_world_distance.then(|| {
            trace(
                &mut worlds,
                &mut instances,
                &mut published,
                &mut model_spheres,
            )
        });
        let lane = |unit: bool,
                    sticky: Option<PickKey>,
                    halo: bool,
                    worlds: &mut LiveWorlds<'_>,
                    instances: &HashMap<NodeHandle, Instance>| {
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
                            let distance = instances[&c.root].cast(
                                scene,
                                worlds,
                                c.root,
                                c.model,
                                ray,
                                true,
                                false,
                                false,
                                prepared(c),
                                owned.as_ref().map(|parts| parts[index].0),
                                #[cfg(any(test, feature = "rdg-profile"))]
                                &self.envelope_diagnostics,
                            )?;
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
                f32::INFINITY,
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
        #[cfg(any(test, feature = "rdg-profile"))]
        let started = Instant::now();
        let raw_unit = lane(true, self.sticky_unit.get(), true, &mut worlds, &instances);
        #[cfg(any(test, feature = "rdg-profile"))]
        record_phase(&self.envelope_diagnostics, started, |d| {
            &mut d.unit_choose_ns
        });
        let unit = apply_occlusion(raw_unit, &mut occlusion, || {
            trace(
                &mut worlds,
                &mut instances,
                &mut published,
                &mut model_spheres,
            )
        })
        .map(describe);
        self.sticky_unit.set(unit.map(|h| h.key));
        // Source GO halo is shut only by a published unit target; a corpse or
        // refused unit occupies a different result slot and does not shut it.
        let unit_target =
            unit.is_some_and(|h| matches!(h.kind, PickKind::Unit { .. }) && !h.refused);
        #[cfg(any(test, feature = "rdg-profile"))]
        let started = Instant::now();
        let raw_object = lane(
            false,
            self.sticky_object.get(),
            !unit_target,
            &mut worlds,
            &instances,
        );
        #[cfg(any(test, feature = "rdg-profile"))]
        record_phase(&self.envelope_diagnostics, started, |d| {
            &mut d.object_choose_ns
        });
        let object = apply_occlusion(raw_object, &mut occlusion, || {
            trace(
                &mut worlds,
                &mut instances,
                &mut published,
                &mut model_spheres,
            )
        })
        .map(describe);
        self.sticky_object.set(object.map(|h| h.key));
        let nearest = match (unit, object) {
            (Some(a), Some(b)) => Some(if b.distance < a.distance { b } else { a }),
            (a, b) => a.or(b),
        };
        PickOutcome {
            unit,
            object,
            nearest,
            world_distance: occlusion.filter(|distance| distance.is_finite()),
        }
    }
}
// One trace for this immutable query. Full picks retain the original eager
// order; periodic target-only picks invoke it only for an actual lane winner.
#[allow(clippy::too_many_arguments)]
fn trace_occlusion<'a>(
    scene: &Scene,
    ray: PickRay,
    world: &CollisionWorld,
    statics: &[StaticModel<'_>],
    published_statics: &[PublishedStaticModel<'a>],
    roots: &HashSet<NodeHandle>,
    indexed_static_roots: Option<&HashSet<NodeHandle>>,
    worlds: &mut LiveWorlds<'_>,
    instances: &mut HashMap<NodeHandle, Instance>,
    published: &mut HashMap<NodeHandle, PublishedInstance>,
    model_spheres: &mut HashMap<usize, ModelSphere>,
    native:Option<&NativePickSources<'a,'_>>,
    #[cfg(any(test, feature = "rdg-profile"))] diagnostics: &Cell<PickEnvelopeDiagnostics>,
) -> f32 {
    #[cfg(any(test, feature = "rdg-profile"))]
    {
        let mut value = diagnostics.get();
        value.occlusion_queries += 1;
        diagnostics.set(value);
    }
    #[cfg(any(test, feature = "rdg-profile"))]
    let started = Instant::now();
    let mut occlusion = world
        .ray_pick(ray.origin, ray.direction, f32::MAX)
        .unwrap_or(f32::INFINITY);
    #[cfg(any(test, feature = "rdg-profile"))]
    record_phase(diagnostics, started, |d| &mut d.world_occlusion_ns);
    #[cfg(any(test, feature = "rdg-profile"))]
    let started = Instant::now();
    for c in statics {
        if !visible(scene, c.root)
            || !c
                .model
                .meshes
                .iter()
                .any(|m| !m.no_hit_test && source_pick::occludes_pick(true, m.blend))
        {
            continue;
        }
        let radius = model_sphere(model_spheres, c.model);
        if !conservative_admits(worlds, c.root, radius, ray) {
            continue;
        }
        let i = instance(instances, scene, c.root, c.model, radius, roots,
            #[cfg(any(test, feature = "rdg-profile"))]
            diagnostics,
        );
        if !i.admits(worlds, c.root, c.model, ray) {
            continue;
        }
        if let Some(t) = i.cast(
            scene,
            worlds,
            c.root,
            c.model,
            ray,
            false,
            true,
            false,
            None,
            None,
            #[cfg(any(test, feature = "rdg-profile"))]
            diagnostics,
        ) {
            occlusion = occlusion.min(t);
        }
    }
    #[cfg(any(test, feature = "rdg-profile"))]
    record_phase(diagnostics, started, |d| &mut d.static_occlusion_ns);
    #[cfg(any(test, feature = "rdg-profile"))]
    let started = Instant::now();
    let foreign = |node| roots.contains(&node)
        || indexed_static_roots.is_some_and(|statics| statics.contains(&node));
    for c in published_statics {
        if !visible(scene, c.root) {
            continue;
        }
        let Some(identity) = c.model.source_batch_shared(0) else {
            continue;
        };
        let entry = published
            .entry(c.root)
            .or_insert_with(|| {
                #[cfg(any(test, feature = "rdg-profile"))]
                record_attach(diagnostics, true, false);
                PublishedInstance::attach(scene, c.root, &identity, foreign)
            });
        if !entry.identity.ptr_eq(&Arc::downgrade(&identity)) {
            #[cfg(any(test, feature = "rdg-profile"))]
            record_attach(diagnostics, true, true);
            *entry = PublishedInstance::attach(scene, c.root, &identity, foreign);
        }
        let owned=native.and_then(|native|native.published_parts)
            .and_then(|parts|parts(c.root,c.model))
            .filter(|parts|parts.within_root(scene,c.root,|node|foreign(node)
                || native.is_some_and(|native|native.rooms.is_model_root(node))));
        if entry.native_logical!=owned.is_some() {
            // Materializing a cell can keep the same root/model allocation,
            // including a previously mixed physical/logical subtree. Its old
            // legacy traversal is never a valid negative/partial cache entry.
            *entry=PublishedInstance::attach(scene,c.root,&identity,foreign);
            entry.native_logical=owned.is_some();
        }
        if let Some(t) = entry.cast(
            scene,
            worlds,
            c.model,
            ray,
            owned,
            #[cfg(any(test, feature = "rdg-profile"))]
            diagnostics,
        ) {
            occlusion = occlusion.min(t);
        }
    }
    #[cfg(any(test, feature = "rdg-profile"))]
    record_phase(diagnostics, started, |d| &mut d.published_occlusion_ns);
    occlusion
}

fn apply_occlusion(
    hit: Option<Hit>,
    occlusion: &mut Option<f32>,
    trace: impl FnOnce() -> f32,
) -> Option<Hit> {
    let hit = hit?;
    let distance = *occlusion.get_or_insert_with(trace);
    (!(distance < hit.distance)).then_some(hit)
}

fn instance<'a>(
    instances: &'a mut HashMap<NodeHandle, Instance>,
    scene: &Scene,
    root: NodeHandle,
    model: &Arc<DecodedModel>,
    radius: Option<f32>,
    roots: &HashSet<NodeHandle>,
    #[cfg(any(test, feature = "rdg-profile"))] diagnostics: &Cell<PickEnvelopeDiagnostics>,
) -> &'a Instance {
    let entry = instances
        .entry(root)
        .or_insert_with(|| {
            #[cfg(any(test, feature = "rdg-profile"))]
            record_attach(diagnostics, false, false);
            Instance::attach(scene, root, model, radius, roots)
        });
    if entry.batches.is_none() || !entry.model.ptr_eq(&Arc::downgrade(model)) {
        #[cfg(any(test, feature = "rdg-profile"))]
        record_attach(diagnostics, false, true);
        *entry = Instance::attach(scene, root, model, radius, roots);
    }
    entry
}
fn native_instance<'a>(
    instances: &'a mut HashMap<NodeHandle,Instance>, scene: &Scene, root: NodeHandle,
    model: &Arc<DecodedModel>, radius: Option<f32>, identity: &Arc<()>,
    #[cfg(any(test, feature = "rdg-profile"))] diagnostics: &Cell<PickEnvelopeDiagnostics>,
) -> &'a Instance {
    let fresh=|| Instance { model: Arc::downgrade(model), batches: None, owned_identity:Arc::downgrade(identity),
        sequence: super::pose::material_sequence_reader(scene,root),
        bounds: read_bounds(&model.metadata["bounds"]), conservative_radius: radius };
    let entry=instances.entry(root).or_insert_with(|| {
        #[cfg(any(test, feature = "rdg-profile"))] record_attach(diagnostics,false,false);
        fresh()
    });
    if entry.batches.is_some() || entry.model.as_ptr() != Arc::as_ptr(model) || entry.owned_identity.as_ptr() != Arc::as_ptr(identity) {
        #[cfg(any(test, feature = "rdg-profile"))] record_attach(diagnostics,false,true);
        *entry=fresh();
    }
    entry
}

/// Call-local native capabilities. Missing identity/ancestry falls back to the
/// original complete roots/traversal path. Static enumeration is lazy only
/// after all current native entity leaves have been proven.
pub(crate) struct IndexedStaticPicks<'a> {
    /// Complete resident root membership, shared across visibility-only changes.
    pub roots: Arc<HashSet<NodeHandle>>,
    /// Conservative shortlist of currently visible static blockers.
    pub visible: Vec<PublishedStaticModel<'a>>,
}

pub(crate) struct NativePickSources<'a,'s> {
    pub parts: &'s dyn Fn(&Candidate<'a>)->Option<crate::interior::BoundPickParts<'a>>,
    pub published: &'s dyn Fn()->Vec<PublishedStaticModel<'a>>,
    pub indexed_published: Option<&'s dyn Fn() -> Option<IndexedStaticPicks<'a>>>,
    pub published_parts:Option<&'s dyn Fn(NodeHandle,&PublishedModel)->Option<crate::interior::BoundPickParts<'a>>>,
    pub rooms: &'s crate::interior::WorldRooms,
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
fn conservative_admits(
    worlds: &mut LiveWorlds<'_>,
    root: NodeHandle,
    radius: Option<f32>,
    ray: PickRay,
) -> bool {
    let Some(radius) = radius else {
        return true;
    };
    let Some(world) = worlds.world(root) else {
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod target_broad_miss_tests {
    use super::*;
    use myth::scene::Node;

    fn model() -> Arc<DecodedModel> {
        Arc::new(DecodedModel {
            meshes: vec![benilla_formats::RenderSubmesh {
                positions: vec![[-0.3, -0.3, 0.], [0.3, -0.3, 0.], [0., 0.4, 0.]],
                normals: vec![[1., 0., 0.]; 3],
                uvs: vec![[0.; 2]; 3],
                indices: vec![0, 1, 2],
                ..Default::default()
            }],
            bones: vec![],
            clips: vec![],
            textures: Default::default(),
            source_info: None,
            source_rig: None,
            metadata: serde_json::json!({"bounds":{"min":[-0.3,-0.3,0.],"max":[0.3,0.4,0.]}}),
        })
    }

    fn add(scene: &mut Scene, assets: &AssetServer, at: Vec3) -> NodeHandle {
        let root = scene.add_node(Node::new());
        scene.edit_node(root).set_position_vec(at);
        let geometry = assets.geometries.add(Geometry::new());
        let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
        let mut mesh = Mesh::new(geometry, material);
        mesh.name = "native_batch_0".into();
        scene.add_mesh_to_parent(mesh, root);
        root
    }

    fn candidate<'a>(
        root: NodeHandle,
        model: &'a Arc<DecodedModel>,
        key: u64,
    ) -> SourceCandidate<'a> {
        SourceCandidate {
            geometry: Candidate {
                root,
                model,
                key: PickKey::Object(key),
                kind: PickKind::Object { interactive: true },
            },
            mounted: false,
            selectable: true,
        }
    }

    #[test]
    fn coarse_target_miss_clears_winners_and_keeps_query_maintenance_without_world_setup() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let model = model();
        let root = add(&mut scene, &assets, Vec3::new(100., 0., 2.));
        let pick = PickState::default();
        pick.sticky_unit.set(Some(PickKey::Unit(8)));
        pick.sticky_object.set(Some(PickKey::Object(9)));
        pick.queries.set(63);
        pick.roots.borrow_mut().insert(root);
        let roots: HashSet<_> = [root].into_iter().collect();
        pick.instances.borrow_mut().insert(
            root,
            Instance::attach(&scene, root, &model, conservative_radius(&model), &roots),
        );
        let dead = super::target_broad_miss_tests::model();
        let key = Arc::as_ptr(&dead) as usize;
        pick.model_spheres.borrow_mut().insert(
            key,
            ModelSphere {
                model: Arc::downgrade(&dead),
                radius: Some(1.),
            },
        );
        drop(dead);
        // No CollisionWorld, static iterator or instance-root rebuild is needed.
        assert!(pick.try_target_broad_miss(
            &scene,
            PickRay {
                origin: Vec3::ZERO,
                direction: Vec3::Z
            },
            &[candidate(root, &model, 1)]
        ));
        assert_eq!(pick.sticky_unit.get(), None);
        assert_eq!(pick.sticky_object.get(), None);
        assert_eq!(pick.queries.get(), 64);
        assert!(pick.instances.borrow().contains_key(&root));
        assert_eq!(*pick.roots.borrow(), roots);
        assert!(!pick.model_spheres.borrow().contains_key(&key));
        let diagnostics = pick.envelope_diagnostics();
        assert_eq!(diagnostics.query_serial, 1);
        assert_eq!(diagnostics.occlusion_queries, 0);
        assert_eq!(diagnostics.decoded_batches, 0);
    }

    #[test]
    fn halo_mounted_and_unknown_bounds_keep_the_real_target_path() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let model = model();
        let root = add(&mut scene, &assets, Vec3::Z * 2.);
        let pick = PickState::default();
        let halo = PickRay {
            origin: Vec3::X,
            direction: Vec3::Z,
        };
        assert!(!pick.try_target_broad_miss(&scene, halo, &[candidate(root, &model, 1)]));
        let world = CollisionWorld::new(vec![], vec![], vec![]).unwrap();
        let hit = pick.pick_targets_with_prepared(
            &scene,
            halo,
            &world,
            [candidate(root, &model, 1)],
            [],
            [],
            |_| None,
        );
        assert_eq!(hit.object.unwrap().key, PickKey::Object(1));
        let far = add(&mut scene, &assets, Vec3::new(100., 0., 2.));
        let mut mounted = candidate(far, &model, 2);
        mounted.mounted = true;
        assert!(!pick.try_target_broad_miss(&scene, halo, &[mounted]));
        let mut unknown = model.clone();
        Arc::make_mut(&mut unknown).metadata["bounds"] = serde_json::Value::Null;
        assert!(!pick.try_target_broad_miss(&scene, halo, &[candidate(far, &unknown, 3)]));
    }

    #[test]
    fn nested_root_current_local_pose_and_full_press_distance_remain_authoritative() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let model = model();
        let body = add(&mut scene, &assets, Vec3::new(100., 0., 2.));
        let nested = add(&mut scene, &assets, Vec3::new(-100., 0., 0.));
        scene.attach(nested, body);
        scene.edit_node(nested).set_position(-100., 0., 0.);
        let ray = PickRay {
            origin: Vec3::ZERO,
            direction: Vec3::Z,
        };
        let candidates = || vec![candidate(body, &model, 1), candidate(nested, &model, 2)];
        let pick = PickState::default();
        assert!(!pick.try_target_broad_miss(&scene, ray, &candidates()));
        let world = CollisionWorld::new(
            vec![],
            vec![[
                Vec3::new(-5., -5., 3.),
                Vec3::new(5., -5., 3.),
                Vec3::new(0., 5., 3.),
            ]],
            vec![],
        )
        .unwrap();
        let hit =
            pick.pick_targets_with_prepared(&scene, ray, &world, candidates(), [], [], |_| None);
        assert_eq!(hit.object.unwrap().key, PickKey::Object(2));
        // Authoritative local edits are read without waiting for propagation.
        scene.edit_node(nested).set_position(-80., 0., 0.);
        assert!(pick.try_target_broad_miss(&scene, ray, &candidates()));
        let full = pick.pick_source(&scene, ray, &world, candidates(), [], []);
        assert!(full.nearest.is_none());
        assert!((full.world_distance.unwrap() - 3.).abs() < 1e-5);
    }
}
