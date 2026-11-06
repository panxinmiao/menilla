//! Source instance clocks and channels run after Myth's normal animation, before facing.
use std::{
    collections::HashMap,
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
        playing_sequence, HostFrame, MaterialAnimation, MaterialSample, ModelAnimationKind,
        PlayingClip,
    },
    model::{apply_sample_with_pipeline, PublishedModel},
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

impl PublishedModel {
    /// Rebind only a source character's standing render parts. The behavior and
    /// source channel clocks survive; newly revealed parts acquire a new clock.
    pub(crate) fn rebind_runtime_materials(
        &self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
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
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
            }
            let Some(index) = scene
                .name(node)
                .and_then(|name| name.strip_prefix("batch_"))
                .and_then(|name| name.split('_').next())
                .and_then(|name| name.parse::<usize>().ok())
            else {
                continue;
            };
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let source = self
                .source_batch_shared(index)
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
                        &source,
                        attached as f32,
                        ModelAnimationKind::Unit,
                        true,
                        false,
                    ),
                    true,
                )
            });
            scene.mesh_mut(node).unwrap().material = own;
            host.materials.push((own, source));
            batches.push(BoundMaterial {
                node,
                own,
                animation,
                original_visible,
            });
        }
        let runtime = scene
            .behavior_mut::<InstanceMaterials>(&id)
            .context("standing material owner removed")?;
        let old = std::mem::replace(&mut runtime.batches, batches);
        runtime.host = host;
        for batch in old {
            assets.materials.remove(batch.own);
        }
        crate::source_order_metadata::rebind_ranges(
            scene,
            root,
            self.source_batches(),
            &self.source_order_ranges,
        );
        Ok(())
    }
    /// No alpha, UV or tint channels means no material clock state to advance.
    pub fn has_material_animation(&self) -> bool {
        self.materials.iter().any(|(_, source)| {
            MaterialAnimation::for_model(
                source,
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
        self.attach_runtime_inner(scene, assets, root, camera, clock, kind, None, None, true)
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
            true,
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
            false,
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
            true,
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
        publish_pipeline: bool,
    ) -> Result<()> {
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
        if !self.global_bones.is_empty() {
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
            let mut metadata = BehaviorMetadata::new(format!("menilla-global-sequences-{root:?}"));
            metadata.owner = BehaviorOwner::Node(root);
            metadata.phase = BehaviorPhase::AfterAnimation;
            scene.add_behavior(
                metadata,
                GlobalChannels {
                    joints,
                    clock: clock.clone(),
                    attached,
                    admission: pose_admission.clone(),
                },
            )?;
        }
        let mut host = self.clone();
        host.materials.clear();
        let source: HashMap<_, _> = self.materials.iter().map(|(h, m)| (*h, m)).collect();
        let mut batches = Vec::new();
        for node in nodes {
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let Some(source_mesh) = source.get(&mesh.material) else {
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
            host.materials.push((own, (*source_mesh).clone()));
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
                animation: MaterialAnimation::for_model(
                    source_mesh,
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
        // The world publisher owns constant alpha and visibility for this lane.
        // Keep the disabled node-owned behavior as the exact material lease owner.
        if !publish_pipeline && !self.has_rig && !batches.iter().any(|b| b.animation.animated()) {
            for (batch, (_, source)) in batches.iter().zip(&host.materials) {
                if let Some(material) = assets.materials.get(batch.own) {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        apply_sample_with_pipeline(
                            surface,
                            source,
                            batch.animation.current(),
                            false,
                        );
                    }
                }
            }
            metadata.enabled = false;
        }
        scene.add_behavior(
            metadata,
            InstanceMaterials {
                host,
                assets: assets.clone(),
                root,
                clock,
                batches,
                admission,
                publish_pipeline,
            },
        )?;
        crate::billboard::attach_with_admission(scene, root, camera, pose_admission)?;
        Ok(())
    }
}

struct BoundMaterial {
    node: NodeHandle,
    own: MaterialHandle,
    original_visible: bool,
    animation: MaterialAnimation,
}
struct InstanceMaterials {
    host: PublishedModel,
    assets: AssetServer,
    root: NodeHandle,
    clock: SharedSceneClock,
    batches: Vec<BoundMaterial>,
    admission: Option<InstanceAdmission>,
    publish_pipeline: bool,
}
impl Drop for InstanceMaterials {
    fn drop(&mut self) {
        for batch in &self.batches {
            self.assets.materials.remove(batch.own);
        }
    }
}
impl SceneLogic for InstanceMaterials {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        let seconds = self.clock.get();
        let playing = context
            .scene()
            .animation_mixers
            .get(self.root)
            .map(|mixer| {
                playing_sequence(
                    mixer
                        .actions()
                        .filter(|(_, a)| a.enabled)
                        .filter_map(|(_, action)| {
                            self.host
                                .clips
                                .iter()
                                .find(|c| c.name == action.clip().name)
                                .map(|clip| PlayingClip {
                                    sequence: clip.sequence,
                                    elapsed: action.time,
                                    weight: action.weight,
                                    is_overlay: false,
                                })
                        }),
                    self.host.idle_sequence,
                )
            })
            .unwrap_or_else(|| self.host.idle_sequence.map(|seq| (seq, 0.)));
        let frame = HostFrame {
            playing,
            scene_seconds: Some(seconds),
        };
        let admission = self.admission.as_ref().map(|a| a.0.read());
        for (batch, (_, source)) in self.batches.iter_mut().zip(&self.host.materials) {
            let own = batch.own;
            let admitted = admission
                .as_ref()
                .is_none_or(|states| states.get(&batch.node).copied().unwrap_or(true));
            let visible = sample_and_publish_material(
                &mut batch.animation,
                seconds,
                frame,
                batch.original_visible,
                admitted,
                |sample| {
                    if let Some(material) = self.assets.materials.get(own) {
                        if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                            apply_sample_with_pipeline(
                                surface,
                                source,
                                sample,
                                self.publish_pipeline,
                            );
                        }
                    }
                },
            );
            if context
                .scene()
                .node(batch.node)
                .is_some_and(|node| node.visible != visible)
            {
                context
                    .scene_mut()
                    .edit_node(batch.node)
                    .set_visible(visible);
            }
        }
        Ok(())
    }
}

fn sample_and_publish_material(
    animation: &mut MaterialAnimation,
    seconds: f64,
    frame: HostFrame,
    original_visible: bool,
    admitted: bool,
    publish: impl FnOnce(MaterialSample),
) -> bool {
    let alpha = animation
        .alpha
        .as_mut()
        .map_or(1., |a| a.sample(seconds, frame));
    let visible = original_visible && alpha > 0. && admitted;
    let sample = animation.sample(seconds, frame, visible, false);
    if admitted {
        publish(sample);
    }
    visible
}

struct GlobalJoint {
    node: NodeHandle,
    bind: Vec3,
    source: GlobalSeqBone,
}
struct GlobalChannels {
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
        Ok(())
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
