//! Render bindings for canonical network objects. No movement, transport or
//! descriptor table is advanced here; inputs are borrowed at the source notice.
use benilla_protocol::{EntityKind, ItemInfo, ObjectFields};
use menilla_assets::{appearance::virtual_items::VirtualItem, source_creature_animation::AnimRng};
use myth::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

mod blob_shadows;
mod collision;
mod carrier;
pub(crate) use collision::ClientCollisionCache;
pub use collision::ClientCollisionStats;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use collision::{PreparedStaticCollision, PreparedStaticOverlay, StaticCollisionInputs};
mod combat;
mod gameobject_animation;
pub use gameobject_animation::GameObjectAnimationHandle;
mod lifecycle;
mod melee_audio;
mod model_events;
mod nameplates;
pub use combat::{ActorCombatFrame, ActorCombatReport};
pub use lifecycle::{ActorEntity, RetiredActorFrame};
pub use model_events::{ActorModelAudioEvents, ActorModelFrame, MountModelFrame};
mod locomotion;
mod lod;
mod mount;
pub use locomotion::{ActorFacingFrame, ActorFacingReport};
pub mod picking;
pub mod quest_markers;
pub(crate) mod selection_ring;
pub use selection_ring::ClientTargetRing;
mod spell_body;
pub mod spell_frame;
pub use picking::{ClientPickFacts, ClientPicking, ClientProjection};
pub use spell_body::SpellBodyFrame;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_tests;
mod portraits;
mod prepare;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod retirement_forest_tests;
pub use prepare::ActorPreparationStats;
mod source;
#[cfg(test)]
mod tests;
mod world;
pub use portraits::ActorPortrait;

#[derive(Clone, Copy)]
pub struct ActorInput<'a> {
    pub guid: u64,
    pub kind: EntityKind,
    pub fields: &'a ObjectFields,
    pub position_wow: [f32; 3],
    pub orientation: f32,
}
#[derive(Clone, Copy, Debug)]
pub enum ActorChange {
    Create,
    ReactivatedEnd,
    Field { index: u16, old: u32, new: u32 },
    Refresh,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ActorStatus {
    Ready(NodeHandle),
    NoDisplay,
    PendingItems(Vec<u32>),
}
/// Current canonical movement facts; the source animation driver alone selects clips.
pub struct ActorMotionFrame {
    pub movement: menilla_assets::source_creature_animation::MovementState,
    pub walk_speed: f32,
    pub dt: f32,
    /// None is an unbound legacy host, not a guessed local-player input.
    pub facing: Option<ActorFacingFrame>,
}
/// The source settle observer's six counters, from this synchronous resident loader.
#[derive(Clone, Copy, Debug)]
pub struct ClientWorldLoadFacts {
    pub focus_tile: Option<(i32, i32)>,
    pub focus_resident: bool,
    pub presentable: bool,
    /// ready, total, colliders_pending, merge_pending, placements_pending, gx_pending.
    pub counters: [usize; 6],
}
#[derive(Clone, Copy)]
pub(crate) struct ScaleEase {
    from: f32,
    to: f32,
    elapsed: f32,
}
impl ScaleEase {
    fn new(scale: f32) -> Self {
        Self {
            from: scale,
            to: scale,
            elapsed: 2.,
        }
    }
    fn sample(&self) -> f32 {
        let weight = 0.5 - 0.5 * (std::f32::consts::PI * (self.elapsed / 2.).min(1.)).cos();
        self.from + (self.to - self.from) * weight
    }
    fn retarget(&mut self, scale: f32) {
        if scale != self.to {
            self.from = self.sample();
            self.to = scale;
            self.elapsed = 0.;
        }
    }
    fn advance(&mut self, dt: f32) -> f32 {
        self.elapsed = (self.elapsed + dt.max(0.)).min(2.);
        self.sample()
    }
}
/// A transport doodad holds its current chunk until its model attaches or fails.
/// The registration belongs to this actor allocation, including while a load is in flight.
struct UnloadedTransport {
    guid: u64,
    readiness: menilla_movement::GatherReadiness,
    chunk: Option<(i32, i32)>,
}

impl UnloadedTransport {
    fn place(&mut self, position_wow: [f32; 3]) {
        let chunk = menilla_movement::GatherReadiness::chunk(position_wow[0], position_wow[1]);
        if self.chunk != Some(chunk) {
            self.readiness.set_transport(self.guid, Some(position_wow));
            self.chunk = Some(chunk);
        }
    }
}

impl Drop for UnloadedTransport {
    fn drop(&mut self) {
        if self.chunk.is_some() {
            self.readiness.set_transport(self.guid, None);
        }
    }
}

pub(crate) struct ActorState {
    /// A real scene node with the source NetEntity's lifetime. Body replacement
    /// changes only its M2 child; Kept reactivation creates a different node.
    entity: NodeHandle,
    body_seat: NodeHandle,
    owner: Option<crate::effects::client::Owner>,
    publish_ready: bool,
    kind: EntityKind,
    display: Option<u32>,
    display_seeded: bool,
    records: Option<u32>,
    pending_display: bool,
    pending_display_row: Option<u32>,
    pending_attach: bool,
    pub(crate) model_key: Option<String>,
    pub(crate) root: Option<NodeHandle>,
    status: ActorStatus,
    scale: ScaleEase,
    /// Current timetable rotation in the render basis for this GO allocation.
    transport_rotation: Option<Quat>,
    unloaded_transport: Option<UnloadedTransport>,
    gameobject_solid: bool,
    gameobject_animation: Option<Box<gameobject_animation::GameObjectAnimation>>,
    driver: Option<crate::runtime::source_creature_animation::SourceCreatureAnimation>,
    worn_visibility: [Option<bool>; 2],
    sheath: Option<menilla_assets::source_creature_animation::SheathInput>,
    pose: Option<crate::runtime::actor_pose::ActorPoseHandle>,
    conform: Option<crate::runtime::source_conform::TerrainConform>,
    decoded: Option<std::sync::Arc<menilla_assets::DecodedModel>>,
    pick_model: Option<std::sync::Arc<crate::runtime::source_picking::PreparedPickModel>>,
    locomotion: locomotion::Locomotion,
    lod: lod::RigLod,
    last_frame: Option<lifecycle::DriverFacts>,
    retired_store: Option<std::sync::Arc<ObjectFields>>,
    entity_intents: lifecycle::EntityIntents,
    prepare_revision: u64,
    preparing: Option<prepare::Demand>,
    mount: mount::MountState,
}
pub(crate) struct ClientActors {
    sound_terrain: model_events::SoundTerrain,
    pub(crate) actors: BTreeMap<u64, ActorState>,
    /// Live actor rows to mirror at the session's visual commit boundary.
    changed_displays: BTreeSet<u64>,
    carriers: BTreeMap<NodeHandle, carrier::Carrier>,
    entity_index: BTreeMap<NodeHandle, u64>,
    retired: BTreeMap<NodeHandle, lifecycle::RetiredActor>,
    catalogs: Option<source::Catalogs>,
    items: BTreeMap<u32, VirtualItem>,
    guild_tabards: BTreeMap<u64, (benilla_formats::GuildEmblem, bool)>,
    decoded_cache: BTreeMap<String, std::sync::Arc<source::PreparedModel>>,
    preparation: Option<prepare::ActorPreparation>,
    rng: AnimRng,
    errors: BTreeMap<u64, String>,
    defer_displays: bool,
}
impl Default for ClientActors {
    fn default() -> Self {
        Self {
            sound_terrain: Default::default(),
            actors: BTreeMap::new(),
            changed_displays: BTreeSet::new(),
            carriers: BTreeMap::new(),
            entity_index: BTreeMap::new(),
            retired: BTreeMap::new(),
            catalogs: None,
            items: BTreeMap::new(),
            guild_tabards: BTreeMap::new(),
            decoded_cache: BTreeMap::new(),
            preparation: None,
            rng: AnimRng::default(),
            errors: BTreeMap::new(),
            defer_displays: false,
        }
    }
}
impl ClientActors {
    pub(crate) fn pending(&self) -> usize {
        self.actors
            .values()
            .filter(|a| matches!(a.status, ActorStatus::PendingItems(_)) || a.preparing.is_some() || a.mount.preparing.is_some())
            .count()
    }
    pub(crate) fn cache_item(&mut self, entry: u32, item: &ItemInfo) {
        self.items.insert(
            entry,
            VirtualItem {
                display: item.display_info_id,
                class: u8::try_from(item.class).ok(),
                subclass: u8::try_from(item.subclass).ok(),
                inventory_type: u8::try_from(item.inventory_type).ok(),
                material: u8::try_from(item.material).ok(),
                sheath: u8::try_from(item.sheath).ok(),
            },
        );
    }
}
