//! M2/WMO loading keeps benilla's parsers and material state; only publication uses Myth.
use anyhow::{Context, Result, ensure};
use benilla_formats::{Chain, ModelAnimation, RenderSubmesh, Skeleton};
use glam::{Affine3A, Mat3, Quat, Vec3, Vec4};
use myth::{
    prelude::{NodeHandle, Scene, SceneExt},
    animation::{
        AnimationClip, AnimationEvent, InterpolationMode, KeyframeTrack, TargetPath, Track,
        TrackData, TrackMeta,
    },
    assets::{AssetServer, AssetStorage, Prefab, PrefabNode, PrefabSkeleton, SharedPrefab},
    resources::{
        Attribute, ColorSpace, Geometry, GeometryHandle, Image, ImageDimension, ImageHandle,
        Material, MaterialHandle, Mesh, PixelFormat, PrefabHandle, Texture, TextureHandle,
    },
};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use crate::{
    material_animation::{HostFrame, MaterialAnimation},
    model_material::ModelFadeMaterials,
    source_light_gpu::SourceLightBindings,
    surface_material::{WowSurfaceMaterial, WowSurfaceUniformsUniforms as SurfaceUniforms},
};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct UnitDisplayFacts {
    pub display_id: u32,
    pub base_alpha: f32,
    pub footstep_shake: Option<u32>,
    pub death_thud_shake: Option<u32>,
}

impl Default for UnitDisplayFacts {
    fn default() -> Self {
        Self {
            display_id: 0,
            base_alpha: 1.,
            footstep_shake: None,
            death_thud_shake: None,
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelSourceInfo {
    pub batch_groups: Vec<Option<u16>>,
    pub bounds: Option<benilla_formats::M2Bounds>,
    pub markers: Vec<benilla_formats::EventMarker>,
    /// None is legacy/partial preparation; Some(empty) is a known empty table.
    /// Explicit actor preparation fills this beside bounds/markers. Generic
    /// direct publication leaves it unknown rather than parsing unused facts.
    #[serde(default)]
    pub attachments: Option<Arc<[benilla_formats::M2Attachment]>>,
    /// Ordinary-world source exclusions, aligned to every original batch.
    /// None is legacy/partial source data, never a positive static admission.
    /// These facts are transported data, not an instance visibility/proof token.
    #[serde(default)]
    pub form_admission: Option<Arc<[crate::static_gx::FormAdmission]>>,
    /// Full raw ordinary-source classification. Generic/legacy publishers remain false.
    #[serde(default)]
    pub source_static_cell: bool,
    #[serde(default)]
    pub portrait: Option<crate::portrait::Anchors>,
    /// M2 GlobalModelFlags & 3: source pitch/pitch+roll dispatch.
    pub terrain_tilt: u8,
    /// Unit/display data is supplied once beside the decoded source model.
    pub display: Option<UnitDisplayFacts>,
    pub particles: Arc<[benilla_formats::ParticleEmitterDef]>,
    pub ribbons: Arc<[benilla_formats::RibbonEmitterDef]>,
}
impl ModelSourceInfo {
    pub fn from_m2(bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            bounds: Some(benilla_formats::parse_m2_bounds(bytes)?),
            portrait: Some(crate::portrait::Anchors::read(bytes)?),
            markers: benilla_formats::parse_m2_event_markers(bytes)?,
            // Direct PublishedModel publication never consumes this table.
            // Actors opt in while their existing preparation owns source bytes.
            attachments: None,
            form_admission: None,
            source_static_cell: false,
            terrain_tilt: (u32::from_le_bytes(
                bytes
                    .get(0x10..0x14)
                    .context("M2 GlobalModelFlags truncated")?
                    .try_into()?,
            ) & 3) as u8,
            display: None,
            particles: benilla_formats::parse_m2_particle_emitters(bytes)?.into(),
            ribbons: benilla_formats::parse_m2_ribbon_emitters(bytes)?.into(),
            batch_groups: Vec::new(),
        })
    }

    /// Optional raw attachment facts for an actor's retained DecodedModel.
    /// Call only in the existing source preparation, not from a render frame.
    /// Some(empty) is complete; failures stay None for the original FX fallback.
    pub fn prepare_actor_attachments(&mut self, bytes: &[u8]) {
        if self.attachments.is_none() {
            self.attachments = benilla_formats::parse_m2_attachments(bytes)
                .ok()
                .map(Arc::from);
        }
    }
}

/// Cold display facts follow the current display, never the M2 cache key.
/// `CreatureModelAlpha` is the base of the source aura-alpha product.
pub fn set_unit_display_metadata(
    model: &mut crate::DecodedModel,
    creatures: &benilla_formats::CreatureCatalog,
    display_id: u32,
) {
    let source = model
        .source_info
        .get_or_insert_with(|| Arc::new(ModelSourceInfo::default()));
    Arc::make_mut(source).display = Some(UnitDisplayFacts {
        display_id,
        base_alpha: creatures.display_base_alpha(display_id).unwrap_or(1.),
        footstep_shake: creatures.footstep_shake(display_id),
        death_thud_shake: creatures.death_thud_shake(display_id),
    });
}

/// Metadata keeps file sequence identity independently of Myth's clip names.
#[derive(Clone, Debug)]
pub struct ModelClip {
    pub name: String,
    pub anim_id: u16,
    pub sequence: usize,
    pub duration: f32,
    pub looping: bool,
    pub events: Vec<benilla_formats::AnimEvent>,
}

/// The stock customization dials. Equipment and gameplay classes belong to the host.
#[derive(Clone, Copy, Debug)]
pub struct CharacterAppearance {
    pub race: u8,
    pub sex: u8,
    pub skin: u8,
    pub face: u8,
    pub hair_style: u8,
    pub hair_color: u8,
    pub facial_hair: u8,
}
impl Default for CharacterAppearance {
    fn default() -> Self {
        Self {
            race: 1,
            sex: 0,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
        }
    }
}

/// Build a stock body through the current upstream DBC compositor and geoset dispatch.
pub fn load_character_model(
    chain: &mut Chain,
    path: &str,
    assets: &AssetServer,
    look: &CharacterAppearance,
    lights: Option<Arc<SourceLightBindings>>,
) -> Result<PublishedModel> {
    let sections = benilla_formats::CharSections::load(chain)?;
    let geosets = benilla_formats::CharacterGeosets::load(chain)?;
    let body = sections
        .composite_body(
            chain,
            look.race,
            look.sex,
            look.skin,
            look.face,
            look.facial_hair,
            look.hair_style,
            look.hair_color,
            [None; 8],
            None,
            false,
        )?
        .context("character appearance has no base skin row")?;
    let body_key = format!(
        "menilla:body/{}/{}/{}/{}/{}/{}/{}",
        look.race,
        look.sex,
        look.skin,
        look.face,
        look.hair_style,
        look.hair_color,
        look.facial_hair
    );
    let visible = geosets.visible_geosets(
        look.race,
        look.sex,
        look.hair_style,
        look.facial_hair,
        &Default::default(),
    );
    let mut meshes = benilla_formats::load_m2_mesh(chain, path)?;
    meshes.retain(|mesh| visible.contains(&mesh.geoset_id));
    for mesh in &mut meshes {
        match mesh.char_slot {
            Some(benilla_formats::CharSkinSlot::Body) => mesh.texture = Some(body_key.clone()),
            Some(benilla_formats::CharSkinSlot::Hair) => {
                mesh.texture = sections
                    .hair_mesh_texture(look.race, look.sex, look.hair_style, look.hair_color)
                    .map(str::to_owned)
            }
            Some(benilla_formats::CharSkinSlot::SkinExtra) => {
                mesh.texture = sections
                    .skin_extra_texture(look.race, look.sex, look.skin)
                    .map(str::to_owned)
            }
            _ => {}
        }
    }
    let resolved =
        benilla_formats::m2_file_name(path).context("character path has no M2 extension")?;
    let bytes = chain.read(&resolved)?;
    let skeleton = benilla_formats::parse_m2_skeleton(&bytes)?;
    let animations = benilla_formats::parse_m2_animations(&bytes);
    let idle = benilla_formats::parse_m2_playable_animation_lookup(&bytes)?
        .first()
        .map_or(0, |p| p.resolved_id);
    publish_source_model(
        Some(chain),
        path,
        assets,
        &meshes,
        &skeleton,
        &animations.iter().collect::<Vec<_>>(),
        idle,
        true,
        lights,
        &HashMap::from([(body_key, body)]),
        benilla_formats::parse_m2_global_sequence_bones(&bytes),
        ModelSourceInfo::from_m2(&bytes)?,
        None,
    )
}

/// Immutable source mesh and its ordinary world material choices, shared by all instances.
pub struct PublishedModelBatch {
    pub mesh: Arc<RenderSubmesh>,
    pub materials: ModelFadeMaterials,
}

impl PublishedModelBatch {
    pub fn new(mesh: Arc<RenderSubmesh>, index: usize) -> Self {
        let materials = ModelFadeMaterials::for_batch(&mesh, index);
        Self { mesh, materials }
    }
}

/// Retain a publication until its final scene instance has been removed.
#[derive(Clone)]
pub struct PublishedModel {
    /// Source WMO group per original batch; M2 batches have no building group.
    pub batch_groups: Arc<[Option<u16>]>,
    pub handle: PrefabHandle,
    pub clips: Vec<ModelClip>,
    /// A published live pose hierarchy, distinct from the retained raw skeleton.
    /// An elided static placement keeps sequence clocks without skin or bone nodes.
    pub has_rig: bool,
    /// Loader-idle sequence, after the file's PlayableAnimationLookup resolves id 0.
    pub idle_sequence: Option<usize>,
    pub path: String,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub drawable_batches: usize,
    /// Raw WoW-space header/sequence bounds, including on geometry-free effects.
    pub authored_bounds: Option<benilla_formats::M2Bounds>,
    /// Preserved source definitions. The viewer has not connected their simulation/draw yet.
    pub particle_emitters: Arc<[benilla_formats::ParticleEmitterDef]>,
    pub ribbon_emitters: Arc<[benilla_formats::RibbonEmitterDef]>,
    /// Independent worn-model FX owners retain their own source model/attachment records.
    pub equipment_attachments: Arc<[serde_json::Value]>,
    pub(super) materials: Vec<(MaterialHandle, Arc<PublishedModelBatch>)>,
    source_batches: Arc<[Arc<PublishedModelBatch>]>,
    source_prefab: Arc<Prefab>,
    source_prefab_nodes: Arc<[(usize, usize)]>,
    form_admission: Option<Arc<[crate::static_gx::FormAdmission]>>,
    source_pick_envelopes: Arc<[crate::source_pick::PickEnvelope]>,
    source_static_cell: bool,
    source_geometry_epochs: Arc<[(u32,u64,u64,u64,u64)]>,
    pub(super) source_order_ranges: Vec<std::ops::Range<usize>>,
    pub(super) global_bones: Vec<benilla_formats::GlobalSeqBone>,
    pub(super) skeleton: Skeleton,
    // Only cache templates have no lease. Every public publication owns one.
    _lease: Option<Arc<ModelLease>>,
}

/// Call-local exact leaves returned by this publication's prefab factory.
/// Private construction prevents a live scene/name traversal from claiming the
/// original prefab identity. This is consumed into the existing room parts.
pub struct ModelInstanceParts {
    scene: u32,
    root: NodeHandle,
    prefab: PrefabHandle,
    lease: Arc<ModelLease>,
    batches: Vec<(usize, NodeHandle)>,
    logical_meshes: Vec<Mesh>,
    logical_source_root:Option<NodeHandle>,
}
impl ModelInstanceParts {
    pub fn matches(&self, scene: &Scene, root: NodeHandle, model: &PublishedModel) -> bool {
        self.scene == scene.id() && self.root == root && self.prefab == model.handle
            && model._lease.as_ref().is_some_and(|lease| Arc::ptr_eq(lease, &self.lease))
    }
    pub fn batches(&self) -> &[(usize, NodeHandle)] { &self.batches }
    pub fn scene_id(&self) -> u32 { self.scene }
    pub fn logical_mesh(&self, batch: usize) -> Option<&Mesh> {
        self.batches.iter().position(|(index,_)| *index==batch).and_then(|i|self.logical_meshes.get(i))
    }
    pub fn is_logical(&self) -> bool { !self.logical_meshes.is_empty() }
    pub fn logical_source_root(&self)->Option<NodeHandle> {self.logical_source_root}
}

impl PublishedModel {
    pub fn same_publication(&self, other: &Self) -> bool {
        self.handle == other.handle && self._lease.as_ref().zip(other._lease.as_ref())
            .is_some_and(|(a,b)| Arc::ptr_eq(a,b))
    }
    /// Instantiate exact source batches from immutable prefab indices, without
    /// interpreting any other subtree already present in the scene.
    pub fn instantiate_with_parts(&self, scene: &mut Scene, assets: &AssetServer)
        -> Result<(NodeHandle, ModelInstanceParts)>
    {
        let prefab=assets.prefabs.get(self.handle).context("model prefab missing")?;
        let (root,parts)=self.instantiate_from_snapshot(scene,&prefab,true)?;
        Ok((root,parts.context("model exact instance missing")?))
    }
    /// Native runtime preserves legitimate edited/hotreloaded prefabs: unknown
    /// source identity renders through the original factory with no pick proof.
    pub fn instantiate_for_runtime(&self, scene: &mut Scene, assets: &AssetServer)
        -> Result<(NodeHandle,Option<ModelInstanceParts>)>
    {
        let prefab=assets.prefabs.get(self.handle).context("model prefab missing")?;
        self.instantiate_from_snapshot(scene,&prefab,false)
    }
    pub(crate) fn prefab_snapshot_matches(&self, prefab: &SharedPrefab) -> bool {
        Arc::ptr_eq(prefab,&self.source_prefab) && self._lease.is_some()
            && self.source_prefab_nodes.iter().all(|&(batch,node)|
                batch<self.source_batches.len() && prefab.nodes.get(node).is_some_and(|n|n.mesh.is_some()))
    }
    pub(crate) fn instantiate_from_snapshot(&self, scene: &mut Scene, prefab: &SharedPrefab,
        strict: bool) -> Result<(NodeHandle,Option<ModelInstanceParts>)>
    {
        if !self.prefab_snapshot_matches(prefab) {
            ensure!(!strict,"model prefab publication replaced");
            return Ok((scene.instantiate(prefab.as_ref()),None));
        }
        let lease=self._lease.as_ref().unwrap().clone();
        let (root, nodes) = scene.instantiate_with_node_map(prefab.as_ref());
        let batches = self.source_prefab_nodes.iter().map(|&(batch,index)| {
            nodes.get(index).copied().filter(|&node| scene.mesh(node).is_some())
                .map(|node| (batch,node)).context("model instance batch missing")
        }).collect::<Result<Vec<_>>>();
        match batches {
            Ok(batches) => Ok((root, Some(ModelInstanceParts { scene: scene.id(), root, prefab: self.handle, lease, batches, logical_meshes: Vec::new(), logical_source_root:None }))),
            Err(error) => { scene.remove_node(root); Err(error) }
        }
    }
    pub(crate) fn redressed_instance_parts(&self, scene: &Scene, root: NodeHandle, batches: Vec<(usize, NodeHandle)>)
        -> Result<ModelInstanceParts>
    {
        Ok(ModelInstanceParts { scene: scene.id(), root, prefab: self.handle,
            lease: self._lease.as_ref().context("model publication lease missing")?.clone(), batches, logical_meshes: Vec::new(), logical_source_root:None })
    }
    pub fn source_bone_pivot(&self, index: usize) -> Option<Vec3> {
        self.skeleton
            .bones
            .get(index)
            .map(|bone| crate::wow_to_myth(bone.pivot))
    }
    /// Reuse the positively decoded model skeleton/bounds for static source
    /// lights. Only the raw light records still need reading from these bytes.
    pub fn source_light_input(
        &self,
        bytes: &[u8],
    ) -> crate::source_world_lights::StaticM2LightInput {
        crate::source_world_lights::StaticM2LightInput {
            bounds: self.authored_bounds.clone(),
            lights: benilla_formats::parse_m2_lights(bytes)
                .into_iter()
                .map(|def| {
                    let bone_pivot = usize::try_from(def.bone)
                        .ok()
                        .and_then(|i| self.skeleton.bones.get(i))
                        .map_or([0.; 3], |b| b.pivot);
                    crate::source_world_lights::DecodedModelLight { def, bone_pivot }
                })
                .collect(),
        }
    }
    pub fn source_batches(&self) -> impl Iterator<Item = &RenderSubmesh> {
        self.source_batches.iter().map(|batch| batch.mesh.as_ref())
    }
    pub fn source_batch_shared(&self, index: usize) -> Option<Arc<RenderSubmesh>> {
        self.source_batches.get(index).map(|batch| batch.mesh.clone())
    }
    pub fn source_batch(&self, index: usize) -> Option<&RenderSubmesh> {
        self.source_batches.get(index).map(|batch| batch.mesh.as_ref())
    }
    pub fn published_batch(&self, index: usize) -> Option<Arc<PublishedModelBatch>> {
        self.source_batches.get(index).cloned()
    }
    /// Immutable ordinary-source exclusions; instance policy remains separate.
    /// Unknown/partial facts and out-of-range original batch indices return None.
    pub fn source_form_admission(&self, index: usize) -> Option<crate::static_gx::FormAdmission> {
        self.form_admission.as_deref()?.get(index).copied()
    }
    /// Immutable stream-derived admission only; final hits still use the source cast.
    pub fn source_pick_envelope(&self, index: usize) -> Option<&crate::source_pick::PickEnvelope> {
        self.source_pick_envelopes.get(index)
    }
    pub fn set_source_origin(&self, assets: &AssetServer, origin: Vec3) {
        for (handle, _) in &self.materials {
            if let Some(material) = assets.materials.get(*handle) {
                if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                    surface.set_source_origin(origin.extend(0.));
                }
            }
        }
    }

    /// One caller-owned clock per host; separate hosts must clone materials before diverging.
    pub fn material_clocks(&self) -> Vec<MaterialAnimation> {
        self.materials
            .iter()
            .map(|(_, batch)| {
                MaterialAnimation::for_model(
                    &batch.mesh,
                    0.,
                    crate::material_animation::ModelAnimationKind::PlacedDoodad,
                    !self.clips.is_empty(),
                    false,
                )
            })
            .collect()
    }

    pub fn material_clocks_for(
        &self,
        kind: crate::material_animation::ModelAnimationKind,
    ) -> Vec<MaterialAnimation> {
        self.materials
            .iter()
            .map(|(_, batch)| {
                MaterialAnimation::for_model(&batch.mesh, 0., kind, !self.clips.is_empty(), false)
            })
            .collect()
    }

    pub fn update_materials(
        &self,
        assets: &AssetServer,
        clocks: &mut [MaterialAnimation],
        seconds: f64,
        playing: Option<(usize, f32)>,
    ) {
        for ((handle, batch), clock) in self.materials.iter().zip(clocks) {
            let sample = clock.sample(
                seconds,
                HostFrame {
                    playing,
                    scene_seconds: Some(seconds),
                },
                true,
                false,
            );
            if let Some(material) = assets.materials.get(*handle) {
                if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                    apply_sample(surface, &batch.materials.steady, sample);
                }
            }
        }
    }
}

impl std::fmt::Debug for PublishedModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublishedModel")
            .field("handle", &self.handle)
            .field("path", &self.path)
            .finish()
    }
}

/// CPU Worker payloads enter the same raw-track publisher as direct MPQ loads.
pub fn publish_model_scoped_source(
    assets: &AssetServer,
    model: &crate::DecodedModel,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedModel> {
    publish_decoded_model(assets, model, Some(lights))
}
pub fn publish_model_scoped(
    assets: &AssetServer,
    model: &crate::DecodedModel,
) -> Result<PublishedModel> {
    publish_decoded_model(assets, model, None)
}
pub fn publish_appearance(
    assets: &AssetServer,
    appearance: &crate::NativeAppearance,
) -> Result<PublishedModel> {
    publish_decoded_appearance(assets, &appearance.key, &appearance.decoded)
}

/// Share appearance GPU resources across views while their scene leases live.
/// The identity is supplied by the host's appearance/asset snapshot cache.
pub fn publish_decoded_appearance(
    assets: &AssetServer,
    key: &str,
    model: &crate::DecodedModel,
) -> Result<PublishedModel> {
    publish_cached_appearance(assets, key, model, None)
}

/// The same appearance in a separate world or preview light publication domain.
pub fn publish_decoded_appearance_source(
    assets: &AssetServer,
    key: &str,
    model: &crate::DecodedModel,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedModel> {
    publish_cached_appearance(assets, key, model, Some(lights))
}

struct CachedAppearance {
    key: String,
    lease: Weak<ModelLease>,
    lights: Option<Weak<SourceLightBindings>>,
    // CPU descriptors only; this template must never own a GPU resource lease.
    template: PublishedModel,
}

static APPEARANCES: OnceLock<Mutex<Vec<CachedAppearance>>> = OnceLock::new();

fn publish_cached_appearance(
    assets: &AssetServer,
    key: &str,
    model: &crate::DecodedModel,
    lights: Option<Arc<SourceLightBindings>>,
) -> Result<PublishedModel> {
    let cache = APPEARANCES.get_or_init(|| Mutex::new(Vec::new()));
    let domain = lights.as_ref().map(Arc::downgrade);
    {
        let mut cache = cache
            .lock()
            .map_err(|_| anyhow::anyhow!("appearance publication cache poisoned"))?;
        cache.retain(|entry| entry.lease.strong_count() > 0);
        if let Some(published) = cached_appearance(&cache, assets, key, &domain) {
            return Ok(published);
        }
    }
    // Asset publication can run on a scene-free worker. Do not hold the
    // process-wide appearance index while creating its private resources.
    let published = publish_decoded_model(assets, model, lights)?;
    let mut cache = cache
        .lock()
        .map_err(|_| anyhow::anyhow!("appearance publication cache poisoned"))?;
    cache.retain(|entry| entry.lease.strong_count() > 0);
    if let Some(winner) = cached_appearance(&cache, assets, key, &domain) {
        // Another view may have completed the same exact publication while
        // this one was outside the lock. Keep its live lease and discard only
        // our private resources, after releasing the index lock.
        drop(cache);
        drop(published);
        return Ok(winner);
    }
    let mut template = published.clone();
    let lease = template._lease.take().expect("published model lease");
    cache.push(CachedAppearance {
        key: key.to_owned(),
        lease: Arc::downgrade(&lease),
        lights: domain,
        template,
    });
    Ok(published)
}

fn cached_appearance(
    cache: &[CachedAppearance],
    assets: &AssetServer,
    key: &str,
    domain: &Option<Weak<SourceLightBindings>>,
) -> Option<PublishedModel> {
    let prefabs = Arc::downgrade(&assets.prefabs);
    for entry in cache.iter().filter(|entry| entry.key == key) {
        let same_domain = match (&entry.lights, domain) {
            (None, None) => true,
            (Some(a), Some(b)) => a.ptr_eq(b),
            _ => false,
        };
        if !same_domain {
            continue;
        }
        if let Some(lease) = entry
            .lease
            .upgrade()
            .filter(|lease| lease.prefabs.ptr_eq(&prefabs))
        {
            let mut published = entry.template.clone();
            published._lease = Some(lease);
            return Some(published);
        }
    }
    None
}

pub fn publish_model(assets: &AssetServer, model: &crate::DecodedModel) -> Result<PrefabHandle> {
    let mut published = publish_model_scoped(assets, model)?;
    if let Some(lease) = published._lease.as_mut().and_then(Arc::get_mut) {
        lease.permanent = true;
    }
    Ok(published.handle)
}
pub fn publish_decoded_model(
    assets: &AssetServer,
    model: &crate::DecodedModel,
    lights: Option<Arc<SourceLightBindings>>,
) -> Result<PublishedModel> {
    let raw = model.source_rig.as_deref();
    ensure!(
        model.bones.is_empty() || raw.is_some(),
        "model has sampled bones without a canonical source rig"
    );
    let mut skeleton = raw.map_or_else(Skeleton::default, |r| r.skeleton.clone());
    let has_rig = model.metadata["menilla_pose_rig"]
        .as_bool()
        .unwrap_or(!model.bones.is_empty());
    if has_rig && skeleton.bones.len() != model.bones.len() {
        skeleton.bones = model
            .bones
            .iter()
            .enumerate()
            .map(|(index, bone)| {
                if let Some(source) = raw.and_then(|r| r.skeleton.bones.get(index)) {
                    return Ok(source.clone());
                }
                let mut pivot = bone.translation;
                let mut parent = bone.parent;
                let mut depth = 0;
                while let Some(p) = parent {
                    ensure!(
                        p < model.bones.len() && depth < model.bones.len(),
                        "invalid decoded bone parent"
                    );
                    pivot += model.bones[p].translation;
                    parent = model.bones[p].parent;
                    depth += 1;
                }
                Ok(benilla_formats::SkeletonBone {
                    parent: bone.parent.map_or(-1, |p| p as i16),
                    pivot: crate::myth_to_wow(pivot),
                    key_bone: -1,
                    billboard: bone.billboard,
                    parent_arm: bone.parent_arm,
                })
            })
            .collect::<Result<_>>()?;
    }
    // Source material/room consumers retain WoW-space batches. Make that copy
    // once and transfer its ownership into publication; Geometry can borrow the
    // already prepared Myth-space streams instead of converting them back.
    let source_batches = model
        .meshes
        .iter()
        .map(|mesh| {
            let mut source = mesh.clone();
            for p in &mut source.positions {
                *p = crate::myth_to_wow(Vec3::from(*p));
            }
            for n in &mut source.normals {
                *n = crate::myth_to_wow(Vec3::from(*n));
            }
            Arc::new(source)
        })
        .collect();
    let path = model.metadata["source_m2"]
        .as_str()
        .or_else(|| model.metadata["source"].as_str())
        .or_else(|| model.metadata["identity"].as_str())
        .unwrap_or("decoded_model");
    let animations: Vec<&ModelAnimation> = raw.map_or_else(Vec::new, |r| {
        r.animations.iter().map(AsRef::as_ref).collect()
    });
    let globals = raw.map_or_else(Vec::new, |r| r.globals.clone());
    let bounds = model
        .metadata
        .get("source_model_bounds")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok());
    publish_source_model_with_batches(
        None,
        path,
        assets,
        source_batches,
        &skeleton,
        &animations,
        model.metadata["menilla_idle_animation"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or_else(|| {
                let idle = model.metadata["clips"]["idle"].as_str();
                model.metadata["validation"]["animations"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|row| row["name"].as_str() == idle))
                    .and_then(|row| row["animation_id"].as_u64())
                    .map_or(0, |v| v as u16)
            }),
        has_rig,
        lights,
        &HashMap::new(),
        globals,
        model
            .source_info
            .as_deref()
            .cloned()
            .unwrap_or_else(|| ModelSourceInfo {
                bounds,
                ..Default::default()
            }),
        Some(model),
    )
}

pub(super) fn apply_sample(
    surface: &WowSurfaceMaterial,
    steady: &crate::model_material::ModelMaterialContract,
    sample: crate::material_animation::MaterialSample,
) {
    apply_sample_with_pipeline(
        surface,
        steady,
        sample,
        true,
        #[cfg(feature = "scene-profile")]
        None,
    );
}

#[cfg(feature = "scene-profile")]
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub(crate) struct MaterialWriteCounts {
    pub uniform_checks: u64,
    pub uniform_writes: u64,
    pub uniform_noops: u64,
    pub settings_checks: u64,
    pub settings_writes: u64,
    pub settings_noops: u64,
}

pub(super) fn apply_sample_with_pipeline(
    surface: &WowSurfaceMaterial,
    contract: &crate::model_material::ModelMaterialContract,
    sample: crate::material_animation::MaterialSample,
    publish_pipeline: bool,
    #[cfg(feature = "scene-profile")] mut profile: Option<&mut MaterialWriteCounts>,
) {
    let markers = f32::from(contract.markers());
    let stage1_uv_set = contract.uniforms.stage1[3];
    // The world lane owns no pipeline transaction between these fields.
    // Off-world publication retains its base -> settings -> UV boundary.
    publish_sample_uniforms(
        surface,
        sample,
        markers,
        stage1_uv_set,
        true,
        !publish_pipeline,
        #[cfg(feature = "scene-profile")]
        profile.as_deref_mut(),
    );
    if publish_pipeline {
        let alpha_mode = match contract.alpha_lane {
            crate::model_material::AlphaLane::Opaque => myth::resources::AlphaMode::Opaque,
            crate::model_material::AlphaLane::Mask => myth::resources::AlphaMode::Mask,
            crate::model_material::AlphaLane::Blend => myth::resources::AlphaMode::Blend,
        };
        let blend_state = contract.blend.gpu_state();
        let current_settings = surface.settings();
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.settings_checks += 1;
        }
        // Preserve the current source contract without opening an unchanged
        // publication transaction on every material-clock sample.
        if current_settings.alpha_mode != alpha_mode
            || current_settings.blend_state != blend_state
            || current_settings.depth_write != contract.depth_write
        {
            #[cfg(feature = "scene-profile")]
            if let Some(profile) = profile.as_deref_mut() {
                profile.settings_writes += 1;
            }
            let mut settings = surface.settings_mut();
            settings.alpha_mode = alpha_mode;
            settings.blend_state = blend_state;
            settings.depth_write = contract.depth_write;
        } else {
            #[cfg(feature = "scene-profile")]
            if let Some(profile) = profile.as_deref_mut() {
                profile.settings_noops += 1;
            }
        }
        publish_sample_uniforms(
            surface,
            sample,
            markers,
            stage1_uv_set,
            false,
            true,
            #[cfg(feature = "scene-profile")]
            profile,
        );
    }
}

/// GPU fields owned by M2 tint and UV animation, independent of the final instance tag.
pub struct MaterialTrackUniforms {
    tint: Vec3,
    uv_offset: Vec4,
    uv_affine: Vec4,
    stage1_uv_offset: Vec4,
    stage1_uv_affine: Vec4,
}

impl MaterialTrackUniforms {
    pub(super) fn new(
        sample: crate::material_animation::MaterialSample,
        stage1_uv_set: f32,
    ) -> Self {
        Self {
            tint: Vec3::from_array(sample.tint),
            uv_offset: Vec4::new(sample.uv_offset[0], sample.uv_offset[1], 0., 0.),
            uv_affine: Vec4::from_array(sample.uv_affine),
            stage1_uv_offset: Vec4::new(
                sample.stage1_uv_offset[0],
                sample.stage1_uv_offset[1],
                stage1_uv_set,
                0.,
            ),
            stage1_uv_affine: Vec4::from_array(sample.stage1_uv_affine),
        }
    }

    pub fn matches(&self, u: &SurfaceUniforms) -> bool {
        u.tint.truncate() == self.tint && self.matches_uv(u)
    }

    pub fn write_to(&self, u: &mut SurfaceUniforms) {
        self.write_tint(u);
        self.write_uv(u);
    }

    fn matches_uv(&self, u: &SurfaceUniforms) -> bool {
        u.uv_offset == self.uv_offset
            && u.uv_affine == self.uv_affine
            && u.stage1_uv_offset == self.stage1_uv_offset
            && u.stage1_uv_affine == self.stage1_uv_affine
    }

    fn write_tint(&self, u: &mut SurfaceUniforms) {
        if u.tint.truncate() != self.tint {
            u.tint = self.tint.extend(u.tint.w);
        }
    }

    fn write_uv(&self, u: &mut SurfaceUniforms) {
        if u.uv_offset != self.uv_offset {
            u.uv_offset = self.uv_offset;
        }
        if u.uv_affine != self.uv_affine {
            u.uv_affine = self.uv_affine;
        }
        if u.stage1_uv_offset != self.stage1_uv_offset {
            u.stage1_uv_offset = self.stage1_uv_offset;
        }
        if u.stage1_uv_affine != self.stage1_uv_affine {
            u.stage1_uv_affine = self.stage1_uv_affine;
        }
    }
}

fn publish_sample_uniforms(
    surface: &WowSurfaceMaterial,
    sample: crate::material_animation::MaterialSample,
    markers: f32,
    stage1_uv_set: f32,
    base_fields: bool,
    uv_fields: bool,
    #[cfg(feature = "scene-profile")] profile: Option<&mut MaterialWriteCounts>,
) {
    let tracks = MaterialTrackUniforms::new(sample, stage1_uv_set);
    let instance = Vec3::ONE.extend(sample.alpha);
    let changed = {
        let uniforms = surface.uniforms();
        (base_fields
            && (uniforms.tint.truncate() != tracks.tint
                || uniforms.instance != instance
                || uniforms.modes.x != markers))
            || (uv_fields && !tracks.matches_uv(&uniforms))
    };
    #[cfg(feature = "scene-profile")]
    if let Some(profile) = profile {
        profile.uniform_checks += 1;
        if changed {
            profile.uniform_writes += 1;
        } else {
            profile.uniform_noops += 1;
        }
    }
    if !changed {
        return;
    }
    let mut uniforms = surface.uniforms_mut();
    if base_fields {
        tracks.write_tint(&mut uniforms);
        if uniforms.instance != instance {
            uniforms.instance = instance;
        }
        if uniforms.modes.x != markers {
            uniforms.modes.x = markers;
        }
    }
    if uv_fields {
        tracks.write_uv(&mut uniforms);
    }
}

struct ModelLease {
    permanent: bool,
    prefabs: Weak<AssetStorage<PrefabHandle, SharedPrefab>>,
    geometries: Weak<AssetStorage<GeometryHandle, Geometry>>,
    materials: Weak<AssetStorage<MaterialHandle, Material>>,
    images: Weak<AssetStorage<ImageHandle, Image>>,
    textures: Weak<AssetStorage<TextureHandle, Texture>>,
    prefab: Option<PrefabHandle>,
    geometry_ids: Vec<GeometryHandle>,
    material_ids: Vec<MaterialHandle>,
    image_ids: Vec<ImageHandle>,
    texture_ids: Vec<TextureHandle>,
}
impl ModelLease {
    fn new(assets: &AssetServer) -> Self {
        Self {
            permanent: false,
            prefabs: Arc::downgrade(&assets.prefabs),
            geometries: Arc::downgrade(&assets.geometries),
            materials: Arc::downgrade(&assets.materials),
            images: Arc::downgrade(&assets.images),
            textures: Arc::downgrade(&assets.textures),
            prefab: None,
            geometry_ids: vec![],
            material_ids: vec![],
            image_ids: vec![],
            texture_ids: vec![],
        }
    }
}
impl Drop for ModelLease {
    fn drop(&mut self) {
        if self.permanent {
            return;
        }
        if let (Some(store), Some(handle)) = (self.prefabs.upgrade(), self.prefab) {
            store.remove(handle);
        }
        if let Some(store) = self.geometries.upgrade() {
            for handle in &self.geometry_ids {
                store.remove(*handle);
            }
        }
        if let Some(store) = self.materials.upgrade() {
            for handle in &self.material_ids {
                store.remove(*handle);
            }
        }
        if let Some(store) = self.textures.upgrade() {
            for handle in &self.texture_ids {
                store.remove(*handle);
            }
        }
        if let Some(store) = self.images.upgrade() {
            for handle in &self.image_ids {
                store.remove(*handle);
            }
        }
    }
}

pub fn load_model(chain: &mut Chain, path: &str, assets: &AssetServer) -> Result<PublishedModel> {
    load_model_with_lighting(chain, path, assets, &[], None)
}

pub fn load_model_with_skins(
    chain: &mut Chain,
    path: &str,
    assets: &AssetServer,
    skins: &[Option<String>],
) -> Result<PublishedModel> {
    load_model_with_lighting(chain, path, assets, skins, None)
}

/// The world supplies one source lighting domain. No map or game preset is inferred here.
pub fn load_model_with_lighting(
    chain: &Chain,
    path: &str,
    assets: &AssetServer,
    skins: &[Option<String>],
    lights: Option<Arc<SourceLightBindings>>,
) -> Result<PublishedModel> {
    load_model_for_usage(chain, path, assets, skins, lights, false)
}

/// A placed MDDF/MODD uses the source doodad content gate. Actors and model
/// previews retain load_model_with_lighting's full rig and selectable clips.
pub fn load_doodad_model_with_lighting(
    chain: &Chain,
    path: &str,
    assets: &AssetServer,
    skins: &[Option<String>],
    lights: Option<Arc<SourceLightBindings>>,
) -> Result<PublishedModel> {
    load_model_for_usage(chain, path, assets, skins, lights, true)
}

/// Publish the viewer's already resident WMO using its unchanged source batch contract.
pub fn publish_prepared_wmo(
    chain: &Chain,
    prepared: &crate::scene::PreparedWmo,
    assets: &AssetServer,
    lights: Option<Arc<SourceLightBindings>>,
    placed_doodad: bool,
) -> Result<PublishedModel> {
    publish_source_model(
        Some(chain),
        &prepared.source,
        assets,
        &prepared.meshes,
        &Skeleton::default(),
        &[],
        0,
        !placed_doodad,
        lights,
        &HashMap::new(),
        Vec::new(),
        ModelSourceInfo {
            batch_groups: prepared.meshes.iter().map(|mesh| mesh.wmo_group).collect(),
            form_admission: Some(prepare_source_form_admission(
                &prepared.meshes, &Skeleton::default(), &[], 0, &[], false,
            )),
            ..Default::default()
        },
        None,
    )
}

type SourceModelInput = (
    Vec<RenderSubmesh>,
    Skeleton,
    Vec<ModelAnimation>,
    u16,
    Vec<benilla_formats::GlobalSeqBone>,
    ModelSourceInfo,
);
fn read_model_source(
    chain: &Chain,
    path: &str,
    skins: &[Option<String>],
) -> Result<SourceModelInput> {
    let is_wmo = path.to_ascii_lowercase().ends_with(".wmo");
    let mut batch_groups = Vec::new();
    let meshes = if is_wmo {
        let root_path = path.to_ascii_lowercase();
        let root = benilla_formats::parse_wmo_root(&chain.read(&root_path)?)?;
        let stem = root_path.strip_suffix(".wmo").unwrap_or(&root_path);
        let mut meshes = Vec::new();
        for group in 0..root.group_count() {
            let group_path = format!("{stem}_{group:03}.wmo");
            let Ok(bytes) = chain.read(&group_path) else {
                continue;
            };
            let mut parts = benilla_formats::wmo_group_submeshes(&bytes, &root)?;
            for part in &mut parts {
                part.wmo_group = Some(group as u16);
            }
            batch_groups.extend(std::iter::repeat_n(Some(group as u16), parts.len()));
            meshes.extend(parts);
        }
        meshes
    } else {
        let resolved =
            benilla_formats::m2_file_name(path).context("model path has no M2 extension")?;
        let directory = resolved
            .rsplit_once(['\\', '/'])
            .map_or("", |(parent, _)| parent);
        benilla_formats::parse_m2_render_submeshes(&chain.read(&resolved)?, directory, skins)?
    };
    let (skeleton, animations, idle_animation, global_bones, mut source) = if is_wmo {
        (
            Skeleton::default(),
            vec![],
            0,
            vec![],
            ModelSourceInfo {
                batch_groups,
                ..Default::default()
            },
        )
    } else {
        let resolved =
            benilla_formats::m2_file_name(path).context("model path has no M2 extension")?;
        let bytes = chain.read(&resolved)?;
        let prepared = crate::model_prepare::M2Source::read(&bytes)?;
        let idle = prepared.playable.first().map_or(0, |p| p.resolved_id);
        (
            prepared.skeleton,
            prepared.animations,
            idle,
            prepared.globals,
            ModelSourceInfo::from_m2(&bytes)?,
        )
    };
    source.source_static_cell = !is_wmo && global_bones.is_empty()
        && source.particles.is_empty() && source.ribbons.is_empty()
        && source.markers.is_empty() && source.terrain_tilt == 0
        && skeleton.bones.iter().all(|bone| bone.billboard.is_none() && bone.parent_arm.is_none())
        && animations.iter().all(|clip| clip.events.is_empty())
        && animations.iter().filter(|clip|clip.anim_id==idle_animation).all(ModelAnimation::is_rest_pose);
    // This owner has the full decoded world source, before sampling/elision.
    // Reuse its existing parses; generic from_m2/partial publishers stay unknown.
    source.form_admission = Some(prepare_source_form_admission(
        &meshes, &skeleton, &animations, idle_animation, &global_bones,
        !source.particles.is_empty() || !source.ribbons.is_empty(),
    ));
    Ok((
        meshes,
        skeleton,
        animations,
        idle_animation,
        global_bones,
        source,
    ))
}


/// Borrowed cold-world classifier, matching the normal source host exclusions.
/// No Chain reads, duplicate raw clip owners, sampled rig or Myth clip guesses.
fn prepare_source_form_admission(
    meshes: &[RenderSubmesh],
    skeleton: &Skeleton,
    animations: &[ModelAnimation],
    idle_id: u16,
    globals: &[benilla_formats::GlobalSeqBone],
    has_emitters_or_ribbons: bool,
) -> Arc<[crate::static_gx::FormAdmission]> {
    // Bevy m2.rs gives ModelAnimations to bone curves, globals, or sequence
    // consumers. Malformed curve keys conservatively keep the exclusion; this
    // transport does not certify Bevy curve construction or instance policy.
    let has_bone_channels = animations.iter().any(|clip| clip.bones.iter().any(|bone| {
        !bone.translation.is_empty() || !bone.rotation.is_empty() || !bone.scale.is_empty()
    }));
    let samples_sequence = has_emitters_or_ribbons || meshes.iter().any(|mesh| {
        mesh.alpha_anim.is_some() || mesh.uv_anim.is_some() || mesh.rgb_anim.is_some()
    });
    let has_animation_owner = has_bone_channels || !globals.is_empty()
        || (samples_sequence && !animations.is_empty());
    // The actual loader scans ALL resolved-idle variations for first_seq.
    // DoodadAnimation::tier's first matching clip is not equivalent here.
    let poses_idle = animations.iter().any(|clip| clip.anim_id == idle_id && !clip.is_rest_pose());
    let nonstatic = !skeleton.bones.is_empty() && (poses_idle || !globals.is_empty());
    let sound_idle = animations.iter().find(|clip| clip.anim_id == idle_id)
        .or_else(|| animations.first()).map(|clip| clip.anim_id);
    let sound_arm = sound_idle.is_some_and(|id| animations.iter()
        .filter(|clip| clip.anim_id == id)
        .any(|clip| clip.events.iter().any(|event| benilla_formats::doodad_animation::sound_event(event.ident))));
    let has_joint_consumer = has_emitters_or_ribbons
        || meshes.iter().any(|mesh| mesh.billboard.is_none());
    let animated = has_joint_consumer && has_animation_owner && (nonstatic || sound_arm);
    meshes.iter().map(|mesh| {
        let sequence_owned = animated && (mesh.uv_seq.is_some() || mesh.rgb_seq.is_some()
            || mesh.stage1.as_ref().is_some_and(|stage| stage.uv_seq.is_some()));
        let shared_geometry = mesh.section.is_some()
            && meshes.iter().filter(|other| other.section == mesh.section).count() > 1;
        crate::static_gx::FormAdmission { animated, sequence_owned, shared_geometry }
    }).collect::<Vec<_>>().into()
}

/// Canonical CPU preparation for a loader Worker. It shares the direct viewer loader.
pub fn decode_model(
    chain: &Chain,
    path: &str,
    skins: &[Option<String>],
    placed_doodad: bool,
) -> Result<crate::DecodedModel> {
    decode_model_with_catalog(chain, path, skins, placed_doodad, None)
}

/// Decode a creature display whose UI copy can play sequences requested by FrameXML.
pub fn decode_pane_display(
    chain: &mut Chain,
    path: &str,
    skins: &[Option<String>],
) -> Result<crate::DecodedModel> {
    let catalog = benilla_formats::load_anim_data_catalog(chain);
    decode_model_with_catalog(chain, path, skins, false, Some(catalog))
}

fn decode_model_with_catalog(
    chain: &Chain,
    path: &str,
    skins: &[Option<String>],
    placed_doodad: bool,
    pane_catalog: Option<Result<benilla_formats::AnimDataCatalog>>,
) -> Result<crate::DecodedModel> {
    let (meshes, skeleton, animations, idle, globals, source) =
        read_model_source(chain, path, skins)?;
    let has_rig = !placed_doodad || doodad_needs_rig(&skeleton, &animations, idle, &globals);
    let rig = Some(crate::ModelRig {
        skeleton: &skeleton,
        globals: &globals,
        animations: animations
            .iter()
            .map(|a| (format!("anim_{}_seq_{}", a.anim_id, a.seq_index), a))
            .collect(),
    });
    let mut decoded = crate::decoded::decode_model_meshes_for_usage(
        chain,
        &meshes,
        rig,
        &HashMap::new(),
        has_rig,
        false,
    )?;
    decoded.metadata["menilla_idle_animation"] = serde_json::json!(idle);
    decoded.metadata["source"] = serde_json::json!(path);
    decoded.metadata["source_archive"] = serde_json::json!(
        chain
            .find_file_archive(path)
            .map(|p| p.display().to_string())
    );
    decoded.source_info = Some(Arc::new(source));
    let resolved = benilla_formats::m2_file_name(path);
    if let Some(resolved) = resolved {
        let bytes = chain.read(&resolved)?;
        if let Some(catalog) = pane_catalog {
            crate::source_creature_animation::publish_sequence_directory(
                catalog, &bytes, &animations, &mut decoded,
            )?;
        }
        let light = crate::decoded::model_lighting_metadata(&bytes, &skeleton);
        decoded
            .metadata
            .as_object_mut()
            .expect("model metadata")
            .extend(light.as_object().expect("source light metadata").clone());
        let animation = benilla_formats::doodad_animation::DoodadAnimation::read(&bytes)?;
        crate::source_model_bounds::publish(
            &mut decoded.metadata,
            crate::source_model_bounds::source_bound(
                &animation.clips,
                &animation.playable_lookup,
                &meshes,
            ),
        );
        if animation.needs_host() {
            decoded.metadata["source_doodad_animation"] = serde_json::to_value(animation)?;
        }
    } else {
        crate::source_model_bounds::publish(
            &mut decoded.metadata,
            crate::source_model_bounds::source_bound(&[], &[], &meshes),
        );
    }
    Ok(decoded)
}

fn load_model_for_usage(
    chain: &Chain,
    path: &str,
    assets: &AssetServer,
    skins: &[Option<String>],
    lights: Option<Arc<SourceLightBindings>>,
    placed_doodad: bool,
) -> Result<PublishedModel> {
    let (meshes, skeleton, animations, idle_animation, global_bones, source) =
        read_model_source(chain, path, skins)?;
    let has_rig =
        !placed_doodad || doodad_needs_rig(&skeleton, &animations, idle_animation, &global_bones);
    publish_source_model(
        Some(chain),
        path,
        assets,
        &meshes,
        &skeleton,
        &animations.iter().collect::<Vec<_>>(),
        idle_animation,
        has_rig,
        lights,
        &HashMap::new(),
        global_bones,
        source,
        None,
    )
}

/// Pinned m2.rs first_seq / doodad_anim::classify: the loader-idle poses bones,
/// or a global sequence drives them. Merely having clock-only clips is no rig.
fn doodad_needs_rig(
    skeleton: &Skeleton,
    animations: &[ModelAnimation],
    idle_animation: u16,
    global_bones: &[benilla_formats::GlobalSeqBone],
) -> bool {
    !skeleton.bones.is_empty()
        && (animations
            .iter()
            .any(|a| a.anim_id == idle_animation && !a.is_rest_pose())
            || !global_bones.is_empty()
            // This backend currently expresses camera-facing/parent-frame
            // batches through palette writers, not the source rigless card
            // form. Keep those live until that form has its own publication.
            || skeleton
                .bones
                .iter()
                .any(|b| b.billboard.is_some() || b.parent_arm.is_some()))
}

fn publish_source_model(
    chain: Option<&Chain>,
    path: &str,
    assets: &AssetServer,
    meshes: &[RenderSubmesh],
    skeleton: &Skeleton,
    animations: &[&ModelAnimation],
    idle_animation: u16,
    has_rig: bool,
    lights: Option<Arc<SourceLightBindings>>,
    overrides: &HashMap<String, benilla_formats::BlpMipChain>,
    global_bones: Vec<benilla_formats::GlobalSeqBone>,
    source: ModelSourceInfo,
    prepared: Option<&crate::DecodedModel>,
) -> Result<PublishedModel> {
    publish_source_model_with_batches(
        chain,
        path,
        assets,
        meshes.iter().cloned().map(Arc::new).collect(),
        skeleton,
        animations,
        idle_animation,
        has_rig,
        lights,
        overrides,
        global_bones,
        source,
        prepared,
    )
}

/// Pack immutable publication attributes into one GPU vertex stream. Copy the
/// authored components verbatim; shader names/formats and index order stay intact.
pub(crate) fn interleave_publication_attributes(geometry: &mut Geometry) -> Result<()> {
    let mut attributes: Vec<_> = geometry
        .attributes()
        .iter()
        .map(|(name, attribute)| (name.clone(), attribute.clone()))
        .collect();
    if attributes.len() <= 1 {
        geometry.set_static_vertex_streams(true);
        return Ok(());
    }
    attributes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let count = attributes[0].1.count as usize;
    ensure!(
        attributes.iter().all(|(_, attribute)| {
            attribute.count as usize == count && attribute.step_mode == wgpu::VertexStepMode::Vertex
        }),
        "incompatible source publication vertex attributes"
    );
    let stride: usize = attributes
        .iter()
        .map(|(_, attribute)| attribute.format.size() as usize)
        .sum();
    let mut packed = vec![0u8; stride * count];
    let mut descriptions = Vec::with_capacity(attributes.len());
    let mut offset = 0;
    for (name, attribute) in &attributes {
        let bytes = attribute
            .data
            .as_ref()
            .context("source publication vertex bytes unavailable")?;
        let size = attribute.format.size() as usize;
        for index in 0..count {
            let source = attribute.offset as usize + index * attribute.stride as usize;
            let target = index * stride + offset;
            packed[target..target + size].copy_from_slice(
                bytes
                    .get(source..source + size)
                    .context("invalid source publication vertex range")?,
            );
        }
        descriptions.push((name.as_str(), attribute.format, offset as u64));
        offset += size;
    }
    geometry.set_interleaved_attributes(packed, stride as u64, descriptions);
    geometry.set_static_vertex_streams(true);
    Ok(())
}

fn publish_source_model_with_batches(
    chain: Option<&Chain>,
    path: &str,
    assets: &AssetServer,
    source_batches: Vec<Arc<RenderSubmesh>>,
    skeleton: &Skeleton,
    animations: &[&ModelAnimation],
    idle_animation: u16,
    has_rig: bool,
    lights: Option<Arc<SourceLightBindings>>,
    overrides: &HashMap<String, benilla_formats::BlpMipChain>,
    global_bones: Vec<benilla_formats::GlobalSeqBone>,
    source: ModelSourceInfo,
    prepared: Option<&crate::DecodedModel>,
) -> Result<PublishedModel> {
    // Never shift facts to drawable/material indices when empty batches skip.
    // A partial/inconsistent transported table is unknown, not permissive.
    let form_admission = source.form_admission.as_ref()
        .filter(|facts| facts.len() == source_batches.len()).cloned();
    // Final source batches are immutable and shared by every publication clone.
    // Published picking uses their WoW-space streams with no billboard pivot bake.
    let source_pick_envelopes = source_batches
        .iter()
        .map(|mesh| {
            let mut streams = crate::source_pick::PickMeshRef::from(mesh.as_ref());
            streams.pivot = Vec3::ZERO;
            crate::source_pick::PickEnvelope::new(streams)
        })
        .collect::<Vec<_>>()
        .into();
    let mut lease = ModelLease::new(assets);
    let mut prefab = Prefab::new();
    let mut root = PrefabNode::new();
    root.name = Some("model_root".into());
    prefab.nodes.push(root);
    prefab.root_indices.push(0);
    let mut textures = HashMap::new();
    let mut materials = Vec::new();
    let mut source_prefab_nodes = Vec::new();
    let mut bounds_min = Vec3::splat(f32::INFINITY);
    let mut bounds_max = Vec3::splat(f32::NEG_INFINITY);
    let source_batches: Arc<[Arc<PublishedModelBatch>]> = source_batches
        .into_iter()
        .enumerate()
        .map(|(index, mesh)| Arc::new(PublishedModelBatch::new(mesh, index)))
        .collect();
    for (batch, record) in source_batches
        .iter()
        .enumerate()
        .filter(|(_, record)| !record.mesh.positions.is_empty() && !record.mesh.indices.is_empty())
    {
        let mesh = &record.mesh;
        ensure!(
            mesh.positions.len() == mesh.uvs.len()
                && (mesh.uvs2.is_empty() || mesh.uvs2.len() == mesh.positions.len())
                && mesh
                    .indices
                    .iter()
                    .all(|i| (*i as usize) < mesh.positions.len()),
            "invalid {path} batch {batch}"
        );
        let prepared_mesh = prepared.map(|model| &model.meshes[batch]);
        let positions = match prepared_mesh {
            Some(mesh) => Cow::Borrowed(mesh.positions.as_slice()),
            None => Cow::Owned(
                mesh.positions
                    .iter()
                    .map(|p| crate::wow_to_myth(*p).to_array())
                    .collect::<Vec<_>>(),
            ),
        };
        for point in positions.iter() {
            let point = Vec3::from(*point);
            bounds_min = bounds_min.min(point);
            bounds_max = bounds_max.max(point);
        }
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(positions.as_ref(), wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "uv",
            Attribute::new_planar(&mesh.uvs, wgpu::VertexFormat::Float32x2),
        );
        if !mesh.uvs2.is_empty() {
            geometry.set_attribute(
                "uv1",
                Attribute::new_planar(&mesh.uvs2, wgpu::VertexFormat::Float32x2),
            );
        }
        geometry.set_indices_u32(&mesh.indices);
        if mesh.normals.len() == positions.len() {
            let normals = match prepared_mesh {
                Some(mesh) => Cow::Borrowed(mesh.normals.as_slice()),
                None => Cow::Owned(
                    mesh.normals
                        .iter()
                        .map(|n| crate::wow_to_myth(*n).to_array())
                        .collect::<Vec<_>>(),
                ),
            };
            geometry.set_attribute(
                "normal",
                Attribute::new_planar(normals.as_ref(), wgpu::VertexFormat::Float32x3),
            );
        } else {
            geometry.compute_vertex_normals();
        }
        if mesh.vertex_colors.len() == positions.len() {
            geometry.set_attribute(
                "color",
                Attribute::new_planar(&mesh.vertex_colors, wgpu::VertexFormat::Float32x4),
            );
        }
        let skinned = has_rig
            && !skeleton.bones.is_empty()
            && mesh.joints.len() == positions.len()
            && mesh.weights.len() == positions.len();
        if skinned {
            ensure!(
                mesh.joints.iter().zip(&mesh.weights).all(|(j, w)| j
                    .iter()
                    .zip(w)
                    .all(|(j, w)| *w == 0. || (*j as usize) < skeleton.bones.len())),
                "out-of-range skin joint in {path}"
            );
            geometry.set_attribute(
                "joints",
                Attribute::new_planar(&mesh.joints, wgpu::VertexFormat::Uint16x4),
            );
            geometry.set_attribute(
                "weights",
                Attribute::new_planar(&mesh.weights, wgpu::VertexFormat::Float32x4),
            );
        }
        interleave_publication_attributes(&mut geometry)?;
        let geometry = assets.geometries.add(geometry);
        lease.geometry_ids.push(geometry);
        let mut surface = WowSurfaceMaterial::from_contract(&record.materials.steady);
        if let Some(light) = &lights {
            surface = surface.with_source_lighting(Arc::clone(light));
        }
        if let Some(name) = &mesh.texture {
            surface.set_map(Some(publish_texture(
                chain,
                assets,
                name,
                mesh.wrap_x,
                mesh.wrap_y,
                &mut lease,
                &mut textures,
                overrides,
                prepared,
            )?));
        }
        if let Some(stage) = crate::model_material::accepted_stage1(mesh) {
            if let Some(name) = &stage.texture {
                surface.set_stage1_map(Some(publish_texture(
                    chain,
                    assets,
                    name,
                    stage.wrap_x,
                    stage.wrap_y,
                    &mut lease,
                    &mut textures,
                    overrides,
                    prepared,
                )?));
            }
        }
        let material = assets.materials.add(Material::new_custom(surface));
        lease.material_ids.push(material);
        materials.push((material, record.clone()));
        let mut node = PrefabNode::new();
        node.name = Some(format!("batch_{batch}_geoset_{}", mesh.geoset_id));
        node.mesh = Some(Mesh::new(geometry, material));
        node.skin_index = skinned.then_some(0);
        node.is_split_primitive = true;
        let index = prefab.nodes.len();
        source_prefab_nodes.push((batch, index));
        prefab.nodes.push(node);
        prefab.nodes[0].children_indices.push(index);
    }
    // Source effects and invisible helpers can validly have no render batches.
    // Retain their authored bounds, skeleton and effects without inventing a mesh.
    if lease.geometry_ids.is_empty() {
        let (a, b) = source.bounds.map_or((Vec3::ZERO, Vec3::ZERO), |bounds| {
            (
                crate::wow_to_myth(bounds.bbox_min),
                crate::wow_to_myth(bounds.bbox_max),
            )
        });
        ensure!(
            a.is_finite() && b.is_finite(),
            "{path} has nonfinite authored bounds"
        );
        bounds_min = a.min(b);
        bounds_max = a.max(b);
    }
    let bone_start = prefab.nodes.len();
    let mut clips = publish_rig(&mut prefab, skeleton, animations, has_rig)?;
    if let Some(prepared) = prepared {
        if let Some(skin) = prefab.skeletons.first_mut() {
            skin.inverse_bind_matrices = prepared
                .bones
                .iter()
                .map(|b| Affine3A::from_mat4(b.inverse_bind))
                .collect();
            for (index, bone) in prepared.bones.iter().enumerate() {
                prefab.nodes[bone_start + index].name = Some(bone.name.clone());
                prefab.nodes[bone_start + index].transform.position = bone.translation;
            }
        }
        if let Some(rows) = prepared.metadata["validation"]["animations"].as_array() {
            for (clip, animation) in clips.iter_mut().zip(&mut prefab.animations) {
                if let Some(name) = rows
                    .iter()
                    .find(|row| row["sequence_index"].as_u64() == Some(clip.sequence as u64))
                    .and_then(|row| row["name"].as_str())
                {
                    clip.name = name.to_owned();
                    Arc::make_mut(animation).name = name.to_owned();
                }
            }
        }
    }
    let idle_sequence = clips
        .iter()
        .find(|clip| clip.anim_id == idle_animation)
        .or_else(|| clips.first())
        .map(|clip| clip.sequence);
    let source_geometry_epochs=source_prefab_nodes.iter().map(|&(_,index)| {
        let mesh=prefab.nodes[index].mesh.as_ref().context("published source mesh absent")?;
        assets.geometries.get_entry_with_identity(mesh.geometry)
            .map(|(geometry,version,identity)|(version,identity,geometry.layout_version(),geometry.structure_version(),geometry.data_version())).context("published source geometry absent")
    }).collect::<Result<Vec<_>>>()?;
    let source_prefab=Arc::new(prefab);
    let handle = assets.prefabs.add(source_prefab.clone());
    lease.prefab = Some(handle);
    Ok(PublishedModel {
        batch_groups: source.batch_groups.into(),
        handle,
        clips,
        has_rig: has_rig && !skeleton.bones.is_empty(),
        idle_sequence,
        path: path.into(),
        bounds_min,
        bounds_max,
        drawable_batches: materials.len(),
        authored_bounds: source.bounds,
        particle_emitters: source.particles,
        ribbon_emitters: source.ribbons,
        equipment_attachments: prepared
            .and_then(|m| m.metadata["appearance"]["attachments"].as_array())
            .cloned()
            .unwrap_or_default()
            .into(),
        materials,
        source_batches,
        source_prefab,
        source_prefab_nodes: source_prefab_nodes.into(),
        form_admission,
        source_pick_envelopes,
        source_static_cell: source.source_static_cell,
        source_geometry_epochs: source_geometry_epochs.into(),
        source_order_ranges: prepared
            .into_iter()
            .filter_map(|m| m.metadata["appearance"]["attachments"].as_array())
            .flatten()
            .filter_map(|row| {
                let start = row["mesh_start"].as_u64()? as usize;
                let count = row["mesh_count"].as_u64()? as usize;
                Some(start..start.checked_add(count)?)
            })
            .collect(),
        global_bones,
        skeleton: skeleton.clone(),
        _lease: Some(Arc::new(lease)),
    })
}

fn publish_texture(
    chain: Option<&Chain>,
    assets: &AssetServer,
    name: &str,
    wrap_x: bool,
    wrap_y: bool,
    lease: &mut ModelLease,
    cache: &mut HashMap<(String, bool, bool), TextureHandle>,
    overrides: &HashMap<String, benilla_formats::BlpMipChain>,
    prepared: Option<&crate::DecodedModel>,
) -> Result<TextureHandle> {
    let key = (name.to_owned(), wrap_x, wrap_y);
    if let Some(handle) = cache.get(&key) {
        return Ok(*handle);
    }
    let (width, height, mip_levels, pixels) =
        if let Some(texture) = prepared.and_then(|model| model.textures.get(name)) {
            ensure!(!texture.mips.is_empty(), "{name}: no authored mip levels");
            (
                texture.width,
                texture.height,
                texture.mips.len(),
                texture.mips.concat(),
            )
        } else {
            let source = if let Some(composite) = overrides.get(name) {
                composite.clone()
            } else {
                benilla_formats::blp_bytes_to_mip_chain(
                    &chain
                        .context("prepared model texture was not decoded")?
                        .read(name)
                        .with_context(|| format!("reading model texture {name}"))?,
                )?
            }
            .into_rgba8();
            ensure!(!source.mips.is_empty(), "{name}: no authored mip levels");
            (
                source.width,
                source.height,
                source.mips.len(),
                source.mips.concat(),
            )
        };
    let mut image = Image::new(
        width,
        height,
        1,
        ImageDimension::D2,
        PixelFormat::Rgba8Unorm,
        Some(pixels),
    );
    image.mip_level_count = mip_levels as u32;
    let image = assets.images.add(image);
    lease.image_ids.push(image);
    let mut texture = Texture::new_2d(Some(name), image);
    // Retained world regions copy the exact resident texture/mips into their
    // shared GPU array pool; they never re-decode or re-upload source pixels.
    texture.copy_source = true;
    texture.color_space = ColorSpace::Linear;
    texture.generate_mipmaps = false;
    texture.sampler.address_mode_u = if wrap_x {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    };
    texture.sampler.address_mode_v = if wrap_y {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    };
    let texture = assets.textures.add(texture);
    lease.texture_ids.push(texture);
    cache.insert(key, texture);
    Ok(texture)
}

fn publish_rig(
    prefab: &mut Prefab,
    skeleton: &Skeleton,
    animations: &[&ModelAnimation],
    has_rig: bool,
) -> Result<Vec<ModelClip>> {
    if !has_rig || skeleton.bones.is_empty() {
        // The sequence still carries material/FX/event time. Empty target
        // lists create a clock-only mixer, without inventing a pose hierarchy.
        return Ok(animations
            .iter()
            .map(|animation| publish_sequence(prefab, animation, vec![], vec![]))
            .collect());
    }
    let bone_start = prefab.nodes.len();
    let pivots: Vec<_> = skeleton
        .bones
        .iter()
        .map(|bone| crate::wow_to_myth(bone.pivot))
        .collect();
    let mut rest = Vec::new();
    for (i, bone) in skeleton.bones.iter().enumerate() {
        let parent = usize::try_from(bone.parent).ok();
        ensure!(
            parent.is_none_or(|p| p < skeleton.bones.len() && p != i),
            "invalid M2 parent"
        );
        let offset = pivots[i] - parent.map_or(Vec3::ZERO, |p| pivots[p]);
        rest.push(offset);
        let mut node = PrefabNode::new();
        node.name = Some(format!("m2_bone_{i}"));
        node.transform.position = offset;
        prefab.nodes.push(node);
    }
    for (i, bone) in skeleton.bones.iter().enumerate() {
        let parent = usize::try_from(bone.parent)
            .ok()
            .map_or(0, |p| bone_start + p);
        prefab.nodes[parent].children_indices.push(bone_start + i);
    }
    // Descriptor nodes carry the source affine palette flags through prefab instantiation.
    for (i, bone) in skeleton.bones.iter().enumerate() {
        if bone.billboard.is_none() && bone.parent_arm.is_none() {
            continue;
        }
        let kind = bone
            .billboard
            .map_or("None".to_owned(), |k| format!("{k:?}"));
        let flags = bone.parent_arm.map_or(0, |arm| {
            u8::from(arm.ignore_translate)
                | match arm.basis {
                    benilla_formats::ParentBasis::Keep => 0,
                    benilla_formats::ParentBasis::UnitNormalize => 2,
                    benilla_formats::ParentBasis::RootDirection => 4,
                    benilla_formats::ParentBasis::RootBasis => 6,
                }
        });
        let mut descriptor = PrefabNode::new();
        descriptor.name = Some(format!("wow_palette_{i}_{kind}_{flags}"));
        descriptor.transform.position = rest[i];
        let node = prefab.nodes.len();
        prefab.nodes.push(descriptor);
        prefab.nodes[bone_start + i].children_indices.push(node);
    }
    prefab.skeletons.push(PrefabSkeleton {
        name: "M2_rig".into(),
        root_bone_index: skeleton
            .bones
            .iter()
            .position(|b| b.parent < 0)
            .unwrap_or(0),
        bone_indices: (bone_start..bone_start + skeleton.bones.len()).collect(),
        inverse_bind_matrices: pivots
            .iter()
            .map(|p| Affine3A::from_translation(-*p))
            .collect(),
    });
    let basis = Quat::from_mat3(&Mat3::from_cols(-Vec3::Z, -Vec3::X, Vec3::Y));
    let mut clips = Vec::new();
    for animation in animations {
        let mut tracks = Vec::new();
        let mut targets = Vec::new();
        for keys in &animation.bones {
            let bone = keys.bone as usize;
            ensure!(bone < skeleton.bones.len(), "invalid animated bone");
            let mut path = vec![format!("m2_bone_{bone}")];
            let mut parent = skeleton.bones[bone].parent;
            let mut depth = 0;
            while let Ok(p) = usize::try_from(parent) {
                ensure!(depth < skeleton.bones.len(), "cyclic M2 parent chain");
                path.push(format!("m2_bone_{p}"));
                parent = skeleton.bones[p].parent;
                depth += 1;
            }
            path.push("model_root".into());
            path.reverse();
            let mut add = |target, data| {
                tracks.push(Track {
                    meta: TrackMeta {
                        path: path.clone(),
                        target,
                    },
                    data,
                });
                targets.push(bone_start + bone);
            };
            if !keys.translation.is_empty() {
                add(
                    TargetPath::Translation,
                    TrackData::Vector3(KeyframeTrack::new(
                        keys.translation.iter().map(|(t, _)| *t).collect(),
                        keys.translation
                            .iter()
                            .map(|(_, v)| rest[bone] + crate::wow_to_myth(*v))
                            .collect(),
                        InterpolationMode::Linear,
                    )),
                );
            }
            if !keys.rotation.is_empty() {
                add(
                    TargetPath::Rotation,
                    TrackData::Quaternion(KeyframeTrack::new(
                        keys.rotation.iter().map(|(t, _)| *t).collect(),
                        keys.rotation
                            .iter()
                            .map(|(_, v)| basis * Quat::from_array(*v) * basis.inverse())
                            .collect(),
                        InterpolationMode::Linear,
                    )),
                );
            }
            if !keys.scale.is_empty() {
                add(
                    TargetPath::Scale,
                    TrackData::Vector3(KeyframeTrack::new(
                        keys.scale.iter().map(|(t, _)| *t).collect(),
                        keys.scale
                            .iter()
                            .map(|(_, v)| Vec3::new(v[1], v[2], v[0]))
                            .collect(),
                        InterpolationMode::Linear,
                    )),
                );
            }
        }
        clips.push(publish_sequence(prefab, animation, tracks, targets));
    }
    Ok(clips)
}

fn publish_sequence(
    prefab: &mut Prefab,
    animation: &ModelAnimation,
    tracks: Vec<Track>,
    targets: Vec<usize>,
) -> ModelClip {
    let name = format!("anim_{}_seq_{}", animation.anim_id, animation.seq_index);
    let mut clip = AnimationClip::new(name.clone(), tracks);
    clip.duration = animation.duration;
    clip.events = animation
        .events
        .iter()
        .map(|e| AnimationEvent::new(e.time, String::from_utf8_lossy(&e.ident)))
        .collect();
    prefab.animations.push(Arc::new(clip));
    prefab.animation_target_nodes.push(targets);
    ModelClip {
        name,
        anim_id: animation.anim_id,
        sequence: animation.seq_index,
        duration: animation.duration,
        looping: animation.looping,
        events: animation.events.clone(),
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "model_appearance_cache_tests.rs"]
mod appearance_cache_tests;

#[cfg(test)]
mod doodad_rig_tests {
    use super::*;
    use myth::resources::RenderableMaterialTrait;

    fn uv1_model() -> crate::DecodedModel {
        let mut model = crate::DecodedModel::static_mesh(
            "uv1-base",
            vec![
                [-1., -1., -2.],
                [1., -1., -2.],
                [1., 1., -2.],
                [-1., 1., -2.],
            ],
            vec![[0., 0., 1.]; 4],
            vec![[0.25, 0.5]; 4],
            vec![0, 1, 2, 0, 2, 3],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        let mesh = &mut model.meshes[0];
        mesh.emissive = true;
        mesh.two_sided = true;
        mesh.uvs2 = vec![[0.75, 0.5]; 4];
        mesh.stage1 = Some(benilla_formats::TextureStage {
            texture: Some("uv1-colors".into()),
            wrap_x: false,
            wrap_y: false,
            env_map: false,
            combine: 1,
            uv_anim: None,
            uv_seq: None,
            uv_rot_seq: None,
            uv_scale_seq: None,
        });
        model.textures.insert(
            "uv1-colors".into(),
            crate::DecodedTexture {
                width: 2,
                height: 1,
                mips: vec![vec![255, 0, 0, 255, 0, 255, 0, 255]],
            },
        );
        model
    }

    #[test]
    fn second_uv_stream_survives_interleaved_publication_and_selects_its_own_sampler() {
        let assets = AssetServer::new();
        let published = publish_decoded_model(&assets, &uv1_model(), None).unwrap();
        let prefab = assets.prefabs.get(published.handle).unwrap();
        let mesh = prefab.nodes[1].mesh.as_ref().unwrap();
        let geometry = assets.geometries.get(mesh.geometry).unwrap();
        let uv = geometry
            .get_attribute("uv1")
            .expect("second vertex UV stream");
        let bytes = uv.data.as_ref().unwrap();
        for i in 0..4 {
            let offset = uv.offset as usize + i * uv.stride as usize;
            let x = f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            assert_eq!(x, 0.75);
        }
        assert!(geometry.static_vertex_streams());
        let material = assets.materials.get(mesh.material).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.stage1_uv_offset().z, 1.0);
        assert!(surface.shader_defines().contains("HAS_STAGE1_MAP"));

        // Material clocks must retain another publisher's light/highlight fields
        // and stage selection, while repairing actual current sample fields.
        surface.set_tint(Vec4::new(0., 0., 0., 0.375));
        surface.set_modes(Vec4::new(0., 2., 3., 4.));
        surface.set_source_tag(0x8000_0040);
        surface.set_highlight(Vec4::splat(0.25));
        let contract = crate::model_material::ModelMaterialContract::from_mesh(
            &uv1_model().meshes[0],
            Default::default(),
        );
        let sample = crate::material_animation::MaterialSample {
            alpha: 0.5,
            tint: [0.25, 0.5, 0.75],
            stage1_uv_offset: [-0.5, 0.25],
            ..Default::default()
        };
        for publish_pipeline in [false, true] {
            surface.set_stage1_uv_offset(Vec4::ZERO);
            surface.settings_mut().depth_write = false;
            apply_sample_with_pipeline(
                surface,
                &contract,
                sample,
                publish_pipeline,
                #[cfg(feature = "scene-profile")]
                None,
            );
            assert_eq!(surface.stage1_uv_offset(), Vec4::new(-0.5, 0.25, 1., 0.));
            assert_eq!(surface.tint(), Vec4::new(0.25, 0.5, 0.75, 0.375));
            assert_eq!(surface.instance(), Vec4::new(1., 1., 1., 0.5));
            let modes = surface.modes();
            assert_eq!(Vec3::new(modes.y, modes.z, modes.w), Vec3::new(2., 3., 4.));
            assert_eq!(surface.source_tag(), 0x8000_0040);
            assert_eq!(surface.highlight(), Vec4::splat(0.25));
            assert_eq!(surface.settings().depth_write, publish_pipeline);
        }
    }

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn gpu_second_uv_stage_samples_authored_coordinates_and_its_independent_transform() {
        use myth::prelude::*;
        let mut engine = Engine::new(RendererInitConfig::default(), RendererSettings::default());
        pollster::block_on(engine.init_headless(32, 32, None)).unwrap();
        let published = publish_decoded_model(&engine.assets, &uv1_model(), None).unwrap();
        let batch = published.published_batch(0).unwrap();
        let prefab = engine.assets.prefabs.get(published.handle).unwrap();
        let mesh = prefab.nodes[1].mesh.as_ref().unwrap().clone();
        let material = engine.assets.materials.get(mesh.material).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        let scene = engine.scene_manager.create_active();
        scene.background.set_mode(BackgroundMode::color(0., 0., 0.));
        scene
            .tone_mapping
            .set_mode(myth::resources::ToneMappingMode::Linear);
        scene.tone_mapping.set_exposure(1.);
        scene.tone_mapping.set_gamma(1.);
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);
        scene.ssss.set_enabled(false);
        scene.add_mesh(mesh);
        let camera = scene.add_camera(Camera::new_perspective(60., 1., 0.1));
        scene.active_camera = Some(camera);
        let mut render = |offset: f32| {
            let mut sample = crate::material_animation::MaterialSample::default();
            sample.stage1_uv_offset = [offset, 0.];
            apply_sample(surface, &batch.materials.steady, sample);
            for _ in 0..2 {
                engine.update(0.);
                engine.compose_frame().unwrap().render();
            }
            let pixels = engine.readback_pixels().unwrap();
            pixels[(16 * 32 + 16) * 4..(16 * 32 + 16) * 4 + 4].to_vec()
        };
        let green = render(0.);
        assert!(
            green[1] > 150 && green[0] < 10,
            "UV1 must select green: {green:?}"
        );
        let red = render(-0.5);
        assert!(
            red[0] > 150 && red[1] < 10,
            "stage1-only scroll must select red: {red:?}"
        );
    }

    // Retained from the replaced Game publisher: sharing must not pin resources.
    #[test]
    fn appearance_publication_shares_and_releases_only_after_final_scene_lease() {
        let assets = AssetServer::new();
        let decoded = crate::DecodedModel::static_mesh(
            "lease-test",
            vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            vec![[0., 0., 1.]; 3],
            vec![[0., 0.]; 3],
            vec![0, 1, 2],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        let appearance = crate::NativeAppearance {
            key: "lease-test".into(),
            model: serde_json::Value::Null,
            decoded: Arc::new(decoded),
        };
        let a = publish_appearance(&assets, &appearance).unwrap();
        let b = publish_appearance(&assets, &appearance).unwrap();
        assert_eq!(a.handle, b.handle);
        let handle = a.handle;
        let geometry = assets.prefabs.get(handle).unwrap().nodes[1]
            .mesh
            .as_ref()
            .unwrap()
            .geometry;
        drop(a);
        assert!(assets.prefabs.get(handle).is_some());
        drop(b);
        assert!(assets.prefabs.get(handle).is_none());
        assert!(assets.geometries.get(geometry).is_none());
        let other = AssetServer::new();
        let c = publish_appearance(&other, &appearance).unwrap();
        assert!(other.prefabs.get(c.handle).is_some());
        assert!(assets.prefabs.get(handle).is_none());
    }

    #[test]
    fn placed_rest_pose_keeps_event_clock_without_a_rig_and_preserves_live_exceptions() {
        let mut skeleton = Skeleton {
            bones: vec![benilla_formats::SkeletonBone {
                parent: -1,
                pivot: [0.; 3],
                key_bone: -1,
                billboard: None,
                parent_arm: None,
            }],
        };
        let mut idle = ModelAnimation {
            anim_id: 0,
            seq_index: 3,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.,
            looping: true,
            move_speed: 0.,
            blend_time: 0.,
            bounds_center: [0.; 3],
            bounds_radius: 1.,
            bounds_min: [-1.; 3],
            bounds_max: [1.; 3],
            frequency: 1,
            variation_next: None,
            min_replay: 0,
            max_replay: 0,
            bones: vec![],
            events: vec![benilla_formats::AnimEvent {
                time: 0.25,
                ident: *b"$SND",
                data: 7,
                bone: 0,
                position: [0.; 3],
            }],
        };
        assert!(!doodad_needs_rig(&skeleton, &[idle.clone()], 0, &[]));
        let mut prefab = Prefab::new();
        prefab.nodes.push(PrefabNode::new());
        let clocks = publish_rig(&mut prefab, &skeleton, &[&idle], false).unwrap();
        assert_eq!(prefab.nodes.len(), 1);
        assert!(prefab.skeletons.is_empty());
        assert_eq!(clocks[0].sequence, 3);
        assert_eq!(clocks[0].events[0].data, 7);
        assert_eq!(prefab.animations[0].duration, 1.);
        assert!(prefab.animations[0].tracks.is_empty());
        assert!(prefab.animation_target_nodes[0].is_empty());

        // An off-rest constant poses a live rig. Other selectable sequences
        // do not change the placed model's loader-idle content gate.
        idle.bones.push(benilla_formats::BoneKeys {
            bone: 0,
            translation: vec![(0., [1., 0., 0.])],
            rotation: vec![],
            scale: vec![],
        });
        assert!(doodad_needs_rig(&skeleton, &[idle.clone()], 0, &[]));
        assert!(!doodad_needs_rig(&skeleton, &[idle], 4, &[]));
        let globals = [benilla_formats::GlobalSeqBone {
            bone: 0,
            translation: Some(benilla_formats::GlobalSeqChannel {
                period_ms: 1000,
                keys: vec![(0, [0.; 3])],
            }),
            rotation: None,
            scale: None,
        }];
        assert!(doodad_needs_rig(&skeleton, &[], 0, &globals));
        skeleton.bones[0].billboard = Some(benilla_formats::BillboardKind::Spherical);
        assert!(doodad_needs_rig(&skeleton, &[], 0, &[]));
        skeleton.bones[0].billboard = None;
        skeleton.bones[0].parent_arm = Some(benilla_formats::ParentArm {
            ignore_translate: true,
            basis: benilla_formats::ParentBasis::Keep,
        });
        assert!(doodad_needs_rig(&skeleton, &[], 0, &[]));
    }
}


#[cfg(test)]
mod source_form_admission_tests {
    use super::*;
    use crate::static_gx::FormAdmission;

    fn model() -> crate::DecodedModel {
        crate::DecodedModel::static_mesh("source-form", vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]],
            vec![[0.,0.,1.];3], vec![[0.,0.];3], vec![0,1,2], vec![255;4], [1,1]).unwrap()
    }
    fn skeleton() -> Skeleton {
        Skeleton { bones: vec![benilla_formats::SkeletonBone {
            parent: -1, pivot: [0.;3], key_bone: -1, billboard: None, parent_arm: None,
        }] }
    }
    fn clip(id: u16, index: usize) -> ModelAnimation {
        ModelAnimation { anim_id:id, seq_index:index, start_ms:0, end_ms:1000, duration:1.,
            looping:true, move_speed:0., blend_time:0., bounds_center:[0.;3], bounds_radius:1.,
            bounds_min:[-1.;3], bounds_max:[1.;3], frequency:1, variation_next:None, min_replay:0, max_replay:0,
            bones:vec![], events:vec![] }
    }
    fn identity_channel(clip: &mut ModelAnimation) {
        clip.bones.push(benilla_formats::BoneKeys { bone:0,
            translation:vec![(0.,[0.;3])], rotation:vec![], scale:vec![] });
    }
    fn forms(meshes: &[RenderSubmesh], clips: &[ModelAnimation]) -> Arc<[FormAdmission]> {
        prepare_source_form_admission(meshes, &skeleton(), clips, 0, &[], false)
    }

    #[test]
    fn source_form_complete_publication_and_unknown_legacy_are_distinct() {
        let assets=AssetServer::new();
        let mut decoded=model();
        let unknown=publish_decoded_model(&assets,&decoded,None).unwrap();
        assert!(!unknown.has_rig && unknown.clips.is_empty());
        assert!(unknown.source_form_admission(0).is_none());
        let known=forms(&decoded.meshes,&[]);
        decoded.source_info=Some(Arc::new(ModelSourceInfo {
            form_admission:Some(known.clone()), ..Default::default()
        }));
        let published=publish_decoded_model(&assets,&decoded,None).unwrap();
        assert_eq!(published.source_form_admission(0),Some(FormAdmission::default()));
        assert!(published.source_form_admission(1).is_none());
        assert!(Arc::ptr_eq(published.form_admission.as_ref().unwrap(),&known));
        let mut legacy=serde_json::to_value(decoded.source_info.as_deref().unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("form_admission");
        let legacy:ModelSourceInfo=serde_json::from_value(legacy).unwrap();
        assert!(legacy.form_admission.is_none());
        decoded.source_info=Some(Arc::new(legacy));
        assert!(publish_decoded_model(&assets,&decoded,None).unwrap().source_form_admission(0).is_none());
    }

    #[test]
    fn source_form_sound_host_is_independent_of_pose_rig_and_scans_idle_family() {
        let mesh=model().meshes;
        let mut rest=clip(0,0); identity_channel(&mut rest);
        let mut sound=rest.clone(); sound.seq_index=1;
        sound.events.push(benilla_formats::AnimEvent { time:0.25, ident:*b"$SND", data:7, bone:0, position:[0.;3] });
        assert!(!doodad_needs_rig(&skeleton(),&[rest.clone(),sound.clone()],0,&[]));
        assert!(forms(&mesh,&[rest.clone(),sound.clone()])[0].animated);
        sound.anim_id=4;
        assert!(!forms(&mesh,&[rest,sound])[0].animated, "another family's sound is not the idle arm");
        let mut sound_only=clip(0,0);
        sound_only.events.push(benilla_formats::AnimEvent { time:0., ident:*b"$SND", data:1, bone:0, position:[0.;3] });
        assert!(!forms(&mesh,&[sound_only])[0].animated, "no ModelAnimations owner when no channel/global/sequence consumer");
    }

    #[test]
    fn source_form_all_idle_variations_and_global_host_consumers_are_preserved() {
        let mut mesh=model().meshes;
        let rest=clip(0,0); let mut moves=clip(0,1);
        moves.bones.push(benilla_formats::BoneKeys { bone:0,translation:vec![(0.,[1.,0.,0.])],rotation:vec![],scale:vec![] });
        assert!(forms(&mesh,&[rest,moves.clone()])[0].animated, "later idle variation moves even when the first holds rest");
        moves.anim_id=4;
        assert!(!forms(&mesh,&[moves])[0].animated, "non-idle posing alone does not create a FirstSeq host");
        let globals=[benilla_formats::GlobalSeqBone { bone:0, translation:Some(benilla_formats::GlobalSeqChannel {
            period_ms:1000,keys:vec![(0,[0.;3])], }),rotation:None,scale:None }];
        assert!(prepare_source_form_admission(&mesh,&skeleton(),&[],0,&globals,false)[0].animated);
        mesh[0].billboard=Some(benilla_formats::Billboard { pivot:[0.;3],bone:0,
            kind:benilla_formats::BillboardKind::Spherical,scale_anim:None,seq_translations:vec![] });
        assert!(!prepare_source_form_admission(&mesh,&skeleton(),&[],0,&globals,false)[0].animated);
        assert!(prepare_source_form_admission(&mesh,&skeleton(),&[],0,&globals,true)[0].animated, "emitter or ribbon is a host consumer even on all-card models");
    }

    #[test]
    fn source_form_shared_sections_and_sequence_owner_keep_original_indices() {
        let assets=AssetServer::new(); let mut decoded=model();
        let mut empty=decoded.meshes[0].clone(); empty.positions.clear(); empty.indices.clear(); empty.uvs.clear(); empty.normals.clear();
        decoded.meshes=vec![decoded.meshes[0].clone(),empty,decoded.meshes[0].clone()];
        decoded.meshes[0].section=Some(7); decoded.meshes[1].section=None; decoded.meshes[2].section=Some(7);
        let uv=benilla_formats::SeqLoops::new(vec![Some(benilla_formats::KeyAnim {
            period:1.,step:false,wrap:true,gseq:false,keys:vec![(0.,[0.,0.]),(1.,[1.,0.])]
        })]).unwrap();
        decoded.meshes[2].uv_seq=Some(uv);
        let mut sound=clip(0,0); identity_channel(&mut sound);
        sound.events.push(benilla_formats::AnimEvent { time:0.,ident:*b"$SND",data:1,bone:0,position:[0.;3] });
        let known=forms(&decoded.meshes,&[sound]);
        assert!(known[0].shared_geometry && known[2].shared_geometry);
        assert!(!known[1].shared_geometry);
        assert!(!known[0].sequence_owned && known[2].sequence_owned);
        decoded.source_info=Some(Arc::new(ModelSourceInfo { form_admission:Some(known.clone()),..Default::default() }));
        let copied=decoded.clone();
        assert!(Arc::ptr_eq(decoded.source_info.as_ref().unwrap(),copied.source_info.as_ref().unwrap()));
        let wire:crate::DecodedModel=serde_json::from_value(serde_json::to_value(&copied).unwrap()).unwrap();
        let published=publish_decoded_model(&assets,&wire,None).unwrap();
        assert_eq!(published.drawable_batches,2);
        assert!(published.source_batch(1).unwrap().positions.is_empty());
        for index in 0..3 { assert_eq!(published.source_form_admission(index),Some(known[index])); }
        let clone=published.clone();
        assert!(Arc::ptr_eq(published.form_admission.as_ref().unwrap(),clone.form_admission.as_ref().unwrap()));
        assert_eq!(clone.source_form_admission(2),Some(known[2]));
        Arc::make_mut(decoded.source_info.as_mut().unwrap()).form_admission=Some(Arc::from(vec![FormAdmission::default()]));
        assert!(publish_decoded_model(&assets,&decoded,None).unwrap().source_form_admission(0).is_none(), "mismatched partial table does not shift onto drawable indices");
    }
}


impl PublishedModel {
    /// Full-source eligibility only. Per-instance source SRT, alpha, geometry,
    /// current prefab and material checks still belong to the native factory.
    pub fn source_static_cell_eligible(&self) -> bool {
        self.source_static_cell && !self.has_rig && self.global_bones.is_empty()
            && self.equipment_attachments.is_empty() && self.drawable_batches > 0
            && self.form_admission.as_ref().is_some_and(|facts| facts.len()==self.source_batches.len()
                && facts.iter().all(|fact| !fact.animated && !fact.sequence_owned && !fact.shared_geometry))
    }
    pub fn native_cell_mesh_templates(&self, assets:&AssetServer) -> Option<Vec<(usize,Mesh)>> {
        if !self.source_static_cell_eligible() {return None}
        let prefab=assets.prefabs.get(self.handle)?;
        if !self.prefab_snapshot_matches(&prefab) {return None}
        if self.source_geometry_epochs.len()!=self.source_prefab_nodes.len() {return None}
        self.source_prefab_nodes.iter().zip(self.source_geometry_epochs.iter())
            .map(|(&(batch,index),&expected)| {
                let mesh=prefab.nodes.get(index)?.mesh.clone()?;
                let (geometry,version,identity)=assets.geometries.get_entry_with_identity(mesh.geometry)?;
                ((version,identity,geometry.layout_version(),geometry.structure_version(),geometry.data_version())==expected).then_some((batch,mesh))
            }).collect()
    }
    pub fn native_cell_source_is_current(&self, assets: &AssetServer) -> bool {
        assets.prefabs.get(self.handle).is_some_and(|prefab| self.prefab_snapshot_matches(&prefab)
            && self.source_geometry_epochs.len()==self.source_prefab_nodes.len()
            && self.source_prefab_nodes.iter().zip(self.source_geometry_epochs.iter()).all(|(&(_,index),&expected)| {
                prefab.nodes.get(index).and_then(|node|node.mesh.as_ref()).is_some_and(|mesh|
                    assets.geometries.get_entry_with_identity(mesh.geometry).is_some_and(|(geometry,v,id)|
                        (v,id,geometry.layout_version(),geometry.structure_version(),geometry.data_version())==expected))
            }))
    }
    /// A positively classified native cell creates only hierarchy/pick nodes.
    /// Original meshes remain call-local templates until consumed by WorldRooms.
    /// Unknown edited prefabs leave Scene untouched and use the ordinary factory.
    pub fn instantiate_native_cell_logical(&self, scene: &mut Scene, assets: &AssetServer)
        -> Result<Option<(NodeHandle, ModelInstanceParts)>>
    {
        if !self.source_static_cell_eligible() { return Ok(None); }
        let Some(prefab)=assets.prefabs.get(self.handle) else { return Ok(None); };
        if !self.prefab_snapshot_matches(&prefab) || self.native_cell_mesh_templates(assets).is_none() { return Ok(None); }
        // This first native slice owns exactly one root and direct batch
        // leaves. The original node map proves the same closed scope later;
        // an added/reparented child can therefore force an ordinary query.
        if prefab.nodes.len()!=self.source_prefab_nodes.len()+1 || prefab.root_indices!=[0]
            || prefab.nodes[0].children_indices.iter().copied().ne(self.source_prefab_nodes.iter().map(|&(_,index)|index))
            || self.source_prefab_nodes.iter().any(|&(_,index)|!prefab.nodes[index].children_indices.is_empty()) {
            return Ok(None);
        }
        let mut logical=prefab.as_ref().as_ref().clone();
        let mut templates=Vec::with_capacity(self.source_prefab_nodes.len());
        for &(_,index) in self.source_prefab_nodes.iter() {
            let Some(mesh)=logical.nodes.get_mut(index).and_then(|node|node.mesh.take()) else { return Ok(None); };
            templates.push(mesh);
        }
        // The full-source gate excludes hosts. Preserve structural transforms,
        // names and exact source indices without creating renderable leaves.
        logical.animations.clear();
        let (root,nodes)=scene.instantiate_with_node_map(&logical);
        let batches=self.source_prefab_nodes.iter().map(|&(batch,index)|(batch,nodes[index])).collect();
        Ok(Some((root,ModelInstanceParts {scene:scene.id(),root,prefab:self.handle,
            lease:self._lease.as_ref().unwrap().clone(),batches,logical_meshes:templates,logical_source_root:Some(nodes[0])})))
    }
    pub fn install_native_cell_fallback_order(&self, scene:&mut Scene, root:NodeHandle, nodes:&[(usize,NodeHandle)]) {
        crate::source_order_metadata::rebind_ranges_with_nodes(scene,root,self.source_batches(),&self.source_order_ranges,nodes);
    }
}
