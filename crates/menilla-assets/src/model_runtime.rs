//! Source instance clocks and channels run after Myth's normal animation, before facing.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::{ensure, Context, Result};
use benilla_formats::{GlobalSeqBone, GlobalSeqChannel};
use glam::{Mat3, Quat, Vec3};
use myth::{
    assets::AssetServer,
    prelude::*,
    resources::MaterialHandle,
    scene::{BehaviorContext, BehaviorMetadata, BehaviorOwner, BehaviorPhase, BehaviorResult},
};

use crate::{
    material_animation::{
        playing_model_sequence, HostFrame, MaterialAnimation, MaterialSample, ModelAnimationKind,
    },
    model::{apply_sample_with_pipeline, PublishedModel, PublishedModelBatch},
    surface_material::WowSurfaceMaterial,
};

/// The host advances one source world clock. Pause keeps this value fixed.
#[derive(Clone, Debug, Default)]
pub struct SharedSceneClock(Arc<parking_lot::RwLock<f64>>);
impl SharedSceneClock {
    pub fn set(&self, seconds: f64) {
        if seconds.is_finite() {
            *self.0.write() = seconds;
        }
    }
    pub fn get(&self) -> f64 {
        *self.0.read()
    }
}

/// Same-frame source worklist admission, independent of the material's sampled
/// alpha and last frame's node visibility. An absent entry is admitted.
#[derive(Clone, Debug)]
pub struct InstanceAdmission(
    Arc<parking_lot::RwLock<HashMap<NodeHandle, bool>>>,
    Arc<AtomicBool>,
);
impl Default for InstanceAdmission {
    fn default() -> Self {
        Self(Arc::default(), Arc::new(AtomicBool::new(true)))
    }
}
impl InstanceAdmission {
    /// Conservative source draw admission for pose work, independent of alpha clocks.
    pub fn set_pose_admitted(&self, admitted: bool) {
        self.1.store(admitted, Ordering::Relaxed);
    }
    pub fn pose_admitted(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }
    pub fn set_many(&self, parts: impl IntoIterator<Item = (NodeHandle, bool)>) {
        let mut states = self.0.write();
        for (node, admitted) in parts {
            states.insert(node, admitted);
        }
    }
    pub fn admitted(&self, node: NodeHandle) -> bool {
        self.0.read().get(&node).copied().unwrap_or(true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeOwner {
    Standalone,
    Room,
    MapPlacement,
}

impl PublishedModel {
    /// Rebind only a source character's standing render parts. The behavior and
    /// source channel clocks survive; newly revealed parts acquire a new clock.
    pub(crate) fn rebind_runtime_materials(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
    ) -> Result<()> {
        self.rebind_runtime_materials_impl(scene, assets, root, None)
    }
    pub(crate) fn rebind_runtime_materials_with_parts(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        parts: &[(usize, NodeHandle)],
    ) -> Result<()> {
        self.rebind_runtime_materials_impl(scene, assets, root, Some(parts))
    }
    fn rebind_runtime_materials_impl(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        parts: Option<&[(usize, NodeHandle)]>,
    ) -> Result<()> {
        let id = format!("menilla-material-clocks-{root:?}");
        let standing = scene
            .behavior_instances()
            .find(|b| b.metadata().id == id)
            .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>())
            .context("standing material behavior missing")?;
        let clocks = standing
            .batches
            .iter()
            .map(|b| (b.node, (b.animation.clone(), b.original_visible)))
            .collect::<HashMap<_, _>>();
        let attached = standing.clock.get();
        let mut host = self.clone();
        host.materials.clear();
        let mut batches = Vec::new();
        let legacy;
        let nodes = if let Some(parts) = parts { parts } else {
            let mut found = Vec::new();
            let mut pending = vec![root];
            while let Some(node) = pending.pop() {
                if let Some(view) = scene.node(node) { pending.extend_from_slice(view.children()); }
                if let Some(index) = scene.name(node).and_then(|name| name.strip_prefix("batch_"))
                    .and_then(|name| name.split('_').next()).and_then(|name| name.parse::<usize>().ok())
                { found.push((index,node)); }
            }
            legacy = found;
            &legacy
        };
        for &(index,node) in nodes {
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let source = self
                .published_batch(index)
                .context("redress source batch missing")?;
            let original = assets
                .materials
                .get(mesh.material)
                .context("redress material missing")?;
            let surface = original
                .as_custom::<WowSurfaceMaterial>()
                .context("redress material backend differs")?
                .clone();
            let own = assets.materials.add(Material::new_custom(surface));
            let (animation, original_visible) = clocks.get(&node).cloned().unwrap_or_else(|| {
                (
                    MaterialAnimation::for_model(
                        &source.mesh,
                        attached as f32,
                        ModelAnimationKind::Unit,
                        true,
                        false,
                    ),
                    true,
                )
            });
            scene.mesh_mut(node).unwrap().material = own;
            host.materials.push((own, source.clone()));
            batches.push(BoundMaterial {
                node,
                own,
                animation,
                original_visible,
                source,
            });
        }
        let runtime = scene
            .behavior_mut::<InstanceMaterials>(&id)
            .context("standing material owner removed")?;
        runtime.animated_materials = batches.iter().any(|batch| batch.animation.animated());
        runtime.needs_playing_sequence = batches
            .iter()
            .any(|batch| batch.animation.needs_playing_sequence());
        runtime.room_samples.take();
        let old = std::mem::replace(&mut runtime.batches, batches);
        runtime.host = host;
        for batch in old {
            assets.materials.remove(batch.own);
        }
        if let Some(parts)=parts {
            crate::source_order_metadata::rebind_ranges_with_nodes(scene,root,
                self.source_batches(),&self.source_order_ranges,parts);
        } else {
            crate::source_order_metadata::rebind_ranges(scene,root,
                self.source_batches(),&self.source_order_ranges);
        }
        Ok(())
    }
    /// No alpha, UV or tint channels means no material clock state to advance.
    pub fn has_material_animation(&self) -> bool {
        self.materials.iter().any(|(_, source)| {
            MaterialAnimation::for_model(
                &source.mesh,
                0.,
                ModelAnimationKind::PlacedDoodad,
                !self.clips.is_empty(),
                false,
            )
            .animated()
        })
    }
    /// Registration order preserves normal pose → global channels → material clocks → facing.
    /// Call once per instance; each host owns independent material gates and lifetimes.
    pub fn attach_runtime(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        camera: NodeHandle,
        clock: SharedSceneClock,
        kind: ModelAnimationKind,
    ) -> Result<()> {
        self.attach_runtime_inner(scene, assets, root, camera, clock, kind, None, None, RuntimeOwner::Standalone)
    }
    /// World hosts may suppress GPU publication for a culled part while all
    /// original alpha/material clock sampling continues in source order.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_runtime_with_admission(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        camera: NodeHandle,
        clock: SharedSceneClock,
        kind: ModelAnimationKind,
        admission: InstanceAdmission,
    ) -> Result<()> {
        self.attach_runtime_inner(
            scene,
            assets,
            root,
            camera,
            clock,
            kind,
            None,
            Some(admission),
            RuntimeOwner::Standalone,
        )
    }
    /// The host publishes the final pipeline after its placement fade and room
    /// state. Material clocks, alpha visibility and uniforms retain their order;
    /// every admitted part must receive that final publication before rendering.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_runtime_with_deferred_pipeline(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        camera: NodeHandle,
        clock: SharedSceneClock,
        kind: ModelAnimationKind,
        admission: InstanceAdmission,
    ) -> Result<()> {
        self.attach_runtime_inner(
            scene,
            assets,
            root,
            camera,
            clock,
            kind,
            None,
            Some(admission),
            RuntimeOwner::Room,
        )
    }
    /// ADT and WMO placements retain one map-owned pose for their lifetime.
    pub fn attach_map_placement_runtime(
        &self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        camera: NodeHandle, clock: SharedSceneClock, admission: InstanceAdmission,
    ) -> Result<()> {
        self.attach_runtime_inner(
            scene, assets, root, camera, clock, ModelAnimationKind::PlacedDoodad,
            None, Some(admission), RuntimeOwner::MapPlacement,
        )
    }
    /// A preview view has its own light publication domain, retaining the same
    /// authored geometry, skin, animation and per-instance material lifetime.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_runtime_with_lighting(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        camera: NodeHandle,
        clock: SharedSceneClock,
        kind: ModelAnimationKind,
        lights: Arc<crate::source_light_gpu::SourceLightBindings>,
    ) -> Result<()> {
        self.attach_runtime_inner(
            scene,
            assets,
            root,
            camera,
            clock,
            kind,
            Some(lights),
            None,
            RuntimeOwner::Standalone,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn attach_runtime_inner(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        camera: NodeHandle,
        clock: SharedSceneClock,
        kind: ModelAnimationKind,
        lights: Option<Arc<crate::source_light_gpu::SourceLightBindings>>,
        admission: Option<InstanceAdmission>,
        owner: RuntimeOwner,
    ) -> Result<()> {
        let publish_pipeline = owner == RuntimeOwner::Standalone;
        ensure!(
            scene.node(root).is_some(),
            "source model runtime root is missing"
        );
        crate::source_order_metadata::install_ranges(
            scene,
            root,
            self.source_batches(),
            &self.source_order_ranges,
        );
        // Upstream Static placements without riders, material tracks or events
        // have no animation host. Keep source clip metadata in the publication.
        if matches!(kind, ModelAnimationKind::PlacedDoodad)
            && !self.has_rig
            && !self.has_material_animation()
            && self.particle_emitters.is_empty()
            && self.ribbon_emitters.is_empty()
            && self.clips.iter().all(|clip| clip.events.is_empty())
        {
            scene.animation_mixers.remove(root);
        }
        let attached = clock.get();
        let pose_admission = if matches!(kind, ModelAnimationKind::PlacedDoodad) {
            admission.clone()
        } else {
            None
        };
        let mut nodes = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
                nodes.push(node);
            }
        }
        let mut globals = if !self.global_bones.is_empty() {
            let mut joints = Vec::new();
            for source in &self.global_bones {
                let index = usize::from(source.bone);
                let bone = self
                    .skeleton
                    .bones
                    .get(index)
                    .context("global channel bone is missing")?;
                let node = nodes
                    .iter()
                    .copied()
                    .find(|n| scene.name(*n) == Some(format!("m2_bone_{index}").as_str()))
                    .context("global channel bone was not instantiated")?;
                let pivot = crate::wow_to_myth(bone.pivot);
                let parent_pivot = usize::try_from(bone.parent)
                    .ok()
                    .and_then(|p| self.skeleton.bones.get(p))
                    .map_or(Vec3::ZERO, |b| crate::wow_to_myth(b.pivot));
                joints.push(GlobalJoint {
                    node,
                    bind: pivot - parent_pivot,
                    source: source.clone(),
                });
            }
            Some(GlobalChannels { joints, clock: clock.clone(), attached, admission: pose_admission.clone() })
        } else {
            None
        };
        let mut host = self.clone();
        host.materials.clear();
        let source: HashMap<_, _> = self.materials.iter().map(|(h, m)| (*h, m)).collect();
        let mut batches = Vec::new();
        for node in nodes {
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let Some(&source_batch) = source.get(&mesh.material) else {
                continue;
            };
            let original = assets
                .materials
                .get(mesh.material)
                .context("source material disappeared")?;
            let surface = original
                .as_custom::<WowSurfaceMaterial>()
                .context("source model material has the wrong backend")?;
            let surface = lights.as_ref().map_or_else(
                || surface.clone(),
                |lights| surface.clone().with_source_lighting(lights.clone()),
            );
            let own = assets.materials.add(Material::new_custom(surface));
            host.materials.push((own, source_batch.clone()));
            let original_visible = scene
                .node(node)
                .context("material node disappeared")?
                .visible;
            scene
                .mesh_mut(node)
                .context("material mesh disappeared")?
                .material = own;
            batches.push(BoundMaterial {
                node,
                own,
                original_visible,
                source: source_batch.clone(),
                animation: MaterialAnimation::for_model(
                    &source_batch.mesh,
                    attached as f32,
                    kind,
                    !self.clips.is_empty(),
                    false,
                ),
            });
        }
        let mut metadata = BehaviorMetadata::new(format!("menilla-material-clocks-{root:?}"));
        metadata.owner = BehaviorOwner::Node(root);
        metadata.phase = BehaviorPhase::AfterAnimation;
        let animated_materials = batches.iter().any(|batch| batch.animation.animated());
        let needs_playing_sequence = batches
            .iter()
            .any(|batch| batch.animation.needs_playing_sequence());
        // The world publisher owns constant alpha and visibility for this lane.
        // Keep the disabled node-owned behavior as the exact material lease owner.
        if room_owns_constant_materials(
            kind,
            publish_pipeline,
            self.has_rig,
            animated_materials,
            self.equipment_attachments.is_empty(),
        ) {
            for batch in &batches {
                if let Some(material) = assets.materials.get(batch.own) {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        apply_sample_with_pipeline(
                            surface,
                            &batch.source.materials.steady,
                            batch.animation.current(),
                            false,
                            #[cfg(feature = "scene-profile")]
                            None,
                        );
                    }
                }
            }
            metadata.enabled = false;
        }
        // With no running material callback between globals and facing, the
        // map may apply both to its pose in one AfterAnimation invocation.
        if owner != RuntimeOwner::MapPlacement || metadata.enabled {
            if let Some(globals) = globals.take() {
                globals.install(scene, root)?;
            }
        }
        scene.add_behavior(
            metadata,
            InstanceMaterials {
                host,
                assets: assets.clone(),
                root,
                kind,
                clock,
                batches,
                animated_materials,
                needs_playing_sequence,
                room_samples: Default::default(),
                admission,
                publish_pipeline,
                despawn: None,
                equipment: Default::default(),
                #[cfg(feature = "scene-profile")]
                publication_profile: None,
            },
        )?;
        crate::billboard::attach_runtime(scene, root, camera, pose_admission, globals)?;
        Ok(())
    }
}

struct BoundMaterial {
    node: NodeHandle,
    own: MaterialHandle,
    original_visible: bool,
    animation: MaterialAnimation,
    source: Arc<PublishedModelBatch>,
}
struct InstanceMaterials {
    host: PublishedModel,
    assets: AssetServer,
    root: NodeHandle,
    kind: ModelAnimationKind,
    clock: SharedSceneClock,
    batches: Vec<BoundMaterial>,
    animated_materials: bool,
    needs_playing_sequence: bool,
    room_samples: std::sync::OnceLock<Arc<RoomSampleBuffer>>,
    admission: Option<InstanceAdmission>,
    publish_pipeline: bool,
    despawn: Option<DespawnMaterials>,
    equipment: EquipmentVisibility,
    #[cfg(feature = "scene-profile")]
    publication_profile: Option<MaterialPublicationProfile>,
}

/// Authored state after advancing the instance's clocks and applying its teardown fade.
/// The room combines this with its own visibility, tint and distance fade.
#[derive(Clone, Copy)]
pub struct RoomMaterialSample {
    pub sample: MaterialSample,
    pub admitted: bool,
}

impl RoomMaterialSample {
    pub fn tracks(
        &self,
        contract: &crate::model_material::ModelMaterialContract,
    ) -> Option<crate::model::MaterialTrackUniforms> {
        self.admitted.then(|| {
            crate::model::MaterialTrackUniforms::new(self.sample, contract.uniforms.stage1[3])
        })
    }
}

type RoomSampleBuffer = parking_lot::Mutex<Box<[Option<RoomMaterialSample>]>>;

pub struct RoomMaterialSamples {
    buffer: Arc<RoomSampleBuffer>,
    slots: Vec<usize>,
}

impl RoomMaterialSamples {
    /// Lock once for the room callback and consume each leaf in the room's order.
    pub fn take_frame(&self) -> impl FnMut(usize) -> Option<RoomMaterialSample> + '_ {
        let mut samples = self.buffer.lock();
        move |part| samples[self.slots[part]].take()
    }
}

/// Bind only a complete instance lease to the room's actual node/material pairs.
/// Preview and standalone instances continue to publish to their own materials.
pub fn bind_room_material_samples(
    scene: &Scene,
    root: NodeHandle,
    parts: impl Iterator<Item = (NodeHandle, MaterialHandle)>,
) -> Option<RoomMaterialSamples> {
    let id = format!("menilla-material-clocks-{root:?}");
    let entry = scene
        .behavior_instances()
        .rev()
        .find(|e| e.metadata().id == id)?;
    if !entry.metadata().enabled {
        return None;
    }
    let live = (entry.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
    if live.publish_pipeline || live.root != root || live.batches.is_empty() {
        return None;
    }
    let mut indices: HashMap<_, _> = live
        .batches
        .iter()
        .enumerate()
        .map(|(i, batch)| ((batch.node, batch.own), i))
        .collect();
    let slots = parts
        .map(|pair| indices.remove(&pair))
        .collect::<Option<Vec<_>>>()?;
    if slots.len() != live.batches.len() {
        return None;
    }
    let buffer = live.room_samples.get_or_init(|| {
        Arc::new(parking_lot::Mutex::new(
            vec![None; slots.len()].into_boxed_slice(),
        ))
    });
    buffer.lock().fill(None);
    Some(RoomMaterialSamples {
        buffer: Arc::clone(buffer),
        slots,
    })
}

// Bone pose and material-track registration are independent source consumers.
// Only the deferred placed-model route gains the rigged constant-material lane.
fn room_owns_constant_materials(
    kind: ModelAnimationKind,
    publish_pipeline: bool,
    has_rig: bool,
    animated_materials: bool,
    no_equipment_attachments: bool,
) -> bool {
    !publish_pipeline
        && !animated_materials
        && (!has_rig
            || (matches!(kind, ModelAnimationKind::PlacedDoodad) && no_equipment_attachments))
}

/// The actual deferred placed-model lease's publication authority, queried at
/// binding/redress only. Other routes retain their existing caller policy.
pub fn placed_model_constant_publication(scene: &Scene, root: NodeHandle) -> Option<bool> {
    let id = format!("menilla-material-clocks-{root:?}");
    let entry = scene
        .behavior_instances()
        .rev()
        .find(|entry| entry.metadata().id == id)?;
    let live = (entry.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
    (live.root == root
        && matches!(live.kind, ModelAnimationKind::PlacedDoodad)
        && !live.publish_pipeline)
        .then(|| {
            room_owns_constant_materials(
                live.kind,
                live.publish_pipeline,
                live.host.has_rig,
                live.animated_materials,
                live.host.equipment_attachments.is_empty(),
            )
        })
}

#[cfg(feature = "scene-profile")]
#[derive(Default)]
struct MaterialPublicationProfile {
    times: [u64; 4],
    counts: MaterialPublicationCounts,
}

#[cfg(feature = "scene-profile")]
#[derive(Default, serde::Serialize)]
struct MaterialPublicationCounts {
    instances_with_rig: u64,
    instances_with_animated_materials: u64,
    playing_sequence_lookups: u64,
    visited: u64,
    animated_batches: u64,
    admitted: u64,
    hidden: u64,
    material_lookups: u64,
    missing_material: u64,
    wrong_material_type: u64,
    missing_node: u64,
    node_visibility_checks: u64,
    node_visibility_writes: u64,
    node_visibility_noops: u64,
    #[serde(flatten)]
    writes: crate::model::MaterialWriteCounts,
}

#[cfg(feature = "scene-profile")]
fn material_profile_elapsed(
    profile: &mut Option<MaterialPublicationProfile>,
    started: Option<web_time::Instant>,
    index: usize,
) {
    if let (Some(profile), Some(started)) = (profile.as_mut(), started) {
        profile.times[index] += started.elapsed().as_nanos() as u64;
    }
}

/// Call only for a completed update whose callback classes were sampled.
/// Disabled lease owners are excluded; these spans nest inside their callback.
#[cfg(feature = "scene-profile")]
pub fn material_publication_profile_snapshot(scene: &Scene) -> serde_json::Value {
    let mut times = [0u64; 4];
    let mut counts = BTreeMap::<String, u64>::new();
    let mut enabled = 0u64;
    let mut sampled = 0u64;
    for entry in scene
        .behavior_instances()
        .filter(|entry| entry.metadata().enabled)
    {
        let Some(live) = (entry.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()
        else {
            continue;
        };
        enabled += 1;
        let Some(profile) = &live.publication_profile else {
            continue;
        };
        sampled += 1;
        for (sum, value) in times.iter_mut().zip(profile.times) {
            *sum += value;
        }
        for (name, value) in serde_json::to_value(&profile.counts)
            .expect("profile counts")
            .as_object()
            .expect("profile counts object")
        {
            *counts.entry(name.clone()).or_default() += value.as_u64().expect("profile count");
        }
    }
    serde_json::json!({"schema":1,"enabled_instances":enabled,"sampled_instances":sampled,
        "timings_ns":{"host_admission":times[0],"sample":times[1],"material_publication":times[2],"node_visibility":times[3]},
        "counts":counts,
        "scope":"Only the existing Scene callback sampling frame. Spans nest inside InstanceMaterials callback time and are not additive with it. Host/admission includes locks and per-batch admission/fade resolution; sample excludes its nested publication closure. Admitted means worklist/equipment admission, hidden means this callback local leaf verdict, not inherited/view culling. Uniform/settings writes count actual mutation transactions, noops count completed unchanged comparisons; missing targets are separate."})
}
#[derive(Clone, Debug, Default)]
pub struct EquipmentVisibility(Arc<parking_lot::RwLock<HashMap<NodeHandle, bool>>>);
impl EquipmentVisibility {
    pub fn publish(&self, states: impl IntoIterator<Item = (NodeHandle, bool)>) {
        let mut values = self.0.write();
        values.clear();
        values.extend(states);
    }
}
pub fn equipment_visibility(scene: &Scene, root: NodeHandle) -> Option<EquipmentVisibility> {
    let id = format!("menilla-material-clocks-{root:?}");
    scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>())
        .map(|b| b.equipment.clone())
}
struct DespawnMaterials {
    started: f64,
    from: BTreeMap<NodeHandle, f32>,
    // Constant deferred leases stay disabled: their existing room publisher is
    // the final writer, including the room/body tint channels.
    room_owned: bool,
}

/// Pinned model_fade::teardown_fade_alpha. The captured tag scales the
/// smoothstep input, rather than multiplying a completed opaque ramp.
pub fn source_teardown_fade_alpha(start_alpha: f32, fraction: f32) -> f32 {
    let t = ((1. - fraction) * start_alpha).clamp(0., 1.);
    (3. - 2. * t) * t * t
}

/// Arm the real per-instance material leases belonging to this actual entity.
/// `instance.w` is the renderer's source MeshTag-alpha projection, separate
/// from texture/vertex coverage. Decode its source six-bit tag before capture;
/// in particular an authored zero tag encodes 1/63, while visibility hides it.
pub fn arm_source_despawn_nodes(
    scene: &mut Scene,
    descendants: &BTreeSet<NodeHandle>,
    now: f64,
) -> BTreeSet<NodeHandle> {
    let mut nodes = BTreeSet::new();
    let writes = prepare_source_despawns(scene, std::slice::from_mut(&mut nodes), now, |root| {
        descendants.contains(&root).then_some(0)
    });
    writes.apply(scene);
    nodes
}

/// Captured changes to actual instance-owned fades. Apply in the same scene
/// before any edits can change the sampled MeshTag alpha or behavior owners.
pub struct SourceDespawnWrites(Vec<(String, DespawnMaterials)>);

impl SourceDespawnWrites {
    pub fn apply(self, scene: &mut Scene) {
        for (id, fade) in self.0 {
            if let Some(live) = scene.behavior_mut::<InstanceMaterials>(&id) {
                live.despawn = Some(fade);
            }
        }
    }
}

/// Collect actual source fade owners for disjoint root groups in one behavior
/// traversal. Each matched model root maps to a single output group.
pub fn prepare_source_despawns(
    scene: &Scene,
    groups: &mut [BTreeSet<NodeHandle>],
    now: f64,
    owner_group: impl Fn(NodeHandle) -> Option<usize>,
) -> SourceDespawnWrites {
    let mut leases = Vec::new();
    for behavior in scene.behavior_instances() {
        let Some(live) =
            (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()
        else {
            continue;
        };
        let Some(group) = owner_group(live.root) else {
            continue;
        };
        let nodes = &mut groups[group];
        let mut from = BTreeMap::new();
        for batch in &live.batches {
            let Some(mesh) = scene.mesh(batch.node) else {
                continue;
            };
            let Some(material) = live.assets.materials.get(mesh.material) else {
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            let alpha = crate::source_auras::quantized_alpha(surface.effective_instance().w);
            if alpha >= 0.01 {
                from.insert(batch.node, alpha);
                nodes.insert(batch.node);
            }
        }
        if !from.is_empty() {
            leases.push((
                behavior.metadata().id.clone(),
                DespawnMaterials {
                    started: now,
                    from,
                    room_owned: room_owns_constant_materials(
                        live.kind,
                        live.publish_pipeline,
                        live.host.has_rig,
                        live.batches.iter().any(|batch| batch.animation.animated()),
                        live.host.equipment_attachments.is_empty(),
                    ),
                },
            ));
        }
    }
    SourceDespawnWrites(leases)
}

/// This frame's absolute source alpha for disabled constant leases. The room
/// publisher reads this output snapshot, never the preceding uniform as a new
/// base. The fade state and authored factor stay in their original lease.
pub fn source_despawn_constant_alphas(scene: &Scene, now: f64) -> BTreeMap<NodeHandle, f32> {
    let mut alphas = BTreeMap::new();
    for behavior in scene.behavior_instances() {
        let Some(live) =
            (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()
        else {
            continue;
        };
        let Some(fade) = live.despawn.as_ref().filter(|fade| fade.room_owned) else {
            continue;
        };
        for batch in &live.batches {
            if let Some(&from) = fade.from.get(&batch.node) {
                alphas.insert(
                    batch.node,
                    crate::source_auras::quantized_alpha(
                        source_teardown_fade_alpha(from, ((now - fade.started) / 2.) as f32)
                            * batch.animation.current().alpha,
                    ),
                );
            }
        }
    }
    alphas
}
/// The real per-instance material lease owns highlight mutations as well as
/// animated material clocks. Disabled constant leases remain eligible. The
/// caller supplies only actual descendant nodes, never prefab/shared handles.
pub fn set_source_highlight_nodes(
    scene: &Scene,
    nodes: &std::collections::BTreeMap<NodeHandle, bool>,
) -> bool {
    let mut handled = false;
    for behavior in scene.behavior_instances() {
        let Some(live) =
            (behavior.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()
        else {
            continue;
        };
        let Some(&on) = nodes.get(&live.root) else {
            continue;
        };
        for batch in &live.batches {
            let Some(material) = live.assets.materials.get(batch.own) else {
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            if surface.source_lighting_bindings().is_none() {
                continue;
            }
            let tag = surface.source_tag();
            surface.set_source_tag(if on {
                tag | 0x8000_0000
            } else {
                tag & !0x8000_0000
            });
            handled = true;
        }
    }
    handled
}
impl Drop for InstanceMaterials {
    fn drop(&mut self) {
        for batch in &self.batches {
            self.assets.materials.remove(batch.own);
        }
    }
}
/// Read-only view of the actual instance-owned material producer. Sampling a
/// clone cannot advance its clock, retained sample, admission or GPU state.
#[derive(Clone, Copy, Debug)]
pub struct MaterialAnimationSnapshot {
    pub node: NodeHandle,
    pub material: MaterialHandle,
    pub producer_enabled: bool,
    pub seconds: f64,
    pub host: HostFrame,
    pub deferred: [bool; 3],
    pub sample: MaterialSample,
    pub current_alpha: f32,
}
pub fn material_animation_snapshots(scene: &Scene) -> Vec<MaterialAnimationSnapshot> {
    scene.behavior_instances().filter_map(|entry| {
        let live = (entry.logic() as &dyn std::any::Any).downcast_ref::<InstanceMaterials>()?;
        let seconds = live.clock.get();
        let host = live.host_frame(scene, seconds);
        Some(live.batches.iter().map(|batch| MaterialAnimationSnapshot {
            node: batch.node, material: batch.own, producer_enabled: entry.metadata().enabled,
            seconds, host, deferred: batch.animation.visibility_deferred_channels(),
            sample: batch.animation.clone().sample(seconds,host,true,false),
            current_alpha: batch.animation.current().alpha,
        }).collect::<Vec<_>>())
    }).flatten().collect()
}
impl InstanceMaterials {
    fn host_frame(&self, scene: &Scene, seconds: f64) -> HostFrame {
        let playing = scene
            .animation_mixers
            .get(self.root)
            .and_then(|mixer| {
                playing_model_sequence(mixer, |action| {
                    self.host
                        .clips
                        .iter()
                        .find(|clip| clip.name == action.clip().name)
                        .map(|clip| clip.sequence)
                })
            })
            .or_else(|| self.host.idle_sequence.map(|seq| (seq, 0.)));
        HostFrame {
            playing,
            scene_seconds: Some(seconds),
        }
    }
}
impl SceneLogic for InstanceMaterials {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        #[cfg(feature = "scene-profile")]
        let mut profile = context
            .scene()
            .behavior_bench_sampling_active()
            .then(MaterialPublicationProfile::default);
        #[cfg(feature = "scene-profile")]
        let phase = profile.as_ref().map(|_| web_time::Instant::now());
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_mut() {
            profile.counts.instances_with_rig += u64::from(self.host.has_rig);
            profile.counts.instances_with_animated_materials += u64::from(self.animated_materials);
            profile.counts.playing_sequence_lookups += u64::from(self.needs_playing_sequence);
        }
        let seconds = self.clock.get();
        let frame = if self.needs_playing_sequence {
            self.host_frame(context.scene(), seconds)
        } else {
            HostFrame {
                playing: None,
                scene_seconds: Some(seconds),
            }
        };
        let admission = self.admission.as_ref().map(|a| a.0.read());
        let equipment = self.equipment.0.read();
        // A standalone instance resumes direct publication if its room is removed.
        let mut room = self
            .room_samples
            .get()
            .filter(|buffer| Arc::strong_count(buffer) > 1)
            .map(|buffer| buffer.lock());
        #[cfg(feature = "scene-profile")]
        material_profile_elapsed(&mut profile, phase, 0);
        for (index, batch) in self.batches.iter_mut().enumerate() {
            #[cfg(feature = "scene-profile")]
            let phase = profile.as_ref().map(|_| web_time::Instant::now());
            let own = batch.own;
            let contract = &batch.source.materials.steady;
            let admitted = admission
                .as_ref()
                .is_none_or(|states| states.get(&batch.node).copied().unwrap_or(true))
                && equipment.get(&batch.node).copied().unwrap_or(true);
            let fade = self.despawn.as_ref().and_then(|fade| {
                (!fade.room_owned)
                    .then(|| {
                        fade.from.get(&batch.node).map(|&from| {
                            source_teardown_fade_alpha(from, ((seconds - fade.started) / 2.) as f32)
                        })
                    })
                    .flatten()
            });
            #[cfg(feature = "scene-profile")]
            {
                if let Some(profile) = profile.as_mut() {
                    profile.counts.visited += 1;
                    profile.counts.animated_batches += u64::from(batch.animation.animated());
                    profile.counts.admitted += u64::from(admitted);
                }
                material_profile_elapsed(&mut profile, phase, 0);
            }
            #[cfg(feature = "scene-profile")]
            let sample_phase = profile.as_ref().map(|_| web_time::Instant::now());
            let (visible, sample) = sample_material_with_fade(
                &mut batch.animation,
                seconds,
                frame,
                batch.original_visible,
                admitted,
                fade,
            );
            #[cfg(feature = "scene-profile")]
            material_profile_elapsed(&mut profile, sample_phase, 1);
            if let Some(buffer) = &mut room {
                buffer[index] = Some(RoomMaterialSample { sample, admitted });
            } else {
                #[cfg(feature = "scene-profile")]
                let phase = profile.as_ref().map(|_| web_time::Instant::now());
                #[cfg(feature = "scene-profile")]
                if let Some(profile) = profile.as_mut() {
                    profile.counts.material_lookups += 1;
                }
                if let Some(material) = self.assets.materials.get(own) {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        if admitted {
                            apply_sample_with_pipeline(
                                surface,
                                contract,
                                sample,
                                self.publish_pipeline,
                                #[cfg(feature = "scene-profile")]
                                profile.as_mut().map(|p| &mut p.counts.writes),
                            );
                        } else {
                            // Standalone hidden leaves still expose the tag captured at despawn.
                            let mut instance = surface.instance();
                            #[cfg(feature = "scene-profile")]
                            if let Some(profile) = profile.as_mut() {
                                profile.counts.writes.uniform_checks += 1;
                            }
                            if instance.w.to_bits() != sample.alpha.to_bits() {
                                #[cfg(feature = "scene-profile")]
                                if let Some(profile) = profile.as_mut() {
                                    profile.counts.writes.uniform_writes += 1;
                                }
                                instance.w = sample.alpha;
                                surface.set_instance(instance);
                            } else {
                                #[cfg(feature = "scene-profile")]
                                if let Some(profile) = profile.as_mut() {
                                    profile.counts.writes.uniform_noops += 1;
                                }
                            }
                        }
                    } else {
                        #[cfg(feature = "scene-profile")]
                        if let Some(profile) = profile.as_mut() {
                            profile.counts.wrong_material_type += 1;
                        }
                    }
                } else {
                    #[cfg(feature = "scene-profile")]
                    if let Some(profile) = profile.as_mut() {
                        profile.counts.missing_material += 1;
                    }
                }
                #[cfg(feature = "scene-profile")]
                material_profile_elapsed(&mut profile, phase, 2);
            }
            #[cfg(feature = "scene-profile")]
            let phase = profile.as_ref().map(|_| web_time::Instant::now());
            #[cfg(feature = "scene-profile")]
            if let Some(profile) = profile.as_mut() {
                profile.counts.hidden += u64::from(!visible);
            }
            if context.scene().node(batch.node).is_some_and(|node| {
                #[cfg(feature = "scene-profile")]
                if let Some(profile) = profile.as_mut() {
                    profile.counts.node_visibility_checks += 1;
                    profile.counts.node_visibility_writes += u64::from(node.visible != visible);
                    profile.counts.node_visibility_noops += u64::from(node.visible == visible);
                }
                node.visible != visible
            }) {
                context
                    .scene_mut()
                    .edit_node(batch.node)
                    .set_visible(visible);
            }
            #[cfg(feature = "scene-profile")]
            {
                if let Some(profile) = profile.as_mut() {
                    profile.counts.missing_node =
                        profile.counts.visited - profile.counts.node_visibility_checks;
                }
                material_profile_elapsed(&mut profile, phase, 3);
            }
        }
        #[cfg(feature = "scene-profile")]
        {
            self.publication_profile = profile;
        }
        Ok(())
    }
}

#[cfg(test)]
fn sample_and_publish_material(
    animation: &mut MaterialAnimation,
    seconds: f64,
    frame: HostFrame,
    original_visible: bool,
    admitted: bool,
    publish: impl FnOnce(MaterialSample),
) -> bool {
    let (visible, sample) = sample_material_with_fade(
        animation,
        seconds,
        frame,
        original_visible,
        admitted,
        None,
    );
    if admitted {
        publish(sample);
    }
    visible
}

fn sample_material_with_fade(
    animation: &mut MaterialAnimation,
    seconds: f64,
    frame: HostFrame,
    original_visible: bool,
    admitted: bool,
    fade: Option<f32>,
) -> (bool, MaterialSample) {
    let alpha = animation.sample_alpha(seconds, frame);
    let visible = original_visible && alpha * fade.unwrap_or(1.) > 0. && admitted;
    let mut sample = animation.sample_after_alpha(seconds, frame, visible, false);
    if let Some(fade) = fade {
        // Keep MatAnim.current authored. Source apply_render_fade folds it into
        // this frame's tag, even though the captured start tag also contained it.
        sample.alpha = crate::source_auras::quantized_alpha(sample.alpha * fade);
    }
    (visible, sample)
}

struct GlobalJoint {
    node: NodeHandle,
    bind: Vec3,
    source: GlobalSeqBone,
}
pub(crate) struct GlobalChannels {
    joints: Vec<GlobalJoint>,
    clock: SharedSceneClock,
    attached: f64,
    admission: Option<InstanceAdmission>,
}
impl SceneLogic for GlobalChannels {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        if self.admission.as_ref().is_some_and(|a| !a.pose_admitted()) {
            return Ok(());
        }
        self.apply(context);
        Ok(())
    }
}
impl GlobalChannels {
    pub(crate) fn install(self, scene: &mut Scene, root: NodeHandle) -> Result<()> {
        let mut metadata = BehaviorMetadata::new(format!("menilla-global-sequences-{root:?}"));
        metadata.owner = BehaviorOwner::Node(root);
        metadata.phase = BehaviorPhase::AfterAnimation;
        scene.add_behavior(metadata, self)?;
        Ok(())
    }
    pub(crate) fn apply(&self, context: &mut BehaviorContext<'_>) {
        let seconds = self.clock.get() - self.attached;
        let basis = Quat::from_mat3(&Mat3::from_cols(-Vec3::Z, -Vec3::X, Vec3::Y));
        for joint in &self.joints {
            context.edit_transform(joint.node, |local| {
                if let Some(channel) = joint
                    .source
                    .translation
                    .as_ref()
                    .filter(|c| !c.keys.is_empty())
                {
                    local.position =
                        joint.bind + crate::wow_to_myth(sample_vec(channel, seconds).to_array());
                }
                if let Some(channel) = joint
                    .source
                    .rotation
                    .as_ref()
                    .filter(|c| !c.keys.is_empty())
                {
                    local.rotation = basis * sample_quat(channel, seconds) * basis.inverse();
                }
                if let Some(channel) = joint.source.scale.as_ref().filter(|c| !c.keys.is_empty()) {
                    let value = sample_vec(channel, seconds);
                    local.scale = Vec3::new(value.y, value.z, value.x);
                }
            });
        }
    }
}

// Source global-sequence clock: f64 age, period quantized to seconds as f32, then modulo.
fn global_time(period: u32, seconds: f64) -> f32 {
    (seconds % f64::from((period as f32 / 1000.).max(1e-3))) as f32
}
fn bracket<const N: usize>(
    channel: &GlobalSeqChannel<[f32; N]>,
    seconds: f64,
) -> ([f32; N], [f32; N], f32) {
    let time = global_time(channel.period_ms, seconds);
    if channel.keys.len() == 1 || time <= channel.keys[0].0 as f32 / 1000. {
        return (channel.keys[0].1, channel.keys[0].1, 0.);
    }
    let end = channel
        .keys
        .partition_point(|(t, _)| *t as f32 / 1000. <= time);
    if end >= channel.keys.len() {
        let value = channel.keys[channel.keys.len() - 1].1;
        return (value, value, 0.);
    }
    let (a, b) = (&channel.keys[end - 1], &channel.keys[end]);
    (
        a.1,
        b.1,
        ((time - a.0 as f32 / 1000.) / (b.0 as f32 / 1000. - a.0 as f32 / 1000.).max(1e-8))
            .clamp(0., 1.),
    )
}
fn sample_vec(channel: &GlobalSeqChannel<[f32; 3]>, seconds: f64) -> Vec3 {
    let (a, b, t) = bracket(channel, seconds);
    Vec3::from_array(a).lerp(Vec3::from_array(b), t)
}
fn sample_quat(channel: &GlobalSeqChannel<[f32; 4]>, seconds: f64) -> Quat {
    let (a, b, t) = bracket(channel, seconds);
    let unit = |q| {
        let q = Quat::from_array(q);
        if q.length_squared() > 1e-10 {
            q.normalize()
        } else {
            Quat::IDENTITY
        }
    };
    unit(a).slerp(unit(b), t).normalize()
}

#[cfg(test)]
#[path = "model_runtime_admission_tests.rs"]
mod admission_tests;
