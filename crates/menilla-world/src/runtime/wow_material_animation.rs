//! Per-instance Myth material bindings for the pinned material-clock adapter.
//!
//! Publication still determines which batches have a complete source shader.
//! This registry never upgrades a compatibility material or guesses its source
//! host. Its caller supplies immutable batch descriptors and explicit clocks.
//! Keep the registry while its root is alive, and drop it after root removal;
//! alternatively `detach` restores the original handles before releasing them.

use anyhow::{ensure, Result};
use benilla_formats::RenderSubmesh;
use menilla_assets::{
    material_animation::{HostFrame, MaterialAnimation, ModelAnimationKind},
    model_material::{AlphaLane, MaterialContext, ModelMaterialContract},
    surface_material::WowSurfaceMaterial,
};
use myth::assets::{AssetServer, AssetStorage, MaterialHandle};
use myth::math::{Vec3, Vec4};
use myth::prelude::{NodeHandle, Scene, SceneLogic};
use myth::resources::{AlphaMode, Input, Material, RenderableMaterialTrait};
use myth::scene::{BehaviorMetadata, BehaviorOwner, BehaviorPhase};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, Weak},
};
mod cache;

/// Explicit presentation clock, advanced by its owning world or preview. Hidden
/// previews do not advance it; alpha global-sequence attach still uses f64.
#[derive(Clone, Default)]
pub struct SceneClock(
    Arc<Mutex<f64>>,
    bool,
    Option<menilla_assets::SharedSceneClock>,
);
impl SceneClock {
    /// Off-world scenes supply their own f64 SceneClock. World UV/tint instead
    /// retain source Time's f32-derived global clock; alpha stays f64 in both.
    pub fn local() -> Self {
        Self(Arc::default(), true, None)
    }
    pub fn from_shared(clock: menilla_assets::SharedSceneClock) -> Self {
        Self(Arc::default(), false, Some(clock))
    }
    pub fn advance(&self, dt: f32) {
        *self.0.lock().expect("material clock poisoned") += f64::from(dt);
    }
    pub fn now(&self) -> f64 {
        self.2.as_ref().map_or_else(
            || *self.0.lock().expect("material clock poisoned"),
            |clock| clock.get(),
        )
    }
}

/// One source frame is read together; public input handles still update only
/// their own field. Sampling does not need a separate mutex for each channel.
struct MaterialInputs {
    highlight: Vec3,
    camera_fade: f32,
    batch_camera_fade: BTreeMap<usize, f32>,
    aura: Option<(f32, Vec3)>,
    visibility_inputs: BTreeMap<usize, bool>,
    equipment_visibility: BTreeMap<usize, bool>,
    despawn: Option<DespawnFrame>,
}
impl Default for MaterialInputs {
    fn default() -> Self {
        Self {
            highlight: Vec3::ZERO,
            camera_fade: 1.,
            batch_camera_fade: BTreeMap::new(),
            aura: None,
            visibility_inputs: BTreeMap::new(),
            equipment_visibility: BTreeMap::new(),
            despawn: None,
        }
    }
}

#[derive(Clone)]
struct DespawnFrame {
    started: f64,
    from: BTreeMap<usize, f32>,
}
/// Pinned model_fade::teardown_fade_alpha: startAlpha scales the smoothstep
/// input, rather than scaling its output or using the appear ramp's cubic.
pub fn teardown_fade_alpha(start_alpha: f32, fraction: f32) -> f32 {
    menilla_assets::source_teardown_fade_alpha(start_alpha, fraction)
}
pub struct DespawnInputs {
    started: f64,
    pub(crate) nodes: std::collections::BTreeSet<NodeHandle>,
}
impl DespawnInputs {
    /// Root ModelAlpha is the separate source parent multiplier for effects.
    pub fn model_alpha(&self, now: f64) -> f32 {
        teardown_fade_alpha(1., ((now - self.started) / 2.) as f32)
    }
}
/// Arm only actual already published FadeMaterials parts at/under this body.
/// Missing or sub-0.01 parts invent no fade; None means immediate source unlink.
pub fn arm_despawn(scene: &mut Scene, root: NodeHandle, now: f64) -> Option<DespawnInputs> {
    arm_despawn_batch(scene, &[root], now)?.pop()
}

/// Capture both material-owner types once for a batch of retiring roots. A
/// no-fade or overlapping root keeps the caller on the ordered per-actor path:
/// immediate unlink can remove other owners and must happen before later reads.
pub(crate) fn arm_despawn_batch(
    scene: &mut Scene,
    roots: &[NodeHandle],
    now: f64,
) -> Option<Vec<DespawnInputs>> {
    let mut owners = HashMap::new();
    let mut pending = Vec::new();
    for (group, &root) in roots.iter().enumerate() {
        pending.push(root);
        while let Some(node) = pending.pop() {
            match owners.entry(node) {
                std::collections::hash_map::Entry::Occupied(owner) => {
                    if *owner.get() != group {
                        return None;
                    }
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(owner) => {
                    owner.insert(group);
                }
            }
            if let Some(node) = scene.node(node) {
                pending.extend_from_slice(node.children());
            }
        }
    }

    let mut groups = vec![std::collections::BTreeSet::new(); roots.len()];
    let source = menilla_assets::prepare_source_despawns(scene, &mut groups, now, |root| {
        owners.get(&root).copied()
    });
    let mut legacy = Vec::new();
    for behavior in scene.behavior_instances() {
        let Some(live) = (behavior.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()
        else {
            continue;
        };
        let Some(&group) = owners.get(&live.root) else {
            continue;
        };
        let nodes = &mut groups[group];
        let bound = live.bound.lock().expect("material instance poisoned");
        let Some(store) = bound.store.upgrade() else {
            continue;
        };
        let mut from = BTreeMap::new();
        for batch in &bound.batches {
            let Some(mesh) = scene.mesh(batch.node) else {
                continue;
            };
            let Some(material) = store.get(mesh.material) else {
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            let alpha = surface.instance().w;
            if alpha >= 0.01 {
                from.insert(batch.batch, alpha);
                nodes.insert(batch.node);
            }
        }
        drop(bound);
        if !from.is_empty() {
            legacy.push((live.inputs.clone(), DespawnFrame { started: now, from }));
        }
    }
    if groups.iter().any(|nodes| nodes.is_empty()) {
        return None;
    }
    source.apply(scene);
    for (inputs, fade) in legacy {
        inputs.lock().expect("material frame inputs poisoned").despawn = Some(fade);
    }
    Some(
        groups
            .into_iter()
            .map(|nodes| DespawnInputs {
                started: now,
                nodes,
            })
            .collect(),
    )
}

#[derive(Clone)]
struct LiveMaterials {
    root: NodeHandle,
    bound: Arc<Mutex<InstanceMaterials>>,
    clock: SceneClock,
    sequences: BTreeMap<String, usize>,
    idle: Option<usize>,
    pose: Option<Arc<dyn Fn() -> Option<(usize, f32)> + Send + Sync>>,
    inputs: Arc<Mutex<MaterialInputs>>,
    equipment: Vec<(std::ops::Range<usize>, usize, bool)>,
    animated: bool,
}

/// Install after the source pose behavior, when present. All source model
/// batches are considered, but only already-migrated surfaces can be bound.
pub fn install(
    scene: &mut Scene,
    assets: &AssetServer,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
    clock: &SceneClock,
    kind: ModelAnimationKind,
) -> Result<usize> {
    install_with_lighting(scene, assets, root, model, clock, kind, None)
}

/// Bind a world light domain to instance-owned materials. Shared prefab
/// templates remain reusable by worlds and independent preview views.
pub fn install_with_lighting(
    scene: &mut Scene,
    assets: &AssetServer,
    root: NodeHandle,
    model: &menilla_assets::DecodedModel,
    clock: &SceneClock,
    kind: ModelAnimationKind,
    lights: Option<Arc<menilla_assets::source_light_gpu::SourceLightBindings>>,
) -> Result<usize> {
    super::source_equipment::install(scene, root, model, clock)?;
    menilla_assets::source_order_metadata::install(
        scene,
        root,
        model.meshes.iter(),
        Some(&model.metadata),
    );
    let id = format!("wow-materials-{root:?}");
    if scene.behavior_instances().any(|b| b.metadata().id == id) {
        return Ok(0);
    }
    let sequences: BTreeMap<String, usize> = model.metadata["validation"]["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some((
                row["name"].as_str()?.to_owned(),
                row["sequence_index"].as_u64()? as usize,
            ))
        })
        .collect();
    let idle_name = model.metadata["clips"]["idle"].as_str().unwrap_or("idle");
    let idle = sequences.get(idle_name).copied();
    let has_host = scene.animation_mixers.get(root).is_some()
        || super::source_doodads::model_has_player(model);
    let attachment_ranges: Vec<_> = model.metadata["appearance"]["attachments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, row)| {
            let start = row["mesh_start"].as_u64()? as usize;
            Some((
                start..start + row["mesh_count"].as_u64()? as usize,
                index,
                row["source_equipment_animation"]["flexes"] == true,
            ))
        })
        .collect();
    let now = clock.now() as f32;
    let descriptors = model.meshes.iter().enumerate().map(|(batch, source)| {
        let attachment = attachment_ranges
            .iter()
            .find(|(range, _, _)| range.contains(&batch));
        let attached = attachment.is_some();
        let mut animation = MaterialAnimation::for_model(
            source,
            now,
            if attached {
                ModelAnimationKind::Equipment
            } else {
                kind
            },
            has_host,
            false,
        );
        // Equipment/spawn: only ranged mesh parts follow their prop player;
        // billboard cards and ordinary item alpha remain file-first resting.
        if attachment.is_some_and(|(_, _, flex)| *flex && source.billboard.is_none()) {
            animation.alpha = source
                .alpha_anim
                .clone()
                .map(Arc::new)
                .map(menilla_assets::material_animation::AlphaAnimation::following);
        }
        // Even a constant source surface needs independent light/probe,
        // hover and visibility state. Sharing its prefab material would
        // let one room/actor overwrite another instance's bindings.
        BatchDescriptor::new(batch, source, animation)
    });
    let bound = InstanceMaterials::attach_with_lighting(scene, assets, root, descriptors, lights)?;
    for skipped in &bound.skipped {
        // Existing publisher diagnostics cover compatibility material batches.
        // Missing/duplicate nodes are integration errors and cannot be silent.
        if !skipped.reason.contains("not migrated") {
            eprintln!(
                "material animation batch {}: {}",
                skipped.batch, skipped.reason
            );
        }
    }
    let count = bound.len();
    if count == 0 {
        return Ok(0);
    }
    let pose = super::pose::material_sequence_reader(scene, root)
        .or_else(|| super::source_doodads::material_reader(scene, root));
    let animated = bound.batches.iter().any(|batch| batch.animation.animated());
    let mut metadata = BehaviorMetadata::new(id);
    metadata.owner = BehaviorOwner::Node(root);
    metadata.phase = BehaviorPhase::AfterAnimation;
    scene.add_behavior(
        metadata,
        LiveMaterials {
            root,
            bound: Arc::new(Mutex::new(bound)),
            clock: clock.clone(),
            sequences,
            idle,
            pose,
            inputs: Arc::new(Mutex::new(MaterialInputs {
                equipment_visibility: model.metadata["appearance"]["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|row| row.get("virtual_item").is_some())
                    .flat_map(|row| {
                        let start = row["mesh_start"].as_u64().unwrap_or(0) as usize;
                        let count = row["mesh_count"].as_u64().unwrap_or(0) as usize;
                        (start..start + count).map(|index| (index, false))
                    })
                    .collect(),
                ..Default::default()
            })),
            equipment: attachment_ranges,
            animated,
        },
    )?;
    Ok(count)
}

/// Source interaction feedback for instances whose material handles are owned
/// by this adapter. Returns false so unmigrated meshes can use their own path.
pub fn set_highlight(scene: &Scene, root: NodeHandle, highlight: Vec3) -> bool {
    let id = format!("wow-materials-{root:?}");
    let Some(live) = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())
    else {
        return false;
    };
    live.inputs
        .lock()
        .expect("material frame inputs poisoned")
        .highlight = highlight;
    // Hover feedback is submitted after scene update. Publish immediately for
    // this render, while retaining the value for the next animated sample.
    let bound = live.bound.lock().expect("material instance poisoned");
    if let Some(store) = bound.store.upgrade() {
        for batch in &bound.batches {
            for handle in [batch.steady, batch.fading] {
                if let Some(material) = store.get(handle) {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        surface.set_highlight(highlight.extend(0.0));
                    }
                }
            }
        }
    }
    true
}

/// benilla target/highlight::set_bit: the source shader reads committed scene
/// ambient from its shared header. Walk attachments as well as the body, and
/// publish after the world writers that replace the other per-instance bits.
pub fn set_source_highlight(scene: &Scene, root: NodeHandle, on: bool) -> bool {
    set_source_highlights(scene, &[(root, on)])
}

/// Batch the source reasons through the existing per-instance owners once.
/// Call after room/material publication, which may replace the source tag.
pub fn set_source_highlights(scene: &Scene, roots: &[(NodeHandle, bool)]) -> bool {
    if roots.is_empty() {
        return false;
    }
    const HIGHLIGHT_BIT: u32 = 1 << 31;
    let mut pending = roots.to_vec();
    let mut descendants = std::collections::BTreeMap::new();
    while let Some((node, on)) = pending.pop() {
        // Selection and hover are independent reasons. A wanted descendant
        // wins over an old ancestor's clear regardless of traversal order.
        if descendants.get(&node) == Some(&true) || (!on && descendants.get(&node) == Some(&false))
        {
            continue;
        }
        descendants.insert(node, on);
        if let Some(view) = scene.node(node) {
            pending.extend(view.children().iter().copied().map(|child| (child, on)));
        }
    }
    let mut handled = menilla_assets::set_source_highlight_nodes(scene, &descendants);
    // One registry walk, rather than a whole-registry lookup for every bone.
    for behavior in scene.behavior_instances() {
        let Some(live) = (behavior.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()
        else {
            continue;
        };
        let Some(&on) = descendants.get(&live.root) else {
            continue;
        };
        let bound = live.bound.lock().expect("material instance poisoned");
        let Some(store) = bound.store.upgrade() else {
            continue;
        };
        for batch in &bound.batches {
            for handle in [batch.steady, batch.fading] {
                let Some(material) = store.get(handle) else {
                    continue;
                };
                let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                    continue;
                };
                if surface.source_lighting_bindings().is_none() {
                    continue;
                }
                handled = true;
                let tag = surface.source_tag();
                surface.set_source_tag(if on {
                    tag | HIGHLIGHT_BIT
                } else {
                    tag & !HIGHLIGHT_BIT
                });
            }
        }
    }
    handled
}

/// Cached per-owner declarations, composed by the same AfterAnimation writer
/// that samples MatAnim. The world-light tag writer never touches these inputs.
/// Descendant registries include separately rigged gear/eye cards; FX models
/// are separate world roots and keep their own lifetime and tint.
#[derive(Clone)]
pub struct AuraInputs(Vec<Arc<Mutex<MaterialInputs>>>);
impl AuraInputs {
    pub fn publish(&self, alpha: f32, tint: Option<[u8; 3]>) {
        let tint = tint.map_or(Vec3::ONE, |v| {
            Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32) / 255.
        });
        for input in &self.0 {
            input.lock().expect("material frame inputs poisoned").aura = Some((alpha, tint));
        }
    }
}
pub fn aura_inputs(scene: &Scene, root: NodeHandle) -> Option<AuraInputs> {
    let mut pending = vec![root];
    let mut descendants = std::collections::BTreeSet::new();
    while let Some(node) = pending.pop() {
        if !descendants.insert(node) {
            continue;
        }
        if let Some(n) = scene.node(node) {
            pending.extend_from_slice(n.children());
        }
    }
    let inputs = scene
        .behavior_instances()
        .filter_map(|b| {
            let live = (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()?;
            descendants
                .contains(&live.root)
                .then(|| live.inputs.clone())
        })
        .collect::<Vec<_>>();
    (!inputs.is_empty()).then_some(AuraInputs(inputs))
}

#[derive(Clone)]
pub struct EquipmentVisibilityInputs(Arc<Mutex<MaterialInputs>>);
impl EquipmentVisibilityInputs {
    pub fn publish(&self, gates: BTreeMap<usize, bool>) {
        self.0
            .lock()
            .expect("material frame inputs poisoned")
            .equipment_visibility = gates;
    }
}
pub fn equipment_visibility_inputs(
    scene: &Scene,
    root: NodeHandle,
) -> Option<EquipmentVisibilityInputs> {
    scene.behavior_instances().find_map(|behavior| {
        let live = (behavior.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()?;
        (live.root == root).then(|| EquipmentVisibilityInputs(live.inputs.clone()))
    })
}

/// Cached input handle for the existing material visibility writer. Static
/// The camera owns a final per-instance alpha, never the body's visibility
/// authority. Equipment batches share this root publication.
/// Optional camera occlusion for an authored batch, combined with the
/// instance fade before the sole material writer publishes its alpha lane.
pub fn set_batch_camera_fade(scene: &Scene, root: NodeHandle, batch: usize, fade: f32) {
    let id = format!("wow-materials-{root:?}");
    let live = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>());
    if let Some(live) = live {
        live.inputs
            .lock()
            .expect("material frame inputs poisoned")
            .batch_camera_fade
            .insert(batch, fade.clamp(0., 1.));
    }
}

pub fn set_camera_fade(scene: &Scene, root: NodeHandle, fade: f32) {
    let id = format!("wow-materials-{root:?}");
    if let Some(live) = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())
    {
        live.inputs
            .lock()
            .expect("material frame inputs poisoned")
            .camera_fade = fade;
    }
}

/// Cached source owner alpha input for placed hosts; avoids a registry walk per
/// occurrence per frame. Authored MatAnim alpha remains a separate multiplier.
pub struct InstanceFadeInput(Arc<Mutex<MaterialInputs>>);
impl InstanceFadeInput {
    pub fn publish(&self, alpha: f32) {
        self.0
            .lock()
            .expect("material frame inputs poisoned")
            .camera_fade = alpha.clamp(0., 1.);
    }
}
pub fn instance_fade_input(scene: &Scene, root: NodeHandle) -> Option<InstanceFadeInput> {
    let id = format!("wow-materials-{root:?}");
    scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())
        .map(|live| InstanceFadeInput(live.inputs.clone()))
}

/// Cached input handle for the existing material visibility writer. Static
/// geometry binds once, avoiding a scan over every scene behavior every frame.
pub struct VisibilityInputs {
    root: NodeHandle,
    inputs: Arc<Mutex<MaterialInputs>>,
    nodes: Vec<(usize, NodeHandle)>,
    store: Weak<AssetStorage<MaterialHandle, Material>>,
}
pub fn visibility_inputs(scene: &Scene, root: NodeHandle) -> Option<VisibilityInputs> {
    let id = format!("wow-materials-{root:?}");
    let live = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())?;
    let bound = live.bound.lock().expect("material instance poisoned");
    Some(VisibilityInputs {
        root,
        inputs: live.inputs.clone(),
        nodes: bound.batches.iter().map(|b| (b.batch, b.node)).collect(),
        store: bound.store.clone(),
    })
}

/// Cached handles to both alpha variants of an instance. The material behavior
/// owns the clones and releases them with the node; this handle never extends
/// their GPU lifetime or searches every behavior on each light update.
pub struct SourceLightingInputs {
    store: Weak<AssetStorage<MaterialHandle, Material>>,
    handles: Vec<(usize, NodeHandle, [MaterialHandle; 2])>,
    publications: Mutex<Vec<[LightingPublication; 2]>>,
}

#[derive(Default)]
struct LightingPublication {
    lookup: cache::CachedMaterial,
    material: Weak<Material>,
    frame: Option<SourceLightingFrame>,
    revision: Option<u64>,
}

#[derive(Clone, Copy, PartialEq)]
pub struct SourceLightingFrame {
    pub enabled: bool,
    pub origin: Vec3,
    pub anchor: Option<Vec3>,
    pub tag: u32,
    /// None keeps the static material's source family/interior classification.
    pub shade_family: Option<f32>,
    pub interior_prop: Option<bool>,
}

pub fn source_lighting_inputs(scene: &Scene, root: NodeHandle) -> Option<SourceLightingInputs> {
    let id = format!("wow-materials-{root:?}");
    let live = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())?;
    let bound = live.bound.lock().expect("material instance poisoned");
    let handles: Vec<_> = bound
        .batches
        .iter()
        .map(|b| (b.batch, b.node, [b.steady, b.fading]))
        .collect();
    Some(SourceLightingInputs {
        store: bound.store.clone(),
        publications: Mutex::new(
            handles
                .iter()
                .map(|_| std::array::from_fn(|_| LightingPublication::default()))
                .collect(),
        ),
        handles,
    })
}

impl SourceLightingInputs {
    /// `portrait::material_variant(RigUnfogged)`: replace only fog-policy bits
    /// in both source variants. Animation ticks preserve these fixed markers.
    pub fn set_fog_policy(&self, policy: benilla_formats::FogPolicy) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        for &(_, _, handles) in &self.handles {
            for handle in handles {
                let Some(material) = store.get(handle) else {
                    continue;
                };
                let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                    continue;
                };
                let mut modes = surface.modes();
                modes.x = f32::from(menilla_assets::model_material::replace_fog_policy(
                    modes.x as u16,
                    policy,
                ));
                surface.set_modes(modes);
            }
        }
    }

    pub fn publish(&self, frame: SourceLightingFrame) {
        self.publish_each(|_, _| frame);
    }

    /// Authored batch order, retaining the actual mesh leaf and both alpha
    /// variants. WMO flood bits may differ between batches of one prefab.
    pub fn batches(&self) -> impl Iterator<Item = (usize, NodeHandle)> + '_ {
        self.handles.iter().map(|&(batch, node, _)| (batch, node))
    }

    pub fn publish_each(&self, mut frame: impl FnMut(usize, NodeHandle) -> SourceLightingFrame) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        for (index, &(batch, node, handles)) in self.handles.iter().enumerate() {
            let frame = frame(batch, node);
            // Invoke the source sampler before taking this private cache lock.
            let mut publications = self
                .publications
                .lock()
                .expect("source lighting publication poisoned");
            for (handle, published) in handles.into_iter().zip(&mut publications[index]) {
                let Some(material) = published.lookup.resolve(&store, handle) else {
                    published.frame = None;
                    published.revision = None;
                    published.material = Weak::new();
                    continue;
                };
                let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                    continue;
                };
                if surface.source_lighting_bindings().is_none() {
                    continue;
                }
                if published.frame == Some(frame)
                    && published.material.as_ptr() == Arc::as_ptr(&material)
                    && published.revision.is_some()
                    && published.revision == material.publication_gate().idle_revision()
                {
                    continue;
                }
                published.frame = None;
                published.revision = None;
                published.material = Weak::new();
                if !frame.matches(surface) {
                    let mut uniforms = surface.uniforms_mut();
                    uniforms.source_enabled = u32::from(frame.enabled);
                    uniforms.source_origin = frame.origin.extend(0.);
                    uniforms.source_anchor = frame.anchor.map_or(Vec4::ZERO, |v| v.extend(1.));
                    uniforms.source_tag = frame.tag;
                    if let Some(family) = frame.shade_family {
                        uniforms.sun_scale.x = family;
                    }
                    if let Some(interior) = frame.interior_prop {
                        if uniforms.model_flags.x < 0.5 {
                            uniforms.model_flags.z = if interior { 1. } else { 0. };
                        }
                    }
                }
                // Another writer may run after the update above. Only an exact
                // matching read under the publication gate can authorize reuse.
                let publication = material.publication_gate().read();
                if frame.matches(surface) {
                    published.frame = Some(frame);
                    published.material = Arc::downgrade(&material);
                    published.revision = Some(publication.revision());
                }
            }
        }
    }
}
impl SourceLightingFrame {
    fn matches(self, surface: &WowSurfaceMaterial) -> bool {
        let uniforms = surface.uniforms();
        !(uniforms.source_enabled != u32::from(self.enabled)
            || uniforms.source_origin != self.origin.extend(0.)
            || uniforms.source_anchor != self.anchor.map_or(Vec4::ZERO, |v| v.extend(1.))
            || uniforms.source_tag != self.tag
            || self
                .shade_family
                .is_some_and(|family| uniforms.sun_scale.x != family)
            || self.interior_prop.is_some_and(|interior| {
                uniforms.model_flags.x < 0.5
                    && uniforms.model_flags.z != if interior { 1. } else { 0. }
            }))
    }
}
impl VisibilityInputs {
    /// Publish before material alpha. Empty input clears a departed world's PVS
    /// gate. The current alpha is composed immediately, so scene-update ordering
    /// cannot resurrect a hidden room or reset an alpha-hidden mesh for a frame.
    pub fn publish(&self, scene: &mut Scene, inputs: &BTreeMap<usize, bool>) {
        self.inputs
            .lock()
            .expect("material frame inputs poisoned")
            .visibility_inputs
            .clone_from(inputs);
        let owner_visible = scene.node(self.root).is_some_and(|node| node.visible);
        let Some(store) = self.store.upgrade() else {
            return;
        };
        for &(batch, node) in &self.nodes {
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let Some(material) = store.get(mesh.material) else {
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            let visible = owner_visible
                && inputs.get(&batch).copied().unwrap_or(true)
                && surface.instance().w > 0.0;
            if scene.node(node).is_some_and(|n| n.visible != visible) {
                scene.edit_node(node).set_visible(visible);
            }
        }
    }
}

/// Mixed models still have compatibility batches. Only skip the hover handle
/// swap for these exact bound nodes; the rest of the root keeps its own path.
pub fn controls_node(scene: &Scene, node: NodeHandle) -> bool {
    scene
        .behavior_instances()
        .filter_map(|behavior| {
            (behavior.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()
        })
        .any(|live| {
            live.bound
                .lock()
                .expect("material instance poisoned")
                .batches
                .iter()
                .any(|batch| batch.node == node)
        })
}

/// Borrow the current material hosts once for one emitter extraction. Sampling
/// remains live; newly installed or replaced hosts are rediscovered next frame.
pub(crate) struct HostSequences<'a> {
    scene: &'a Scene,
    hosts: OnceCell<HashMap<&'a str, Option<&'a LiveMaterials>>>,
}
impl<'a> HostSequences<'a> {
    pub(crate) fn new(scene: &'a Scene) -> Self {
        Self {
            scene,
            hosts: OnceCell::new(),
        }
    }

    pub(crate) fn playing(&self, root: NodeHandle) -> Option<(usize, f32)> {
        let live = self
            .hosts
            .get_or_init(|| {
                let mut hosts = HashMap::new();
                for behavior in self.scene.behavior_instances() {
                    let id = behavior.metadata().id.as_str();
                    if id.starts_with("wow-materials-") {
                        // Preserve find-first, including a first non-material host.
                        hosts.entry(id).or_insert_with(|| {
                            (behavior.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()
                        });
                    }
                }
                hosts
            })
            .get(format!("wow-materials-{root:?}").as_str())
            .copied()
            .flatten()?;
        live.playing(self.scene)
    }
}

impl LiveMaterials {
    fn playing(&self, scene: &Scene) -> Option<(usize, f32)> {
        self.pose.as_ref().and_then(|read| read()).or_else(|| {
            let mixer = scene.animation_mixers.get(self.root)?;
            menilla_assets::material_animation::playing_sequence(
                mixer
                    .actions()
                    .filter(|(_, action)| action.enabled)
                    .filter_map(|(_, action)| {
                        Some(menilla_assets::material_animation::PlayingClip {
                            sequence: *self.sequences.get(&action.clip().name)?,
                            elapsed: action.time,
                            weight: action.weight,
                            is_overlay: false,
                        })
                    }),
                self.idle,
            )
        })
    }
}

impl LiveMaterials {
    fn refresh(&self, scene: &mut Scene) {
        // A source batch without any material track has no consumer of these
        // clocks or sequence readers. Its fade, PVS and actual material fields
        // still pass through the same per-batch publication below.
        let (playing, now) = if self.animated {
            (self.playing(scene), self.clock.now())
        } else {
            (None, 0.0)
        };
        let inputs = self.inputs.lock().expect("material frame inputs poisoned");
        let highlight = inputs.highlight;
        let aura = inputs.aura;
        let fade = inputs.camera_fade * aura.map_or(1.0, |(alpha, _)| alpha);
        let visible = scene.node(self.root).is_some_and(|node| node.visible)
            && aura.is_none_or(|(alpha, _)| alpha > 0.);
        let despawn = inputs.despawn.as_ref();
        let equipment: Vec<_> = self
            .equipment
            .iter()
            .filter(|_| self.animated)
            .map(|(range, index, flex)| {
                (
                    range,
                    *flex,
                    super::source_equipment::sequence(scene, self.root, *index),
                )
            })
            .collect();
        self.bound
            .lock()
            .expect("material instance poisoned")
            .tick(scene, now, |batch| BatchFrame {
                host: HostFrame {
                    playing: equipment
                        .iter()
                        .find(|(range, _, _)| range.contains(&batch))
                        .map_or(
                            playing,
                            |(_, flex, sequence)| if *flex { *sequence } else { None },
                        ),
                    scene_seconds: self.clock.1.then_some(now),
                },
                highlight,
                fade: despawn
                    .and_then(|d| {
                        d.from.get(&batch).map(|&from| {
                            teardown_fade_alpha(from, ((self.clock.now() - d.started) / 2.) as f32)
                        })
                    })
                    .unwrap_or_else(|| {
                        fade * inputs.batch_camera_fade.get(&batch).copied().unwrap_or(1.)
                    }),
                instance_tint: aura.map_or(Vec3::ONE, |(_, rgb)| rgb),
                quantize_alpha: aura.is_some(),
                render_fade: despawn.is_some_and(|fade| fade.from.contains_key(&batch)),
                visible: visible
                    && inputs
                        .visibility_inputs
                        .get(&batch)
                        .copied()
                        .unwrap_or(true)
                    && inputs
                        .equipment_visibility
                        .get(&batch)
                        .copied()
                        .unwrap_or(true),
                ..Default::default()
            });
    }
}
impl SceneLogic for LiveMaterials {
    fn update(&mut self, scene: &mut Scene, _: &Input, _dt: f32) {
        self.refresh(scene)
    }
}
/// A source prop arm arrives after body animation and before missile drain.
/// Resample its material at that same clock without advancing scene time.
pub fn refresh_after_equipment(scene: &mut Scene, root: NodeHandle) {
    let id = format!("wow-materials-{root:?}");
    let live = scene
        .behavior_instances()
        .find(|b| b.metadata().id == id)
        .and_then(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())
        .cloned();
    if let Some(live) = live {
        live.refresh(scene);
    }
}

/// Built from the decoded batch by the model owner. Equipment ranges can use
/// `AlphaAnimation::resting`; body meshes use the body's original sequence.
/// Requiring this descriptor prevents silently sampling every mesh on the hero.
pub struct BatchDescriptor {
    pub batch: usize,
    pub steady: ModelMaterialContract,
    pub fading: ModelMaterialContract,
    pub animation: MaterialAnimation,
}

impl BatchDescriptor {
    fn new(batch: usize, source: &RenderSubmesh, animation: MaterialAnimation) -> Self {
        let context = MaterialContext {
            batch_order: batch.min(u16::MAX as usize) as u16,
            ..Default::default()
        };
        let steady = ModelMaterialContract::from_mesh(source, context);
        Self {
            batch,
            steady,
            fading: if menilla_assets::model_material::is_own_twin(source) { steady } else { ModelMaterialContract::from_mesh(
                source,
                MaterialContext {
                    fade_variant: true,
                    ..context
                },
            ) },
            animation,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BatchFrame {
    pub host: HostFrame,
    /// The visibility authority's alpha before the material-alpha factor.
    pub fade: f32,
    pub instance_tint: Vec3,
    pub highlight: Vec3,
    /// The parent's and other visibility authorities' decision, excluding this
    /// registry's previous material-alpha cull. Hidden alpha must keep sampling.
    pub visible: bool,
    pub capture_frozen: bool,
    pub quantize_alpha: bool,
    /// Actual RenderFade owner activity; authored alpha alone is not a request.
    pub render_fade: bool,
}

impl Default for BatchFrame {
    fn default() -> Self {
        Self {
            host: HostFrame::default(),
            fade: 1.0,
            instance_tint: Vec3::ONE,
            highlight: Vec3::ZERO,
            visible: true,
            capture_frozen: false,
            quantize_alpha: false,
            render_fade: false,
        }
    }
}

#[derive(Debug)]
pub struct SkippedBatch {
    pub batch: usize,
    pub reason: &'static str,
}

struct BoundBatch {
    batch: usize,
    node: NodeHandle,
    original: MaterialHandle,
    steady: MaterialHandle,
    fading: MaterialHandle,
    original_visible: bool,
    animation: MaterialAnimation,
    stage1_uv_set: f32,
    material_cache: cache::CachedMaterial,
    published_animation: Option<PublishedAnimation>,
}

#[derive(Clone, Copy, PartialEq)]
struct AnimationUniforms {
    uv_offset: Vec4,
    uv_affine: Vec4,
    stage1_uv_offset: Vec4,
    stage1_uv_affine: Vec4,
    tint: Vec3,
    instance: Vec4,
    highlight: Vec4,
}

impl AnimationUniforms {
    fn matches(self, surface: &WowSurfaceMaterial) -> bool {
        let uniforms = surface.uniforms();
        uniforms.uv_offset == self.uv_offset
            && uniforms.uv_affine == self.uv_affine
            && uniforms.stage1_uv_offset == self.stage1_uv_offset
            && uniforms.stage1_uv_affine == self.stage1_uv_affine
            && uniforms.tint.truncate() == self.tint
            && uniforms.instance == self.instance
            && uniforms.highlight == self.highlight
    }

    fn write(self, surface: &WowSurfaceMaterial) {
        let mut uniforms = surface.uniforms_mut();
        uniforms.uv_offset = self.uv_offset;
        uniforms.uv_affine = self.uv_affine;
        uniforms.stage1_uv_offset = self.stage1_uv_offset;
        uniforms.stage1_uv_affine = self.stage1_uv_affine;
        uniforms.tint.x = self.tint.x;
        uniforms.tint.y = self.tint.y;
        uniforms.tint.z = self.tint.z;
        uniforms.instance = self.instance;
        uniforms.highlight = self.highlight;
    }
}

struct PublishedAnimation {
    material: Weak<Material>,
    revision: u64,
    uniforms: AnimationUniforms,
}

/// The only mutated materials are independently cloned handles belonging to
/// this instance. A second actor or portrait never sees these writes.
pub struct InstanceMaterials {
    root: NodeHandle,
    store: Weak<AssetStorage<MaterialHandle, Material>>,
    batches: Vec<BoundBatch>,
    pub skipped: Vec<SkippedBatch>,
}

impl InstanceMaterials {
    pub fn attach(
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        descriptors: impl IntoIterator<Item = BatchDescriptor>,
    ) -> Result<Self> {
        Self::attach_with_lighting(scene, assets, root, descriptors, None)
    }

    pub fn attach_with_lighting(
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        descriptors: impl IntoIterator<Item = BatchDescriptor>,
        lights: Option<Arc<menilla_assets::source_light_gpu::SourceLightBindings>>,
    ) -> Result<Self> {
        ensure!(
            scene.node(root).is_some(),
            "material-animation root missing"
        );
        let mut nodes = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
                if scene.mesh(node).is_some() {
                    if let Some(batch) = crate::runtime::source_batch_index(scene, node) {
                        nodes.push((batch, node));
                    }
                }
            }
        }
        let mut result = Self {
            root,
            store: Arc::downgrade(&assets.materials),
            batches: Vec::new(),
            skipped: Vec::new(),
        };
        for descriptor in descriptors {
            let batch = descriptor.batch;
            let mut skip = |reason| result.skipped.push(SkippedBatch { batch, reason });
            let Some((_, node)) = nodes.iter().find(|(index, _)| *index == batch).copied() else {
                skip("source batch has no instantiated mesh");
                continue;
            };
            if result.batches.iter().any(|bound| bound.node == node) {
                skip("duplicate instance batch descriptor");
                continue;
            }
            let original = scene.mesh(node).expect("resolved mesh").material;
            let Some(material) = assets.materials.get(original) else {
                skip("published material is unavailable");
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                skip("batch has not migrated to the source surface shader");
                continue;
            };
            let instance = lights.as_ref().map_or_else(
                || surface.clone(),
                |lights| surface.clone().with_source_lighting(lights.clone()),
            );
            let steady = instance.clone();
            let fading = instance;
            apply_contract(&steady, descriptor.steady);
            let steady = assets.materials.add(Material::new_custom(steady));
            let fading = if descriptor.steady == descriptor.fading { steady } else {
                apply_contract(&fading, descriptor.fading);
                assets.materials.add(Material::new_custom(fading))
            };
            let original_visible = scene.node(node).expect("resolved mesh node").visible;
            scene.mesh_mut(node).expect("resolved mesh").material = steady;
            result.batches.push(BoundBatch {
                batch,
                node,
                original,
                steady,
                fading,
                original_visible,
                animation: descriptor.animation,
                stage1_uv_set: descriptor.steady.uniforms.stage1[3],
                material_cache: Default::default(),
                published_animation: None,
            });
        }
        Ok(result)
    }

    pub fn len(&self) -> usize {
        self.batches.len()
    }

    /// Run after the base pose has sampled, before scene publication. The frame
    /// resolver can use ActorPoseHandle::material_sequence for the body, own
    /// clocks for FX, and no body sequence for equipment. No new clock is made.
    pub fn tick(
        &mut self,
        scene: &mut Scene,
        world_seconds: f64,
        mut frame: impl FnMut(usize) -> BatchFrame,
    ) {
        if scene.node(self.root).is_none() {
            return;
        }
        let Some(store) = self.store.upgrade() else {
            return;
        };
        for batch in &mut self.batches {
            let Some(mesh) = scene.mesh(batch.node) else {
                continue;
            };
            let current_material = mesh.material;
            let frame = frame(batch.batch);
            // Source orders alpha before visibility and UV/tint after it.
            let alpha = batch
                .animation
                .alpha
                .as_mut()
                .map_or(1.0, |a| a.sample(world_seconds, frame.host));
            let fade = frame.fade * alpha;
            let visible = frame.visible && fade > 0.0;
            let sample =
                batch
                    .animation
                    .sample(world_seconds, frame.host, visible, frame.capture_frozen);
            let chosen = if frame.fade < 1.0 || (frame.render_fade && fade < 1.0) {
                batch.fading
            } else {
                batch.steady
            };
            let Some(material) = batch.material_cache.resolve(&store, chosen) else {
                batch.published_animation = None;
                continue;
            };
            let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
                continue;
            };
            let uv_offset = Vec4::new(sample.uv_offset[0], sample.uv_offset[1], 0.0, 0.0);
            let uv_affine = Vec4::from_array(sample.uv_affine);
            let stage1_uv_offset = Vec4::new(
                sample.stage1_uv_offset[0],
                sample.stage1_uv_offset[1],
                batch.stage1_uv_set,
                0.0,
            );
            let stage1_uv_affine = Vec4::from_array(sample.stage1_uv_affine);
            let shader_alpha = if frame.quantize_alpha {
                menilla_assets::source_auras::quantized_alpha(fade)
            } else {
                fade
            };
            let instance = frame.instance_tint.extend(shader_alpha);
            let highlight = frame.highlight.extend(0.0);
            let uniforms = AnimationUniforms {
                uv_offset,
                uv_affine,
                stage1_uv_offset,
                stage1_uv_affine,
                tint: Vec3::from_array(sample.tint),
                instance,
                highlight,
            };
            let published = batch.published_animation.as_ref().is_some_and(|previous| {
                previous.material.as_ptr() == Arc::as_ptr(&material)
                    && previous.uniforms == uniforms
                    && surface.publication_gate().idle_revision() == Some(previous.revision)
            });
            if !published {
                if !uniforms.matches(surface) {
                    uniforms.write(surface);
                }
                // Capture the actual fields and stamp while writers are excluded.
                // An intervening highlight/UV writer must never bless stale values.
                let publication = surface.publication_gate().read();
                batch.published_animation = uniforms.matches(surface).then(|| PublishedAnimation {
                    material: Arc::downgrade(&material),
                    revision: publication.revision(),
                    uniforms,
                });
            }
            if current_material != chosen {
                scene.mesh_mut(batch.node).expect("checked mesh").material = chosen;
            }
            scene.edit_node(batch.node).set_visible(visible);
        }
    }

    /// Use when keeping the nodes but releasing the adapter. Normal destruction
    /// removes the root first, then drops the registry and its two clone handles.
    pub fn detach(mut self, scene: &mut Scene) {
        for batch in &self.batches {
            if let Some(mesh) = scene.mesh_mut(batch.node) {
                if mesh.material == batch.steady || mesh.material == batch.fading {
                    mesh.material = batch.original;
                }
            }
            if scene.node(batch.node).is_some() {
                scene
                    .edit_node(batch.node)
                    .set_visible(batch.original_visible);
            }
        }
        self.release();
    }

    fn release(&mut self) {
        if let Some(store) = self.store.upgrade() {
            for batch in self.batches.drain(..) {
                store.remove(batch.steady);
                if batch.fading != batch.steady { store.remove(batch.fading); }
            }
        }
    }
}

impl Drop for InstanceMaterials {
    fn drop(&mut self) {
        self.release();
    }
}

fn apply_contract(material: &WowSurfaceMaterial, contract: ModelMaterialContract) {
    let source = contract.uniforms;
    material.set_modes(Vec4::new(
        source.clutter_fade[2],
        source.stage1[0],
        source.stage1[1],
        source.stage1[2],
    ));
    material.set_alpha_test(contract.alpha_reference.unwrap_or(0.0));
    let mut settings = material.settings_mut();
    settings.alpha_mode = match contract.alpha_lane {
        AlphaLane::Opaque => AlphaMode::Opaque,
        AlphaLane::Mask => AlphaMode::Mask,
        AlphaLane::Blend => AlphaMode::Blend,
    };
    settings.blend_state = contract.blend.gpu_state();
    settings.depth_test = contract.depth_test;
    settings.depth_write = contract.depth_write;
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{AlphaAnim, AlphaSeq, KeyAnim};
    use myth::resources::{Geometry, Mesh};

    #[test]
    fn source_despawn_arms_actual_published_parts_and_owns_the_existing_material_writer() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = RenderSubmesh::default();
        let original =
            assets
                .materials
                .add(Material::new_custom(WowSurfaceMaterial::from_contract(
                    &ModelMaterialContract::from_mesh(&source, Default::default()),
                )));
        let root = scene.create_node();
        let mesh = node(&mut scene, &assets, original);
        scene.attach(mesh, root);
        let clock = SceneClock::default();
        install(
            &mut scene,
            &assets,
            root,
            &menilla_assets::DecodedModel {
                source_rig: None,
                source_info: None,
                meshes: vec![source],
                textures: Default::default(),
                bones: vec![],
                clips: vec![],
                metadata: serde_json::json!({}),
            },
            &clock,
            ModelAnimationKind::Unit,
        )
        .unwrap();
        set_camera_fade(&scene, root, 0.5);
        scene.update(&Input::default(), 0.);
        let instance_alpha = |scene: &Scene| {
            assets
                .materials
                .get(scene.mesh(mesh).unwrap().material)
                .unwrap()
                .as_custom::<WowSurfaceMaterial>()
                .unwrap()
                .instance()
                .w
        };
        assert_eq!(instance_alpha(&scene), 0.5);
        let empty = scene.create_node();
        assert!(arm_despawn_batch(&mut scene, &[root, empty], 0.).is_none());
        assert!(arm_despawn_batch(&mut scene, &[root, mesh], 0.).is_none());
        for entry in scene.behavior_instances() {
            if let Some(live) = (entry.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>()
            {
                assert!(
                    live.inputs.lock().unwrap().despawn.is_none(),
                    "fallback must not leave the root partially armed",
                );
            }
        }
        scene.remove_node(empty);
        let armed = arm_despawn(&mut scene, root, 0.).unwrap();
        assert!(armed.nodes.contains(&mesh));
        scene.update(&Input::default(), 0.);
        assert_eq!(
            instance_alpha(&scene),
            0.5,
            "smoothstep(startAlpha=0.5) is already 0.5"
        );
        clock.advance(1.);
        scene.update(&Input::default(), 0.);
        assert_eq!(
            instance_alpha(&scene),
            0.15625,
            "source smoothstep((1-0.5)*0.5), not a linear fade"
        );
        assert_eq!(
            armed.model_alpha(1.),
            0.5,
            "the parent ModelAlpha is a separate source multiplier"
        );
        let material = assets
            .materials
            .get(scene.mesh(mesh).unwrap().material)
            .unwrap();
        assert_eq!(material.settings().alpha_mode, AlphaMode::Blend);
        clock.advance(1.);
        scene.update(&Input::default(), 0.);
        assert_eq!(instance_alpha(&scene), 0.);
        assert!(!scene.node(mesh).unwrap().visible);
        scene.remove_node(root);
        assert_eq!(
            scene.behavior_instances().len(),
            0,
            "real root destruction drops the material owner"
        );
    }
    #[test]
    fn source_despawn_skips_sub_threshold_parts_instead_of_inventing_a_fade_owner() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = RenderSubmesh::default();
        let original =
            assets
                .materials
                .add(Material::new_custom(WowSurfaceMaterial::from_contract(
                    &ModelMaterialContract::from_mesh(&source, Default::default()),
                )));
        let root = scene.create_node();
        let mesh = node(&mut scene, &assets, original);
        scene.attach(mesh, root);
        install(
            &mut scene,
            &assets,
            root,
            &menilla_assets::DecodedModel {
                source_rig: None,
                source_info: None,
                meshes: vec![source],
                textures: Default::default(),
                bones: vec![],
                clips: vec![],
                metadata: serde_json::json!({}),
            },
            &SceneClock::default(),
            ModelAnimationKind::Unit,
        )
        .unwrap();
        set_camera_fade(&scene, root, 0.009);
        scene.update(&Input::default(), 0.);
        assert!(arm_despawn(&mut scene, root, 0.).is_none());
    }

    fn animated_source() -> Arc<RenderSubmesh> {
        Arc::new(RenderSubmesh {
            emissive: true,
            alpha_anim: AlphaAnim::new(vec![AlphaSeq {
                color: None,
                weight: Some(KeyAnim {
                    period: 1.0,
                    step: false,
                    wrap: false,
                    gseq: false,
                    keys: vec![(0.0, 0.0), (1.0, 1.0)],
                }),
            }]),
            ..Default::default()
        })
    }

    fn descriptor(source: &Arc<RenderSubmesh>) -> BatchDescriptor {
        BatchDescriptor::new(
            0,
            source,
            MaterialAnimation::entity(source, 0.0, false, false),
        )
    }

    fn node(scene: &mut Scene, assets: &AssetServer, material: MaterialHandle) -> NodeHandle {
        let mut mesh = Mesh::new(assets.geometries.add(Geometry::new()), material);
        mesh.name = "native_batch_0".into();
        scene.add_mesh(mesh)
    }

    #[test]
    fn source_light_inputs_reach_both_variants_without_mutating_prefab_or_other_actor() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let mut source = (*animated_source()).clone();
        source.blend = benilla_formats::ModelBlend::Blend;
        source.no_depth_write = true;
        let source = Arc::new(source);
        let publisher = menilla_assets::source_light_gpu::SourceLightPublisher::new();
        let original = assets.materials.add(Material::new_custom(
            WowSurfaceMaterial::from_contract(&ModelMaterialContract::from_mesh(
                &source,
                Default::default(),
            ))
            .with_source_lighting(publisher.bindings()),
        ));
        let decoded = menilla_assets::DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: vec![source.as_ref().clone()],
            textures: Default::default(),
            bones: vec![],
            clips: vec![],
            metadata: serde_json::json!({}),
        };
        let root = node(&mut scene, &assets, original);
        let other = node(&mut scene, &assets, original);
        let clock = SceneClock::default();
        for actor in [root, other] {
            install(
                &mut scene,
                &assets,
                actor,
                &decoded,
                &clock,
                ModelAnimationKind::PlacedDoodad,
            )
            .unwrap();
        }
        let inputs = source_lighting_inputs(&scene, root).unwrap();
        assert_eq!(inputs.handles[0].2[0], inputs.handles[0].2[1],
            "a source own-twin retains one private handle, not duplicate recipes");
        let frame = SourceLightingFrame {
            enabled: true,
            origin: Vec3::new(100., 20., -30.),
            anchor: Some(Vec3::new(101., 22., -27.)),
            tag: (5 << 6) | (1 << 30),
            shade_family: Some(0.75),
            interior_prop: Some(true),
        };
        inputs.publish(frame);
        assert_eq!(inputs.handles.len(), 1);
        // A later target writer may change the same source-tag word. Publishing
        // identical light inputs must still replace its actual changed fields.
        for handle in inputs.handles.iter().flat_map(|(_, _, pair)| *pair) {
            let material = assets.materials.get(handle).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
            surface.set_source_tag(surface.source_tag() | (1 << 31));
            surface.uniforms_mut().source_origin = Vec4::ZERO;
        }
        inputs.publish(frame);
        // An async replacement under the same handle invalidates weak lookup,
        // even while another reader still retains the previous allocation.
        {
            let handle = inputs.handles[0].2[0];
            let previous = assets.materials.get(handle).unwrap();
            let replacement = previous.as_custom::<WowSurfaceMaterial>().unwrap().clone();
            replacement.set_source_tag(7);
            assets
                .materials
                .update(handle, Material::new_custom(replacement))
                .unwrap();
            inputs.publish(frame);
            let current = assets.materials.get(handle).unwrap();
            assert!(!Arc::ptr_eq(&previous, &current));
            assert_eq!(
                current
                    .as_custom::<WowSurfaceMaterial>()
                    .unwrap()
                    .source_tag(),
                frame.tag
            );
        }
        for handle in inputs.handles.iter().flat_map(|(_, _, pair)| *pair) {
            let material = assets.materials.get(handle).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
            assert_eq!(surface.source_tag(), (5 << 6) | (1 << 30));
            assert_eq!(surface.source_origin(), frame.origin.extend(0.));
            assert_eq!(surface.source_anchor(), Vec4::new(101., 22., -27., 1.));
            assert_eq!(surface.sun_scale().x, 0.75);
            assert_eq!(surface.model_flags().z, 1.);
            assert_eq!(
                surface.model_flags().w,
                1.,
                "light update preserves fullbright flag"
            );
        }
        for handle in [original, scene.mesh(other).unwrap().material] {
            let material = assets.materials.get(handle).unwrap();
            assert_eq!(
                material
                    .as_custom::<WowSurfaceMaterial>()
                    .unwrap()
                    .source_tag(),
                0
            );
        }
        clock.advance(0.5);
        scene.update(&Input::default(), 0.);
        let material = assets
            .materials
            .get(scene.mesh(root).unwrap().material)
            .unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.instance().w, 0.5);
        assert_eq!(surface.source_tag(), (5 << 6) | (1 << 30));
        scene.remove_node(root);
        assert!(inputs
            .handles
            .iter()
            .flat_map(|(_, _, pair)| *pair)
            .all(|h| assets.materials.get(h).is_none()));
        // Retaining the cached input does not retain materials or panic after despawn.
        inputs.publish(SourceLightingFrame {
            enabled: false,
            origin: Vec3::ZERO,
            anchor: None,
            tag: 0,
            shade_family: None,
            interior_prop: None,
        });
    }

    #[test]
    fn live_behavior_uses_owner_clock_publishes_hover_immediately_and_drops_owned_handles() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = animated_source();
        let decoded = menilla_assets::DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: vec![source.as_ref().clone()],
            textures: Default::default(),
            bones: Vec::new(),
            clips: Vec::new(),
            metadata: serde_json::json!({}),
        };
        let original =
            assets
                .materials
                .add(Material::new_custom(WowSurfaceMaterial::from_contract(
                    &ModelMaterialContract::from_mesh(&source, Default::default()),
                )));
        let root = scene.add_node(myth::scene::Node::new());
        let mesh = node(&mut scene, &assets, original);
        scene.attach(mesh, root);
        let clock = SceneClock::default();
        assert_eq!(
            install(
                &mut scene,
                &assets,
                root,
                &decoded,
                &clock,
                ModelAnimationKind::PlacedDoodad
            )
            .unwrap(),
            1
        );
        assert!(controls_node(&scene, mesh));
        assert!(!controls_node(&scene, root));
        // A second install cannot create another material owner for the mesh.
        assert_eq!(
            install(
                &mut scene,
                &assets,
                root,
                &decoded,
                &clock,
                ModelAnimationKind::PlacedDoodad
            )
            .unwrap(),
            0
        );
        clock.advance(0.5);
        scene.update(&Input::default(), 0.0);
        let current = scene.mesh(mesh).unwrap().material;
        let material = assets.materials.get(current).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.instance().w, 0.5);
        assert!(set_highlight(&scene, root, Vec3::splat(0.2)));
        assert_eq!(surface.highlight(), Vec3::splat(0.2).extend(0.0));
        scene.update(&Input::default(), 0.0);
        // A different publisher can modify uniforms without changing the
        // pipeline. Repeating this exact animation frame must restore its own
        // UV/alpha fields while preserving the other writer's source tag.
        surface.set_uv_offset(Vec4::ONE);
        surface.set_stage1_uv_offset(Vec4::ONE);
        surface.set_stage1_uv_affine(Vec4::ONE);
        surface.set_instance(Vec4::ZERO);
        surface.set_source_tag(42);
        scene.update(&Input::default(), 0.0);
        assert_eq!(surface.uv_offset(), Vec4::ZERO);
        assert_eq!(surface.stage1_uv_offset(), Vec4::ZERO);
        assert_eq!(surface.stage1_uv_affine(), Vec4::ZERO);
        assert_eq!(surface.instance().w, 0.5);
        assert_eq!(surface.source_tag(), 42);
        assert_eq!(surface.highlight(), Vec3::splat(0.2).extend(0.0));
        // UI passes no dt; the shared owner's explicit clock is authoritative.
        scene.edit_node(root).set_visible(false);
        clock.advance(0.25);
        scene.update(&Input::default(), 0.0);
        assert!(!scene.node(mesh).unwrap().visible);
        assert_eq!(surface.instance().w, 0.75);
        scene.edit_node(root).set_visible(true);
        scene.update(&Input::default(), 0.0);
        assert!(scene.node(mesh).unwrap().visible);
        let visibility = visibility_inputs(&scene, root).unwrap();
        visibility.publish(&mut scene, &BTreeMap::from([(0, false)]));
        assert!(!scene.node(mesh).unwrap().visible, "PVS hides immediately");
        scene.update(&Input::default(), 0.0);
        assert!(
            !scene.node(mesh).unwrap().visible,
            "animation cannot reopen the room"
        );
        visibility.publish(&mut scene, &BTreeMap::new());
        assert!(
            scene.node(mesh).unwrap().visible,
            "missing environment clears the source gate"
        );
        // A frame whose authored material alpha is zero remains hidden even if
        // the room opens, and alpha continues sampling while the room is hidden.
        *clock.0.lock().unwrap() = 0.0;
        scene.update(&Input::default(), 0.0);
        assert!(!scene.node(mesh).unwrap().visible);
        visibility.publish(&mut scene, &BTreeMap::new());
        assert!(
            !scene.node(mesh).unwrap().visible,
            "PVS cannot bypass animated alpha"
        );
        visibility.publish(&mut scene, &BTreeMap::from([(0, false)]));
        clock.advance(0.5);
        scene.update(&Input::default(), 0.0);
        assert!(!scene.node(mesh).unwrap().visible);
        visibility.publish(&mut scene, &BTreeMap::new());
        assert!(
            scene.node(mesh).unwrap().visible,
            "hidden animation advanced before reopen"
        );
        scene.remove_node(root);
        assert_eq!(scene.behavior_instances().len(), 0);
        assert!(assets.materials.get(current).is_none());
        assert!(assets.materials.get(original).is_some());
    }

    #[test]
    fn trackless_materials_still_consume_fade_visibility_and_late_uniform_writes() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = RenderSubmesh::default();
        let original =
            assets
                .materials
                .add(Material::new_custom(WowSurfaceMaterial::from_contract(
                    &ModelMaterialContract::from_mesh(&source, Default::default()),
                )));
        let root = scene.add_node(myth::scene::Node::new());
        let mesh = node(&mut scene, &assets, original);
        scene.attach(mesh, root);
        install(
            &mut scene,
            &assets,
            root,
            &menilla_assets::DecodedModel {
                source_rig: None,
                source_info: None,
                meshes: vec![source],
                textures: Default::default(),
                bones: vec![],
                clips: vec![],
                metadata: serde_json::json!({}),
            },
            &SceneClock::default(),
            ModelAnimationKind::PlacedDoodad,
        )
        .unwrap();
        set_camera_fade(&scene, root, 0.25);
        scene.update(&Input::default(), 0.);
        let material = assets
            .materials
            .get(scene.mesh(mesh).unwrap().material)
            .unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.instance().w, 0.25);
        surface.set_uv_offset(Vec4::ONE);
        surface.set_instance(Vec4::ZERO);
        surface.set_source_tag(42);
        scene.update(&Input::default(), 0.);
        assert_eq!(surface.uv_offset(), Vec4::ZERO);
        assert_eq!(surface.instance().w, 0.25);
        assert_eq!(surface.source_tag(), 42);
        let visibility = visibility_inputs(&scene, root).unwrap();
        visibility.publish(&mut scene, &BTreeMap::from([(0, false)]));
        scene.update(&Input::default(), 0.);
        assert!(!scene.node(mesh).unwrap().visible);
        visibility.publish(&mut scene, &BTreeMap::new());
        assert!(scene.node(mesh).unwrap().visible);
    }

    #[test]
    fn instance_alpha_never_mutates_shared_prefab_or_other_actor_and_hidden_batches_reappear() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = animated_source();
        let original =
            assets
                .materials
                .add(Material::new_custom(WowSurfaceMaterial::from_contract(
                    &ModelMaterialContract::from_mesh(&source, Default::default()),
                )));
        let first = node(&mut scene, &assets, original);
        let second = node(&mut scene, &assets, original);
        let mut a =
            InstanceMaterials::attach(&mut scene, &assets, first, [descriptor(&source)]).unwrap();
        let b =
            InstanceMaterials::attach(&mut scene, &assets, second, [descriptor(&source)]).unwrap();
        assert_eq!(a.len(), 1);
        assert!(a.skipped.is_empty());
        a.tick(&mut scene, 0.5, |_| BatchFrame::default());
        let current = scene.mesh(first).unwrap().material;
        let read_alpha = |handle| {
            assets
                .materials
                .get(handle)
                .unwrap()
                .as_custom::<WowSurfaceMaterial>()
                .unwrap()
                .instance()
                .w
        };
        assert_eq!(read_alpha(current), 0.5);
        assert_eq!(
            assets.materials.get(current).unwrap().settings().alpha_mode,
            AlphaMode::Opaque,
            "authored MatAnim alpha alone does not request a fade twin"
        );
        a.tick(&mut scene, 0.5, |_| BatchFrame { render_fade: true, ..Default::default() });
        assert_eq!(assets.materials.get(scene.mesh(first).unwrap().material).unwrap().settings().alpha_mode,
            AlphaMode::Blend, "an active RenderFade uses composed alpha even at external fade1");
        a.tick(&mut scene, 0.5, |_| BatchFrame::default());
        assert_eq!(read_alpha(original), 1.0);
        assert_eq!(read_alpha(scene.mesh(second).unwrap().material), 1.0);
        a.tick(&mut scene, 0.0, |_| BatchFrame::default());
        assert!(!scene.node(first).unwrap().visible);
        a.tick(&mut scene, 1.0, |_| BatchFrame::default());
        assert!(scene.node(first).unwrap().visible);
        assert_eq!(
            assets
                .materials
                .get(scene.mesh(first).unwrap().material)
                .unwrap()
                .settings()
                .alpha_mode,
            AlphaMode::Opaque
        );
        let a_handles = [a.batches[0].steady, a.batches[0].fading];
        scene.remove_node(first);
        drop(a);
        assert!(a_handles
            .iter()
            .all(|&handle| assets.materials.get(handle).is_none()));
        assert!(assets.materials.get(original).is_some());
        b.detach(&mut scene);
        assert_eq!(scene.mesh(second).unwrap().material, original);
    }

    #[test]
    fn legacy_surface_is_diagnosed_without_changing_its_handle() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let original = assets.materials.add(Material::new_unlit(Vec4::ONE));
        let root = node(&mut scene, &assets, original);
        let bound =
            InstanceMaterials::attach(&mut scene, &assets, root, [descriptor(&animated_source())])
                .unwrap();
        assert_eq!(bound.len(), 0);
        assert_eq!(bound.skipped.len(), 1);
        assert_eq!(bound.skipped[0].batch, 0);
        assert!(bound.skipped[0].reason.contains("not migrated"));
        assert_eq!(scene.mesh(root).unwrap().material, original);
    }
}

/// Immutable publication diagnostics. Observers cannot mutate source clocks or materials.
#[derive(Clone, Copy)]
pub struct MaterialBindingAudit {
    pub batch: usize,
    pub node: NodeHandle,
    pub original: MaterialHandle,
    pub steady: MaterialHandle,
    pub fading: MaterialHandle,
}
pub fn binding_audit(scene: &Scene, root: NodeHandle) -> Vec<MaterialBindingAudit> {
    scene
        .behavior_instances()
        .filter_map(|entry| (entry.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>())
        .find(|live| live.root == root)
        .map(|live| {
            live.bound
                .lock()
                .expect("source material owner poisoned")
                .batches
                .iter()
                .map(|batch| MaterialBindingAudit {
                    batch: batch.batch,
                    node: batch.node,
                    original: batch.original,
                    steady: batch.steady,
                    fading: batch.fading,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Read the actual registered producer and sample a clone at its current clock;
/// never advance the owner or mutate its retained hidden sample/materials.
#[cfg(test)]
pub(crate) fn pending_material_animation(scene: &Scene) -> BTreeMap<NodeHandle, serde_json::Value> {
    let mut result = BTreeMap::new();
    for producer in menilla_assets::material_animation_snapshots(scene) {
        let sample = producer.sample;
        assert_eq!(producer.current_alpha.to_bits(), sample.alpha.to_bits(),
            "the actual CPU alpha state must already match its current source clock/host");
        assert_eq!(scene.mesh(producer.node).unwrap().material, producer.material,
            "snapshot must describe the actual instance material lease");
        result.insert(producer.node, serde_json::json!({"clock":producer.seconds,
            "playing":producer.host.playing,"scene_seconds":producer.host.scene_seconds,
            "enabled":producer.producer_enabled,"deferred":producer.deferred,
            "alpha":sample.alpha,
            "actual_alpha":producer.current_alpha,
            "uv0":sample.uv_offset,"uv0_affine":sample.uv_affine,
            "uv1":sample.stage1_uv_offset,"uv1_affine":sample.stage1_uv_affine,"tint":sample.tint}));
    }
    for entry in scene.behavior_instances() {
        let Some(live) = (entry.logic() as &dyn std::any::Any).downcast_ref::<LiveMaterials>() else { continue; };
        let now = if live.animated { live.clock.now() } else { 0. };
        let playing = if live.animated { live.playing(scene) } else { None };
        let bound = live.bound.lock().expect("source material owner poisoned");
        for batch in &bound.batches {
            let host = HostFrame {
                playing: live.equipment.iter().filter(|_|live.animated).find(|(range,_,_)|range.contains(&batch.batch))
                    .map_or(playing, |(_,index,flex)| if *flex {
                        super::source_equipment::sequence(scene, live.root, *index)
                    } else { None }),
                scene_seconds: live.clock.1.then_some(now),
            };
            let sample = batch.animation.clone().sample(now,host,true,false);
            assert_eq!(batch.animation.current().alpha.to_bits(), sample.alpha.to_bits(),
                "the actual CPU alpha state must already match its current source clock/host");
            assert!(!result.contains_key(&batch.node), "one mesh cannot have two material clock producers");
            result.insert(batch.node, serde_json::json!({"clock":now,"playing":host.playing,"enabled":entry.metadata().enabled,
                "scene_seconds":host.scene_seconds,"deferred":batch.animation.visibility_deferred_channels(),
                "alpha":sample.alpha,
                "actual_alpha":batch.animation.current().alpha,
                "uv0":sample.uv_offset,"uv0_affine":sample.uv_affine,
                "uv1":sample.stage1_uv_offset,"uv1_affine":sample.stage1_uv_affine,"tint":sample.tint}));
        }
    }
    result
}
