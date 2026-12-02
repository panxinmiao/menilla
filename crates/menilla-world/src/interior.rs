//! Resident source environment, one camera verdict, and Myth instance publication.
//! Algorithms live in benilla-assets; this adapter owns renderer/node lifetimes only.
use super::effects::EffectPolicy;
use crate::runtime::source_doodads::{doodad_fade_alpha as doodad_fade, doodad_fade_band};
use anyhow::{Context, Result};
use benilla_formats::{Chain, ChunkMesh};
#[cfg(test)]
use benilla_formats::RenderSubmesh;
use menilla_assets::{
    environment_data::{PlacementId, RegionEnvironment, WmoPlacement},
    environment_extract,
    material_animation::{MaterialAnimation, ModelAnimationKind},
    model_lighting::{ModelLightHeader, PackedPointLight, ResolvedModelLighting, WorldPointLight},
    model_material::{AlphaLane, ModelFadeMaterials, ShadeSelector},
    source_entity_light::{
        AppliedLaw, EntityLightFrame, EntityLightState, FirstPart, GroundShade, ShadeResolve,
    },
    source_light_gpu::SourceLightPublisher,
    source_prop_light::{interior_light_up, PropLight, PropLobeLight},
    source_wmo_portal::{
        body::{BodyVisibilityFrame, UnitRoomClaim},
        visibility::{ExteriorGate, PieceLane},
        Aabb, CameraQuery, CameraVerdict, PreparedEnvironment, PreparedGroundPiece,
        SourceGroundQuery,
    },
    source_world_lights::{self, PreparedWmoLighting, StaticM2LightInput},
    surface_material::WowSurfaceMaterial,
    InstanceAdmission, ModelInstanceParts, PublishedModel, PublishedModelBatch,
    RoomMaterialSample, RoomMaterialSamples,
};
use myth::{
    assets::AssetServer,
    prelude::*,
    resources::MaterialHandle,
    scene::{BehaviorContext, BehaviorMetadata, BehaviorOwner, BehaviorPhase, BehaviorResult},
};
use parking_lot::RwLock;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use web_time::Instant;
mod audio;
mod native_cells;
mod outdoor_regions;
mod rigid_placement;
mod wmo_prop_regions;
mod constant_visibility;
#[cfg(test)]
use menilla_assets::model_material::ModelMaterialContract;
mod visibility_reuse;
use constant_visibility::ConstantVisibilityMemo;
#[cfg(test)]
use visibility_reuse::PartVisibilityKey;
use visibility_reuse::{PartWriterMemo, SceneVisibilityMemo};
use wmo_prop_regions::{WmoPropRegions, WmoPropView};

/// Opt-in measurements of the existing publication walk; no decisions change.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModelPublicationProfile {
    pub bindings: u64,
    pub parts: u64,
    pub entities: u64,
    pub constant_publications: u64,
    pub visible_parts: u64,
    pub writer_reuses: u64,
    #[cfg(test)]
    pub(crate) moving_carrier_parts: usize,
    #[cfg(test)]
    pub(crate) moving_carrier_parts_reused: usize,
    pub part_writes: u64,
    pub scene_visibility_reused: bool,
    times: [Duration; 5],
    legacy_timings_measured: bool,
    #[cfg(feature = "scene-profile")]
    pub classification_profiled: bool,
    #[cfg(feature = "scene-profile")]
    pub classification_sample_phase: u8,
    #[cfg(feature = "scene-profile")]
    pub classification_samples: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_missing_roots: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_light_models: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_geometry_changes: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_entities: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_fades: u64,
    /// Ordered comparisons in sampled distance-fade branches. `gt7` includes
    /// positive infinity; `nonfinite` overlaps these bins rather than summing
    /// with them. A NaN radius belongs only to `nonfinite`.
    #[cfg(feature = "scene-profile")]
    pub classification_fade_radius_le7: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_fade_radius_gt7: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_fade_radius_nonfinite: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_no_authored_bounds: u64,
    /// Conservative stateless-row population probe, not a publication skip.
    /// Light input means active nonempty payload; decoded empty sources stay registered.
    #[cfg(feature = "scene-profile")]
    pub classification_pure_static_rows: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_props: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_ground: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_empty_clock_pairs: u64,
    #[cfg(feature = "scene-profile")]
    pub classification_empty_clock_time: Duration,
    #[cfg(feature = "scene-profile")]
    classification_times: [Duration; 7],
}
impl ModelPublicationProfile {
    /// The full per-binding clocks run only in legacy mode.
    pub fn legacy_timings_available(&self) -> bool {
        self.legacy_timings_measured
    }

    /// Explicit native observer mode. Existing profiling flags still select
    /// their original behavior when the observer is off.
    #[doc(hidden)]
    pub fn observer_mode() -> Option<&'static str> {
        static MODE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| {
            match std::env::var("MENILLA_MODEL_PUBLICATION_OBSERVER").as_deref() {
                Ok("counts") => Some("counts"),
                Ok("legacy") => Some("legacy"),
                Ok("sparse") => Some("sparse"),
                _ => None,
            }
        })
    }

    pub fn timings(&self) -> [(&'static str, Duration); 5] {
        [
            ("model_classification", self.times[0]),
            ("model_part_visibility_publication", self.times[1]),
            ("model_admission_mixers", self.times[2]),
            ("model_effect_policy", self.times[3]),
            ("model_terrain_lights", self.times[4]),
        ]
    }
    #[cfg(feature = "scene-profile")]
    pub fn classification_timings(&self) -> [(&'static str, Duration); 7] {
        [
            ("root_transform", self.classification_times[0]),
            ("placed_m2_lights", self.classification_times[1]),
            ("geometry_and_output_setup", self.classification_times[2]),
            (
                "entity_classify_or_distance_fade",
                self.classification_times[3],
            ),
            ("prop_light", self.classification_times[4]),
            ("nonentity_ground", self.classification_times[5]),
            ("common_part_gate", self.classification_times[6]),
        ]
    }
    #[cfg(feature = "scene-profile")]
    fn classification_checkpoint(&mut self, phase: &mut Option<Instant>, index: usize) {
        if let Some(start) = phase {
            let now = Instant::now();
            self.classification_times[index] += now.duration_since(*start);
            *start = now;
        }
    }
}
fn profile_publication() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("MENILLA_PROFILE").is_ok_and(|v| v == "1"))
}
#[cfg(feature = "scene-profile")]
fn profile_classification() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("MENILLA_CLASSIFICATION_PROFILE").is_ok_and(|v| v == "1"))
}

#[derive(Clone, Copy, PartialEq)]
struct PartGate {
    visible: bool,
    alpha: f32,
    interior: Option<bool>,
    fog: bool,
    slot: Option<u16>,
    shade: Option<f32>,
    shade_byte: u8,
    body_alpha: Option<f32>,
    body_tint: Option<[u8; 3]>,
    despawn: bool,
    despawn_constant: Option<f32>,
    placed: bool,
    steady_interior_prop: bool,
}
impl Default for PartGate {
    fn default() -> Self {
        Self {
            visible: true,
            alpha: 1.,
            interior: None,
            fog: false,
            slot: None,
            shade: None,
            shade_byte: 0,
            body_alpha: None,
            body_tint: None,
            despawn: false,
            despawn_constant: None,
            placed: false,
            steady_interior_prop: false,
        }
    }
}
// Source InteriorLit::steady_material: Matte keeps the exterior shader and
// its shade-byte payload. Only Bake consumes an interior probe-slot payload.
fn interior_probe_law(law: AppliedLaw) -> bool {
    matches!(law, AppliedLaw::Bake(_))
}
#[derive(Clone)]
pub struct ModelVisibilityGate(Arc<RwLock<PublishedPartGates>>);

struct PublishedPartGates {
    parts: Vec<PartGate>,
    all_hidden: bool,
}
impl PublishedPartGates {
    fn new(parts: Vec<PartGate>) -> Self {
        let all_hidden = !parts.iter().any(|gate| gate.visible);
        Self { parts, all_hidden }
    }

    fn edit(&mut self) -> &mut [PartGate] {
        // Partial edits can make a leaf visible. Only a complete room
        // publication can subsequently certify that the whole WMO is hidden.
        self.all_hidden = false;
        &mut self.parts
    }
}
impl std::ops::Deref for PublishedPartGates {
    type Target = [PartGate];

    fn deref(&self) -> &Self::Target {
        &self.parts
    }
}
struct Part {
    batch: usize,
    node: NodeHandle,
    geometry: myth::resources::GeometryHandle,
    geometry_epoch: Option<(u32, u64)>,
    geometry_bound: Option<myth::resources::geometry::BoundingBox>,
    material: MaterialHandle,
    source: Arc<PublishedModelBatch>,
    group: Option<u16>,
    bound: Option<Aabb>,
    constant: Option<ConstantPart>,
    last_published: Option<PartGate>,
    logical: Option<Box<native_cells::LogicalCellPart>>,
    native_material: Option<native_cells::NativeMaterialLease>,
}

/// One physical source leaf and the opaque draw its region may replace.
#[derive(Clone)]
pub(crate) struct RetainedDrawPart {
    pub node: NodeHandle,
    pub item: menilla_assets::static_gx::Item,
    pub draw: myth::renderer::OpaqueDrawIdentity,
}
pub(crate) struct RetainedWmoSource {
    pub root: NodeHandle,
    pub parts: RetainedRegionParts,
}
/// Borrowed frame views preserve the source inspection API without cloning
/// every hidden Item/geometry Arc into another per-frame Vec.
pub(crate) struct RetainedRegionParts {
    shared: Arc<[RetainedDrawPart]>,
    // A resident placement with no drawn leaves needs no per-leaf frame storage.
    states: Option<Vec<menilla_assets::static_gx::ItemState>>,
}
impl RetainedRegionParts {
    pub fn len(&self) -> usize {
        self.shared.len()
    }
    pub fn shared(&self) -> &Arc<[RetainedDrawPart]> {
        &self.shared
    }
    pub fn has_drawn_parts(&self) -> bool {
        self.states.is_some()
    }
    pub fn state(&self, index: usize) -> menilla_assets::static_gx::ItemState {
        debug_assert!(index < self.shared.len());
        self.states
            .as_ref()
            .map_or_else(Default::default, |states| states[index])
    }
    pub fn iter(&self) -> RetainedDrawPartIter<'_> {
        RetainedDrawPartIter {
            parts: self,
            index: 0,
        }
    }
}
pub(crate) struct RetainedDrawPartView<'a> {
    source: &'a RetainedDrawPart,
    pub state: menilla_assets::static_gx::ItemState,
}
impl std::ops::Deref for RetainedDrawPartView<'_> {
    type Target = RetainedDrawPart;
    fn deref(&self) -> &Self::Target {
        self.source
    }
}
pub(crate) struct RetainedDrawPartIter<'a> {
    parts: &'a RetainedRegionParts,
    index: usize,
}
impl<'a> Iterator for RetainedDrawPartIter<'a> {
    type Item = RetainedDrawPartView<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        let source = self.parts.shared.get(self.index)?;
        let state = self.parts.state(self.index);
        self.index += 1;
        Some(RetainedDrawPartView { source, state })
    }
}
impl<'a> IntoIterator for &'a RetainedRegionParts {
    type Item = RetainedDrawPartView<'a>;
    type IntoIter = RetainedDrawPartIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
struct RetainedWmoCandidate {
    source_index: usize,
    bound: Option<myth::resources::geometry::BoundingBox>,
}
struct RetainedWmoCache {
    transform: menilla_assets::static_gx::PlacementTransform,
    candidates: Vec<RetainedWmoCandidate>,
    parts: Arc<[RetainedDrawPart]>,
    source_to_item: Vec<Option<usize>>,
}
struct RetainedWmoLive {
    draw: myth::renderer::OpaqueDrawIdentity,
    texture: Option<myth::resources::TextureHandle>,
    order: u16,
}
#[derive(Clone, Copy)]
struct ConstantPart {
    visible: bool,
    alpha: f32,
    // This lane has no material-clock writer to restore a tinted surface.
    // Capture its own original RGB, not an assumed white instance colour.
    instance_rgb: Option<Vec3>,
}
struct GeometryFrame {
    world: Affine3A,
    center: Vec3,
    radius: f32,
}
struct CarrierPropLight {
    deck: NodeHandle,
    recipe: Arc<PropLight>,
    outdoor_shade: Option<u8>,
}
// These owners are used on entity classification, retained WMO preparation,
// or changes to a binding. Keep them with its boxed source model.
struct ModelBindingResources {
    model: PublishedModel,
    light: EntityLightState,
    retained: RwLock<Option<RetainedWmoCache>>,
    carrier_prop: Option<CarrierPropLight>,
}
/// GameObjects sample indoor light by containment; other wire bodies use a down-ray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoomBodyKind {
    Unit,
    GameObject,
    /// The timetable owns the deck's visibility while it travels between maps.
    AnchoredTransport,
}
struct ModelBinding {
    root: NodeHandle,
    resources: Box<ModelBindingResources>,
    has_authored_bounds: bool,
    has_lit_emitters: bool,
    probe_key: String,
    light_input: Option<Arc<StaticM2LightInput>>,
    parts: Vec<Part>,
    exact_parts: Option<u32>,
    pick_owner: Option<OwnedPickOwner>,
    early_assets: Option<AssetServer>,
    local_bound: Aabb,
    local_center: Vec3,
    source_center: Vec3,
    source_radius: f32,
    has_effect_geometry: bool,
    geometry_frame: Option<GeometryFrame>,
    gate: ModelVisibilityGate,
    placement: Option<PlacementId>,
    groups: Option<Arc<[u16]>>,
    prop: Option<(PlacementId, usize)>,
    prop_light: Option<Arc<source_world_lights::StaticPropLight>>,
    prop_illumination: Option<PropIllumination>,
    // An invalidated alias can still have a publisher holder until its next source-ordered turn.
    release_prop_probe: bool,
    // Install a new source group after the current point-light pass. Rebinding before
    // publication can supersede this assignment or leave the explicit groups in place.
    prop_groups_pending: bool,
    entity: Option<RoomBodyKind>,
    source_pose: bool,
    body_alpha: Option<f32>,
    body_tint: Option<[u8; 3]>,
    despawn_alpha: Option<f32>,
    despawn_nodes: std::collections::BTreeSet<NodeHandle>,
    despawn_constant_alphas: BTreeMap<NodeHandle, f32>,
    body: Option<UnitRoomClaim>,
    ground: GroundShade,
    adt_shade: Option<ShadeSelector>,
    policy: EffectPolicy,
    // Non-owning alias of this binding's publisher holder. None is unattempted;
    // Some(None) preserves a failed allocation without retrying. WorldRooms and
    // its private WorldView publisher share one lifetime: clearing/replacing
    // that publisher in a future host must also clear these aliases. Only the
    // publisher's holder owns/releases the reference, never this copied u16.
    static_probe_slot: Option<Option<u16>>,
    admission: Option<InstanceAdmission>,
    writer_memo: PartWriterMemo,
}
struct PropIllumination {
    reference: Vec3,
    light_up: [f32; 3],
}

impl ModelBinding {
    fn resolve_prop_lighting(&mut self, recipe_changed: bool) {
        let next = self.prop_light.as_ref().and_then(|prop| match &prop.light {
            PropLight::Interior { ambient, diffuse, lights } => {
                let reference = prop.reference_point(&self.resources.model.authored_bounds);
                Some(PropIllumination {
                    reference,
                    light_up: interior_light_up(*ambient, *diffuse, reference, lights),
                })
            }
            PropLight::Exterior => None,
        });
        // A failed allocation is retained for the same input. A true source change
        // replaces its holder only when this binding reaches its normal publish slot.
        let old_anchor = self.prop_illumination.as_ref().map(|light| light.reference);
        let new_anchor = next.as_ref().map(|light| light.reference);
        if self.static_probe_slot.is_some()
            && (old_anchor != new_anchor || (recipe_changed && old_anchor.is_some()))
        {
            self.static_probe_slot = None;
            self.release_prop_probe = true;
        }
        self.prop_illumination = next;
    }
}
struct TerrainBinding {
    nodes: Vec<TerrainPart>,
}
struct TerrainPart {
    node: NodeHandle,
    original_visible: bool,
    bound: Option<Aabb>,
}

pub(crate) type PositionedGroundPiece = (Arc<PreparedGroundPiece>, Affine3A);

/// One immutable ground publication, with resident faces before its GO overlay.
/// Workers retain this token so replacing either segment invalidates their result.
#[derive(Default)]
pub(crate) struct BodyHullPublication {
    base: Arc<Vec<[Vec3; 3]>>,
    overlay: Arc<Vec<[Vec3; 3]>>,
    positioned: Arc<[PositionedGroundPiece]>,
}
impl BodyHullPublication {
    fn from_hulls(base: Arc<Vec<[Vec3; 3]>>) -> Self {
        Self {
            base,
            overlay: Arc::default(),
            positioned: Arc::default(),
        }
    }

    /// Full room preparation/inspection preserves the original face order.
    pub(crate) fn flatten(&self) -> Vec<[Vec3; 3]> {
        let mut faces = Vec::with_capacity(self.base.len() + self.overlay.len());
        faces.extend_from_slice(&self.base);
        faces.extend_from_slice(&self.overlay);
        faces.extend(
            self.positioned
                .iter()
                .flat_map(|(piece, pose)| piece.transformed_faces(*pose)),
        );
        faces
    }
    fn ground_query(&self, raw: Arc<RegionEnvironment>) -> Arc<SourceGroundQuery> {
        if self.positioned.is_empty() {
            Arc::new(SourceGroundQuery::with_body_hulls(raw, &self.flatten()))
        } else {
            let base = Arc::new(SourceGroundQuery::with_body_hulls(raw, &self.base));
            SourceGroundQuery::with_positioned_body_overlay(base, self.positioned.iter().cloned())
        }
    }
}

// Existing source-model index with cold provenance, not a second lookup/cache.
// Weak ownership does not extend the resident WMO parse/byte lifetime.
struct RoomWmoModel {
    index: u32,
    prepared_owner: Option<std::sync::Weak<menilla_assets::scene::PreparedWmo>>,
}

/// CPU-only result owned by the existing source FIFO until its placement lands.
pub(crate) struct PreparedWmoPropLights {
    source: Arc<menilla_assets::scene::PreparedWmo>,
    placement: WmoPlacement,
    entries: Vec<(usize, Arc<source_world_lights::StaticPropLight>)>,
}
impl PreparedWmoPropLights {
    pub(crate) fn prepare(
        source: Arc<menilla_assets::scene::PreparedWmo>,
        id: PlacementId, name_set: u16, at: [f32; 3], rotation: [f32; 3], scale: f32,
    ) -> Result<Self> {
        Self::from_placement(source, WmoPlacement {
            id, model: 0, name_set,
            transform: environment_extract::source_transform(at, rotation, scale),
        })
    }
    fn from_placement(source: Arc<menilla_assets::scene::PreparedWmo>, placement: WmoPlacement) -> Result<Self> {
        let prepared = PreparedWmoLighting::new(&source.environment)?;
        let entries = (0..source.environment.doodads.len()).filter_map(|index| {
            prepared.doodad(&placement, index).map(|light| (index, Arc::new(light)))
        }).collect();
        Ok(Self { source, placement, entries })
    }
    fn matches(&self, source: &Arc<menilla_assets::scene::PreparedWmo>, placement: &WmoPlacement) -> bool {
        let a = &self.placement.transform;
        let b = &placement.transform;
        Arc::ptr_eq(&self.source, source)
            && self.placement.id == placement.id && self.placement.name_set == placement.name_set
            && a.translation.map(f32::to_bits) == b.translation.map(f32::to_bits)
            && a.rotation.map(f32::to_bits) == b.rotation.map(f32::to_bits)
            && a.scale.map(f32::to_bits) == b.scale.map(f32::to_bits)
    }
}

#[derive(Default)]
pub struct WorldRooms {
    raw: RegionEnvironment,
    shared_raw: Option<Arc<RegionEnvironment>>,
    prepared: Option<PreparedEnvironment>,
    frame: Option<CameraVerdict>,
    query: Option<CameraQuery>,
    generation: u32,
    forgotten: BTreeSet<PlacementId>,
    models: BTreeMap<String, RoomWmoModel>,
    #[cfg(test)]
    prepared_prop_light_accepts: usize,
    #[cfg(test)]
    prepared_prop_light_fallbacks: usize,
    #[cfg(test)]
    prepared_prop_light_entries: usize,
    bindings: Vec<ModelBinding>,
    binding_indices: BTreeMap<NodeHandle, usize>,
    /// A previously valid leaf can cross a foreign owner when an existing
    /// node becomes a registered root, even without a scene graph edit.
    pick_root_scope: Arc<()>,
    wmo_prop_regions: WmoPropRegions,
    // Cold membership only, in the original binding order. Admission stays live.
    retained_wmo_indices: Vec<(NodeHandle, usize)>,
    native_cells: Vec<native_cells::NativeCell>,
    outdoor_regions: outdoor_regions::OutdoorRegions,
    terrain: Vec<TerrainBinding>,
    point_lights: Vec<WorldPointLight>,
    published_points: Option<(Vec3, Arc<[PackedPointLight]>)>,
    wmo_lights: Vec<source_world_lights::PlacedPointLight>,
    prop_lights: BTreeMap<(PlacementId, usize), Arc<source_world_lights::StaticPropLight>>,
    m2: BTreeMap<String, Arc<StaticM2LightInput>>,
    ground: Arc<RwLock<Option<Arc<SourceGroundQuery>>>>,
    body_hulls: Arc<BodyHullPublication>,
    publication_profile: Option<ModelPublicationProfile>,
    #[cfg(feature = "scene-profile")]
    classification_sample_phase: u8,
    visibility_scene: SceneVisibilityMemo,
    constant_visibility: ConstantVisibilityMemo,
    #[cfg(test)]
    visibility_force_full: bool,
}
/// Immutable source queries prepared away from the scene/window owner.
pub(crate) struct PreparedRoomRebuild {
    raw: Arc<RegionEnvironment>,
    prepared: PreparedEnvironment,
    ground: Option<(Arc<BodyHullPublication>, Arc<SourceGroundQuery>)>,
    lights: Vec<source_world_lights::PlacedPointLight>,
}

/// An identical writable copy prepared by the existing source worker. This is
/// representation handoff only, never a new room/ground/visibility publication.
pub(crate) struct OwnedRoomSource {
    base: Arc<RegionEnvironment>,
    owned: RegionEnvironment,
}
impl OwnedRoomSource {
    pub(crate) fn prepare(base: Arc<RegionEnvironment>) -> Self {
        let owned = (*base).clone();
        Self { base, owned }
    }
}
impl PreparedRoomRebuild {
    pub(crate) fn prepare(
        raw: Arc<RegionEnvironment>,
        body_hulls: Arc<BodyHullPublication>,
    ) -> Result<Self> {
        Self::prepare_inner(raw, Some(body_hulls))
    }

    /// During streaming, the sibling static collision worker owns the ground
    /// rebuild. A moving deck's current hulls belong to the publication frame.
    pub(crate) fn prepare_for_stream(raw: Arc<RegionEnvironment>) -> Result<Self> {
        Self::prepare_inner(raw, None)
    }

    fn prepare_inner(
        raw: Arc<RegionEnvironment>,
        hulls: Option<Arc<BodyHullPublication>>,
    ) -> Result<Self> {
        let prepared = PreparedEnvironment::new(raw.clone())?;
        let ground = hulls.map(|hulls| {
            let ground = hulls.ground_query(raw.clone());
            (hulls, ground)
        });
        let lights = source_world_lights::region_wmo_lights(&raw)?;
        Ok(Self {
            raw,
            prepared,
            ground,
            lights,
        })
    }
}
/// Borrowed exact prefab leaves owned by an already-bound publication.
#[derive(Clone, Copy)]
pub(crate) struct BoundPickParts<'a> { scene: u32, parts: &'a [Part], owner: Option<&'a OwnedPickOwner> }
struct OwnedPickOwner { decoded: std::sync::Weak<menilla_assets::DecodedModel>, identity: Arc<()> }
impl<'a> BoundPickParts<'a> {
    pub(crate) fn batches(self) -> impl Iterator<Item=(usize,NodeHandle)> + 'a {
        self.parts.iter().map(|part| (part.batch,part.node))
    }
    pub(crate) fn visible_batches<'s>(
        self,
        scene: &'s Scene,
    ) -> impl Iterator<Item = (usize, NodeHandle)> + 's
    where
        'a: 's,
    {
        self.parts.iter().filter_map(move |part| {
            let mesh = scene.mesh(part.node);
            let visible = match &part.logical {
                Some(logical) => mesh.is_none() && logical.mesh.visible,
                None => mesh.is_some_and(|mesh| mesh.visible),
            };
            visible.then_some((part.batch, part.node))
        })
    }
    pub(crate) fn identity(self) -> Option<&'a Arc<()>> {
        self.owner.map(|owner| &owner.identity)
    }
    pub(crate) fn within_root(
        self, scene: &Scene, root: NodeHandle, foreign: impl Fn(NodeHandle) -> bool,
    ) -> bool {
        self.check_links(scene, root, foreign, |_, _| {})
    }
    pub(crate) fn check_links(
        self, scene: &Scene, root: NodeHandle, foreign: impl Fn(NodeHandle) -> bool,
        mut link: impl FnMut(NodeHandle, NodeHandle),
    ) -> bool {
        if self.scene != scene.id() { return false; }
        self.parts.iter().all(|part| {
            let mut node = part.node;
            for _ in 0..=scene.nodes().len() {
                if node == root { return true; }
                if foreign(node) { return false; }
                let Some(parent) = scene.node(node).and_then(|n| n.parent()) else { return false; };
                link(node, parent);
                node = parent;
            }
            false
        })
    }
}
impl WorldRooms {
    pub(crate) fn pick_root_scope(&self) -> &Arc<()> { &self.pick_root_scope }
    pub(crate) fn is_model_root(&self, root: NodeHandle) -> bool {
        self.binding(root).is_some() || self.outdoor_regions.contains(root)
    }
    #[cfg(test)]
    pub(crate) fn is_outdoor_region_root(&self, root: NodeHandle) -> bool {
        self.outdoor_regions.contains(root)
    }
    #[cfg(test)]
    pub(crate) fn is_frame_model_binding(&self, root: NodeHandle) -> bool {
        self.binding(root).is_some()
    }
    /// Successful native publication hands off the exact CPU source allocation.
    /// The tiny owner is replaced on every actual redress, even with the same
    /// decoded Arc/publication, so cached source-sequence readers cannot linger.
    pub(crate) fn publish_pick_source(&mut self, root: NodeHandle, model: &PublishedModel,
        decoded: &Arc<menilla_assets::DecodedModel>) -> Result<()> {
        let binding=self.binding_mut(root).context("native pick room owner missing")?;
        anyhow::ensure!(binding.exact_parts.is_some() && binding.resources.model.same_publication(model),
            "native pick publication differs");
        binding.pick_owner=Some(OwnedPickOwner { decoded:Arc::downgrade(decoded), identity:Arc::new(()) });
        Ok(())
    }
    pub(crate) fn pick_parts_for_decoded(&self, root: NodeHandle, model: &PublishedModel,
        decoded: &Arc<menilla_assets::DecodedModel>) -> Option<BoundPickParts<'_>> {
        let owner=self.binding(root)?.pick_owner.as_ref()?;
        owner.decoded.ptr_eq(&Arc::downgrade(decoded)).then(||self.pick_parts(root,model)).flatten()
    }
    pub(crate) fn logical_pick_parts(&self, root:NodeHandle,model:&PublishedModel)->Option<BoundPickParts<'_>> {
        self.binding(root)?.parts.iter().any(|part|part.logical.is_some()).then(||self.pick_parts(root,model)).flatten()
    }
    pub(crate) fn pick_parts(&self, root: NodeHandle, model: &PublishedModel) -> Option<BoundPickParts<'_>> {
        let binding = self.binding(root)?;
        (binding.exact_parts.is_some() && binding.resources.model.same_publication(model))
            .then_some(BoundPickParts { scene:binding.exact_parts?, parts: &binding.parts, owner:binding.pick_owner.as_ref() })
    }
    fn binding(&self, root: NodeHandle) -> Option<&ModelBinding> {
        let index = *self.binding_indices.get(&root)?;
        self.bindings
            .get(index)
            .filter(|binding| binding.root == root)
    }
    fn binding_mut(&mut self, root: NodeHandle) -> Option<&mut ModelBinding> {
        let index = *self.binding_indices.get(&root)?;
        // An explicit rebind, source-pose claim or actor mutation ends static map ownership.
        self.wmo_prop_regions.demote(index);
        self.bindings
            .get_mut(index)
            .filter(|binding| binding.root == root)
    }
    fn refresh_retained_wmo_index(&mut self, root: NodeHandle) {
        let Some(&index) = self.binding_indices.get(&root) else {
            return;
        };
        let Some(binding) = self.bindings.get(index).filter(|binding| binding.root == root) else {
            return;
        };
        refresh_retained_wmo_index(&mut self.retained_wmo_indices, index, binding);
    }
    #[cfg(test)]
    pub(crate) fn publish_prepared_body_hulls(
        &mut self,
        hulls: Arc<Vec<[Vec3; 3]>>,
        ground: Arc<SourceGroundQuery>,
    ) {
        self.body_hulls = Arc::new(BodyHullPublication::from_hulls(hulls));
        *self.ground.write() = Some(ground);
    }
    /// Publish a query built from these exact shared resident/GO segments.
    /// No resident faces are copied on an ordinary dynamic-body publication.
    #[cfg(test)]
    pub(crate) fn publish_prepared_body_overlay(
        &mut self,
        base: Arc<Vec<[Vec3; 3]>>,
        overlay: Arc<Vec<[Vec3; 3]>>,
        ground: Arc<SourceGroundQuery>,
    ) {
        self.publish_prepared_ground_overlay(base, overlay, Arc::default(), ground);
    }

    pub(crate) fn publish_prepared_ground_overlay(
        &mut self,
        base: Arc<Vec<[Vec3; 3]>>,
        overlay: Arc<Vec<[Vec3; 3]>>,
        positioned: Arc<[PositionedGroundPiece]>,
        ground: Arc<SourceGroundQuery>,
    ) {
        self.body_hulls = Arc::new(BodyHullPublication {
            base,
            overlay,
            positioned,
        });
        *self.ground.write() = Some(ground);
    }
    #[allow(dead_code)] // Explicit constructor for hosts that do not use Default.
    pub fn new() -> Self {
        Self::default()
    }
    pub fn source(&self) -> &RegionEnvironment {
        self.shared_raw.as_deref().unwrap_or(&self.raw)
    }
    /// Share the existing source snapshot with an environment worker. A later
    /// residency mutation uses own_source to detach; publication indices stay.
    pub(crate) fn source_snapshot(&mut self) -> Arc<RegionEnvironment> {
        self.shared_raw
            .get_or_insert_with(|| Arc::new(std::mem::take(&mut self.raw)))
            .clone()
    }
    /// Borrow only an already shared source; do not freeze writable raw input
    /// merely to manufacture work for a detach optimization.
    pub(crate) fn shared_source_snapshot(&self) -> Option<Arc<RegionEnvironment>> {
        self.shared_raw.clone()
    }
    pub(crate) fn adopt_owned_source(&mut self, candidate: OwnedRoomSource) -> bool {
        if !self
            .shared_raw
            .as_ref()
            .is_some_and(|raw| Arc::ptr_eq(raw, &candidate.base))
        {
            return false;
        }
        self.raw = candidate.owned;
        self.shared_raw = None;
        self.reindex_source_models();
        true
    }
    /// Host-decoded immutable geometry uses the same query kernel without a
    /// second copy of its terrain and room payload. Residency edits detach it.
    pub(crate) fn from_environment_with_body(
        raw: Arc<RegionEnvironment>,
        body_hulls: Arc<Vec<[Vec3; 3]>>,
    ) -> Result<Self> {
        let mut rooms = Self {
            body_hulls: Arc::new(BodyHullPublication::from_hulls(body_hulls)),
            shared_raw: Some(raw),
            ..Self::default()
        };
        // The source ground/roof query and room verdict share one immutable
        // residency snapshot, including the host-decoded initialization path.
        rooms.rebuild()?;
        Ok(rooms)
    }
    fn own_source(&mut self) {
        if let Some(raw) = self.shared_raw.take() {
            self.raw = (*raw).clone();
            self.reindex_source_models();
        }
    }
    fn reindex_source_models(&mut self) {
        // The two callers only detach/adopt an exact clone of the current raw
        // source. Preserve known provenance at the same model index; unknown
        // host/raw input never acquires proof merely from a matching path.
        let mut previous = std::mem::take(&mut self.models);
        self.models = self.raw.wmo_models.iter().enumerate().map(|(i, model)| {
            let key = model.source_path.to_ascii_lowercase();
            let prepared_owner = previous.remove(&key)
                .filter(|entry| entry.index == i as u32)
                .and_then(|entry| entry.prepared_owner);
            (key, RoomWmoModel { index: i as u32, prepared_owner })
        }).collect();
    }
    pub(crate) fn clear_frame(&mut self) {
        if self.frame.take().is_some() {
            for binding in &mut self.bindings {
                binding.writer_memo.invalidate();
            }
        }
        self.query = None;
        self.point_lights.clear();
        self.published_points = None;
        self.visibility_scene.invalidate();
    }
    pub fn register_m2(&mut self, chain: &Chain, model: &PublishedModel) -> Result<()> {
        let Some(path) = benilla_formats::m2_file_name(&model.path) else {
            return Ok(());
        };
        let key = path.to_ascii_lowercase();
        if !self.m2.contains_key(&key) {
            self.m2
                .insert(key, Arc::new(model.source_light_input(&chain.read(&path)?)));
        }
        Ok(())
    }
    pub(crate) fn register_prepared_m2(&mut self, path: &str, prepared: Arc<StaticM2LightInput>) {
        if let Some(path) = benilla_formats::m2_file_name(path) {
            self.m2.entry(path.to_ascii_lowercase()).or_insert(prepared);
        }
    }
    pub fn prepared(&self) -> Option<&PreparedEnvironment> {
        self.prepared.as_ref()
    }
    pub(crate) fn preparation_generation(&self) -> u32 {
        self.generation
    }

    pub fn verdict(&self) -> Option<&CameraVerdict> {
        self.frame.as_ref()
    }
    pub fn load_prepared_wmo(
        &mut self, source: &menilla_assets::scene::PreparedWmo, id: PlacementId,
        name_set: u16, at: [f32; 3], rotation: [f32; 3], scale: f32,
    ) -> Result<()> {
        self.load_prepared_wmo_impl(source, None, id, name_set, at, rotation, scale, None)
    }
    pub(crate) fn load_prepared_wmo_with_prop_lights(
        &mut self, source: &Arc<menilla_assets::scene::PreparedWmo>, id: PlacementId,
        name_set: u16, at: [f32; 3], rotation: [f32; 3], scale: f32,
        prepared: PreparedWmoPropLights,
    ) -> Result<()> {
        self.load_prepared_wmo_impl(source.as_ref(), Some(source), id, name_set, at, rotation, scale, Some(prepared))
    }
    #[allow(clippy::too_many_arguments)]
    fn load_prepared_wmo_impl(
        &mut self, source: &menilla_assets::scene::PreparedWmo,
        source_owner: Option<&Arc<menilla_assets::scene::PreparedWmo>>, id: PlacementId,
        name_set: u16, at: [f32; 3], rotation: [f32; 3], scale: f32,
        prepared: Option<PreparedWmoPropLights>,
    ) -> Result<()> {
        self.own_source();
        if self.raw.wmo_placements.iter().any(|p| p.id == id) {
            return Ok(());
        }
        let key = source.source.to_ascii_lowercase();
        let (model, same_owner) = if let Some(entry) = self.models.get(&key) {
            let same = source_owner.zip(entry.prepared_owner.as_ref())
                .and_then(|(current, old)| old.upgrade().map(|old| Arc::ptr_eq(current, &old)))
                .unwrap_or(false);
            (entry.index, same)
        } else {
            for group_path in &source.missing_groups {
                environment_extract::missing_group(&mut self.raw, group_path.clone());
            }
            let index = self.raw.wmo_models.len() as u32;
            self.raw.wmo_models.push(source.environment.clone());
            self.models.insert(key, RoomWmoModel {
                index, prepared_owner: source_owner.map(Arc::downgrade),
            });
            (index, source_owner.is_some())
        };
        self.raw.wmo_placements.push(WmoPlacement {
            id, model, name_set,
            transform: environment_extract::source_transform(at, rotation, scale),
        });
        let placement = self.raw.wmo_placements.last().unwrap();
        let supplied = prepared.is_some();
        let prepared = prepared.filter(|candidate| same_owner
            && source_owner.is_some_and(|owner| candidate.matches(owner, placement)));
        if let Some(prepared) = prepared {
            #[cfg(test)]
            {
                self.prepared_prop_light_accepts += 1;
                self.prepared_prop_light_entries += prepared.entries.len();
            }
            // Already computed world transforms/MOLR lists move into the same
            // resident map, in original MODD index order. No scene/GPU work.
            for (index, light) in prepared.entries {
                self.prop_lights.insert((id, index), light);
            }
        } else {
            #[cfg(test)]
            { self.prepared_prop_light_fallbacks += usize::from(supplied); }
            #[cfg(not(test))]
            let _ = supplied;
            let model = &self.raw.wmo_models[placement.model as usize];
            let prepared = PreparedWmoLighting::new(model)?;
            for index in 0..model.doodads.len() {
                if let Some(prop) = prepared.doodad(placement, index) {
                    self.prop_lights.insert((id, index), Arc::new(prop));
                }
            }
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn prepared_prop_light_counts(&self) -> [usize; 2] {
        [self.prepared_prop_light_accepts, self.prepared_prop_light_fallbacks]
    }
    #[cfg(test)]
    pub(crate) fn prepared_prop_light_entries(&self) -> usize {
        self.prepared_prop_light_entries
    }
    #[cfg(test)]
    pub(crate) fn prop_light_snapshot(&self) -> serde_json::Value {
        serde_json::Value::Array(self.prop_lights.iter().map(|(&(placement, index), light)| {
            let light_word = match &light.light {
                PropLight::Exterior => serde_json::json!({"kind":"exterior"}),
                PropLight::Interior { ambient, diffuse, lights } => serde_json::json!({
                    "kind":"interior", "ambient":ambient.map(f32::to_bits), "diffuse":diffuse.map(f32::to_bits),
                    "lights":lights.iter().map(|l| serde_json::json!({"pos":l.pos.to_array().map(f32::to_bits),
                        "color":l.color_i.map(f32::to_bits), "start":l.atten_start.to_bits(), "end":l.atten_end.to_bits()})).collect::<Vec<_>>()
                }),
            };
            serde_json::json!({"key":[placement.0,index as u64], "placement":light.placement.0,
                "index":light.doodad_index,"model":light.model_path,
                "translation":light.world.translation.map(f32::to_bits),"rotation":light.world.rotation.map(f32::to_bits),
                "scale":light.world.scale.map(f32::to_bits),"groups":light.groups.as_ref(),
                "room":light.room.as_ref().map(|r|serde_json::json!({"instance":r.instance.0,"groups":r.groups.as_ref()})),
                "light":light_word})
        }).collect())
    }
    #[cfg(test)]
    pub(crate) fn assert_prop_light_worker_fallbacks(&self, source: Arc<menilla_assets::scene::PreparedWmo>, chain: &mut Chain) {
        // Actual source payload, reused in fresh local room owners. Unknown raw
        // and an edited same-path raw model must both retain the legacy result.
        let at = [1., 2., 3.];
        let rotation = [17., 23., 41.];
        for edited in [false, true] {
            let mut model = source.environment.clone();
            if edited { model.wmo_id ^= 1; }
            let raw = RegionEnvironment { wmo_models: vec![model], ..Default::default() };
            let mut legacy = WorldRooms { raw: raw.clone(), ..Default::default() };
            let mut unknown = WorldRooms { raw, ..Default::default() };
            legacy.reindex_source_models(); unknown.reindex_source_models();
            let id = PlacementId(0x7fff_ffff_ffff_ff00 + u64::from(edited));
            legacy.load_prepared_wmo(&source, id, 0, at, rotation, 1.25).unwrap();
            let prepared = PreparedWmoPropLights::prepare(source.clone(), id, 0, at, rotation, 1.25).unwrap();
            unknown.load_prepared_wmo_with_prop_lights(&source, id, 0, at, rotation, 1.25, prepared).unwrap();
            assert_eq!(unknown.prepared_prop_light_counts(), [0, 1]);
            assert_eq!(unknown.prop_light_snapshot(), legacy.prop_light_snapshot());
        }
        // Known publication but a changed requested SRT still rejects the old packet.
        let id = PlacementId(0x7fff_ffff_ffff_ff10);
        let prepared = PreparedWmoPropLights::prepare(source.clone(), id, 0, at, rotation, 1.25).unwrap();
        let mut changed = WorldRooms::default();
        changed.load_prepared_wmo_with_prop_lights(&source, id, 0, [9., 2., 3.], rotation, 1.25, prepared).unwrap();
        assert_eq!(changed.prepared_prop_light_counts(), [0, 1]);
        let mut legacy = WorldRooms::default();
        legacy.load_prepared_wmo(&source, id, 0, [9., 2., 3.], rotation, 1.25).unwrap();
        assert_eq!(changed.prop_light_snapshot(), legacy.prop_light_snapshot());
        // A separately parsed same-path source is not the original raw owner.
        // This is real installed data, not a matching-name fabricated proof.
        let replacement = Arc::new(menilla_assets::scene::PreparedWmo::read_permissive(chain, &source.source).unwrap());
        assert!(!Arc::ptr_eq(&source, &replacement));
        let mut known = WorldRooms::default();
        let first = PlacementId(0x7fff_ffff_ffff_ff20);
        let prepared = PreparedWmoPropLights::prepare(source.clone(), first, 0, at, rotation, 1.25).unwrap();
        known.load_prepared_wmo_with_prop_lights(&source, first, 0, at, rotation, 1.25, prepared).unwrap();
        assert_eq!(known.prepared_prop_light_counts(), [1, 0]);
        let mut legacy = WorldRooms::default();
        legacy.load_prepared_wmo(&source, first, 0, at, rotation, 1.25).unwrap();
        let second = PlacementId(0x7fff_ffff_ffff_ff21);
        let prepared = PreparedWmoPropLights::prepare(replacement.clone(), second, 0, at, rotation, 1.25).unwrap();
        known.load_prepared_wmo_with_prop_lights(&replacement, second, 0, at, rotation, 1.25, prepared).unwrap();
        legacy.load_prepared_wmo(&replacement, second, 0, at, rotation, 1.25).unwrap();
        assert_eq!(known.prepared_prop_light_counts(), [1, 1]);
        assert_eq!(known.prop_light_snapshot(), legacy.prop_light_snapshot());
    }
    pub fn add_tile(&mut self, source: &str, chunks: &[ChunkMesh]) {
        self.own_source();
        self.remove_tile(source);
        environment_extract::append_terrain(&mut self.raw, source, chunks);
    }
    /// New tile batches have already sampled their own source data. For a
    /// cross-reference into an older resident tile, use its current raw MCSH
    /// even while the asynchronous full room rebuild is still in flight.
    pub(crate) fn resident_adt_shadow(&self, wow: [f32; 3]) -> bool {
        let (x, y) = benilla_formats::world_to_tile(wow[0], wow[1]);
        let tile = [x as i32, y as i32];
        let terrain = &self.source().terrain;
        let Some(first) = terrain.iter().position(|c| c.tile == tile) else {
            return false;
        };
        // append_terrain inserts a tile's chunks together in ADT order.
        let chunks = &terrain[first..];
        let count = chunks.iter().take_while(|c| c.tile == tile).count();
        menilla_assets::source_wmo_portal::tile_ground_shadow(&chunks[..count], wow)
    }
    pub(crate) fn set_adt_shade(&mut self, root: NodeHandle, shade: ShadeSelector) {
        if let Some(binding) = self.binding_mut(root) {
            binding.adt_shade = Some(shade);
        }
    }
    pub fn remove_tile(&mut self, source: &str) {
        self.own_source();
        self.raw.terrain.retain(|c| c.source_path != source);
        self.raw.adt_liquids.retain(|c| c.source_path != source);
    }
    pub fn remove_placement(&mut self, id: PlacementId) {
        self.wmo_prop_regions.remove_placement(id);
        self.own_source();
        self.raw.wmo_placements.retain(|p| p.id != id);
        self.forgotten.insert(id);
        self.prop_lights
            .retain(|(placement, _), _| *placement != id);
    }
    pub fn rebuild(&mut self) -> Result<()> {
        let raw = self
            .shared_raw
            .clone()
            .unwrap_or_else(|| Arc::new(self.raw.clone()));
        let mut fresh = PreparedEnvironment::new(raw.clone())?;
        if let Some(old) = &self.prepared {
            fresh.inherit_liquid_visits(old);
        }
        for id in std::mem::take(&mut self.forgotten) {
            fresh.reset_liquid_visits(id);
        }
        *self.ground.write() = Some(self.body_hulls.ground_query(raw));
        self.prepared = Some(fresh);
        self.wmo_lights = source_world_lights::region_wmo_lights(self.source())?;
        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }
    pub(crate) fn rebuild_inputs(&mut self) -> (Arc<RegionEnvironment>, Arc<BodyHullPublication>) {
        (self.source_snapshot(), self.body_hulls.clone())
    }
    /// A source replacement invalidates prepared rooms. A captured physical
    /// query also needs its exact hull publication. Streaming builds its
    /// physical query in the static collision publication on this same turn.
    pub(crate) fn accepts_rebuild(&self, fresh: &PreparedRoomRebuild) -> bool {
        self.shared_raw
            .as_ref()
            .is_some_and(|source| Arc::ptr_eq(source, &fresh.raw))
            && fresh.ground.as_ref().is_none_or(|(hulls, _)| Arc::ptr_eq(&self.body_hulls, hulls))
    }

    pub(crate) fn publish_rebuild(&mut self, mut fresh: PreparedRoomRebuild) -> bool {
        if !self.accepts_rebuild(&fresh) {
            return false;
        }
        if let Some(old) = &self.prepared {
            fresh.prepared.inherit_liquid_visits(old);
        }
        for id in std::mem::take(&mut self.forgotten) {
            fresh.prepared.reset_liquid_visits(id);
        }
        if let Some((_, ground)) = fresh.ground {
            *self.ground.write() = Some(ground);
        }
        self.prepared = Some(fresh.prepared);
        self.wmo_lights = fresh.lights;
        self.generation = self.generation.wrapping_add(1);
        true
    }
    pub fn sample(&mut self, query: CameraQuery) -> Result<CameraVerdict> {
        self.update_camera(query).cloned()
    }

    /// Publish one owned verdict for all consumers of this world update.
    pub(crate) fn update_camera(&mut self, query: CameraQuery) -> Result<&CameraVerdict> {
        if self.prepared.is_none() {
            self.rebuild()?;
        }
        let frame = self.prepared.as_mut().unwrap().sample(query)?;
        self.query = Some(query);
        Ok(self.frame.insert(frame))
    }
    /// Absolute render coordinates; exact terrain plus WMO walking faces, never camera-only faces.
    pub fn ground_callback(&self) -> impl Fn(Vec3) -> Option<f32> + Send + Sync + 'static {
        let ground = self.ground.clone();
        move |point| ground.read().as_ref().and_then(|g| g.cast_down(point, 20.))
    }
    #[allow(dead_code)] // Optional unbounded query; the viewer's source lanes use bounded rays.
    pub fn ground_height(&self, point: Vec3) -> Option<f32> {
        self.ground
            .read()
            .as_ref()
            .and_then(|g| g.cast_down(point, f32::INFINITY))
    }
    pub(crate) fn publish_body_hulls(&mut self, hulls: Arc<Vec<[Vec3; 3]>>) {
        self.body_hulls = Arc::new(BodyHullPublication::from_hulls(hulls));
        let raw = self
            .shared_raw
            .clone()
            .unwrap_or_else(|| Arc::new(self.raw.clone()));
        *self.ground.write() = Some(Arc::new(SourceGroundQuery::with_body_hulls(
            raw,
            &self.body_hulls.base,
        )));
    }
    pub fn ground_query(&self) -> Option<Arc<SourceGroundQuery>> {
        self.ground.read().clone()
    }
    pub(crate) fn try_bind_outdoor_placement(
        &mut self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        model: &PublishedModel, parts: &ModelInstanceParts, absolute: Affine3A, shade: ShadeSelector,
        lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
    ) -> bool {
        if !absolute.is_finite() {
            return false;
        }
        let scale = absolute.matrix3.x_axis.length();
        let (radius, local_center) = source_world_lights::m2_fade(&model.authored_bounds, scale);
        let center = absolute.transform_point3(local_center);
        if !center.is_finite() || !radius.is_finite() || radius < 0. || scale <= 0. {
            return false;
        }
        let Some((leaves, fade_slot)) = self.rigid_placement_parts(
            scene, assets, root, model, parts, lights, doodad_fade_band(radius).is_some(),
        ) else {
            return false;
        };
        self.outdoor_regions.insert(root, absolute, center, radius, shade, leaves, assets, fade_slot);
        Arc::make_mut(&mut self.pick_root_scope);
        true
    }

    pub(crate) fn remove_outdoor_placement(&mut self, root: NodeHandle) {
        self.outdoor_regions.remove(root);
    }

    pub fn bind_model(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        model: &PublishedModel,
        placement: Option<PlacementId>,
        groups: Option<&[u16]>,
    ) -> Result<usize> {
        self.bind_model_impl(scene,assets,root,model,placement,groups,None)
    }
    pub(crate) fn bind_model_with_parts(
        &mut self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        model: &PublishedModel, placement: Option<PlacementId>, groups: Option<&[u16]>,
        parts: ModelInstanceParts,
    ) -> Result<usize> {
        anyhow::ensure!(parts.matches(scene,root,model), "room instance publication differs");
        self.bind_model_impl(scene,assets,root,model,placement,groups,Some(parts))
    }
    fn bind_model_impl(
        &mut self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        model: &PublishedModel, placement: Option<PlacementId>, groups: Option<&[u16]>,
        exact: Option<ModelInstanceParts>,
    ) -> Result<usize> {
        if let Some(binding) = self.binding_mut(root) {
            let changed = placement.is_some() && binding.placement != placement
                || groups.is_some_and(|groups| binding.groups.as_deref() != Some(groups));
            if placement.is_some() {
                binding.placement = placement;
            }
            if let Some(groups) = groups {
                binding.groups = Some(Arc::from(groups));
            }
            if changed {
                binding.prop_groups_pending = binding.prop_light.is_some();
                *binding.resources.retained.get_mut() = None;
            }
            binding.writer_memo.invalidate();
            self.refresh_retained_wmo_index(root);
            return Ok(0);
        }
        let (constant_materials, parts) = model_parts(scene, assets, root, model, exact.as_ref());
        anyhow::ensure!(exact.as_ref().is_none_or(|exact|exact.batches().len()==parts.len()), "native room leaves missing");
        let gate = ModelVisibilityGate(Arc::new(RwLock::new(PublishedPartGates::new(vec![
            PartGate::default();
            parts.len()
        ]))));
        if !constant_materials {
            let samples = menilla_assets::bind_room_material_samples(
                scene,
                root,
                parts.iter().map(|part| (part.node, part.material)),
            );
            let handles = parts
                .iter()
                .map(RoomMaterialPart::from_part)
                .collect();
            let mut metadata = BehaviorMetadata::new(format!("menilla-room-publication-{root:?}"));
            metadata.owner = BehaviorOwner::Node(root);
            metadata.phase = BehaviorPhase::AfterAnimation;
            scene.add_behavior(
                metadata,
                VisibilityPublication {
                    gate: gate.clone(),
                    assets: assets.clone(),
                    parts: handles,
                    samples,
                    #[cfg(feature = "scene-profile")]
                    publication_profile: None,
                },
            )?;
        }
        let count = parts.len();
        // WorldView registers immutable M2 light input before binding instances.
        // Empty decoded payloads stay in the registry but need no per-frame light work.
        let light_input = benilla_formats::m2_file_name(&model.path)
            .and_then(|path| self.m2.get(&path.to_ascii_lowercase()))
            .filter(|input| !input.lights.is_empty())
            .cloned();
        let (source_radius, source_center) =
            source_world_lights::m2_fade(&model.authored_bounds, 1.);
        let index = self.bindings.len();
        self.constant_visibility.register(
            root,
            constant_materials,
            parts.iter().map(|part| part.node),
        );
        self.bindings.push(ModelBinding {
            root,
            resources: Box::new(ModelBindingResources {
                model: model.clone(),
                light: EntityLightState::default(),
                retained: RwLock::new(None),
                carrier_prop: None,
            }),
            has_authored_bounds: model.authored_bounds.is_some(),
            has_lit_emitters: model.particle_emitters.iter().any(|p| p.lit),
            probe_key: format!("menilla-model-{root:?}"),
            light_input,
            parts,
            exact_parts: exact.as_ref().map(ModelInstanceParts::scene_id),
            pick_owner: None,
            early_assets: constant_materials.then(|| assets.clone()),
            local_bound: Aabb::from_min_max(model.bounds_min, model.bounds_max),
            local_center: (model.bounds_min + model.bounds_max) * 0.5,
            source_center,
            source_radius,
            has_effect_geometry: !model.particle_emitters.is_empty()
                || !model.ribbon_emitters.is_empty(),
            geometry_frame: None,
            gate,
            placement,
            groups: groups.map(Arc::from),
            prop: None,
            prop_light: None,
            prop_illumination: None,
            release_prop_probe: false,
            prop_groups_pending: false,
            entity: None,
            source_pose: false,
            body_alpha: None,
            body_tint: None,
            despawn_alpha: None,
            despawn_nodes: Default::default(),
            despawn_constant_alphas: Default::default(),
            body: None,
            ground: GroundShade::default(),
            adt_shade: None,
            policy: EffectPolicy::default(),
            static_probe_slot: None,
            admission: None,
            writer_memo: PartWriterMemo::default(),
        });
        self.binding_indices.insert(root, index);
        Arc::make_mut(&mut self.pick_root_scope);
        self.wmo_prop_regions.register(index, root);
        self.refresh_retained_wmo_index(root);
        Ok(count)
    }
    /// A source re-dress changes parts, never this unit's room/light/fade owner.
    pub fn redress_model(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        root: NodeHandle,
        model: &PublishedModel,
    ) -> Result<()> {
        self.redress_model_impl(scene,assets,root,model,None)
    }
    pub(crate) fn redress_model_with_parts(
        &mut self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        model: &PublishedModel, parts: ModelInstanceParts,
    ) -> Result<()> {
        anyhow::ensure!(parts.matches(scene,root,model), "redress room publication differs");
        self.redress_model_impl(scene,assets,root,model,Some(parts))
    }
    fn redress_model_impl(
        &mut self, scene: &mut Scene, assets: &AssetServer, root: NodeHandle,
        model: &PublishedModel, exact: Option<ModelInstanceParts>,
    ) -> Result<()> {
        let (constant_materials, parts) = model_parts(scene, assets, root, model, exact.as_ref());
        anyhow::ensure!(exact.as_ref().is_none_or(|exact|exact.batches().len()==parts.len()), "native room leaves missing");
        let index = *self
            .binding_indices
            .get(&root)
            .context("redress room owner missing")?;
        self.wmo_prop_regions.demote(index);
        let binding = self
            .bindings
            .get_mut(index)
            .filter(|binding| binding.root == root)
            .context("redress room owner missing")?;
        let gates = parts
            .iter()
            .map(|part| {
                binding
                    .parts
                    .iter()
                    .find(|old| old.node == part.node)
                    .and_then(|old| old.last_published)
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        *binding.gate.0.write() = PublishedPartGates::new(gates);
        let handles: Vec<_> = parts
            .iter()
            .map(RoomMaterialPart::from_part)
            .collect();
        binding.parts = parts;
        binding.exact_parts = exact.as_ref().map(ModelInstanceParts::scene_id);
        binding.pick_owner = None;
        binding.resources.model = model.clone();
        binding.resolve_prop_lighting(false);
        binding.has_authored_bounds = model.authored_bounds.is_some();
        binding.has_lit_emitters = model.particle_emitters.iter().any(|p| p.lit);
        binding.local_bound = Aabb::from_min_max(model.bounds_min, model.bounds_max);
        binding.local_center = (model.bounds_min + model.bounds_max) * 0.5;
        binding.geometry_frame = None;
        binding.writer_memo.invalidate();
        *binding.resources.retained.get_mut() = None;
        self.constant_visibility.replace(
            index,
            root,
            binding.early_assets.is_some(),
            binding
                .parts
                .iter()
                .map(|part| part.node),
        );
        // The model has changed even if the following publisher lookup fails.
        self.refresh_retained_wmo_index(root);
        if !constant_materials {
            let samples = menilla_assets::bind_room_material_samples(
                scene,
                root,
                handles
                    .iter()
                    .map(|part| (part.node, part.material)),
            );
            let id = format!("menilla-room-publication-{root:?}");
            let publication = scene
                .behavior_mut::<VisibilityPublication>(&id)
                .context("redress room publication missing")?;
            publication.parts = handles;
            publication.samples = samples;
            publication.assets = assets.clone();
        }
        Ok(())
    }
    pub fn set_material_admission(&mut self, root: NodeHandle, admission: InstanceAdmission) {
        if let Some(binding) = self.binding_mut(root) {
            binding.admission = Some(admission);
            binding.writer_memo.invalidate();
        }
    }
    /// The caller identifies a real WorldUnit; animation or a filename never infers this role.
    pub fn set_entity(&mut self, root: NodeHandle) {
        self.set_body_kind(root, RoomBodyKind::Unit);
    }
    pub(crate) fn set_body_kind(&mut self, root: NodeHandle, kind: RoomBodyKind) {
        if let Some(binding) = self.binding_mut(root) {
            binding.entity = Some(kind);
            binding.writer_memo.invalidate();
        }
        self.refresh_retained_wmo_index(root);
    }
    /// The raw source pose behavior owns these bones. Its Myth mixer keeps
    /// only clocks/crossings; draw admission must never re-enable a second pose.
    pub(crate) fn claim_source_pose(&mut self, root: NodeHandle) {
        if let Some(binding) = self.binding_mut(root) {
            binding.source_pose = true;
        }
    }
    pub(crate) fn actor_pose_admission(&self, root: NodeHandle) -> Option<InstanceAdmission> {
        self.binding(root).and_then(|b| b.admission.clone())
    }
    pub(crate) fn set_actor_body_visual(
        &mut self,
        root: NodeHandle,
        alpha: Option<f32>,
        tint: Option<[u8; 3]>,
    ) {
        if let Some(binding) = self.binding_mut(root) {
            binding.body_alpha = alpha;
            binding.body_tint = tint;
        }
    }
    pub(crate) fn set_actor_despawn_alpha(
        &mut self,
        root: NodeHandle,
        alpha: f32,
        nodes: &std::collections::BTreeSet<NodeHandle>,
        constant_alphas: &BTreeMap<NodeHandle, f32>,
    ) {
        for (index, binding) in self.bindings.iter_mut().enumerate() {
            let root_model = binding.root == root;
            if !root_model && !binding.parts.iter().any(|part| nodes.contains(&part.node)) {
                continue;
            }
            self.wmo_prop_regions.demote(index);
            if root_model {
                // ModelAlpha belongs to the source object root. A held/child
                // model gets its own per-part ramp, not a second parent factor.
                binding.despawn_alpha = Some(alpha);
            }
            binding.despawn_nodes = binding
                .parts
                .iter()
                .filter_map(|part| nodes.contains(&part.node).then_some(part.node))
                .collect();
            binding.despawn_constant_alphas = binding
                .despawn_nodes
                .iter()
                .filter_map(|node| constant_alphas.get(node).map(|&alpha| (*node, alpha)))
                .collect();
            // Constant lease output changes without changing geometry/common
            // visibility, so it cannot reuse a preceding frame's alpha write.
            binding.writer_memo.invalidate();
        }
    }
    /// Apply source-ordered retiring actors only to their registered bindings.
    /// The touch reduction belongs to this call; no fade output is cached.
    pub(crate) fn set_actor_despawn_alphas(
        &mut self,
        actors: &[(NodeHandle, f32, &BTreeSet<NodeHandle>)],
        constant_alphas: &BTreeMap<NodeHandle, f32>,
    ) {
        // For each affected binding: its last root match, and last whole-set
        // touch. These are distinct when a later held model touches its parts.
        let mut touched = BTreeMap::<usize, (Option<usize>, usize)>::new();
        for (ordinal, &(root, _, parts)) in actors.iter().enumerate() {
            if let Some(&index) = self.binding_indices.get(&root) {
                if self.bindings.get(index).is_some_and(|binding| binding.root == root) {
                    let entry = touched.entry(index).or_insert((None, ordinal));
                    entry.0 = Some(ordinal);
                    entry.1 = ordinal;
                }
            }
            for node in parts {
                for (root, index) in self.constant_visibility.binding_owners(*node) {
                    if self.bindings.get(index).is_some_and(|binding| binding.root == root) {
                        touched.entry(index).or_insert((None, ordinal)).1 = ordinal;
                    }
                }
            }
        }
        for (index, (root_ordinal, last)) in touched {
            self.wmo_prop_regions.demote(index);
            let binding = &mut self.bindings[index];
            // ModelAlpha changes only on this binding's own root match, even
            // when a later attachment/part match replaces its node ramp set.
            if let Some(root_ordinal) = root_ordinal {
                binding.despawn_alpha = Some(actors[root_ordinal].1);
            }
            // Sequential calls replace the entire matching set. Keep only
            // the final touching actor's intersection, never a per-node union.
            let parts = actors[last].2;
            binding.despawn_nodes = binding
                .parts
                .iter()
                .filter_map(|part| parts.contains(&part.node).then_some(part.node))
                .collect();
            binding.despawn_constant_alphas = binding
                .despawn_nodes
                .iter()
                .filter_map(|node| constant_alphas.get(node).map(|&alpha| (*node, alpha)))
                .collect();
            binding.writer_memo.invalidate();
        }
    }
    pub(crate) fn publication_profile(&self) -> Option<ModelPublicationProfile> {
        self.publication_profile
    }
    /// Compare the real publication walk with memoization disabled in fixtures.
    #[cfg(test)]
    pub(crate) fn set_visibility_reuse(&mut self, enabled: bool) {
        self.visibility_force_full = !enabled;
    }

    #[cfg(test)]
    pub(crate) fn assert_probe_owners(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        lights: &SourceLightPublisher,
    ) -> serde_json::Value {
        let (mut live, mut shared, mut owned, mut reads) = (0usize, 0usize, 0usize, 0usize);
        let mut visible_reads = 0usize;
        let mut pending_reads = 0usize;
        for binding in &self.bindings {
            if scene.node(binding.root).is_none() { continue; }
            live += 1;
            let shared_slot = binding.static_probe_slot.flatten();
            if let Some(slot) = shared_slot {
                assert_eq!(lights.probe_slot(&binding.probe_key), Some(slot),
                    "live static alias must retain its publisher holder: {}", binding.probe_key);
                shared += 1;
            }
            let owned_slot = binding.resources.light.owned_slot();
            owned += usize::from(owned_slot.is_some());
            let gates = binding.gate.0.read();
            for (part, gate) in binding.parts.iter().zip(gates.iter()) {
                if let Some(slot) = gate.slot {
                    assert!(shared_slot == Some(slot) || owned_slot == Some(slot),
                        "pending probe selection must retain the matching shared or owned lease");
                    pending_reads += 1;
                }
                let Some(mesh) = scene.mesh(part.node) else { continue; };
                let Some(material) = assets.materials.get(mesh.material) else { continue; };
                let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else { continue; };
                let flags = surface.model_flags();
                if surface.source_enabled() != 0 &&
                    ((flags.z > 0.5 && flags.x <= 0.5) || surface.sun_scale().x >= 1.5) {
                    let slot = ((surface.source_tag() >> 6) & 0x1fff) as u16;
                    assert_eq!(gate.slot, Some(slot), "shader probe read must match its live part gate");
                    assert!(shared_slot == Some(slot) || owned_slot == Some(slot),
                        "shader probe read must retain the matching shared or owned lease");
                    reads += 1;
                    visible_reads += usize::from(gate.visible && mesh.visible &&
                        scene.node(part.node).is_some_and(|node|node.visible));
                }
            }
        }
        serde_json::json!({"live_bindings":live,"shared_holders":shared,
            "owned_holders":owned,"shader_probe_references":reads,
            "visible_shader_probe_references":visible_reads,"pending_probe_references":pending_reads})
    }

    #[cfg(test)]
    pub(crate) fn publication_snapshot(
        &self,
        scene: &Scene,
        assets: &AssetServer,
    ) -> serde_json::Value {
        serde_json::Value::Array(self.bindings.iter().map(|binding| {
            let gates = binding.gate.0.read();
            let parts = binding.parts.iter().zip(gates.iter()).map(|(part, gate)| {
                let material = assets.materials.get(part.material);
                let surface = material.as_ref().and_then(|m| m.as_custom::<WowSurfaceMaterial>());
                serde_json::json!({
                    "node":format!("{:?}",part.node),
                    "visible":scene.node(part.node).map(|n|n.visible),
                    "gate":[gate.visible, gate.fog],
                    "alpha":gate.alpha,"interior":gate.interior,"slot":gate.slot,
                    "shade":gate.shade,"shade_byte":gate.shade_byte,
                    "body_alpha":gate.body_alpha,"body_tint":gate.body_tint,
                    "authored":{"blend":format!("{:?}",part.source.mesh.blend),
                        "additive":part.source.mesh.additive,"no_depth_write":part.source.mesh.no_depth_write,
                        "prop":binding.prop.is_some()},
                    "surface":surface.map(|s| serde_json::json!({
                        "instance":s.instance().to_array(),"tint":s.tint().to_array(),
                        "flags":s.model_flags().to_array(),"sun":s.sun_scale().to_array(),
                        "modes":s.modes().to_array(),"tag":s.source_tag(),
                    }))
                })
            }).collect::<Vec<_>>();
            serde_json::json!({"root":format!("{:?}",binding.root),"parts":parts,
                "effect":{"visible":binding.policy.visible,"alpha":binding.policy.alpha,
                    "light":binding.policy.committed_light,"water_far":binding.policy.far_side_of_water},
                "ground":[binding.ground.intensity(),f32::from(binding.ground.byte())]})
        }).collect())
    }

    #[cfg(test)]
    pub(crate) fn hide_published_constant_leaf(&self, scene: &mut Scene) -> Option<NodeHandle> {
        let node = self
            .bindings
            .iter()
            .filter(|binding| binding.resources.model.has_rig)
            .chain(
                self.bindings
                    .iter()
                    .filter(|binding| !binding.resources.model.has_rig),
            )
            .filter(|binding| binding.early_assets.is_some())
            .flat_map(|binding| &binding.parts)
            .find_map(|part| {
                let published = part.last_published?;
                let constant = part.constant.as_ref()?;
                (published.visible
                    && constant.visible
                    && constant.alpha > 0.
                    && scene.node(part.node).is_some_and(|node| node.visible))
                .then_some(part.node)
            })?;
        scene.edit_node(node).set_visible(false);
        Some(node)
    }
    pub(crate) fn set_actor_pose_admitted(&self, root: NodeHandle, admitted: bool) {
        if let Some(admission) = self.actor_pose_admission(root) {
            admission.set_pose_admitted(admitted);
        }
    }
    /// Exact source room_vis::room_pvs_visible own/one-hop test. Missing
    /// claims, placements, models or camera publications retain fail-open.
    pub(crate) fn actor_room_pvs_visible(&self, root: NodeHandle) -> bool {
        let Some(room) = self.body_claim(root).and_then(|r| r.room()) else {
            return true;
        };
        let Some(frame) = &self.frame else {
            return true;
        };
        let Some(instance) = frame.placements.iter().find(|i| i.id == room.instance) else {
            return true;
        };
        let raw = self.source();
        let Some(model) = raw
            .wmo_placements
            .iter()
            .find(|p| p.id == room.instance)
            .and_then(|p| raw.wmo_models.get(p.model as usize))
        else {
            return true;
        };
        let visible = |g: usize| instance.visible.get(g).copied().unwrap_or(true);
        if visible(usize::from(room.group)) {
            return true;
        }
        let Some(nav) = model
            .groups
            .get(usize::from(room.group))
            .and_then(|g| g.as_ref())
            .map(|g| g.nav)
        else {
            return true;
        };
        let Some(refs) = model
            .portal_refs
            .get(nav.ref_start as usize..nav.ref_start as usize + nav.ref_count as usize)
        else {
            return true;
        };
        refs.iter().any(|r| visible(usize::from(r.group)))
    }
    pub fn bind_doodad(&mut self, root: NodeHandle, placement: PlacementId, source_index: usize) {
        let prop_light = self.prop_lights.get(&(placement, source_index)).cloned();
        if let Some(binding) = self.binding_mut(root) {
            binding.prop = Some((placement, source_index));
            let recipe_changed = binding.prop_light.as_ref().zip(prop_light.as_ref())
                .is_some_and(|(old, new)| !Arc::ptr_eq(old, new));
            binding.prop_light = prop_light;
            binding.prop_groups_pending = binding.prop_light.is_some();
            binding.resolve_prop_lighting(recipe_changed);
            binding.writer_memo.invalidate();
        }
        self.refresh_retained_wmo_index(root);
    }
    #[allow(dead_code)] // Public spelling retained for other hosts; viewer calls bind_doodad.
    pub fn bind_wmo_doodad(
        &mut self,
        root: NodeHandle,
        placement: PlacementId,
        source_index: usize,
    ) {
        self.bind_doodad(root, placement, source_index);
    }
    pub(crate) fn bind_carrier_prop(
        &mut self,
        root: NodeHandle,
        deck: NodeHandle,
        recipe: Arc<PropLight>,
    ) {
        if let Some(binding) = self.binding_mut(root) {
            binding.resources.carrier_prop = Some(CarrierPropLight {
                deck,
                recipe,
                outdoor_shade: None,
            });
            binding.writer_memo.invalidate();
        }
    }
    pub fn bind_terrain(&mut self, scene: &Scene, assets: &AssetServer, root: NodeHandle) {
        let mut pending = vec![root];
        let mut nodes = Vec::new();
        while let Some(node) = pending.pop() {
            if let Some(n) = scene.node(node) {
                pending.extend_from_slice(n.children());
                if let Some(mesh) = scene.mesh(node) {
                    let bound = assets
                        .geometries
                        .get(mesh.geometry)
                        .map(|g| Aabb::from_min_max(g.bounding_box.min, g.bounding_box.max));
                    nodes.push(TerrainPart {
                        node,
                        original_visible: n.visible,
                        bound,
                    });
                }
            }
        }
        self.terrain.push(TerrainBinding { nodes });
    }
    /// Publish only the source exterior/portal terrain admission. Hosts whose
    /// model lights have a separate owner still consume the same room flood.
    pub fn publish_terrain(&mut self, scene: &mut Scene, origin: Vec3) {
        let (Some(frame), Some(query)) = (&self.frame, self.query) else {
            return;
        };
        self.terrain.retain_mut(|binding| {
            binding.nodes.retain(|part| scene.node(part.node).is_some());
            !binding.nodes.is_empty()
        });
        let gate = ExteriorGate::build(&frame.windows, Some(query.clip_from_world));
        publish_terrain_visibility(scene, &self.terrain, origin, &gate);
    }

    #[cfg(test)]
    pub fn point_lights(&self) -> &[WorldPointLight] {
        &self.point_lights
    }

    pub(super) fn publish_point_lights(
        &mut self,
        publisher: &mut SourceLightPublisher,
        mut header: ModelLightHeader,
        eye: Vec3,
    ) -> Result<()> {
        let (_, points) = publisher.publish_frame_with_points(&mut header, eye, &self.point_lights)?;
        self.published_points = Some((eye, points.into()));
        Ok(())
    }

    /// The viewer may move its camera between world update and FX preparation.
    pub(super) fn effect_points(
        &self, header: &mut ModelLightHeader, eye: Vec3,
    ) -> Arc<[PackedPointLight]> {
        if let Some((_, points)) = self.published_points.as_ref().filter(|(selected, _)| *selected == eye) {
            header.rows[20] = [points.len() as f32, 0., 0., 0.];
            return Arc::clone(points);
        }
        menilla_assets::model_lighting::pack_point_lights(header, eye, &self.point_lights).into()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn retained_wmos(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        origin: Vec3,
        lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
    ) -> Vec<RetainedWmoSource> {
        let Some(camera_node) = scene.active_camera else {
            return vec![];
        };
        let Some(camera_world) = scene.world_transform(camera_node) else {
            return vec![];
        };
        let Some(camera) = scene.camera(camera_node) else {
            return vec![];
        };
        let Some(clip) = camera.unjittered_view_projection_for_world(&camera_world) else {
            return vec![];
        };
        let frustum = myth::scene::camera::Frustum::from_matrix(clip);
        self.retained_wmos_in_view(scene, assets, origin, lights, &frustum)
    }

    pub(crate) fn retained_outdoor(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        origin: Vec3,
        lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
        frustum: &myth::scene::camera::Frustum,
    ) -> Vec<((i32, i32), RetainedRegionParts)> {
        self.outdoor_regions.retained(scene, assets, origin, lights, frustum)
    }

    pub(crate) fn retained_wmos_in_view(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        origin: Vec3,
        lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
        frustum: &myth::scene::camera::Frustum,
    ) -> Vec<RetainedWmoSource> {
        use menilla_assets::static_gx::{ItemState, PlacementTransform};
        let source = self.source();
        let mut result = Vec::new();
        for &(root, index) in &self.retained_wmo_indices {
            let Some(binding) = self.bindings.get(index).filter(|binding| binding.root == root) else {
                continue;
            };
            if binding.entity.is_some()
                || binding.prop.is_some()
                || binding.resources.model.has_rig
                || !binding.resources.model.clips.is_empty()
            {
                continue;
            }
            let Some(placement) = binding
                .placement
                .and_then(|id| source.wmo_placements.iter().find(|p| p.id == id))
            else {
                continue;
            };
            let t = placement.transform;
            let transform = PlacementTransform {
                translation: Vec3::from_array(t.translation).as_dvec3(),
                rotation: Quat::from_array(t.rotation),
                scale: Vec3::from_array(t.scale),
            };
            if !transform.valid() {
                continue;
            }
            let expected = Affine3A::from_scale_rotation_translation(
                transform.scale,
                transform.rotation,
                transform.translation.as_vec3() - origin,
            );
            if !scene
                .world_transform(binding.root)
                .is_some_and(|w| w.abs_diff_eq(expected, 1e-4))
            {
                continue;
            }
            let gates = binding.gate.0.read();
            let mut saved = binding.resources.retained.write();
            let changed = saved.as_ref().is_none_or(|saved| {
                saved.transform.translation != transform.translation
                    || saved.transform.rotation != transform.rotation
                    || saved.transform.scale != transform.scale
            });
            if changed {
                *saved = Some(retained_wmo_build(
                    binding, &gates, transform, scene, assets, expected, origin, lights,
                ));
            }
            let cache = saved.as_mut().unwrap();
            let mut states = None;
            let mut rebuild = false;
            // The cold build above still publishes the placement for prewarming.
            // Fully hidden placements have no source draws in this frame, even
            // if a leaf transform, geometry or material has since been edited.
            let candidates = if gates.all_hidden {
                &[]
            } else {
                cache.candidates.as_slice()
            };
            for candidate in candidates {
                let index = candidate.source_index;
                let Some(gate) = gates.get(index) else {
                    continue;
                };
                // PVS is authoritative and read every frame. Hidden WMO parts
                // never acquire an AssetServer or material/uniform lock here.
                if !gate.visible || gate.alpha != 1. {
                    continue;
                }
                let part = &binding.parts[index];
                let Some(mesh) = scene.mesh(part.node) else {
                    continue;
                };
                if !mesh.visible || !scene.node(part.node).is_some_and(|node| node.visible) {
                    continue;
                }
                let Some(world) = scene.world_transform(part.node) else {
                    continue;
                };
                if !world.abs_diff_eq(expected, 1e-4) {
                    continue;
                }
                if candidate.bound.is_some_and(|bound| {
                    let bounds = bound.transform(&world);
                    bounds.is_finite() && !frustum.intersects_aabb(&bounds)
                }) {
                    continue;
                }
                // Only candidates that could actually be claimed pay the full
                // exact live material/source-owner/geometry contract check.
                let Some(live) =
                    retained_wmo_live(part, gate, scene, assets, expected, origin, lights)
                else {
                    continue;
                };
                let Some(item_index) = cache.source_to_item[index] else {
                    rebuild = true;
                    break;
                };
                let cached = &cache.parts[item_index];
                if cached.draw != live.draw
                    || cached.item.texture != live.texture
                    || cached.item.wmo.is_none_or(|wmo| wmo.order != live.order)
                {
                    rebuild = true;
                    break;
                }
                let states =
                    states.get_or_insert_with(|| vec![ItemState::default(); cache.parts.len()]);
                states[item_index] = ItemState {
                    drawn: true,
                    interior_fog: gate.fog,
                    probe_slot: 0,
                    shade_byte: 0, // Current collector is WMO-only; WMO never reads the M2 byte.
                };
            }
            if rebuild {
                // Rebuild immutable inputs only for a real visible signature
                // change. StaticWorld observes the new Arc and keeps ordinary
                // draws until the source quiet/age rebake window is satisfied.
                *cache = retained_wmo_build(
                    binding, &gates, transform, scene, assets, expected, origin, lights,
                );
                states = None;
            }
            if !cache.parts.is_empty() {
                result.push(RetainedWmoSource {
                    root: binding.root,
                    parts: RetainedRegionParts {
                        shared: cache.parts.clone(),
                        states,
                    },
                });
            }
        }
        result
    }
    pub fn body_claim(&self, root: NodeHandle) -> Option<UnitRoomClaim> {
        self.binding(root).and_then(|b| b.body)
    }
    pub fn entity_light(
        &self,
        root: NodeHandle,
    ) -> Option<menilla_assets::source_entity_light::EntityLightOutput> {
        self.binding(root).and_then(|b| b.resources.light.output())
    }
    pub fn stats(&self) -> serde_json::Value {
        let (wmo_props, wmo_regions) = self.wmo_prop_regions.counts();
        serde_json::json!({"placements":self.source().wmo_placements.len(),"source_models":self.source().wmo_models.len(),
            "wmo_grouped_props":wmo_props,"wmo_prop_regions":wmo_regions,
            "terrain_chunks":self.source().terrain.len(),"model_bindings":self.bindings.len(),
            "outdoor_region_roots":self.outdoor_regions.len(),
            "terrain_nodes":self.terrain.iter().map(|t|t.nodes.len()).sum::<usize>(),
            "native_cell_owners":self.native_cells.len(),
            "native_cell_roots":self.bindings.iter().filter(|binding|binding.parts.iter().any(|part|part.logical.is_some())).count(),
            "native_cell_logical_parts":self.bindings.iter().flat_map(|binding|&binding.parts).filter(|part|part.logical.is_some()).count(),
            "camera_room":self.frame.as_ref().and_then(|f|f.claim).map(|c|[c.room.instance.0,u64::from(c.room.group)]),
            "visible_groups":self.frame.as_ref().map_or(0,|f|f.placements.iter().flat_map(|p|&p.visible).filter(|v|**v).count()),
            "liquid_visited":self.frame.as_ref().map_or(0,|f|f.placements.iter().flat_map(|p|&p.liquid_visited).filter(|v|**v).count()),
            "typed_m2_light_models":self.m2.len(),"world_point_lights":self.point_lights.len(),"residency_generation":self.generation})
    }
    pub fn effect_policies(&self) -> Vec<(NodeHandle, EffectPolicy)> {
        self.bindings.iter().map(|b| (b.root, b.policy)).collect()
    }
    pub(crate) fn effect_policy(&self, root: NodeHandle) -> Option<EffectPolicy> {
        self.binding(root).map(|binding| binding.policy)
    }
    #[cfg(test)]
    pub(crate) fn wmo_prop_schedule_counts(&self) -> (usize, usize, usize, usize) {
        let (members, groups) = self.wmo_prop_regions.counts();
        (self.wmo_prop_regions.visited(), self.bindings.len(), members, groups)
    }
    #[cfg(test)]
    pub(crate) fn is_grouped_wmo_prop(&self, root: NodeHandle) -> bool {
        self.binding_indices.get(&root).is_some_and(|index| self.wmo_prop_regions.contains(*index))
    }
    pub fn publish_models(
        &mut self,
        scene: &mut Scene,
        origin: Vec3,
        dt: f32,
        lights: &mut SourceLightPublisher,
        light: &ResolvedModelLighting,
    ) -> Result<()> {
        let observer = ModelPublicationProfile::observer_mode();
        #[cfg(feature = "scene-profile")]
        let classification = observer.map_or_else(profile_classification, |mode| mode == "sparse");
        #[cfg(not(feature = "scene-profile"))]
        let classification = false;
        let profiling = !classification
            && observer.map_or_else(profile_publication, |mode| mode == "legacy");
        let counting = profiling || classification || observer == Some("counts");
        let mut profile = ModelPublicationProfile {
            legacy_timings_measured: profiling,
            ..Default::default()
        };
        self.publication_profile = None;
        let (Some(environment), Some(frame), Some(query)) =
            (&self.prepared, &self.frame, self.query)
        else {
            return Ok(());
        };
        #[cfg(feature = "scene-profile")]
        if classification {
            profile.classification_profiled = true;
            profile.classification_sample_phase = self.classification_sample_phase;
            self.classification_sample_phase = (self.classification_sample_phase + 1) & 63;
        }
        let (visibility_epoch, scene_reused) =
            self.visibility_scene
                .observe(query, frame, origin, self.generation);
        #[cfg(test)]
        let reuse_enabled = !self.visibility_force_full;
        #[cfg(not(test))]
        let reuse_enabled = true;
        profile.scene_visibility_reused = scene_reused;
        let body_visibility =
            BodyVisibilityFrame::new(environment, frame, Some(query.clip_from_world));
        let visibility = body_visibility.visibility();
        let exterior = visibility.exterior();
        let eye = menilla_assets::wow_to_myth(query.eye_wow);
        self.outdoor_regions.publish(scene, exterior, visibility_epoch, eye);
        let mut placed = Vec::new();
        let source = self.shared_raw.as_deref().unwrap_or(&self.raw);
        let mut lost_root = false;
        let missed_changes = self.constant_visibility.begin_pass(scene, |root, removed| {
            if let Some(&index) = self.binding_indices.get(&root) {
                if removed {
                    self.wmo_prop_regions.demote(index);
                } else {
                    self.wmo_prop_regions.recheck(index);
                }
            }
        });
        if missed_changes {
            self.wmo_prop_regions.resync();
        }
        // A second camera or a shadow view may need geometry outside the main view.
        // With jitter only the shader's planar distance wall is shared by all samples.
        // Benilla's static GX pick also uses the published visible sets. Physics
        // retains its independent collision geometry for sleeping furniture.
        let prop_view = scene.main_camera_bundle()
            .filter(|_| scene.cameras.len() == 1 && !scene.lights.iter().any(|(_, light)| light.cast_shadows))
            .map(|(_, camera)| WmoPropView::new(query, light.farclip, !camera.is_taa_enabled()));
        let mut unsettled = Vec::new();
        for &(binding_index, hidden_region) in self.wmo_prop_regions.schedule(prop_view.as_ref(), visibility) {
            let binding = &mut self.bindings[binding_index];
            let mut phase = profiling.then(Instant::now);
            if counting {
                profile.bindings += 1;
                profile.entities += u64::from(binding.entity.is_some());
            }
            #[cfg(feature = "scene-profile")]
            let mut classification_phase = if classification
                && (binding_index & 63) == usize::from(profile.classification_sample_phase)
            {
                profile.classification_samples += 1;
                // Adjacent empty reads are a clock floor, not a correction to the spans.
                let before = Instant::now();
                let after = Instant::now();
                profile.classification_empty_clock_time += after.duration_since(before);
                profile.classification_empty_clock_pairs += 1;
                Some(Instant::now())
            } else {
                None
            };
            let Some(world) = scene.world_transform(binding.root) else {
                lost_root = true;
                lights.remove_probe(&binding.probe_key);
                lights.with_probes(|p| binding.resources.light.release(p));
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_missing_roots += 1;
                    profile.classification_checkpoint(&mut classification_phase, 0);
                }
                continue;
            };
            let mut absolute = world;
            absolute.translation += myth::math::Vec3A::from(origin);
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 0);
            if let Some(model) = &binding.light_input {
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_light_models += 1;
                }
                let (scale, rotation, translation) = absolute.to_scale_rotation_translation();
                let transform = menilla_assets::environment_data::SourceTransform {
                    translation: translation.to_array(),
                    rotation: rotation.to_array(),
                    scale: scale.to_array(),
                };
                let room =
                    binding
                        .placement
                        .zip(binding.groups.as_ref())
                        .map(
                            |(instance, groups)| menilla_assets::source_wmo_portal::WmoGroupVis {
                                instance,
                                groups: Arc::clone(groups),
                            },
                        );
                placed.extend(source_world_lights::placed_m2_lights(
                    &model.lights,
                    &transform,
                    room.as_ref(),
                ));
            }
            if binding.prop_groups_pending {
                let prop = binding.prop_light.as_ref().expect("bound MODD group source");
                binding.placement = Some(prop.placement);
                binding.groups = Some(Arc::clone(&prop.groups));
                binding.prop_groups_pending = false;
            }
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 1);
            let bound = binding.local_bound;
            let center = binding.local_center;
            let source_center = binding.source_center;
            let geometry_changed = binding
                .geometry_frame
                .as_ref()
                .is_none_or(|cached| cached.world != absolute);
            if geometry_changed {
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_geometry_changes += 1;
                }
                binding.geometry_frame = Some(GeometryFrame {
                    world: absolute,
                    center: absolute.transform_point3(source_center),
                    radius: binding.source_radius * absolute.matrix3.x_axis.length(),
                });
            }
            let geometry = binding.geometry_frame.as_ref().unwrap();
            let world_center = geometry.center;
            let radius = geometry.radius;
            let mut alpha = 1.;
            let mut committed = None;
            let mut applied = None;
            let mut slot = None;
            let mut placed_shade = None;
            let mut own_fog = false;
            let mut entity_visible = !hidden_region;
            #[cfg(feature = "scene-profile")]
            if classification_phase.is_some() {
                profile.classification_no_authored_bounds +=
                    u64::from(!binding.has_authored_bounds);
                profile.classification_pure_static_rows += u64::from(
                    binding.entity.is_none()
                        && !binding.source_pose
                        && !binding.has_authored_bounds
                        && !binding.has_effect_geometry
                        && !binding.has_lit_emitters
                        && binding.admission.is_none()
                        && binding.light_input.is_none()
                        && binding.prop.is_none()
                        && binding.prop_light.is_none()
                        && binding.body_alpha.is_none()
                        && binding.body_tint.is_none()
                        && binding.despawn_alpha.is_none()
                        && binding.despawn_nodes.is_empty()
                        && binding.despawn_constant_alphas.is_empty(),
                );
            }
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 2);
            if let Some(kind) = binding.entity {
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_entities += 1;
                }
                let claim = environment.sample_body_room(
                    &absolute,
                    Some(&bound),
                    binding.body.as_ref(),
                    self.generation,
                )?;
                let visibility_bound = (kind != RoomBodyKind::AnchoredTransport).then_some(&bound);
                entity_visible = body_visibility
                    .body(claim.room(), &absolute, visibility_bound)
                    .unwrap_or(true);
                binding.body = Some(claim);
                let first = binding.parts.first().map_or(FirstPart::None, |p| {
                    if p.source.materials.steady.fullbright() {
                        FirstPart::Matte
                    } else {
                        FirstPart::Bake { center }
                    }
                });
                let output = lights.with_probes(|p| {
                    binding.resources.light.classify(
                        environment,
                        &EntityLightFrame {
                            world_from_local: absolute,
                            containment: kind != RoomBodyKind::Unit,
                            body_center: Some(center),
                            first_part: first,
                            has_lit_emitters: binding.has_lit_emitters,
                            residency_generation: self.generation,
                            scene_ambient: light.ambient,
                            camera: frame,
                        },
                        p,
                        Some(&mut binding.ground),
                    )
                })?;
                binding.ground.advance(absolute.translation.into(), dt, || {
                    ShadeResolve::Ready(
                        environment
                            .sample_ground_shadow(absolute.translation.into())
                            .unwrap_or(false),
                    )
                });
                if let Some(output) = output {
                    own_fog = output.interior_fog;
                    committed = output.particle_light;
                    applied = Some(output.law);
                    if let AppliedLaw::Bake(s) = output.law {
                        slot = Some(s);
                    }
                }
            } else if binding.placement.is_none() || binding.prop.is_some() {
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_fades += 1;
                    profile.classification_fade_radius_le7 += u64::from(radius <= 7.);
                    profile.classification_fade_radius_gt7 += u64::from(radius > 7.);
                    profile.classification_fade_radius_nonfinite +=
                        u64::from(!radius.is_finite());
                }
                let delta = world_center - eye;
                alpha = doodad_fade(radius, (delta.x * delta.x + delta.z * delta.z).sqrt());
            }
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 3);
            #[cfg(feature = "scene-profile")]
            if classification_phase.is_some() && binding.prop_light.is_some() {
                profile.classification_props += 1;
            }
            if let Some(illumination) = &binding.prop_illumination {
                committed = Some(illumination.light_up);
                slot = *binding.static_probe_slot.get_or_insert_with(|| {
                    let prop = binding.prop_light.as_ref()?;
                    let PropLight::Interior { ambient, diffuse, lights: lobes } = &prop.light else {
                        return None;
                    };
                    binding.release_prop_probe = false;
                    lights.replace_static_probe(
                        &binding.probe_key,
                        menilla_assets::source_prop_light::fold_interior_probe(
                            *ambient, *diffuse, illumination.reference, lobes,
                        ),
                    )
                });
                applied = Some(slot.map_or(AppliedLaw::Exterior, AppliedLaw::Bake));
            } else if binding.release_prop_probe {
                lights.remove_probe(&binding.probe_key);
                binding.release_prop_probe = false;
            }
            if let Some(prop) = &mut binding.resources.carrier_prop {
                match prop.recipe.as_ref() {
                    PropLight::Exterior => {
                        // A placed deck prop samples its own footprint once, just
                        // like the transport queue's source ground-shade resolve.
                        placed_shade = Some(*prop.outdoor_shade.get_or_insert_with(|| {
                            if environment
                                .sample_ground_shadow(absolute.translation.into())
                                .unwrap_or(false)
                            {
                                u8::MAX
                            } else {
                                binding.ground.byte()
                            }
                        }));
                        applied = Some(AppliedLaw::Exterior);
                    }
                    PropLight::Interior { ambient, diffuse, lights: lobes } => {
                        slot = *binding.static_probe_slot.get_or_insert_with(|| {
                            let deck = scene.world_transform(prop.deck)?;
                            let world_lobes = lobes
                                .iter()
                                .map(|light| PropLobeLight {
                                    pos: deck.transform_point3(light.pos) + origin,
                                    color_i: light.color_i,
                                    atten_start: light.atten_start,
                                    atten_end: light.atten_end,
                                })
                                .collect::<Vec<_>>();
                            let probe = menilla_assets::source_prop_light::fold_interior_probe(
                                *ambient, *diffuse, world_center, &world_lobes,
                            );
                            lights.replace_static_probe(&binding.probe_key, probe)
                        });
                        applied = Some(slot.map_or(AppliedLaw::Exterior, AppliedLaw::Bake));
                    }
                }
            }
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 4);
            if binding.adt_shade.is_some() {
                applied = Some(AppliedLaw::Exterior);
                placed_shade = Some(0);
            } else if binding.entity.is_none() && applied.is_none() && binding.has_authored_bounds {
                #[cfg(feature = "scene-profile")]
                if classification_phase.is_some() {
                    profile.classification_ground += 1;
                }
                binding.ground.advance(absolute.translation.into(), dt, || {
                    ShadeResolve::Ready(
                        environment
                            .sample_ground_shadow(absolute.translation.into())
                            .unwrap_or(false),
                    )
                });
                applied = Some(AppliedLaw::Exterior);
            }
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 5);
            // Source scene-still and row-still reuse the writer's result. Stateful
            // classification and ramps above, material clocks and effects below still run.
            let common = PartGate {
                visible: entity_visible && alpha > 0.,
                alpha,
                interior: applied.map(interior_probe_law),
                fog: own_fog,
                slot,
                shade: applied.map(|a| match a {
                    AppliedLaw::Exterior => binding.adt_shade.unwrap_or(ShadeSelector::Lit).value(),
                    AppliedLaw::Matte => ShadeSelector::Matte.value(),
                    AppliedLaw::Bake(_) if binding.entity.is_some() => ShadeSelector::Rig.value(),
                    AppliedLaw::Bake(_) => ShadeSelector::Lit.value(),
                }),
                shade_byte: placed_shade.unwrap_or_else(|| binding.ground.byte()),
                body_alpha: binding.body_alpha,
                body_tint: binding.body_tint,
                despawn: binding.despawn_alpha.is_some(),
                despawn_constant: None,
                placed: binding.entity.is_none(),
                steady_interior_prop: binding.entity.is_none()
                    && (binding.prop.is_some() || binding.resources.carrier_prop.is_some())
                    && slot.is_some(),
            };
            #[cfg(feature = "scene-profile")]
            profile.classification_checkpoint(&mut classification_phase, 6);
            if let Some(t) = phase {
                profile.times[0] += t.elapsed();
                phase = Some(Instant::now());
            }
            let placement = binding.placement;
            let visibility_key = || {
                self.visibility_scene
                    .part_key(self.generation, placement, &frame.windows)
            };
            // Moving animated parts also republish their externally writable admission map.
            let memoize_parts = !hidden_region && reuse_enabled
                && (!geometry_changed || binding.early_assets.is_some());
            let reuse_writer = memoize_parts
                && binding.writer_memo.can_reuse(
                    visibility_epoch,
                    !geometry_changed,
                    common,
                    &visibility_key,
                )
                && (binding.early_assets.is_none()
                    || self.constant_visibility.current_or_validate(binding_index, || {
                        binding.parts.iter().all(|part| constant_leaf_current(part, scene))
                    }));
            let mut any = binding.writer_memo.any();
            let mut gates = if reuse_writer {
                None
            } else {
                Some(binding.gate.0.write())
            };
            if counting {
                profile.parts += binding.parts.len() as u64;
                #[cfg(test)]
                if geometry_changed && binding.resources.carrier_prop.is_some() {
                    profile.moving_carrier_parts += binding.parts.len();
                    if reuse_writer {
                        profile.moving_carrier_parts_reused += binding.parts.len();
                    }
                }
            }
            if reuse_writer {
                if !scene_reused {
                    binding.writer_memo.accept_scene(visibility_epoch);
                }
                if counting {
                    profile.writer_reuses += 1;
                    profile.visible_parts += binding.writer_memo.visible_parts();
                }
            } else {
                any = binding.parts.is_empty()
                    && common.visible
                    && visibility
                        .piece(
                            binding.placement.zip(binding.groups.as_deref()),
                            PieceLane::Model,
                            binding.entity.is_none(),
                            &absolute,
                            Some(&bound),
                        )
                        .visible();
                let mut visible_parts = 0;
                let published = gates.as_deref_mut().unwrap();
                for (part, gate) in binding.parts.iter_mut().zip(published.edit()) {
                    let single = part.group.map(|g| [g]);
                    let groups = binding
                        .groups
                        .as_deref()
                        .or_else(|| single.as_ref().map(<[u16; 1]>::as_slice));
                    let verdict = visibility.piece(
                        binding.placement.zip(groups),
                        PieceLane::Model,
                        binding.entity.is_none(),
                        &absolute,
                        part.bound.as_ref(),
                    );
                    let steady_interior_prop = common.steady_interior_prop
                        && part.source.mesh.wmo_batch.is_none() && part.source.mesh.billboard.is_none();
                    // Source steady interior furniture has no DoodadFade;
                    // billboard cards retain their lamp's distance fade.
                    let visible = verdict.visible() && if steady_interior_prop { entity_visible } else { common.visible };
                    any |= visible;
                    if counting {
                        visible_parts += u64::from(visible);
                        profile.visible_parts += u64::from(visible);
                        profile.part_writes += 1;
                    }
                    *gate = PartGate {
                        visible,
                        fog: verdict.interior_fog.unwrap_or(common.fog),
                        despawn: binding.despawn_nodes.contains(&part.node),
                        despawn_constant: binding.despawn_constant_alphas.get(&part.node).copied(),
                        alpha: if steady_interior_prop { 1. } else { common.alpha },
                        steady_interior_prop,
                        ..common
                    };
                    if part.logical.is_some() {
                        let visible = part.constant.as_ref().is_some_and(|c|c.visible && c.alpha>0.) && gate.visible;
                        if scene.node(part.node).is_some_and(|node|node.visible!=visible) {
                            self.constant_visibility.invalidate_leaf(part.node);
                            scene.edit_node(part.node).set_visible(visible);
                        }
                        part.last_published=Some(*gate);
                        continue;
                    }
                    if let Some(assets) = &binding.early_assets {
                        // Missing materials retry, and another owner's leaf hide
                        // is reasserted even under an otherwise still scene.
                        let constant = part.constant.as_ref().unwrap();
                        let visible = constant.visible && constant.alpha > 0. && gate.visible;
                        let unchanged = part.last_published == Some(*gate)
                            && scene
                                .node(part.node)
                                .is_some_and(|node| node.visible == visible);
                        if !unchanged {
                            if counting {
                                profile.constant_publications += 1;
                            }
                            // A physical leaf can belong to multiple bindings.
                            // Invalidate later and earlier owners immediately;
                            // next pass also observes the unconsumed frontier.
                            self.constant_visibility.invalidate_leaf(part.node);
                            part.last_published = publish_part(
                                scene,
                                assets,
                                part.node,
                                part.material,
                                &part.source.materials,
                                part.constant.as_mut(),
                                *gate,
                                #[cfg(feature = "scene-profile")]
                                None,
                            )
                            .then_some(*gate);
                        }
                    }
                }
                published.all_hidden = !any;
                // Outdoors, another placement's portal changes cannot
                // invalidate this part; windowed exterior still uses the view.
                let key = visibility_key();
                if memoize_parts && key.can_remember(scene_reused, !geometry_changed) {
                    binding.writer_memo.remember(visibility_epoch, key, common, any, visible_parts);
                } else {
                    binding.writer_memo.invalidate();
                }
            }
            if let Some(t) = phase {
                profile.times[1] += t.elapsed();
                phase = Some(Instant::now());
            }
            if let Some(admission) = &binding.admission {
                // The source LOD owner can change this separate atomic after us.
                admission.set_pose_admitted(any || binding.entity.is_some());
                if !reuse_writer && binding.early_assets.is_none() {
                    admission.set_many(
                        binding
                            .parts
                            .iter()
                            .zip(gates.as_deref().unwrap().iter())
                            .map(|(part, gate)| (part.node, gate.visible)),
                    );
                }
            }
            if let Some(mixer) = scene.animation_mixers.get_mut(binding.root) {
                mixer.set_pose_evaluation_enabled(
                    !binding.source_pose && (any || binding.entity.is_some()),
                );
            }
            drop(gates);
            if let Some(t) = phase {
                profile.times[2] += t.elapsed();
                phase = Some(Instant::now());
            }
            // Water routing partitions emitted geometry, not model sound events.
            let far_side = if binding.has_effect_geometry {
                let claim =
                    binding
                        .body
                        .map_or(menilla_assets::source_liquid::LiquidClaim::Unknown, |r| {
                            r.room().map_or(
                                menilla_assets::source_liquid::LiquidClaim::Outdoors,
                                |room| {
                                    let flooded = source
                                        .wmo_placements
                                        .iter()
                                        .find(|p| p.id == room.instance)
                                        .and_then(|p| source.wmo_models.get(p.model as usize))
                                        .and_then(|m| m.groups.get(usize::from(room.group)))
                                        .and_then(Option::as_ref)
                                        .map(|g| g.nav.group_liquid)
                                        .filter(|kind| *kind != benilla_formats::NO_GROUP_LIQUID)
                                        .and_then(|kind| {
                                            benilla_formats::LiquidKind::from_nibble(
                                                (kind & 0xf) as u8,
                                            )
                                        });
                                    menilla_assets::source_liquid::LiquidClaim::Inside {
                                        room,
                                        flooded,
                                    }
                                },
                            )
                        });
                let above = environment
                    .signed_liquid_height(world_center, claim)
                    .is_none_or(|d| d >= -radius);
                if frame.liquid.submersion.any() {
                    above
                } else {
                    !above
                }
            } else {
                false
            };
            binding.policy = EffectPolicy {
                visible: any,
                alpha,
                committed_light: committed,
                far_side_of_water: far_side,
            };
            binding.policy.alpha *= binding.body_alpha.unwrap_or(1.);
            binding.policy.alpha *= binding.despawn_alpha.unwrap_or(1.);
            if hidden_region
                && (!binding.ground.ramps_settled()
                    || binding.parts.iter().any(|part| part.last_published.is_none()))
            {
                unsettled.push(binding_index);
            }
            if let Some(t) = phase {
                profile.times[3] += t.elapsed();
            }
        }
        let phase = profiling.then(Instant::now);
        self.wmo_prop_regions.finish(unsettled);
        self.terrain.retain_mut(|t| {
            t.nodes.retain(|part| scene.node(part.node).is_some());
            !t.nodes.is_empty()
        });
        publish_terrain_visibility(scene, &self.terrain, origin, exterior);
        self.published_points = None;
        self.point_lights = self
            .wmo_lights
            .iter()
            .chain(&placed)
            .map(|p| p.resolve(visibility))
            .collect();
        // Removal of a map placement wakes its sleeping bindings for release.
        if lost_root {
            self.retain_bindings(scene);
        }
        if let Some(t) = phase {
            profile.times[4] += t.elapsed();
        }
        self.update_native_cells(scene, origin)?;
        self.publication_profile = counting.then_some(profile);
        Ok(())
    }
    /// Compact all source-ordered binding indices together on actual root loss.
    fn retain_bindings(&mut self, scene: &Scene) {
        let before = self.bindings.len();
        self.bindings.retain(|binding| scene.node(binding.root).is_some());
        if self.bindings.len() == before { return; }
        self.binding_indices.clear();
        self.binding_indices.extend(
            self.bindings
                .iter()
                .enumerate()
                .map(|(index, binding)| (binding.root, index)),
        );
        self.constant_visibility.compact(&self.binding_indices);
        self.wmo_prop_regions.compact(&self.binding_indices);
        // Stable retain preserves the relative order of every surviving index.
        self.retained_wmo_indices.retain_mut(|(root, index)| {
            let Some(&new_index) = self.binding_indices.get(root) else {
                return false;
            };
            *index = new_index;
            true
        });
    }
}

fn refresh_retained_wmo_index(
    indices: &mut Vec<(NodeHandle, usize)>,
    index: usize,
    binding: &ModelBinding,
) {
    let possible = binding.entity.is_none()
        && binding.prop.is_none()
        && !binding.resources.model.has_rig
        && binding.resources.model.clips.is_empty()
        && binding.placement.is_some();
    let position = indices.binary_search_by_key(&index, |(_, index)| *index);
    match (possible, position) {
        (true, Ok(position)) => indices[position].0 = binding.root,
        (true, Err(position)) => indices.insert(position, (binding.root, index)),
        (false, Ok(position)) => { indices.remove(position); }
        (false, Err(_)) => {}
    }
}

#[cfg(test)]
mod binding_index_tests;
#[cfg(test)]
mod body_hull_publication_tests;
#[cfg(test)]
mod despawn_batch_tests;

fn constant_leaf_current(part: &Part, scene: &Scene) -> bool {
    let (Some(published), Some(constant)) = (part.last_published, part.constant.as_ref()) else {
        return false;
    };
    let visible = constant.visible && constant.alpha > 0. && published.visible;
    scene
        .node(part.node)
        .is_some_and(|node| node.visible == visible)
}

// Source-qualified geometry and bake laws are immutable between actual binding
// edits. Camera/PVS/fog movement only changes the per-frame state vector.
fn retained_wmo_build(
    binding: &ModelBinding,
    gates: &[PartGate],
    transform: menilla_assets::static_gx::PlacementTransform,
    scene: &Scene,
    assets: &AssetServer,
    expected: Affine3A,
    origin: Vec3,
    lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
) -> RetainedWmoCache {
    use menilla_assets::static_gx::{FormAdmission, Item, Shade, WmoFacts};
    let mut candidates = Vec::new();
    let mut parts = Vec::new();
    let mut source_to_item = vec![None; binding.parts.len()];
    for (source_index, (part, gate)) in binding.parts.iter().zip(gates).enumerate() {
        let sub = &part.source.mesh;
        if sub.wmo_batch.is_none()
            || sub.section.is_some()
            || part.group.is_none()
            || !FormAdmission::default().admits(sub, Shade::Lit, true)
            || sub.positions.is_empty()
            || sub.indices.len() < 3
        {
            continue;
        }
        // Capture the exact ordinary GPU-geometry bound, without rebuilding
        // min/max through a source center/half-extents round trip. A changed
        // geometry epoch cannot claim it: the live check below rejects it.
        let bound = part.geometry_bound;
        candidates.push(RetainedWmoCandidate {
            source_index,
            bound,
        });
        let Some(live) = retained_wmo_live(part, gate, scene, assets, expected, origin, lights)
        else {
            continue;
        };
        let item_index = parts.len();
        source_to_item[source_index] = Some(item_index);
        parts.push(RetainedDrawPart {
            node: part.node,
            item: Item {
                id: item_index as u64,
                geometry: sub.clone(),
                transform,
                texture: live.texture,
                shade: Shade::Lit,
                wmo: Some(WmoFacts {
                    interior: sub.interior,
                    class: sub.wmo_batch,
                    window: sub.window,
                    order: live.order,
                    sidn: sub.sidn.unwrap_or([0; 3]),
                }),
                probe_slot: None,
                selection: part.group,
                cutout: sub.blend == benilla_formats::ModelBlend::AlphaTest,
                two_sided: sub.two_sided,
            },
            draw: live.draw,
        });
    }
    RetainedWmoCache {
        transform,
        candidates,
        parts: parts.into(),
        source_to_item,
    }
}

fn retained_wmo_live(
    part: &Part,
    gate: &PartGate,
    scene: &Scene,
    assets: &AssetServer,
    expected: Affine3A,
    origin: Vec3,
    lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
) -> Option<RetainedWmoLive> {
    let sub = &part.source.mesh;
    let Some(mesh) = scene.mesh(part.node) else {
        return None;
    };
    if mesh.geometry != part.geometry {
        return None;
    }
    let Some(material) = assets.materials.get(mesh.material) else {
        return None;
    };
    let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
        return None;
    };
    let u = surface.uniforms();
    let order = u.sun_scale.y;
    if !order.is_finite() || order.fract() != 0. || !(0.0..=f32::from(u16::MAX)).contains(&order) {
        return None;
    }
    let order = order as u16;
    let contract = &part.source.materials.steady;
    let source = &contract.uniforms;
    // A retained WMO carries its current integral draw order in sun_scale.y.
    let mut sun_scale = Vec4::from_array(source.sun_scale);
    sun_scale.y = f32::from(order);
    let settings = myth::resources::material::MaterialSettings {
        alpha_mode: match contract.alpha_lane {
            AlphaLane::Opaque => AlphaMode::Opaque,
            AlphaLane::Mask => AlphaMode::Mask,
            AlphaLane::Blend => AlphaMode::Blend,
        },
        blend_state: contract.blend.gpu_state(),
        alpha_to_coverage: false,
        depth_write: contract.depth_write,
        depth_test: contract.depth_test,
        side: if contract.two_sided {
            myth::resources::Side::Double
        } else {
            myth::resources::Side::Front
        },
    };
    // The bake consumes raw source state, so live overrides must
    // keep ordinary rendering even when the material handle is unchanged.
    if u.source_enabled == 0
        || surface
            .source_lighting_bindings()
            .is_none_or(|owner| !Arc::ptr_eq(owner, lights))
        || u.source_origin.truncate() != origin
        || material.settings() != settings
        || material.pipeline_overrides()
            != (myth::resources::material::MaterialPipelineOverrides {
                transparent_sort_bias: Some(contract.transparent_sort_bias),
                ..Default::default()
            })
        || u.instance != Vec4::ONE
        || u.highlight != Vec4::ZERO
        || u.color != Vec4::ONE
        || u.tint != Vec4::from_array(source.tint)
        || u.uv_offset != Vec4::ZERO
        || u.uv_affine != Vec4::ZERO
        || u.stage1_uv_offset != Vec4::ZERO
        || u.stage1_uv_affine != Vec4::ZERO
        || surface.stage1_map().is_some()
        || u.modes
            != Vec4::new(
                source.clutter_fade[2],
                source.stage1[0],
                source.stage1[1],
                source.stage1[2],
            )
        || u.alpha_test != contract.alpha_reference.unwrap_or(0.)
        || u.model_flags != Vec4::from_array(source.model_flags)
        || u.sun_scale != sun_scale
        || u.sidn != Vec4::from_array(source.sidn)
        || u.clutter_fade != Vec4::from_array(source.clutter_fade)
        || (u.source_tag & 0x8000_0000) != 0
        || ((u.source_tag & 0x4000_0000) != 0) != gate.fog
        || !matches!(settings.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
        || !matches!(
            sub.fog_policy,
            benilla_formats::FogPolicy::Scene | benilla_formats::FogPolicy::Off
        )
    {
        return None;
    }
    let Some((_, geometry_version, geometry_identity)) =
        assets.geometries.get_entry_with_identity(mesh.geometry)
    else {
        return None;
    };
    let Some(world) = scene.world_transform(part.node) else {
        return None;
    };
    if !world.abs_diff_eq(expected, 1e-4) {
        return None;
    }
    if part.geometry_epoch != Some((geometry_version, geometry_identity)) {
        return None; // Raw source must not claim a same-handle geometry replacement.
    }
    Some(RetainedWmoLive {
        draw: myth::renderer::OpaqueDrawIdentity {
            node: part.node,
            geometry: mesh.geometry,
            material: mesh.material,
        },
        texture: surface.map(),
        order,
    })
}

fn model_parts(
    scene: &Scene,
    assets: &AssetServer,
    root: NodeHandle,
    model: &PublishedModel,
    exact: Option<&ModelInstanceParts>,
) -> (bool, Vec<Part>) {
    let constant_materials = menilla_assets::placed_model_constant_publication(scene, root)
        .unwrap_or_else(|| !model.has_rig && !model.has_material_animation());
    let mut parts = Vec::new();
    let legacy;
    let nodes = if let Some(exact) = exact { exact.batches() } else {
        let mut found = Vec::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if let Some(n) = scene.node(node) { pending.extend_from_slice(n.children()); }
            if let Some(index) = scene.name(node).and_then(|n| n.strip_prefix("batch_"))
                .and_then(|s| s.split('_').next()).and_then(|s| s.parse::<usize>().ok())
            { found.push((index,node)); }
        }
        legacy=found;
        &legacy
    };
    for &(index,node) in nodes {
        let logical_mesh = exact.and_then(|parts|parts.logical_mesh(index));
        let Some(mesh) = scene.mesh(node).or(logical_mesh) else {
            continue;
        };
        let Some(source) = model.published_batch(index) else {
            continue;
        };
        let mut bound = mesh_bound(&source.mesh.positions);
        // Source cull_bound unions an animated M2's authored band with each
        // batch's bind AABB; a WMO keeps the particular batch's own bound.
        if !model.clips.is_empty() {
            if let Some(authored) = model.authored_bounds {
                let a = menilla_assets::wow_to_myth(authored.bbox_min);
                let b = menilla_assets::wow_to_myth(authored.bbox_max);
                let (lo, hi) = (a.min(b), a.max(b));
                if hi.cmpgt(lo).any() {
                    bound = Some(if let Some(stat) = bound {
                        Aabb::from_min_max(
                            (Vec3::from(stat.center) - Vec3::from(stat.half_extents)).min(lo),
                            (Vec3::from(stat.center) + Vec3::from(stat.half_extents)).max(hi),
                        )
                    } else {
                        Aabb::from_min_max(lo, hi)
                    });
                }
            }
        }
        let constant = constant_materials.then(|| ConstantPart {
            visible: scene.node(node).is_some_and(|n| n.visible),
            alpha: MaterialAnimation::for_model(
                &source.mesh,
                0.,
                ModelAnimationKind::PlacedDoodad,
                !model.clips.is_empty(),
                false,
            )
            .current()
            .alpha,
            instance_rgb: assets.materials.get(mesh.material).and_then(|material| {
                material
                    .as_custom::<WowSurfaceMaterial>()
                    .map(|surface| surface.instance().truncate())
            }),
        });
        let source_geometry = assets.geometries.get_entry_with_identity(mesh.geometry);
        parts.push(Part {
            batch: index,
            node,
            geometry: mesh.geometry,
            geometry_epoch: source_geometry
                .as_ref()
                .map(|(_, version, identity)| (*version, *identity)),
            geometry_bound: source_geometry
                .as_ref()
                .map(|(geometry, _, _)| geometry.bounding_box),
            material: mesh.material,
            source,
            group: model.batch_groups.get(index).copied().flatten(),
            bound,
            constant,
            last_published: None,
            logical: logical_mesh.cloned().map(|mesh|Box::new(native_cells::LogicalCellPart { mesh, parent:exact.unwrap().logical_source_root().unwrap() })),
            native_material: None,
        });
    }
    (constant_materials, parts)
}

fn publish_terrain_visibility(
    scene: &mut Scene,
    terrain: &[TerrainBinding],
    origin: Vec3,
    gate: &ExteriorGate,
) {
    for binding in terrain {
        for part in &binding.nodes {
            let Some(mut world) = scene.world_transform(part.node) else {
                continue;
            };
            world.translation += myth::math::Vec3A::from(origin);
            // A visibility query must never consult visibility-filtered bounds:
            // a hidden node retains exactly the same authored cull subject.
            let visible = part.original_visible && gate.admits(&world, part.bound.as_ref());
            scene.edit_node(part.node).set_visible(visible);
        }
    }
}

#[cfg(test)]
mod terrain_visibility_tests {
    use super::*;
    #[test]
    fn a_hidden_terrain_mesh_remains_hidden_on_the_next_closed_room_frame() {
        let mut scene = Scene::new();
        let node = scene.add_node(Node::new());
        let terrain = [TerrainBinding {
            nodes: vec![TerrainPart {
                node,
                original_visible: true,
                bound: Some(Aabb::from_min_max(Vec3::NEG_ONE, Vec3::ONE)),
            }],
        }];
        let closed = ExteriorGate::Windows(Vec::new());
        publish_terrain_visibility(&mut scene, &terrain, Vec3::ZERO, &closed);
        assert!(!scene.node(node).unwrap().visible);
        publish_terrain_visibility(&mut scene, &terrain, Vec3::ZERO, &closed);
        assert!(
            !scene.node(node).unwrap().visible,
            "hidden is not an unavailable authored bound"
        );
        publish_terrain_visibility(&mut scene, &terrain, Vec3::ZERO, &ExteriorGate::Open);
        assert!(
            scene.node(node).unwrap().visible,
            "opening the source gate restores the authored mesh"
        );
    }
}

fn mesh_bound(positions: &[[f32; 3]]) -> Option<Aabb> {
    let (&first, rest) = positions.split_first()?;
    let first = menilla_assets::wow_to_myth(first);
    let (mut lo, mut hi) = (first, first);
    for &point in rest {
        let point = menilla_assets::wow_to_myth(point);
        lo = lo.min(point);
        hi = hi.max(point);
    }
    Some(Aabb::from_min_max(lo, hi))
}

struct VisibilityPublication {
    gate: ModelVisibilityGate,
    assets: AssetServer,
    samples: Option<RoomMaterialSamples>,
    parts: Vec<RoomMaterialPart>,
    #[cfg(feature = "scene-profile")]
    publication_profile: Option<VisibilityPublicationProfile>,
}

struct RoomMaterialPart {
    node: NodeHandle,
    material: MaterialHandle,
    source: Arc<PublishedModelBatch>,
    constant: Option<ConstantPart>,
    parked: Option<ParkedMaterial>,
}

impl RoomMaterialPart {
    fn from_part(part: &Part) -> Self {
        Self {
            node: part.node,
            material: part.material,
            source: part.source.clone(),
            constant: part.constant,
            parked: None,
        }
    }
}

/// On a hidden, unadmitted leaf only alpha and the fade variant are published.
/// A changed loaded owner or any intervening material edit invalidates the check.
#[derive(Clone, Copy, PartialEq)]
struct ParkedMaterial {
    asset_identity: u64,
    asset_version: u32,
    revision: u64,
    alpha: f32,
    fading: bool,
}

#[cfg(feature = "scene-profile")]
#[derive(Default)]
struct VisibilityPublicationProfile {
    times: [u64; 3],
    counts: VisibilityPublicationCounts,
}

#[cfg(feature = "scene-profile")]
#[derive(Default, serde::Serialize)]
struct VisibilityPublicationCounts {
    visited: u64,
    admitted: u64,
    hidden: u64,
    material_lookups: u64,
    parked_material_reuses: u64,
    missing_material: u64,
    wrong_material_type: u64,
    missing_node: u64,
    // Historical profiles count constructions inside the callback. They now occur at load.
    contract_builds: u64,
    material_selections: u64,
    uniform_checks: u64,
    uniform_writes: u64,
    uniform_noops: u64,
    settings_checks: u64,
    settings_writes: u64,
    settings_noops: u64,
    node_visibility_checks: u64,
    node_visibility_writes: u64,
    node_visibility_noops: u64,
}

#[cfg(feature = "scene-profile")]
fn visibility_profile_checkpoint(
    profile: &mut Option<&mut VisibilityPublicationProfile>,
    phase: &mut Option<Instant>,
    index: usize,
) {
    if let (Some(profile), Some(started)) = (profile.as_deref_mut(), phase.as_mut()) {
        let now = Instant::now();
        profile.times[index] += now.duration_since(*started).as_nanos() as u64;
        *started = now;
    }
}

/// Read once after a completed callback-sampling update, never per ordinary frame.
#[cfg(feature = "scene-profile")]
pub(crate) fn visibility_publication_profile_snapshot(scene: &Scene) -> serde_json::Value {
    let mut times = [0u64; 3];
    let mut counts = BTreeMap::<String, u64>::new();
    let mut enabled = 0u64;
    let mut sampled = 0u64;
    for entry in scene
        .behavior_instances()
        .filter(|entry| entry.metadata().enabled)
    {
        let Some(live) =
            (entry.logic() as &dyn std::any::Any).downcast_ref::<VisibilityPublication>()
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
        "timings_ns":{"lookup_and_contract":times[0],"uniform_settings_publication":times[1],"node_visibility":times[2]},
        "counts":counts,
        "scope":"Only the existing Scene callback sampling frame; excludes the pre-engine constant publication path. Spans nest inside VisibilityPublication callback time, not additive with it. lookup_and_contract includes gate-lock acquisition, material lookup, initial uniform reads, alpha composition and contract construction. Admitted means the supplied room/distance gate, hidden means this callback local leaf verdict, not inherited/view culling. Writes count actual mutation transactions; noops count completed unchanged comparisons. Missing targets are separate."})
}

impl SceneLogic for VisibilityPublication {
    fn update_context(&mut self, context: &mut BehaviorContext<'_>) -> BehaviorResult {
        #[cfg(feature = "scene-profile")]
        let mut profile = context
            .scene()
            .behavior_bench_sampling_active()
            .then(VisibilityPublicationProfile::default);
        #[cfg(feature = "scene-profile")]
        let phase = profile.as_ref().map(|_| Instant::now());
        let gates = self.gate.0.read();
        let mut samples = self.samples.as_ref().map(RoomMaterialSamples::take_frame);
        #[cfg(feature = "scene-profile")]
        if let (Some(profile), Some(started)) = (profile.as_mut(), phase) {
            profile.times[0] += started.elapsed().as_nanos() as u64;
        }
        for (index, (part, gate)) in
            self.parts.iter_mut().zip(gates.iter()).enumerate()
        {
            publish_sampled_part(
                context.scene_mut(),
                &self.assets,
                part.node,
                part.material,
                &part.source.materials,
                part.constant.as_mut(),
                *gate,
                samples.as_mut().and_then(|take| take(index)),
                &mut part.parked,
                None,
                #[cfg(feature = "scene-profile")]
                profile.as_mut(),
            );
        }
        #[cfg(feature = "scene-profile")]
        {
            self.publication_profile = profile;
        }
        Ok(())
    }
}

fn publish_part(
    scene: &mut Scene,
    assets: &AssetServer,
    node: NodeHandle,
    material: MaterialHandle,
    materials: &ModelFadeMaterials,
    constant: Option<&mut ConstantPart>,
    gate: PartGate,
    #[cfg(feature = "scene-profile")] profile: Option<&mut VisibilityPublicationProfile>,
) -> bool {
    publish_sampled_part(
        scene,
        assets,
        node,
        material,
        materials,
        constant,
        gate,
        None,
        &mut None,
        None,
        #[cfg(feature = "scene-profile")]
        profile,
    )
}

fn publish_sampled_part(
    scene: &mut Scene,
    assets: &AssetServer,
    node: NodeHandle,
    material: MaterialHandle,
    materials: &ModelFadeMaterials,
    mut constant: Option<&mut ConstantPart>,
    gate: PartGate,
    sample: Option<RoomMaterialSample>,
    last_parked: &mut Option<ParkedMaterial>,
    placement_fade: Option<&menilla_assets::source_light_gpu::PlacementAlphaSlot>,
    #[cfg(feature = "scene-profile")] mut profile: Option<&mut VisibilityPublicationProfile>,
) -> bool {
    #[cfg(feature = "scene-profile")]
    let mut phase = profile.as_ref().map(|_| Instant::now());
    #[cfg(feature = "scene-profile")]
    if let Some(profile) = profile.as_deref_mut() {
        profile.counts.visited += 1;
        profile.counts.admitted += u64::from(gate.visible);
    }
    let visible = constant.as_ref().map_or_else(
        || scene.node(node).is_some_and(|n| n.visible),
        |original| original.visible && original.alpha > 0.,
    ) && gate.visible;
    #[cfg(feature = "scene-profile")]
    if let Some(profile) = profile.as_deref_mut() {
        profile.counts.hidden += u64::from(!visible);
    }
    if scene.node(node).is_some_and(|node| {
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.node_visibility_checks += 1;
            profile.counts.node_visibility_writes += u64::from(node.visible != visible);
            profile.counts.node_visibility_noops += u64::from(node.visible == visible);
        }
        node.visible != visible
    }) {
        scene.edit_node(node).set_visible(visible);
    }
    #[cfg(feature = "scene-profile")]
    {
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.missing_node =
                profile.counts.visited - profile.counts.node_visibility_checks;
            profile.counts.material_lookups += 1;
        }
        visibility_profile_checkpoint(&mut profile, &mut phase, 2);
    }
    let Some((material, asset_version, asset_identity)) =
        assets.materials.get_entry_with_identity(material)
    else {
        #[cfg(feature = "scene-profile")]
        {
            if let Some(profile) = profile.as_deref_mut() {
                profile.counts.missing_material += 1;
            }
            visibility_profile_checkpoint(&mut profile, &mut phase, 0);
        }
        return false;
    };
    let Some(surface) = material.as_custom::<WowSurfaceMaterial>() else {
        #[cfg(feature = "scene-profile")]
        {
            if let Some(profile) = profile.as_deref_mut() {
                profile.counts.wrong_material_type += 1;
            }
            visibility_profile_checkpoint(&mut profile, &mut phase, 0);
        }
        return false;
    };
    let compose_fade = |sampled_alpha| {
        let alpha = if let Some(alpha) = gate.despawn_constant {
            alpha
        } else if gate.despawn {
            sampled_alpha
        } else {
            constant.as_ref().map_or(sampled_alpha, |original| original.alpha) * gate.alpha
        };
        let instance_alpha = if gate.despawn {
            alpha
        } else {
            gate.body_alpha.map_or(alpha, |body| {
                menilla_assets::source_auras::quantized_alpha(alpha * body)
            })
        };
        let fading = !gate.steady_interior_prop && if gate.placed && !gate.despawn {
            gate.alpha < 1.
        } else {
            (gate.despawn && alpha < 1.) || gate.body_alpha.is_some_and(|body| body < 1.)
        };
        (instance_alpha, fading)
    };
    let sampled_fade = sample.map(|row| compose_fade(row.sample.alpha));
    let parked = if !gate.visible && sample.is_some_and(|row| !row.admitted) {
        sampled_fade.zip(material.publication_gate().idle_revision()).map(
            |((alpha, fading), revision)| ParkedMaterial {
                asset_identity, asset_version, revision, alpha, fading,
            },
        )
    } else {
        None
    };
    if parked.is_some() && *last_parked == parked {
        #[cfg(feature = "scene-profile")]
        {
            if let Some(profile) = profile.as_deref_mut() {
                profile.counts.parked_material_reuses += 1;
            }
            visibility_profile_checkpoint(&mut profile, &mut phase, 0);
        }
        return true;
    }
    let tracks = sample.and_then(|sample| sample.tracks(&materials.steady));
    let (instance, modes, flags, current_shade, current_tag, tracks_changed) = {
        let uniforms = surface.uniforms();
        (
            uniforms.instance,
            uniforms.modes,
            uniforms.model_flags,
            uniforms.sun_scale.x,
            uniforms.source_tag,
            tracks.as_ref().is_some_and(|track| !track.matches(&uniforms)),
        )
    };
    // As upstream, tag and fade variant stay current even for hidden meshes.
    let (instance_alpha, fading) = sampled_fade.unwrap_or_else(|| compose_fade(instance.w));
    let contract = if fading { &materials.fading } else { &materials.steady };
    let markers = f32::from(contract.markers());
    let fade_marker = contract.uniforms.model_flags[1];
    #[cfg(feature = "scene-profile")]
    {
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.material_selections += 1;
            profile.counts.uniform_checks += 1;
        }
        visibility_profile_checkpoint(&mut profile, &mut phase, 0);
    }
    // A running material sample has white authored instance RGB. A parked
    // leaf keeps its last colour until the next admitted sample.
    let source_rgb = if sample.is_some_and(|row| row.admitted) {
        Vec3::ONE
    } else {
        instance.truncate()
    };
    let rgb = if gate.visible {
        let base = constant.as_mut().map_or(source_rgb, |original| {
            *original.instance_rgb.get_or_insert(source_rgb)
        });
        gate.body_tint.map_or(base, |tint| {
            base * Vec3::new(
                f32::from(tint[0]) / 255.,
                f32::from(tint[1]) / 255.,
                f32::from(tint[2]) / 255.,
            )
        })
    } else {
        source_rgb
    };
    // A rigid map placement feeds its exact absolute alpha through the frozen
    // source table. A replacement material without the lease stays on its
    // own uniform, even when it occupies the same handle.
    let base_alpha = if placement_fade.is_some_and(|slot| surface.uses_placement_alpha(slot)) {
        1.
    } else {
        instance_alpha
    };
    let final_instance = rgb.extend(base_alpha);
    let interior = gate.interior.map(f32::from);
    let tag = gate
        .slot
        .map_or(u32::from(gate.shade_byte) << 6, |s| u32::from(s) << 6)
        | if gate.fog { 0x40000000 } else { 0 };
    let lighting_changed = gate.visible
        && (interior.is_some_and(|value| flags.z != value)
            || gate.shade.is_some_and(|value| current_shade != value)
            || current_tag != tag);
    if instance != final_instance
        || modes.x != markers
        || flags.y != fade_marker
        || lighting_changed
        || tracks_changed
    {
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.uniform_writes += 1;
        }
        let mut uniforms = surface.uniforms_mut();
        uniforms.instance = final_instance;
        uniforms.modes.x = markers;
        uniforms.model_flags.y = fade_marker;
        if tracks_changed {
            if let Some(track) = &tracks {
                track.write_to(&mut uniforms);
            }
        }
        if lighting_changed {
            if let Some(value) = interior {
                uniforms.model_flags.z = value;
            }
            if let Some(shade) = gate.shade {
                uniforms.sun_scale.x = shade;
            }
            uniforms.source_tag = tag;
        }
    } else {
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.uniform_noops += 1;
        }
    }
    let alpha_mode = match contract.alpha_lane {
        AlphaLane::Opaque => myth::resources::AlphaMode::Opaque,
        AlphaLane::Mask => myth::resources::AlphaMode::Mask,
        AlphaLane::Blend => myth::resources::AlphaMode::Blend,
    };
    let blend_state = contract.blend.gpu_state();
    let current_settings = surface.settings();
    #[cfg(feature = "scene-profile")]
    if let Some(profile) = profile.as_deref_mut() {
        profile.counts.settings_checks += 1;
    }
    // An unchanged settings write still advances the publication revision and
    // invalidates other writers' exact-revision reuse. Read live state first.
    if current_settings.alpha_mode != alpha_mode
        || current_settings.blend_state != blend_state
        || current_settings.depth_write != contract.depth_write
    {
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.settings_writes += 1;
        }
        let mut settings = surface.settings_mut();
        settings.alpha_mode = alpha_mode;
        settings.blend_state = blend_state;
        settings.depth_write = contract.depth_write;
    } else {
        #[cfg(feature = "scene-profile")]
        if let Some(profile) = profile.as_deref_mut() {
            profile.counts.settings_noops += 1;
        }
    }
    #[cfg(feature = "scene-profile")]
    visibility_profile_checkpoint(&mut profile, &mut phase, 1);
    // Only remember a complete, read-only comparison at the observed revision.
    // A writer during either read (including this publisher) requires a fresh check.
    *last_parked = parked.filter(|state| {
        material.publication_gate().idle_revision() == Some(state.revision)
    });
    true
}

#[cfg(test)]
mod body_colour_tests {
    use super::*;
    use myth::resources::Input;
    use myth::resources::{Geometry, Material, Mesh};

    fn fixture(
        rgb: Vec3,
    ) -> (
        Scene,
        AssetServer,
        NodeHandle,
        MaterialHandle,
        RenderSubmesh,
    ) {
        let assets = AssetServer::new();
        let source = RenderSubmesh::default();
        let surface = WowSurfaceMaterial::from_contract(&ModelMaterialContract::from_mesh(
            &source,
            Default::default(),
        ));
        surface.set_instance(rgb.extend(0.8));
        surface.set_tint(Vec4::new(0.3, 0.7, 0.9, 1.));
        let material = assets.materials.add(Material::new_custom(surface));
        let mut scene = Scene::new();
        let node = scene.add_mesh(Mesh::new(assets.geometries.add(Geometry::new()), material));
        (scene, assets, node, material, source)
    }

    #[test]
    fn parked_room_material_rechecks_edits_replacement_and_readmission() {
        let (mut scene, assets, node, handle, source) = fixture(Vec3::X);
        let materials = ModelFadeMaterials::for_batch(&source, 0);
        let parked = PartGate {
            visible: false, placed: true, alpha: 0.5, ..Default::default()
        };
        let mut checked = None;
        #[cfg(feature = "scene-profile")]
        let reuses = std::cell::Cell::new(0);
        let publish = |scene: &mut Scene,
                       checked: &mut Option<ParkedMaterial>,
                       gate: PartGate,
                       alpha: f32,
                       admitted: bool| {
            let sample = RoomMaterialSample {
                admitted,
                sample: menilla_assets::material_animation::MaterialSample {
                    alpha, ..Default::default()
                },
            };
            #[cfg(feature = "scene-profile")]
            let mut profile = VisibilityPublicationProfile::default();
            assert!(publish_sampled_part(
                scene, &assets, node, handle, &materials, None, gate, Some(sample), checked,
                None,
                #[cfg(feature = "scene-profile")]
                Some(&mut profile),
            ));
            #[cfg(feature = "scene-profile")]
            if profile.counts.parked_material_reuses != 0 {
                assert_eq!(profile.counts.uniform_checks + profile.counts.settings_checks, 0);
                reuses.set(reuses.get() + 1);
            }
        };
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        for _ in 0..3 {
            publish(&mut scene, &mut checked, parked, 0.8, false);
        }
        #[cfg(feature = "scene-profile")]
        assert_eq!(reuses.get(), 1);
        assert!(checked.is_some());
        assert!(!scene.node(node).unwrap().visible);
        assert_eq!(surface.instance(), Vec3::X.extend(0.4));

        let depth = surface.settings().depth_write;
        surface.set_instance(Vec3::Y.extend(0.9));
        surface.settings_mut().depth_write = !depth;
        scene.edit_node(node).set_visible(true);
        publish(&mut scene, &mut checked, parked, 0.8, false);
        assert_eq!(surface.instance(), Vec3::Y.extend(0.4));
        assert_eq!(surface.settings().depth_write, depth);
        assert!(!scene.node(node).unwrap().visible);
        publish(&mut scene, &mut checked, parked, 0.6, false);
        assert_eq!(surface.instance().w, 0.3);
        publish(&mut scene, &mut checked, parked, 0.6, false);
        let steady = PartGate { alpha: 1., ..parked };
        publish(&mut scene, &mut checked, steady, 0.3, false);
        assert_eq!(surface.instance().w, 0.3);
        assert_eq!(surface.settings().alpha_mode, myth::resources::AlphaMode::Opaque);
        publish(&mut scene, &mut checked, parked, 0.6, false);
        publish(&mut scene, &mut checked, parked, 0.6, false);

        // Match both the slot's public version and the old material's revision.
        // Only the newly loaded identity distinguishes the replacement.
        let revision = checked.unwrap().revision;
        let replacement = WowSurfaceMaterial::from_contract(&materials.steady);
        replacement.set_instance(Vec3::Z.extend(0.9));
        let initial = replacement.publication_gate().idle_revision().unwrap();
        for _ in (initial..revision).step_by(2) {
            drop(replacement.uniforms_mut());
        }
        assert_eq!(replacement.publication_gate().idle_revision(), Some(revision));
        assets.materials.insert_ready(handle, Material::new_custom(replacement));
        assert_eq!(assets.materials.get_version(handle), Some(checked.unwrap().asset_version));
        publish(&mut scene, &mut checked, parked, 0.6, false);
        let material = assets.materials.get(handle).unwrap();
        let replacement = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(replacement.instance(), Vec3::Z.extend(0.3));
        assert_eq!(replacement.settings().depth_write, depth);
        assert_eq!(replacement.settings().alpha_mode, myth::resources::AlphaMode::Blend);
        scene.edit_node(node).set_visible(true);
        publish(&mut scene, &mut checked, PartGate::default(), 0.6, true);
        assert!(checked.is_none());
        assert!(scene.node(node).unwrap().visible);
        assert_eq!(replacement.instance(), Vec3::ONE.extend(0.6));
    }

    #[test]
    fn matte_bake_matte_surface_keeps_the_source_daynight_and_probe_payloads_distinct() {
        use menilla_assets::model_lighting::{
            lighting_terms, required_probe_slot, ModelLightHeader, ProbeSample, LIGHT_HEADER_ROWS,
        };

        let (mut scene, assets, node, handle, source) = fixture(Vec3::ONE);
        let materials = ModelFadeMaterials::for_batch(&source, 0);
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        let mut header = ModelLightHeader {
            rows: [[0.; 4]; LIGHT_HEADER_ROWS],
        };
        // A real source day/night light sum, distinct from the owned room probe.
        header.rows[0] = [0.2, 0.3, 0.4, 0.];
        header.rows[2] = [0., 0., -1., 0.];
        let probe = menilla_assets::model_lighting::prop_probe_coeffs([0.7; 3], &[]);
        for law in [AppliedLaw::Matte, AppliedLaw::Bake(17), AppliedLaw::Matte] {
            let (slot, shade) = match law {
                AppliedLaw::Bake(slot) => (Some(slot), ShadeSelector::Rig),
                AppliedLaw::Matte => (None, ShadeSelector::Matte),
                AppliedLaw::Exterior => unreachable!(),
            };
            let gate = PartGate {
                interior: Some(interior_probe_law(law)),
                slot,
                shade: Some(shade.value()),
                shade_byte: 191,
                fog: true,
                ..Default::default()
            };
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                None,
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            let tag = surface.source_tag();
            let mut uniforms =
                ModelMaterialContract::from_mesh(&source, Default::default()).uniforms;
            uniforms.model_flags = surface.model_flags().to_array();
            uniforms.sun_scale = surface.sun_scale().to_array();
            assert_ne!(tag & 0x4000_0000, 0, "fog is independent of the shader law");
            if let Some(slot) = slot {
                assert_eq!(
                    required_probe_slot(&uniforms, tag, None),
                    Some(u32::from(slot))
                );
                assert_eq!(
                    lighting_terms(&header, &uniforms, tag, Vec3::Y, None, None)
                        .unwrap_err()
                        .required_slot,
                    u32::from(slot)
                );
                let lit = lighting_terms(
                    &header,
                    &uniforms,
                    tag,
                    Vec3::Y,
                    None,
                    Some(ProbeSample {
                        slot: u32::from(slot),
                        coefficients: &probe,
                    }),
                )
                .unwrap();
                assert!((lit.diffuse - Vec3::splat(0.7)).abs().max_element() < 1e-6);
            } else {
                assert_eq!(
                    (tag >> 6) & 0x1fff,
                    191,
                    "Matte retains a shade byte, not a stale Bake slot"
                );
                assert_eq!(required_probe_slot(&uniforms, tag, None), None);
                let lit = lighting_terms(&header, &uniforms, tag, Vec3::Y, None, None).unwrap();
                assert!(
                    (lit.diffuse - Vec3::new(0.2, 0.3, 0.4)).abs().max_element() < 1e-6,
                    "Matte consumes source day/night lighting with no unowned probe read"
                );
            }
        }
    }

    #[test]
    fn constant_nonwhite_rgb_survives_no_tint_repeated_tint_and_reap() {
        let rgb = Vec3::new(0.2, 0.4, 0.8);
        let (mut scene, assets, node, handle, source) = fixture(rgb);
        let materials = ModelFadeMaterials::for_batch(&source, 0);
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        // Also exercise a late-resident material's first publication capture.
        let mut constant = ConstantPart {
            visible: true,
            alpha: 0.8,
            instance_rgb: None,
        };
        let mut gate = PartGate {
            alpha: 0.75,
            ..Default::default()
        };
        assert!(publish_part(
            &mut scene,
            &assets,
            node,
            handle,
            &materials,
            Some(&mut constant),
            gate,
            #[cfg(feature = "scene-profile")]
            None,
        ));
        assert_eq!(surface.instance().truncate(), rgb);
        assert_eq!(surface.instance().w, 0.8 * 0.75);
        gate.body_tint = Some([128, 64, 255]);
        let tinted = rgb * Vec3::new(128. / 255., 64. / 255., 1.);
        for _ in 0..2 {
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                Some(&mut constant),
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            assert_eq!(surface.instance().truncate(), tinted);
        }
        gate.body_tint = None;
        assert!(publish_part(
            &mut scene,
            &assets,
            node,
            handle,
            &materials,
            Some(&mut constant),
            gate,
            #[cfg(feature = "scene-profile")]
            None,
        ));
        assert_eq!(surface.instance().truncate(), rgb);
        assert_eq!(surface.tint(), Vec4::new(0.3, 0.7, 0.9, 1.));
    }

    #[test]
    fn animated_nonwhite_rgb_uses_this_frames_writer_and_survives_tint_reap() {
        let first = Vec3::new(0.2, 0.4, 0.8);
        let (mut scene, assets, node, handle, source) = fixture(first);
        let materials = ModelFadeMaterials::for_batch(&source, 0);
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        let mut gate = PartGate::default();
        assert!(publish_part(
            &mut scene,
            &assets,
            node,
            handle,
            &materials,
            None,
            gate,
            #[cfg(feature = "scene-profile")]
            None,
        ));
        assert_eq!(surface.instance().truncate(), first);
        gate.body_tint = Some([128, 64, 255]);
        let tint = Vec3::new(128. / 255., 64. / 255., 1.);
        for rgb in [first, Vec3::new(0.9, 0.3, 0.1)] {
            // The real material-clock owner precedes this AfterAnimation
            // publication and supplies a fresh instance colour every frame.
            surface.set_instance(rgb.extend(0.8));
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                None,
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            assert_eq!(surface.instance().truncate(), rgb * tint);
        }
        let released = Vec3::new(0.6, 0.5, 0.4);
        surface.set_instance(released.extend(0.8));
        gate.body_tint = None;
        assert!(publish_part(
            &mut scene,
            &assets,
            node,
            handle,
            &materials,
            None,
            gate,
            #[cfg(feature = "scene-profile")]
            None,
        ));
        assert_eq!(surface.instance().truncate(), released);
        assert_eq!(surface.tint(), Vec4::new(0.3, 0.7, 0.9, 1.));
    }

    #[test]
    fn actual_material_lease_and_room_writer_share_one_absolute_despawn_alpha() {
        use benilla_formats::{AlphaAnim, AlphaSeq, ScalarAnim};
        for blend in [benilla_formats::ModelBlend::Opaque, benilla_formats::ModelBlend::AlphaTest,
            benilla_formats::ModelBlend::Blend, benilla_formats::ModelBlend::Mod, benilla_formats::ModelBlend::Mod2x] {
            let (mut scene, assets, node, handle, mut source) = fixture(Vec3::ONE);
            source.blend = blend;
            source.no_depth_write = true;
            let materials = ModelFadeMaterials::for_batch(&source, 0);
            let material = assets.materials.get(handle).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
            surface.set_instance(Vec3::ONE.extend(0.5));
            let mut gate = PartGate {
                placed: true,
                ..Default::default()
            };
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                None,
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            assert!(
                !surface.settings().depth_write,
                "authored alpha is not distance fade: {blend:?}"
            );
            gate.visible = false;
            gate.alpha = 0.5;
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                None,
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            assert_eq!(
                surface.settings().depth_write,
                !menilla_assets::model_material::is_own_twin(&source)
            );
            gate.steady_interior_prop = true;
            assert!(publish_part(
                &mut scene,
                &assets,
                node,
                handle,
                &materials,
                None,
                gate,
                #[cfg(feature = "scene-profile")]
                None,
            ));
            assert!(
                !surface.settings().depth_write,
                "steady furniture retains its source material"
            );
        }
        for (authored, rigged, kind, equipment) in [
            (None, false, ModelAnimationKind::Unit, false),
            (Some(0.), false, ModelAnimationKind::Unit, false),
            (Some(0.5), false, ModelAnimationKind::Unit, false),
            (None, true, ModelAnimationKind::PlacedDoodad, false),
            (None, true, ModelAnimationKind::Unit, false),
            (None, true, ModelAnimationKind::PlacedDoodad, true),
        ] {
            let assets = AssetServer::new();
            let mut scene = Scene::new();
            let camera = scene.add_camera(Camera::new_perspective(45., 1., 0.1));
            let source = RenderSubmesh {
                positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
                normals: vec![[0., 0., 1.]; 3],
                uvs: vec![[0., 0.]; 3],
                indices: vec![0, 1, 2],
                alpha_anim: authored.and_then(|alpha| {
                    AlphaAnim::new(vec![AlphaSeq {
                        color: Some(ScalarAnim {
                            period: 2.,
                            step: false,
                            wrap: false,
                            gseq: true,
                            keys: vec![(0., alpha), (2., alpha)],
                        }),
                        weight: None,
                    }])
                }),
                ..Default::default()
            };
            let mut decoded = menilla_assets::DecodedModel {
                meshes: vec![source],
                textures: Default::default(),
                bones: vec![],
                clips: vec![],
                source_info: None,
                source_rig: None,
                metadata: serde_json::json!({}),
            };
            if rigged {
                decoded.meshes[0].joints = vec![[0; 4]; 3];
                decoded.meshes[0].weights = vec![[1., 0., 0., 0.]; 3];
                decoded.bones.push(menilla_assets::DecodedBone {
                    name: "m2_bone_0".into(),
                    parent: None,
                    translation: Vec3::ZERO,
                    inverse_bind: Mat4::IDENTITY,
                    billboard: None,
                    parent_arm: None,
                });
                let skeleton = benilla_formats::Skeleton {
                    bones: vec![benilla_formats::SkeletonBone {
                        parent: -1,
                        pivot: [0.; 3],
                        key_bone: -1,
                        billboard: None,
                        parent_arm: None,
                    }],
                };
                let globals = [benilla_formats::GlobalSeqBone {
                    bone: 0,
                    translation: Some(benilla_formats::GlobalSeqChannel {
                        period_ms: 2000,
                        keys: vec![(0, [0.; 3]), (2000, [2., 0., 0.])],
                    }),
                    rotation: None,
                    scale: None,
                }];
                menilla_assets::set_model_source_rig(
                    &mut decoded,
                    menilla_assets::ModelRig {
                        skeleton: &skeleton,
                        globals: &globals,
                        animations: vec![],
                    },
                )
                .unwrap();
            }
            if equipment {
                decoded.metadata["appearance"] = serde_json::json!({
                    "attachments":[{"mesh_start":0,"mesh_count":1}],
                });
            } else if rigged && kind == ModelAnimationKind::Unit {
                decoded.metadata["source_m2"] = serde_json::json!("character.m2");
                decoded.metadata["appearance"] = serde_json::json!({"body_batches":[0]});
            }
            let lighting = SourceLightPublisher::new();
            let model = menilla_assets::publish_decoded_model(
                &assets,
                &decoded,
                rigged.then(|| lighting.bindings()),
            )
            .unwrap();
            let prefab = assets.prefabs.get(model.handle).unwrap();
            let root = scene.instantiate(prefab.as_ref());
            let clock = menilla_assets::SharedSceneClock::default();
            clock.set(10.);
            let admission = InstanceAdmission::default();
            model
                .attach_runtime_with_deferred_pipeline(
                    &mut scene,
                    &assets,
                    root,
                    camera,
                    clock.clone(),
                    kind,
                    admission.clone(),
                )
                .unwrap();
            let mut rooms = WorldRooms::default();
            rooms
                .bind_model(&mut scene, &assets, root, &model, None, None)
                .unwrap();
            if rigged {
                assert!(model.has_rig && !model.has_material_animation());
                assert_eq!(
                    rooms.bindings[0].parts[0].constant.is_some(),
                    kind == ModelAnimationKind::PlacedDoodad && !equipment
                );
            }
            let live_gate = PartGate {
                body_alpha: Some(0.4),
                body_tint: Some([128, 64, 255]),
                ..Default::default()
            };
            rooms.bindings[0].gate.0.write().edit()[0] = live_gate;
            scene.update(&Input::default(), 0.);
            let publish_constant = |scene: &mut Scene, rooms: &mut WorldRooms, gate| {
                let part = &mut rooms.bindings[0].parts[0];
                if part.constant.is_some() {
                    assert!(publish_part(
                        scene,
                        &assets,
                        part.node,
                        part.material,
                        &part.source.materials,
                        part.constant.as_mut(),
                        gate,
                        #[cfg(feature = "scene-profile")]
                        None,
                    ));
                }
            };
            publish_constant(&mut scene, &mut rooms, live_gate);
            let part = &rooms.bindings[0].parts[0];
            let node = part.node;
            let material = assets.materials.get(part.material).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
            if rigged && kind == ModelAnimationKind::PlacedDoodad && !equipment {
                let steady = PartGate {
                    placed: true,
                    body_alpha: None,
                    body_tint: None,
                    ..live_gate
                };
                publish_constant(&mut scene, &mut rooms, steady);
                assert_eq!(surface.instance().w, 1.);
                assert_eq!(
                    surface.settings().alpha_mode,
                    myth::resources::AlphaMode::Opaque
                );
                publish_constant(
                    &mut scene,
                    &mut rooms,
                    PartGate {
                        alpha: 0.5,
                        ..steady
                    },
                );
                assert_eq!(surface.instance().w, 0.5);
                assert_eq!(
                    surface.settings().alpha_mode,
                    myth::resources::AlphaMode::Blend
                );
                publish_constant(&mut scene, &mut rooms, steady);
                assert_eq!(surface.instance().w, 1.);
                assert_eq!(
                    surface.settings().alpha_mode,
                    myth::resources::AlphaMode::Opaque
                );
                publish_constant(&mut scene, &mut rooms, live_gate);
                assert!(menilla_assets::set_source_highlight_nodes(
                    &scene,
                    &[(root, true)].into()
                ));
                assert_ne!(surface.source_tag() & 0x8000_0000, 0);
                scene.update(&Input::default(), 0.);
                assert_ne!(
                    surface.source_tag() & 0x8000_0000,
                    0,
                    "the disabled material producer must preserve the external highlight writer"
                );
                assert!(menilla_assets::set_source_highlight_nodes(
                    &scene,
                    &[(root, false)].into()
                ));
                assert_eq!(surface.source_tag() & 0x8000_0000, 0);
                scene.edit_node(node).set_visible(false);
                publish_constant(&mut scene, &mut rooms, live_gate);
                assert!(
                    scene.node(node).unwrap().visible,
                    "the constant publisher must recover an externally hidden rigged leaf"
                );
            }
            if equipment {
                let visibility = menilla_assets::equipment_visibility(&scene, root).unwrap();
                visibility.publish([(node, false)]);
                scene.update(&Input::default(), 0.);
                assert!(
                    !scene.node(node).unwrap().visible,
                    "placed actors with equipment must keep consuming the real equipment gate"
                );
                visibility.publish([(node, true)]);
                scene.update(&Input::default(), 0.);
                assert!(
                    scene.node(node).unwrap().visible,
                    "equipment readmission must not latch onto its previous hidden leaf"
                );
            }
            let initial =
                menilla_assets::source_auras::quantized_alpha(authored.unwrap_or(1.) * 0.4);
            assert_eq!(surface.instance().w, initial);
            if authored == Some(0.5) {
                let expected = Vec3::new(128. / 255., 64. / 255., 1.).extend(initial);
                assert_eq!(surface.instance(), expected);
                let revision = material.publication_gate().idle_revision().unwrap();
                scene.update(&Input::default(), 0.);
                assert_eq!(surface.instance(), expected);
                assert_eq!(
                    material.publication_gate().idle_revision(),
                    Some(revision),
                    "a stable body tint and alpha must survive an update without a reset and rewrite"
                );
            }
            let hidden_gate = PartGate {
                visible: false,
                body_alpha: Some(0.2),
                ..live_gate
            };
            admission.set_many([(node, false)]);
            rooms.bindings[0].gate.0.write().edit()[0] = hidden_gate;
            let hidden_alpha =
                menilla_assets::source_auras::quantized_alpha(authored.unwrap_or(1.) * 0.2);
            let tinted_rgb = surface.instance().truncate();
            for _ in 0..2 {
                scene.update(&Input::default(), 0.);
                publish_constant(&mut scene, &mut rooms, hidden_gate);
                assert_eq!(surface.instance().w, hidden_alpha,
                    "hidden CPU alpha remains absolute and current before a real despawn capture");
                assert_eq!(surface.instance().truncate(), tinted_rgb,
                    "hidden publication must not compound the preceding body tint");
            }
            let armed = crate::runtime::wow_material_animation::arm_despawn(&mut scene, root, 10.)
                .expect("zero authored alpha still has the source 1/63 tag and real FadeMaterials");
            assert!(armed.nodes.contains(&node));
            let expected = menilla_assets::source_auras::quantized_alpha(
                menilla_assets::source_teardown_fade_alpha(hidden_alpha, 0.5) * authored.unwrap_or(1.),
            );
            admission.set_many([(node, true)]);
            clock.set(11.);
            for _ in 0..2 {
                let constants = menilla_assets::source_despawn_constant_alphas(&scene, 11.);
                rooms.set_actor_despawn_alpha(
                    root,
                    armed.model_alpha(11.),
                    &armed.nodes,
                    &constants,
                );
                let gate = PartGate {
                    // These old live factors must not multiply a new ramp.
                    alpha: 0.7,
                    despawn: true,
                    despawn_constant: constants.get(&node).copied(),
                    ..live_gate
                };
                rooms.bindings[0].gate.0.write().edit()[0] = gate;
                scene.update(&Input::default(), 0.);
                if rigged {
                    let bone = scene
                        .nodes
                        .iter()
                        .find_map(|(node, _)| {
                            (scene.name(node) == Some("m2_bone_0")).then_some(node)
                        })
                        .unwrap();
                    assert!(
                        Vec3::from(scene.world_transform(bone).unwrap().translation)
                            .abs_diff_eq(Vec3::new(0., 0., -1.), 1e-5),
                        "material publication must not park the real source global-bone pose during fade"
                    );
                }
                publish_constant(&mut scene, &mut rooms, gate);
                assert_eq!(
                    surface.instance().w,
                    expected,
                    "same clock; no previous output, body or placement-alpha multiplication"
                );
                assert_eq!(
                    surface.instance().truncate(),
                    Vec3::new(128. / 255., 64. / 255., 1.)
                );
                assert_eq!(scene.node(node).unwrap().visible, authored != Some(0.));
            }
            if rigged && kind == ModelAnimationKind::Unit {
                let old_handle = rooms.bindings[0].parts[0].material;
                let old_instance = surface.instance();
                model
                    .redress_character(&mut scene, &assets, root, &decoded, &decoded)
                    .unwrap();
                rooms
                    .redress_model(&mut scene, &assets, root, &model)
                    .unwrap();
                let part = &rooms.bindings[0].parts[0];
                assert_eq!(part.node, node);
                assert_ne!(part.material, old_handle);
                let replacement = assets.materials.get(part.material).unwrap();
                let new_surface = replacement.as_custom::<WowSurfaceMaterial>().unwrap();
                rooms.bindings[0].gate.0.write().edit()[0] = PartGate {
                    body_tint: Some([0, 255, 0]),
                    body_alpha: Some(0.),
                    ..Default::default()
                };
                scene.update(&Input::default(), 0.);
                assert_eq!(
                    new_surface.instance(),
                    Vec3::Y.extend(menilla_assets::source_auras::quantized_alpha(0.))
                );
                let revision = replacement.publication_gate().idle_revision().unwrap();
                scene.update(&Input::default(), 0.);
                assert_eq!(
                    replacement.publication_gate().idle_revision(),
                    Some(revision)
                );
                assert_eq!(surface.instance(), old_instance);
            }
        }
    }
}


#[cfg(test)]
impl WorldRooms {
    /// Census the actual published MODD owners, never the absence of an elided rig.
    pub(crate) fn static_prop_eligibility_census(
        &self, scene: &Scene, chain: &benilla_formats::Chain, origin: Vec3,
    ) -> serde_json::Value {
        use benilla_formats::{doodad_animation::DoodadAnimation, ModelBlend};
        use menilla_assets::{source_prop_light::PropLight, static_gx::{FormAdmission, Shade}};
        fn add(m: &mut BTreeMap<&'static str, u64>, key: &'static str, n: u64) {
            *m.entry(key).or_default() += n;
        }
        fn enabled(scene: &Scene, node: NodeHandle) -> Option<bool> {
            if !scene.mesh(node)?.visible { return Some(false); }
            let mut at = Some(node);
            while let Some(node) = at {
                let n = scene.node(node)?;
                if !n.visible { return Some(false); }
                at = n.parent();
            }
            Some(true)
        }
        let mut counts = BTreeMap::from([
            ("loaded_bindings", 0), ("loaded_wmo_prop_bindings", 0),
            ("excluded_entity_bindings", 0), ("excluded_wmo_group_bindings", 0),
            ("excluded_adt_or_other_placement_bindings", 0),
            ("loaded_prop_source_batches", 0), ("source_correspondence_proven_bindings", 0),
            ("unknown_prop_bindings", 0), ("unknown_source_batches", 0),
            ("potential_before_renderer_batches", 0), ("source_rejected_batches", 0),
            ("currently_visible_batches", 0), ("currently_hidden_batches", 0),
            ("current_visibility_unknown_batches", 0), ("currently_visible_potential_before_renderer_batches", 0),
            ("current_visibility_unknown_potential_before_renderer_batches", 0),
            ("renderer_eligible_batches", 0), ("renderer_eligibility_unknown_potential_batches", 0),
            ("sound_armed_bindings", 0), ("ordinary_anim_host_bindings", 0),
            ("format_tier_disagrees_with_canonical_bindings", 0),
        ]);
        let mut unknown = BTreeMap::new();
        let mut first_reject = BTreeMap::new();
        let mut all_reject = BTreeMap::new();
        let mut tiers = BTreeMap::new();
        let source = self.source();
        // Synchronous rebuild legitimately prepares Arc::new(raw.clone()).
        // Pointer identity is an optional shared-snapshot shortcut, not proof
        // that this owner's actual raw placement source does or does not exist.
        let prepared_present = self.prepared().is_some();
        let prepared_shortcut_available = self.prepared().is_some_and(|p| std::ptr::eq(p.source(), source));
        let source_representation = if self.shared_raw.is_some() { "shared_snapshot" } else { "owned_raw" };
        let frustum = scene.active_camera.and_then(|node| {
            scene.camera(node)?.unjittered_view_projection_for_world(&scene.world_transform(node)?)
        }).map(myth::scene::camera::Frustum::from_matrix);
        for binding in &self.bindings {
            add(&mut counts, "loaded_bindings", 1);
            if binding.entity.is_some() { add(&mut counts, "excluded_entity_bindings", 1); continue; }
            let Some((placement, doodad_index)) = binding.prop else {
                add(&mut counts, if binding.placement.is_some() { "excluded_wmo_group_bindings" }
                    else { "excluded_adt_or_other_placement_bindings" }, 1);
                continue;
            };
            add(&mut counts, "loaded_wmo_prop_bindings", 1);
            let model = &binding.resources.model;
            let batches: Vec<_> = model.source_batches().collect();
            add(&mut counts, "loaded_prop_source_batches", batches.len() as u64);
            macro_rules! unknown_owner {
                ($reason:literal) => {{
                    add(&mut counts, "unknown_prop_bindings", 1);
                    add(&mut counts, "unknown_source_batches", batches.len() as u64);
                    add(&mut counts, "current_visibility_unknown_batches", batches.len() as u64);
                    add(&mut unknown, $reason, batches.len() as u64);
                    continue;
                }};
            }
            let Some(owner) = source.wmo_placements.iter().find(|p| p.id == placement) else {
                unknown_owner!("missing_source_placement");
            };
            let Some(wmo) = source.wmo_models.get(owner.model as usize) else {
                unknown_owner!("missing_source_wmo");
            };
            let Some(doodad) = wmo.doodads.get(doodad_index) else {
                unknown_owner!("missing_source_modd_index");
            };
            let Some(prop) = binding.prop_light.as_ref().filter(|p| {
                p.placement == placement && p.doodad_index == doodad_index
                    && self.prop_lights.get(&(placement, doodad_index)).is_some_and(|live| Arc::ptr_eq(live, p))
            }) else { unknown_owner!("missing_or_stale_prop_recipe"); };
            let Some(path) = benilla_formats::m2_file_name(&model.path) else {
                unknown_owner!("published_path_is_not_m2");
            };
            if benilla_formats::m2_file_name(&doodad.model).as_deref() != Some(path.as_str())
                || benilla_formats::m2_file_name(&prop.model_path).as_deref() != Some(path.as_str()) {
                unknown_owner!("source_path_correspondence");
            }
            let Ok(bytes) = chain.read(&path) else { unknown_owner!("source_bytes_unavailable"); };
            let Ok(animation) = DoodadAnimation::read(&bytes) else { unknown_owner!("source_animation_unavailable"); };
            let directory = path.rsplit_once(['\\', '/']).map_or("", |(parent, _)| parent);
            let Ok(raw) = benilla_formats::parse_m2_render_submeshes(&bytes, directory, &[]) else {
                unknown_owner!("source_batches_unavailable");
            };
            // This checks the entire original batch payload and ordinal sequence,
            // not a model name or a same-path guess. Part links must share that owner.
            let raw_value = serde_json::to_value(&raw).ok();
            let published_value = serde_json::to_value(&batches).ok();
            if raw_value.is_none() || raw_value != published_value
                || !binding.parts.iter().all(|p| batches.iter().any(|s| std::ptr::eq(p.source.mesh.as_ref(), *s))) {
                unknown_owner!("source_batch_payload_or_part_identity");
            }
            // Rebuild the same source-owned MODD recipe from THIS source()
            // placement, rather than assuming a retained recipe is current.
            let Ok(current_lighting) = PreparedWmoLighting::new(wmo) else {
                unknown_owner!("current_source_prop_lighting");
            };
            let Some(current_prop) = current_lighting.doodad(owner, doodad_index) else {
                unknown_owner!("current_source_modd_recipe");
            };
            let expected = Affine3A::from_scale_rotation_translation(Vec3::from(current_prop.world.scale),
                Quat::from_array(current_prop.world.rotation), Vec3::from(current_prop.world.translation));
            let retained_recipe = Affine3A::from_scale_rotation_translation(Vec3::from(prop.world.scale),
                Quat::from_array(prop.world.rotation), Vec3::from(prop.world.translation));
            if !retained_recipe.abs_diff_eq(expected, 1e-4)
                || current_prop.groups.as_ref() != prop.groups.as_ref()
                || matches!(&current_prop.light, PropLight::Interior { .. })
                    != matches!(&prop.light, PropLight::Interior { .. }) {
                unknown_owner!("prop_recipe_current_source_correspondence");
            }
            let absolute = scene.world_transform(binding.root).map(|mut t| { t.translation += myth::math::Vec3A::from(origin); t });
            if !absolute.is_some_and(|t| t.abs_diff_eq(expected, 1e-4)) {
                unknown_owner!("source_placement_transform_correspondence");
            }
            add(&mut counts, "source_correspondence_proven_bindings", 1);
            // This is an actual current instance view emitted by PreparedEnvironment's
            // instances loop, not an inference from wmo_id or authored portal fields.
            if !self.frame.as_ref().is_some_and(|f| f.placements.iter().any(|p| p.id == placement)) {
                unknown_owner!("actual_placement_instance_view_unavailable");
            }
            if model.authored_bounds.is_none() { unknown_owner!("source_fade_bounds_unavailable"); }
            // Upstream m2.rs first_seq scans ALL loader-idle variations (486–495).
            let idle = animation.playable_lookup.first().map_or(0, |p| p.resolved_id);
            let tier = if animation.skeleton.bones.is_empty() { "Static" }
                else if animation.clips.iter().any(|c| c.anim_id == idle && !c.is_rest_pose()) { "FirstSeq" }
                else if !animation.globals.is_empty() { "GlobalSeqOnly" } else { "Static" };
            add(&mut tiers, tier, 1);
            if format!("{:?}", animation.tier()) != tier {
                add(&mut counts, "format_tier_disagrees_with_canonical_bindings", 1);
            }
            let sound = animation.arms_for_sound();
            add(&mut counts, "sound_armed_bindings", u64::from(sound));
            // PublishedModel does not expose upstream ModelAnimations Option presence.
            // In particular sound alone does not prove that option was constructed.
            // Static/no-sound has no host regardless of that option; defer the rest.
            if tier != "Static" || sound {
                unknown_owner!("ordinary_modelanimations_presence_not_retained");
            }
            let consumes_host = batches.iter().any(|m| m.billboard.is_none())
                || !model.particle_emitters.is_empty() || !model.ribbon_emitters.is_empty();
            let animated = consumes_host && (tier != "Static" || sound);
            add(&mut counts, "ordinary_anim_host_bindings", u64::from(animated));
            let portal_instance = true; // proven by the actual placement-instance view above
            let interior_prop = matches!(&prop.light, PropLight::Interior { .. });
            let (radius, _) = source_world_lights::m2_fade(&model.authored_bounds, prop.world.scale[0]);
            let never_fade = radius > 7.;
            let gates = binding.gate.0.read();
            for sub in &batches {
                let shared = sub.section.is_some() && batches.iter().filter(|b| b.section == sub.section).count() > 1;
                let stage1_moves = sub.stage1.as_ref().is_some_and(|s| s.uv_seq.is_some()
                    || s.uv_anim.is_some() || s.uv_rot_seq.is_some() || s.uv_scale_seq.is_some());
                let per_seq = sub.uv_seq.is_some() || sub.rgb_seq.is_some()
                    || sub.stage1.as_ref().is_some_and(|s| s.uv_seq.is_some());
                let sequence_owned = animated && per_seq;
                let reasons = [
                    (shared, "shared_geometry"), (animated, "animation_host"),
                    (sub.billboard.is_some(), "billboard"), (sub.alpha_anim.is_some(), "alpha_animation"),
                    (sequence_owned, "sequence_owned_material"), (sub.uv_anim.is_some(), "uv_animation"),
                    (stage1_moves, "stage1_animation"), (sub.rgb_anim.is_some(), "rgb_animation"),
                    (!matches!(sub.blend, ModelBlend::Opaque | ModelBlend::AlphaTest) || sub.additive, "transparent_or_additive"),
                    (!portal_instance, "prop_no_portal_instance"),
                    (!(interior_prop && sub.billboard.is_none()) && !never_fade, "exterior_fader_prop"),
                    (sub.env_map || sub.stage1.is_some(), "envmap_or_second_texture_stage"),
                    (sub.no_depth_write || sub.no_depth_test, "depth_flags"),
                ];
                let first = reasons.iter().find(|(reject, _)| *reject).map(|(_, why)| *why);
                for &(reject, why) in &reasons { if reject { add(&mut all_reject, why, 1); } }
                let form = FormAdmission { animated, sequence_owned, shared_geometry: shared };
                let eligible = first.is_none();
                assert_eq!(eligible, form.admits(sub, Shade::Matte, false) && portal_instance
                    && ((interior_prop && sub.billboard.is_none()) || never_fade), "canonical source predicate disagreement");
                if let Some(why) = first {
                    add(&mut first_reject, why, 1); add(&mut counts, "source_rejected_batches", 1);
                } else {
                    // The source props' Matte/Shaded family is a potential form;
                    // actual current renderer/material family is not proved here.
                    add(&mut counts, "potential_before_renderer_batches", 1);
                    add(&mut counts, "renderer_eligibility_unknown_potential_batches", 1);
                }
                let part = binding.parts.iter().enumerate().find(|(_, p)| std::ptr::eq(p.source.mesh.as_ref(), *sub));
                let visible = part.and_then(|(i, p)| {
                    let gate = gates.get(i)?;
                    if !gate.visible || enabled(scene, p.node) == Some(false) { return Some(false); }
                    enabled(scene, p.node)?;
                    let bound = p.geometry_bound?.transform(&scene.world_transform(p.node)?);
                    if !bound.is_finite() { return None; }
                    Some(frustum.as_ref()?.intersects_aabb(&bound))
                });
                add(&mut counts, match visible { Some(true) => "currently_visible_batches", Some(false) => "currently_hidden_batches", None => "current_visibility_unknown_batches" }, 1);
                if eligible {
                    if visible == Some(true) { add(&mut counts, "currently_visible_potential_before_renderer_batches", 1); }
                    if visible.is_none() { add(&mut counts, "current_visibility_unknown_potential_before_renderer_batches", 1); }
                }
            }
        }
        assert_eq!(counts["loaded_prop_source_batches"], counts["unknown_source_batches"]
            + counts["potential_before_renderer_batches"] + counts["source_rejected_batches"]);
        assert_eq!(counts["loaded_prop_source_batches"], counts["currently_visible_batches"]
            + counts["currently_hidden_batches"] + counts["current_visibility_unknown_batches"]);
        serde_json::json!({"scope":"test-only actual loaded WMO props; ADT placement authority excluded",
            "source_owner":{"representation":source_representation,"prepared_present":prepared_present,
                "prepared_shortcut_available":prepared_shortcut_available,
                "qualification":"The actual immutable source() borrow owns these raw placement/MODD rows; current recipe/batches/Part/SRT are independently checked. A prepared raw-clone has different pointer identity and is legal."},
            "counts":counts,"canonical_tiers":tiers,"first_rejection_counts":first_reject,
            "all_rejection_facts_overlapping":all_reject,"unknown_batch_reasons":unknown,
            "visibility_scope":"current PVS/scene/mesh enable plus actual-camera frustum and geometry bound; missing facts unknown, not pixel visibility/occlusion/draw receipt",
            "ordinary_policy":"canonical host includes sound and all idle variations; no deterministic-capture host bypass",
            "renderer_eligibility":"All positive source-policy forms are potential_before_renderer only; actual material/shade family has not been proved. renderer_eligible_batches remains zero; missing host/placement metadata is unknown.",
            "source_correspondence":"MODD/prop/published canonical path + complete fresh source batch payload/order + Part source owner + source placement SRT",
            "limits":["No collector/batching change or MaterialPlan saving is measured.",
                "Chain inputs are read-only fixture inputs; no persistent cache or production counter is added.",
                "Probe-slot allocation, material readiness, shader/pixel parity and run grouping are not claimed by source eligibility.",
                "Source rows declined by admission are counted even when currently hidden; unknown metadata is never eligible."]})
    }
}
