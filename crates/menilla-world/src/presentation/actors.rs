//! Render bindings for canonical network objects. No movement, transport or
//! descriptor table is advanced here; inputs are borrowed at the source notice.
use benilla_protocol::{EntityKind, ItemInfo, ObjectFields};
use menilla_assets::{appearance::virtual_items::VirtualItem, source_creature_animation::AnimRng};
use myth::prelude::*;
use std::collections::BTreeMap;

mod collision;
pub(crate) use collision::ClientCollisionCache;
pub use collision::ClientCollisionStats;
mod combat;
pub use combat::{ActorCombatFrame, ActorCombatReport};
mod locomotion;
mod lod;
pub use locomotion::{ActorFacingFrame, ActorFacingReport};
pub mod picking;
pub mod quest_markers;
mod spell_body;
pub mod spell_frame;
pub use picking::{ClientPickFacts, ClientPicking, ClientProjection};
pub use spell_body::SpellBodyFrame;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_tests;
mod source;
#[cfg(test)]
mod tests;
mod world;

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
pub(crate) struct ActorState {
    kind: EntityKind,
    display: u32,
    records: Option<u32>,
    pending_display: bool,
    pub(crate) model_key: Option<String>,
    pub(crate) root: Option<NodeHandle>,
    status: ActorStatus,
    scale: ScaleEase,
    driver: Option<crate::runtime::source_creature_animation::SourceCreatureAnimation>,
    pose: Option<crate::runtime::actor_pose::ActorPoseHandle>,
    decoded: Option<std::sync::Arc<menilla_assets::DecodedModel>>,
    locomotion: locomotion::Locomotion,
    lod: lod::RigLod,
}
pub(crate) struct ClientActors {
    pub(crate) actors: BTreeMap<u64, ActorState>,
    catalogs: Option<source::Catalogs>,
    items: BTreeMap<u32, VirtualItem>,
    decoded_cache: BTreeMap<String, std::sync::Arc<menilla_assets::DecodedModel>>,
    rng: AnimRng,
    errors: BTreeMap<u64, String>,
    defer_displays: bool,
}
impl Default for ClientActors {
    fn default() -> Self {
        Self {
            actors: BTreeMap::new(),
            catalogs: None,
            items: BTreeMap::new(),
            decoded_cache: BTreeMap::new(),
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
            .filter(|a| matches!(a.status, ActorStatus::PendingItems(_)))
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
