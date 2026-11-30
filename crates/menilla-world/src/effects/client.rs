//! Native CEffect/CMissile hosts over the shared source FX kernels and HDR heap.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Commands carry actual source identities/DBC rows. No gameplay clock or damage is owned here.
use super::{
    FxFrame, FxTexture,
    host::{EffectHost, ParentFrame},
    kernel, lighting, pose,
};
use anyhow::Result;
use benilla_formats::Chain;
use menilla_assets::source_wmo_portal::body::UnitRoomClaim;
use menilla_assets::spell_visual::{
    EffectBinding, KitDefinition, SpellVisualDefinition, SpellVisualStage as Stage,
};
use myth::prelude::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, mpsc},
};
#[cfg(all(test, not(target_arch = "wasm32")))]
mod arrival_tests;
#[cfg(not(target_arch = "wasm32"))]
mod chains;
#[cfg(not(target_arch = "wasm32"))]
pub mod dynamic;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod entity_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_tests;
#[cfg(not(target_arch = "wasm32"))]
mod model_events;
#[cfg(not(target_arch = "wasm32"))]
mod render;
#[cfg(not(target_arch = "wasm32"))]
mod routing;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Owner {
    pub guid: u64,
    pub allocation: u64,
}
/// An actual render incarnation. Logical object allocations may own several
/// render entities during fade/reactivation; the Scene handle keeps them distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RenderOwner {
    pub owner: Owner,
    pub entity: Option<NodeHandle>,
}
impl Owner {
    pub const fn at_entity(self, entity: NodeHandle) -> RenderOwner {
        RenderOwner {
            owner: self,
            entity: Some(entity),
        }
    }
    /// Unbound adapter for independent presentation kernels without a Scene.
    pub const fn unbound(self) -> RenderOwner {
        RenderOwner {
            owner: self,
            entity: None,
        }
    }
}
impl RenderOwner {
    pub const fn logical(self) -> Owner {
        self.owner
    }
}
impl std::ops::Deref for RenderOwner {
    type Target = Owner;
    fn deref(&self) -> &Owner {
        &self.owner
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Hold,
    Aura,
}
#[derive(Clone)]
pub struct DrawGroup {
    pub depth: f32,
    pub serial: u64,
    pub far: bool,
    pub frame: FxFrame,
}
#[derive(Clone)]
pub struct Unit {
    pub owner: RenderOwner,
    pub dead: bool,
    pub position_wow: [f32; 3],
    pub auras: Vec<Arc<SpellVisualDefinition>>,
    pub channel: u32,
    pub channel_object: Option<RenderOwner>,
    pub channel_visual: Option<Arc<SpellVisualDefinition>>,
}
pub struct ActorFrame {
    /// False for a real source Entity base whose M2 is not attached yet.
    pub has_body: bool,
    pub root: NodeHandle,
    pub world: Mat4,
    pub parent: Option<ParentFrame>,
    pub attachments: BTreeMap<u16, Mat4>,
    pub launch: Vec3,
    pub chain_caster: Vec3,
    pub chain_targets: BTreeMap<u16, Vec3>,
    pub release: crate::runtime::actor_pose::MissileReleaseFrame,
    pub defense_spans: [Option<f32>; 2],
}
#[derive(Clone)]
pub struct Go {
    pub at: Option<u64>,
    pub caster: Option<RenderOwner>,
    pub definition: Arc<SpellVisualDefinition>,
    pub harmful: bool,
    pub target_mask: u32,
    pub source: Option<[f32; 3]>,
    pub dest: Option<[f32; 3]>,
    pub hits: Vec<RenderOwner>,
    pub misses: Vec<(RenderOwner, u8, u8)>,
    pub ammo_path: Option<String>,
    pub ammo_present: bool,
}
#[derive(Clone)]
pub enum Command {
    /// Source route_cast_visuals' KitPush reader, before every CastEvent.
    /// All plays are DISCRETE; at=None still resolves models after packet cuts.
    KitPush {
        owner: RenderOwner,
        kit: KitDefinition,
        at: Option<u64>,
    },
    Kit {
        owner: RenderOwner,
        spell: u32,
        kit: KitDefinition,
        persistent: bool,
        class: Class,
        follow_root: bool,
        at: Option<u64>,
    },
    /// DisplaySwapped's next-frame tail, after every packet/cut. Its early
    /// channels run on the actual pre-visuals driver, not a replacement driver.
    MorphReplay {
        owner: RenderOwner,
        spell: u32,
        kit: KitDefinition,
    },
    /// blood_spurts runs after the morph producer. This is one direct
    /// AddEffect model slot, without kit animation/sound/shake/proc channels.
    MeleeBlood {
        owner: RenderOwner,
        effect: EffectBinding,
    },
    Reap {
        owner: RenderOwner,
        spell: u32,
        force: bool,
        class: Class,
        at: Option<u64>,
    },
    /// Direct source AddEffect; no kit animation, sound, shake or CharProc.
    LootSparkle {
        owner: RenderOwner,
        effect: u32,
        path: String,
        unit: bool,
        at: Option<u64>,
    },
    LootReap {
        owner: RenderOwner,
        at: Option<u64>,
    },
    Release(RenderOwner),
    /// Packet release closes this entity's current links. The actual entity
    /// can still receive a future missile/arrival until its fade is destroyed.
    EntityRelease {
        owner: RenderOwner,
        at: Option<u64>,
    },
    ReleaseGuid {
        guid: u64,
        allocation: Option<u64>,
        at: Option<u64>,
    },
    Rebuild {
        owner: RenderOwner,
        at: Option<u64>,
    },
    StopSound {
        owner: RenderOwner,
        spell: Option<u32>,
        at: Option<u64>,
    },
    /// Source channel-poll cuts have at=None and follow prior Impact events.
    ChannelCut {
        owner: RenderOwner,
        stop_spell: Option<u32>,
        reap_spell: Option<u32>,
    },
    Go(Go),
    /// Free-standing source blood/natural/ground M2, not a synthetic primitive.
    Model {
        spell: u32,
        binding: EffectBinding,
        placement: Mat4,
    },
    AuraStamp {
        owner: RenderOwner,
        at: u64,
    },
    ChainHops {
        caster: RenderOwner,
        targets: Vec<RenderOwner>,
    },
}
#[derive(Clone, Debug)]
pub enum KitSoundProducer {
    Cast,
    Go,
    Channel,
    Aura,
}
#[derive(Clone, Debug)]
pub enum Consequence {
    KitPushSound {
        owner: RenderOwner,
        kit: u32,
        at: Option<u64>,
    },
    /// The previous visuals tick's CastEvent is routed before current packets.
    ArrivalSound {
        owner: RenderOwner,
        spell: u32,
        kit: u32,
    },
    ArrivalSoundAt {
        position: Vec3,
        kit: u32,
    },
    /// Source prefix: KitPush first, then previous visuals tick CastEvents.
    PriorAnimation {
        owner: RenderOwner,
        intent: menilla_assets::spell_visual::AnimationIntent,
    },
    KitSound {
        producer: KitSoundProducer,
        owner: RenderOwner,
        spell: u32,
        kit: u32,
        hold: bool,
        at: Option<u64>,
    },
    /// Creature animation produces this before the current visuals rebuild's
    /// sound release/replay; its missing packet stamp is assigned fresh.
    MorphSound {
        owner: RenderOwner,
        spell: u32,
        kit: u32,
    },
    RebuiltSound {
        owner: RenderOwner,
        at: Option<u64>,
    },
    ReplaySound {
        owner: RenderOwner,
        spell: u32,
        kit: u32,
        hold: bool,
        at: Option<u64>,
    },
    ReleaseSound {
        owner: RenderOwner,
        at: Option<u64>,
    },
    StopKitSound {
        owner: RenderOwner,
        kit: u32,
        at: Option<u64>,
    },
    StopSound {
        owner: RenderOwner,
        spell: Option<u32>,
        at: Option<u64>,
    },
    ChannelStopSound {
        owner: RenderOwner,
        spell: Option<u32>,
    },
    ModelSoundEvent {
        serial: u64,
        ident: [u8; 4],
        kit: u32,
        position: Vec3,
    },
    ModelOwners(Vec<u64>),
    AreaSound {
        owner: RenderOwner,
        spell: u32,
        kit: u32,
        position: Vec3,
    },
    AreaSoundMove {
        owner: RenderOwner,
        position: Vec3,
    },
    AreaSoundStop(RenderOwner),
    SoundAt {
        position: Vec3,
        kit: u32,
    },
    MissileSound {
        id: u64,
        kit: u32,
        position: Vec3,
    },
    MissileMove {
        id: u64,
        position: Vec3,
    },
    MissileStop {
        id: u64,
    },
    Defense {
        owner: RenderOwner,
        victim_state: u32,
    },
    Shake {
        owner: Option<RenderOwner>,
        position: Option<Vec3>,
        group: u32,
    },
    Animation {
        owner: RenderOwner,
        intent: menilla_assets::spell_visual::AnimationIntent,
    },
    Wound(RenderOwner),
    Miss {
        caster: RenderOwner,
        target: RenderOwner,
        spell: u32,
        code: u8,
    },
    AuraBodyBegin {
        owner: RenderOwner,
        spell: u32,
        procs: Vec<benilla_formats::CharProc>,
        animation: Option<u16>,
    },
    AuraBodyReap {
        owner: RenderOwner,
        spell: u32,
    },
    BodyRelease(RenderOwner),
    UnboundCharProc {
        owner: RenderOwner,
        spell: u32,
        kind: i32,
    },
    ModelError {
        path: String,
        error: String,
    },
}
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct Prepared {
    model: Option<kernel::Model>,
    paths: Vec<String>,
    textures: Vec<FxTexture>,
}
#[cfg(not(target_arch = "wasm32"))]
struct Loader {
    send: mpsc::Sender<String>,
    receive: mpsc::Receiver<(String, Result<Prepared, String>)>,
}
#[cfg(not(target_arch = "wasm32"))]
impl Loader {
    fn new(chain: Arc<Chain>) -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        let (done, out) = mpsc::channel();
        std::thread::Builder::new()
            .name("menilla-spell-assets".into())
            .spawn(move || {
                while let Ok(path) = rx.recv() {
                    let load = (|| {
                        let mut paths = vec![String::new()];
                        let mut textures = vec![FxTexture {
                            width: 1,
                            height: 1,
                            rgba: vec![255; 4],
                            mipmaps: vec![],
                        }];
                        let mut table = kernel::prepare::TextureTable {
                            paths: &mut paths,
                            textures: &mut textures,
                        };
                        let model = if path.to_ascii_lowercase().ends_with(".blp") {
                            kernel::prepare::texture(&|p| chain.read(p), &mut table, Some(&path))?;
                            None
                        } else {
                            Some(kernel::prepare::model(
                                &|p| chain.read(p),
                                &|p| chain.read(p),
                                &mut table,
                                &path,
                                None,
                            )?)
                        };
                        Ok::<_, anyhow::Error>(Prepared {
                            model,
                            paths,
                            textures,
                        })
                    })()
                    .map_err(|e| format!("{e:#}"));
                    if done.send((path, load)).is_err() {
                        break;
                    }
                }
            })
            .expect("source spell loader thread");
        Self {
            send: tx,
            receive: out,
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
struct Instance {
    serial: u64,
    owner: Option<RenderOwner>,
    body_root: Option<NodeHandle>,
    spell: u32,
    binding: EffectBinding,
    persistent: bool,
    class: Class,
    stage: Stage,
    follow_root: bool,
    queued: f64,
    age: f32,
    decay: Option<f32>,
    retiring: bool,
    attached: bool,
    placement: Mat4,
    palette: Vec<Mat4>,
    pools: Vec<kernel::Pool>,
    trails: Vec<kernel::Trail>,
    rng: Vec<u32>,
    room: Option<UnitRoomClaim>,
    alpha: f32,
    events: model_events::EffectModelEvents,
}
#[cfg(not(target_arch = "wasm32"))]
impl Instance {
    fn retire(&mut self) {
        self.retiring = true;
        self.decay = None;
        self.owner = None;
        // The destroyed model link ends ModelAlphas' parent walk; the orphan
        // pool drains in place with the source missing-owner multiplier 1.
        self.alpha = 1.;
    }
    fn empty(&self) -> bool {
        self.pools
            .iter()
            .all(|p| kernel::recursive::live_count(p) == 0)
            && self.trails.iter().all(|t| t.edges.is_empty())
    }
}
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct ClientSpellEffects {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    diagnostic_frame_times: [std::time::Duration; 4],
    loader: Option<Loader>,
    requested: BTreeSet<String>,
    models: BTreeMap<String, Arc<kernel::Model>>,
    texture_ids: BTreeMap<String, usize>,
    decoded: BTreeMap<String, Prepared>,
    bank_dirty: bool,
    chains: chains::Chains,
    trails: super::weapon_trail::WeaponTrailRuntime<RenderOwner>,
    trail_frames: Vec<super::weapon_trail::UnitFrame<RenderOwner>>,
    equipment: BTreeMap<NodeHandle, crate::runtime::source_equipment::EquipmentHandle>,
    trail_serial: Option<u64>,
    dynamic: dynamic::DynamicBindings,
    dynamic_frames: Vec<dynamic::DynamicFrame>,
    dynamic_level: Option<i32>,
    dynamic_models: BTreeMap<RenderOwner, u64>,
    failed: BTreeSet<String>,
    pending: Vec<Command>,
    instances: Vec<Instance>,
    pub(crate) endpoints: BTreeMap<String, menilla_assets::source_attachments::SourceEndpoints>,
    auras: super::aura_state::AuraState<RenderOwner>,
    aura_edges: Vec<super::aura_state::AuraEvent<RenderOwner>>,
    aura_stamps: BTreeMap<RenderOwner, u64>,
    prepared: bool,
    inline_prepared: BTreeSet<usize>,
    arrivals: Vec<routing::Arrival>,
    arrival_tail: Vec<routing::Arrival>,
    aura_sounds: BTreeMap<(RenderOwner, u32), u32>,
    release: BTreeMap<RenderOwner, super::release::ReleaseQueue<routing::Volley>>,
    flights: super::missile::Runtime<routing::Impact>,
    flight_models: BTreeMap<u64, u64>,
    flight_serial: u64,
    flight_inputs: BTreeMap<u64, (RenderOwner, Option<RenderOwner>)>,
    reactions: BTreeMap<u64, (RenderOwner, f32, u32)>,
    consequences: Vec<Consequence>,
    births: u64,
    drawn: usize,
    drawn_serials: BTreeSet<u64>,
    last_now: f64,
    origin: Vec3,
}
#[cfg(not(target_arch = "wasm32"))]
fn key(path: &str) -> String {
    benilla_formats::m2_file_name(path)
        .unwrap_or_else(|| path.into())
        .to_ascii_lowercase()
}
#[cfg(not(target_arch = "wasm32"))]
impl ClientSpellEffects {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub fn diagnostic_frame_timings(&self) -> [(&'static str, std::time::Duration); 4] {
        [
            ("spell_fx/visual_prepare", self.diagnostic_frame_times[0]),
            (
                "spell_fx/endpoint_cold_read",
                self.diagnostic_frame_times[1],
            ),
            ("spell_fx/receive_assets", self.diagnostic_frame_times[2]),
            ("spell_fx/runtime_work", self.diagnostic_frame_times[3]),
        ]
    }
    pub fn queue(&mut self, command: Command) {
        let released = |owner: RenderOwner| match &command {
            Command::Release(o) => owner == *o,
            Command::ReleaseGuid {
                guid, allocation, ..
            } => owner.guid == *guid && allocation.is_none_or(|a| a == owner.allocation),
            _ => false,
        };
        if matches!(command, Command::Release(_) | Command::ReleaseGuid { .. }) {
            self.arrivals.retain(|a| !released(a.owner()));
            self.arrival_tail.retain(|a| !released(a.owner()));
        }
        self.pending.push(command);
    }
    pub fn clear(&mut self) {
        self.pending.clear();
        self.consequences.clear();
        self.chains.clear();
        self.trails.clear();
        self.trail_frames.clear();
        self.equipment.clear();
        self.trail_serial = None;
        self.dynamic.clear();
        self.dynamic_frames.clear();
        self.dynamic_models.clear();
        self.instances.clear();
        self.drawn_serials.clear();
        self.auras.clear();
        self.aura_edges.clear();
        self.aura_stamps.clear();
        self.prepared = false;
        self.inline_prepared.clear();
        self.arrivals.clear();
        self.arrival_tail.clear();
        self.aura_sounds.clear();
        self.release.clear();
        self.flights.clear();
        self.flight_models.clear();
        self.flight_inputs.clear();
        self.reactions.clear();
        self.endpoints.clear();
    }
    /// Physical WorldView replacement changes global texture indices. Logical
    /// cut ordering belongs to clear(); post-cut commands remain untouched here.
    pub fn rebind_bank(&mut self) {
        self.models.clear();
        self.texture_ids.clear();
        self.bank_dirty = true;
        self.equipment.clear();
        for inst in &mut self.instances {
            inst.body_root = None;
            inst.attached = false;
            inst.palette.clear();
            inst.pools.clear();
            inst.trails.clear();
            inst.rng.clear();
        }
    }
    pub fn take_consequences(&mut self) -> Vec<Consequence> {
        std::mem::take(&mut self.consequences)
    }
    pub fn before_display_rebuild(&mut self, owner: RenderOwner, actual_start: Option<u64>) {
        self.trails.before_body_rebuild(owner, actual_start);
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"models":self.models.len(),"pending_models":self.requested.len()-self.models.len()-self.texture_ids.len()-self.failed.len(),"instances":self.instances.len(),"draw_groups":self.drawn,"particle_births":self.births,"flights":self.flight_models.len(),"arrival_messages":self.arrivals.len(),"arrival_model_tail":self.arrival_tail.len(),"failed_models":self.failed})
    }
    /// Derived draw evidence from the actual authored instance, not a command receipt.
    pub fn authored_effect_drawn(&self, owner: RenderOwner, spell: u32, stage: Stage) -> bool {
        self.instances.iter().any(|instance| {
            instance.owner == Some(owner)
                && instance.spell == spell
                && instance.stage == stage
                && self.drawn_serials.contains(&instance.serial)
        })
    }
    fn ensure_loader(&mut self, chain: Arc<Chain>) {
        if self.loader.is_none() {
            let loader = Loader::new(chain);
            for path in &self.requested {
                if !self.models.contains_key(path)
                    && !self.texture_ids.contains_key(path)
                    && !self.failed.contains(path)
                {
                    let _ = loader.send.send(path.clone());
                }
            }
            self.loader = Some(loader);
        }
    }
    fn request(&mut self, path: &str) {
        let path = key(path);
        if self.requested.insert(path.clone()) {
            if let Some(loader) = &self.loader {
                let _ = loader.send.send(path);
            }
        }
    }
    fn bind_decoded(
        &mut self,
        path: String,
        ready: &Prepared,
        effects: &mut super::EffectsRuntime,
    ) {
        let map = effects.merge_client_textures(&ready.paths, &ready.textures);
        if let Some(model) = &ready.model {
            let mut model = model.clone();
            remap(&mut model, &map);
            self.models.insert(path, Arc::new(model));
        } else if let Some(&id) = map.get(1) {
            self.texture_ids.insert(path, id);
        }
    }
    fn receive(&mut self, effects: &mut super::EffectsRuntime) {
        if std::mem::take(&mut self.bank_dirty) {
            let cache = std::mem::take(&mut self.decoded);
            for (path, ready) in &cache {
                self.bind_decoded(path.clone(), ready, effects);
            }
            self.decoded = cache;
        }
        let results: Vec<_> = self
            .loader
            .as_ref()
            .map(|l| l.receive.try_iter().collect())
            .unwrap_or_default();
        for (path, result) in results {
            match result {
                Ok(ready) => {
                    self.bind_decoded(path.clone(), &ready, effects);
                    self.decoded.insert(path, ready);
                }
                Err(error) => {
                    self.failed.insert(path.clone());
                    self.consequences
                        .push(Consequence::ModelError { path, error });
                }
            }
        }
    }
    fn play_push_models(
        &mut self,
        owner: RenderOwner,
        kit: KitDefinition,
        at: Option<u64>,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        let mut kit = discrete_kit(kit);
        kit.sound = None;
        kit.shake = None;
        kit.animation_id = None;
        kit.char_proc_slots = [None; benilla_formats::KIT_CHAR_PROCS];
        self.play(owner, 0, kit, false, Class::Hold, false, now, effects, at);
    }
    fn play(
        &mut self,
        owner: RenderOwner,
        spell: u32,
        kit: KitDefinition,
        persistent: bool,
        class: Class,
        follow_root: bool,
        now: f64,
        effects: &super::EffectsRuntime,
        at: Option<u64>,
    ) {
        if let Some(sound) = kit.sound {
            self.consequences.push(Consequence::KitSound {
                producer: match kit.stage {
                    Stage::Impact | Stage::State => KitSoundProducer::Go,
                    Stage::Channel => KitSoundProducer::Channel,
                    _ => KitSoundProducer::Cast,
                },
                owner,
                spell,
                kit: sound,
                hold: persistent && class == Class::Hold,
                at,
            });
        }
        if let Some(group) = kit.shake {
            self.consequences.push(Consequence::Shake {
                owner: Some(owner),
                position: None,
                group,
            });
        }
        if let Some(intent) = kit.animation_intent() {
            if !matches!(kit.stage, Stage::Precast | Stage::Cast | Stage::Channel) {
                self.consequences
                    .push(Consequence::Animation { owner, intent });
            }
        }
        if let Some(proc) = kit.chain_proc() {
            self.chains.plays.push((owner, spell, proc, now));
        }
        if let Some(trail) = kit.trail_proc() {
            self.trails.arm(owner, trail);
        }
        for proc in kit.char_procs() {
            // State body nodes are emitted in one whole-kit batch by the one
            // occupancy watcher below. Chains and trails dispatch at every stage.
            if proc.as_chain().is_none()
                && proc.as_weapon_trail().is_none()
                && !matches!(proc.ty, 1 | 11 | 14)
            {
                self.consequences.push(Consequence::UnboundCharProc {
                    owner,
                    spell,
                    kind: proc.ty,
                });
            }
        }
        if persistent {
            self.reap(owner, spell, class, true);
        }
        for binding in kit.effects {
            let host = EffectHost::new(Some(owner), binding.effect_id, binding.attachment);
            for old in &mut self.instances {
                if host.replaces(
                    &EffectHost::new(old.owner, old.binding.effect_id, old.binding.attachment),
                    old.decay.is_some(),
                    old.retiring,
                ) {
                    old.retire();
                }
            }
            self.spawn(
                Some(owner),
                spell,
                binding,
                persistent,
                class,
                follow_root,
                now,
                effects,
                None,
            );
        }
    }
    fn spawn(
        &mut self,
        owner: Option<RenderOwner>,
        spell: u32,
        binding: EffectBinding,
        persistent: bool,
        class: Class,
        follow_root: bool,
        now: f64,
        effects: &super::EffectsRuntime,
        at: Option<Mat4>,
    ) -> u64 {
        self.request(&binding.path);
        let serial = effects.reserve_owner_serial();
        let stage = if binding.stage == Stage::Channel {
            Stage::State
        } else {
            binding.stage
        };
        self.instances.push(Instance {
            serial,
            owner,
            body_root: None,
            spell,
            binding,
            persistent,
            class,
            stage,
            follow_root,
            queued: now,
            age: 0.,
            decay: None,
            retiring: false,
            attached: false,
            placement: at.unwrap_or(Mat4::IDENTITY),
            palette: vec![],
            pools: vec![],
            trails: vec![],
            rng: vec![],
            room: None,
            alpha: 1.,
            events: Default::default(),
        });
        serial
    }
    fn reap(&mut self, owner: RenderOwner, spell: u32, class: Class, force: bool) {
        for inst in &mut self.instances {
            if inst.owner != Some(owner)
                || inst.spell != spell
                || inst.class != class
                || !inst.persistent
                || inst.decay.is_some()
                || inst.retiring
            {
                continue;
            }
            if !force && inst.stage != Stage::Precast {
                continue;
            }
            let decay = self
                .models
                .get(&key(&inst.binding.path))
                .and_then(|m| m.clip(159));
            if inst.attached && decay.is_some() {
                inst.decay = Some(0.);
            } else {
                inst.retire();
            }
        }
    }
    fn resolve_loot(&mut self, command: Command, now: f64, effects: &super::EffectsRuntime) {
        const LOOT_KEY: u32 = u32::MAX;
        match command {
            Command::LootSparkle {
                owner,
                effect,
                path,
                unit,
                ..
            } => {
                // Source FxStage::Relive repeats Stand regardless of its loop
                // bit; Precast is the existing kernel spelling of that clock.
                // Corpse OneShot retains the authored loop bit. Neither State
                // nor Hold handover participates in this direct AddEffect.
                let stage = if unit { Stage::Precast } else { Stage::Impact };
                let binding = EffectBinding {
                    stage,
                    attachment: 0x13,
                    effect_id: effect,
                    path,
                };
                let host = EffectHost::new(Some(owner), effect, 0x13);
                for old in &mut self.instances {
                    if host.replaces(
                        &EffectHost::new(old.owner, old.binding.effect_id, old.binding.attachment),
                        old.decay.is_some(),
                        old.retiring,
                    ) {
                        old.retire();
                    }
                }
                self.spawn(
                    Some(owner),
                    LOOT_KEY,
                    binding,
                    true,
                    Class::Hold,
                    false,
                    now,
                    effects,
                    None,
                );
            }
            Command::LootReap { owner, .. } => self.reap(owner, LOOT_KEY, Class::Hold, true),
            _ => unreachable!("only direct source loot commands enter this lane"),
        }
    }
    fn release_entity(&mut self, owner: RenderOwner, at: Option<u64>) {
        self.consequences
            .push(Consequence::ReleaseSound { owner, at });
        self.instances.retain(|i| i.owner != Some(owner));
        // The net stage removed Guid, not the Entity's pending missile queue,
        // trail owner or AuraNodes. Persistent chain cuts precede new plays.
        self.chains.reap(owner, None);
    }
    fn rebuild_models(
        &mut self,
        owner: RenderOwner,
        heal: bool,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        let replay: Vec<_> = self
            .instances
            .iter()
            .filter(|i| {
                i.owner == Some(owner)
                    && i.persistent
                    && !i.retiring
                    && i.decay.is_none()
                    && (heal || i.stage == Stage::State)
            })
            .map(|i| (i.spell, i.binding.clone(), i.class, i.follow_root))
            .collect();
        for i in &mut self.instances {
            if i.owner == Some(owner) {
                i.retire();
            }
        }
        for (spell, binding, class, follow) in replay {
            self.spawn(
                Some(owner),
                spell,
                binding,
                true,
                class,
                follow,
                now,
                effects,
                None,
            );
        }
    }
    pub fn requested_owners(&self, units: &[Unit]) -> BTreeSet<RenderOwner> {
        let mut owners: BTreeSet<_> = self.instances.iter().filter_map(|i| i.owner).collect();
        owners.extend(
            self.arrivals
                .iter()
                .chain(&self.arrival_tail)
                .map(routing::Arrival::owner),
        );
        for (&caster, queue) in &self.release {
            owners.insert(caster);
            // The GO command may have been drained before its animation releases
            // the missile. Sample each pending aim from its current exact owner.
            owners.extend(queue.payloads().flat_map(routing::Volley::unit_targets));
        }
        owners.extend(
            units
                .iter()
                .filter(|u| !u.auras.is_empty())
                .map(|u| u.owner),
        );
        for &(caster, target) in self.flight_inputs.values() {
            owners.insert(caster);
            owners.extend(target);
        }
        owners.extend(self.chains.owners());
        for c in &self.pending {
            match c {
                Command::KitPush { owner, .. }
                | Command::Kit { owner, .. }
                | Command::MorphReplay { owner, .. }
                | Command::MeleeBlood { owner, .. }
                | Command::Reap { owner, .. }
                | Command::LootSparkle { owner, .. }
                | Command::LootReap { owner, .. }
                | Command::Release(owner)
                | Command::EntityRelease { owner, .. }
                | Command::Rebuild { owner, .. }
                | Command::StopSound { owner, .. } => {
                    owners.insert(*owner);
                }
                Command::ChannelCut { owner, .. } => {
                    owners.insert(*owner);
                }
                Command::ChainHops { caster, targets } => {
                    owners.insert(*caster);
                    owners.extend(targets);
                }
                Command::Go(go) => {
                    owners.extend(go.caster);
                    owners.extend(go.hits.iter().copied());
                    owners.extend(go.misses.iter().map(|m| m.0));
                }
                _ => {}
            }
        }
        owners
    }
    pub fn needs_trail_points(&self, owner: RenderOwner) -> bool {
        self.trails.needs_points(&owner)
            || self.pending.iter().any(|c| match c {
                Command::KitPush { owner: o, kit, .. }
                | Command::Kit { owner: o, kit, .. }
                | Command::MorphReplay { owner: o, kit, .. } => {
                    *o == owner && kit.trail_proc().is_some()
                }
                Command::Go(g) => {
                    g.hits.contains(&owner)
                        && g.definition.kits.iter().any(|k| k.trail_proc().is_some())
                }
                _ => false,
            })
            || self.flight_inputs.values().any(|(_, o)| *o == Some(owner))
    }
    pub fn requested_tags(&self) -> BTreeSet<u16> {
        let mut tags: BTreeSet<_> = self
            .instances
            .iter()
            .filter(|i| i.owner.is_some())
            .map(|i| i.binding.attachment)
            .collect();
        tags.extend(self.chains.tags.values().copied());
        tags.extend(
            self.arrivals
                .iter()
                .chain(&self.arrival_tail)
                .flat_map(|a| a.definition().bindings.iter().map(|b| b.attachment)),
        );
        tags.insert(34);
        tags.extend(
            self.release
                .values()
                .flat_map(|queue| queue.payloads())
                .filter_map(routing::Volley::missile_attach),
        );
        for id in self.flight_inputs.keys() {
            if let Some(tag) = self.flights.get(id).and_then(|f| f.source.target_tag) {
                tags.insert(tag);
            }
        }
        for command in &self.pending {
            match command {
                Command::KitPush { kit, .. }
                | Command::Kit { kit, .. }
                | Command::MorphReplay { kit, .. } => {
                    tags.extend(kit.effects.iter().map(|e| e.attachment))
                }
                Command::MeleeBlood { effect, .. } => {
                    tags.insert(effect.attachment);
                }
                Command::LootSparkle { .. } => {
                    tags.insert(0x13);
                }
                Command::Go(go) => {
                    tags.extend(go.definition.bindings.iter().map(|e| e.attachment));
                    if let Some(t) = go.definition.missile_attach {
                        tags.insert(t);
                    }
                }
                _ => {}
            }
        }
        tags
    }
    pub fn warm(
        &mut self,
        chain: Arc<Chain>,
        definitions: impl IntoIterator<Item = Arc<SpellVisualDefinition>>,
    ) {
        self.ensure_loader(chain);
        for definition in definitions {
            for binding in &definition.bindings {
                self.request(&binding.path);
            }
        }
    }
    /// One occupancy election before the actor driver. Models consume the
    /// recorded FX edges after the one pose update; body nodes never lag a frame.
    pub fn prepare(&mut self, units: &[Unit]) {
        self.prepare_at(units, self.last_now);
    }
    pub fn prepare_at(&mut self, units: &[Unit], now: f64) {
        if self.prepared {
            return;
        }
        self.pending.sort_by_key(|command| {
            let at = command_at(command);
            (at.is_none(), at)
        });
        self.prepared = true;
        // The source's entire KitPush reader precedes prior arrivals and the
        // current Cast/GO/channel readers, independently of packet model stamps.
        for command in &self.pending {
            if let Command::KitPush { owner, kit, at } = command {
                if !units.iter().any(|u| u.owner == *owner) {
                    continue;
                }
                let kit = discrete_kit(kit.clone());
                if let Some(intent) = kit.animation_intent() {
                    self.consequences.push(Consequence::PriorAnimation {
                        owner: *owner,
                        intent,
                    });
                }
                if let Some(sound) = kit.sound {
                    self.consequences.push(Consequence::KitPushSound {
                        owner: *owner,
                        kit: sound,
                        at: *at,
                    });
                }
                if let Some(group) = kit.shake {
                    self.consequences.push(Consequence::Shake {
                        owner: Some(*owner),
                        position: None,
                        group,
                    });
                }
                if let Some(proc) = kit.chain_proc() {
                    self.chains.plays.push((*owner, 0, proc, now));
                }
                if let Some(trail) = kit.trail_proc() {
                    self.trails.arm(*owner, trail);
                }
                for proc in kit.char_procs().filter(|p| {
                    p.as_chain().is_none()
                        && p.as_weapon_trail().is_none()
                        && !matches!(p.ty, 1 | 11 | 14)
                }) {
                    self.consequences.push(Consequence::UnboundCharProc {
                        owner: *owner,
                        spell: 0,
                        kind: proc.ty,
                    });
                }
            }
        }
        self.prepare_arrivals(units, now);
        for (index, command) in self.pending.iter().enumerate() {
            match command {
                Command::Kit { owner, kit, .. } if kit.stage != Stage::Channel => {
                    // route_cast_visuals' type-8 writes precede the one driver
                    // and fire_weapon_trails; hold animation remains session-owned.
                    if units.iter().any(|unit| unit.owner == *owner) {
                        if let Some(trail) = kit.trail_proc() {
                            self.trails.arm(*owner, trail);
                        }
                    }
                    self.inline_prepared.insert(index);
                }
                Command::AuraStamp { owner, at } => {
                    self.aura_stamps.entry(*owner).or_insert(*at);
                }
                Command::EntityRelease { .. } => {}
                Command::Release(owner) => {
                    self.auras.forget_where(|o| o == owner);
                    self.consequences.push(Consequence::BodyRelease(*owner));
                }
                Command::ReleaseGuid {
                    guid, allocation, ..
                } => {
                    let mut old: BTreeSet<_> = self
                        .auras
                        .keys()
                        .filter(|k| {
                            k.owner.guid == *guid
                                && allocation.is_none_or(|a| a == k.owner.allocation)
                        })
                        .map(|k| k.owner)
                        .collect();
                    self.auras.forget_where(|o| {
                        o.guid == *guid && allocation.is_none_or(|a| a == o.allocation)
                    });
                    if let Some(allocation) = allocation {
                        old.insert(
                            (Owner {
                                guid: *guid,
                                allocation: *allocation,
                            })
                            .unbound(),
                        );
                    }
                    for owner in old {
                        self.consequences.push(Consequence::BodyRelease(owner));
                    }
                }
                _ => {}
            }
        }
        // The source routes all CastEvents before all GO target lists, then
        // polls channels, regardless of their packet stamps within the frame.
        for (index, command) in self.pending.iter().enumerate() {
            match command {
                Command::Go(go) if go.definition.speed <= 0. => {
                    for owner in &go.hits {
                        if !units.iter().any(|u| u.owner == *owner) {
                            continue;
                        }
                        for stage in [Stage::Impact, Stage::State] {
                            if let Some(kit) = go.definition.kit(stage) {
                                if let Some(trail) = kit.trail_proc() {
                                    self.trails.arm(*owner, trail);
                                }
                                if let Some(intent) = kit.animation_intent() {
                                    self.consequences.push(Consequence::Animation {
                                        owner: *owner,
                                        intent,
                                    });
                                }
                            }
                        }
                        if go.harmful {
                            self.consequences.push(Consequence::Wound(*owner));
                        }
                    }
                    self.inline_prepared.insert(index);
                }

                _ => {}
            }
        }
        for (index, command) in self.pending.iter().enumerate() {
            if let Command::Kit { owner, kit, .. } = command {
                if kit.stage == Stage::Channel {
                    if units.iter().any(|u| u.owner == *owner) {
                        if let Some(trail) = kit.trail_proc() {
                            self.trails.arm(*owner, trail);
                        }
                    }
                    self.inline_prepared.insert(index);
                }
            }
        }
        let edges = self.auras.sync(units.iter().flat_map(aura_facts));
        for event in &edges {
            match *event {
                super::aura_state::AuraEvent::Begin(key) => {
                    if let Some(kit) = units
                        .iter()
                        .find(|u| u.owner == key.owner)
                        .and_then(|u| u.auras.iter().find(|d| d.spell_id == key.spell_id))
                        .and_then(|d| d.kit(Stage::State))
                    {
                        self.consequences.push(Consequence::AuraBodyBegin {
                            owner: key.owner,
                            spell: key.spell_id,
                            procs: kit.char_procs().collect(),
                            animation: kit.animation_id,
                        });
                    }
                }
                super::aura_state::AuraEvent::Reap(key) => {
                    self.consequences.push(Consequence::AuraBodyReap {
                        owner: key.owner,
                        spell: key.spell_id,
                    })
                }
            }
        }
        self.aura_edges.extend(edges);
        // Source arm_aura_state_fx precedes the morph replay and driver. The
        // model/sound/chain/shake legs still execute at the frame's packet tail.
        for (index, command) in self.pending.iter().enumerate() {
            if let Command::MorphReplay { owner, kit, .. } = command {
                if units.iter().any(|unit| unit.owner == *owner) {
                    if let Some(intent) = kit.animation_intent() {
                        self.consequences.push(Consequence::Animation {
                            owner: *owner,
                            intent,
                        });
                    }
                    if let Some(trail) = kit.trail_proc() {
                        self.trails.arm(*owner, trail);
                    }
                }
                self.inline_prepared.insert(index);
            }
        }
    }
    /// Runs after the actor's one pose update, before composing the same shared HDR heap.
    pub fn frame(
        &mut self,
        chain: Arc<Chain>,
        effects: &mut super::EffectsRuntime,
        units: &[Unit],
        actors: &BTreeMap<RenderOwner, ActorFrame>,
        now: f64,
        dt: f32,
        routing: Option<&kernel::routing::RoutingFrame<'_>>,
        eye: Vec3,
        target: Vec3,
        light: Option<&super::SourceEffectFrame>,
        ground: &dyn Fn(Vec3) -> Option<f32>,
    ) -> Result<()> {
        self.ensure_loader(chain);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let receive_started = web_time::Instant::now();
        self.receive(effects);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let work_started = {
            self.diagnostic_frame_times[2] = receive_started.elapsed();
            web_time::Instant::now()
        };
        self.prepare_at(units, now);
        self.last_now = now;
        let live: BTreeSet<_> = units.iter().map(|u| u.owner).collect();
        self.instances
            .retain(|i| i.owner.is_none_or(|o| live.contains(&o)));
        self.release
            .retain(|owner, _| live.contains(owner) && actors.contains_key(owner));
        // Root replacement is a real display rebuild: release old models, then replay aura registry.
        let explicit: BTreeSet<_> = self
            .pending
            .iter()
            .filter_map(|c| match c {
                Command::Rebuild { owner, .. } => Some(*owner),
                _ => None,
            })
            .collect();
        let rebuilt: BTreeSet<_> = self
            .instances
            .iter()
            .filter_map(|i| {
                let owner = i.owner?;
                (!explicit.contains(&owner)
                    && actors
                        .get(&owner)
                        .is_some_and(|a| a.has_body && i.body_root.is_some_and(|r| r != a.root)))
                .then_some(owner)
            })
            .collect();
        for &owner in &rebuilt {
            self.rebuild_models(owner, true, now, effects);
        }
        let mut rebuilds: BTreeMap<_, _> = rebuilt.into_iter().map(|o| (o, None)).collect();
        self.chains.runtime.advance(dt);
        // The source packet handlers fill the one hop array before the render
        // dispatcher consumes plays, including a cast kit emitted before its GO.
        for command in &self.pending {
            match command {
                Command::Go(go) => {
                    if let Some(caster) = go.caster {
                        self.chains.hops.insert(
                            caster,
                            go.hits.iter().copied().filter(|o| *o != caster).collect(),
                        );
                    }
                }
                Command::ChainHops { caster, targets } => {
                    self.chains.hops.insert(
                        *caster,
                        targets.iter().copied().filter(|o| o != caster).collect(),
                    );
                }
                _ => {}
            }
        }
        let mut kit_tail = Vec::new();
        let mut push_tail = Vec::new();
        let mut loot_tail = Vec::new();
        let mut morph_tail = Vec::new();
        let mut blood_tail = Vec::new();
        for (index, command) in std::mem::take(&mut self.pending).into_iter().enumerate() {
            match command {
                Command::KitPush { owner, kit, at } => {
                    if live.contains(&owner) {
                        if at.is_none() {
                            push_tail.push((owner, kit));
                        } else {
                            self.play_push_models(owner, kit, at, now, effects);
                        }
                    }
                }
                Command::Kit {
                    owner,
                    spell,
                    mut kit,
                    persistent,
                    class,
                    follow_root,
                    at,
                } => {
                    if live.contains(&owner) {
                        if self.inline_prepared.contains(&index) {
                            kit.char_proc_slots =
                                kit.char_proc_slots.map(|p| p.filter(|p| p.ty != 8));
                        }
                        if at.is_none() || kit.stage == Stage::Channel {
                            kit_tail.push(Command::Kit {
                                owner,
                                spell,
                                kit,
                                persistent,
                                class,
                                follow_root,
                                at: None,
                            });
                            continue;
                        }
                        self.play(
                            owner,
                            spell,
                            kit,
                            persistent,
                            class,
                            follow_root,
                            now,
                            effects,
                            at,
                        )
                    }
                }
                Command::MorphReplay {
                    owner, spell, kit, ..
                } => {
                    if live.contains(&owner) {
                        morph_tail.push((owner, spell, kit));
                    }
                }
                Command::MeleeBlood { owner, effect } => {
                    if live.contains(&owner) {
                        blood_tail.push((owner, effect));
                    }
                }
                Command::Reap {
                    owner,
                    spell,
                    force,
                    class,
                    ..
                } => {
                    self.reap(owner, spell, class, force);
                    if class == Class::Hold {
                        self.chains.reap(owner, Some(spell));
                    }
                }
                command @ (Command::LootSparkle { owner, at, .. }
                | Command::LootReap { owner, at }) => {
                    if live.contains(&owner) {
                        if at.is_none() {
                            loot_tail.push(command);
                        } else {
                            self.resolve_loot(command, now, effects);
                        }
                    }
                }
                Command::EntityRelease { owner, at } => self.release_entity(owner, at),
                Command::Release(owner) => {
                    self.instances.retain(|i| i.owner != Some(owner));
                    self.release.remove(&owner);
                    self.chains.release(owner);
                    self.trails.release(owner);
                }
                Command::ReleaseGuid {
                    guid,
                    allocation,
                    at,
                } => {
                    if let Some(allocation) = allocation {
                        self.consequences.push(Consequence::ReleaseSound {
                            owner: (Owner { guid, allocation }).unbound(),
                            at,
                        });
                    }
                    self.instances
                        .retain(|i| i.owner.is_none_or(|o| o.guid != guid));
                    self.release.retain(|o, _| o.guid != guid);
                    self.chains.release_guid(guid);
                    let edges = self.dynamic.release_guid(guid);
                    self.dynamic_edges(edges, now, effects);
                }
                Command::Rebuild { owner, at } => {
                    self.consequences
                        .push(Consequence::RebuiltSound { owner, at });
                    self.rebuild_models(owner, false, now, effects);
                    self.chains.reap(owner, None);
                    self.trails.body_rebuilt(owner);
                    rebuilds.insert(owner, at);
                }
                Command::StopSound { owner, spell, at } => self
                    .consequences
                    .push(Consequence::StopSound { owner, spell, at }),
                command @ Command::ChannelCut { owner, .. } => {
                    if live.contains(&owner) {
                        kit_tail.push(command);
                    }
                }
                Command::Go(go) => self.go(
                    go,
                    actors,
                    units,
                    now,
                    effects,
                    self.inline_prepared.contains(&index),
                ),
                Command::ChainHops { .. } | Command::AuraStamp { .. } => {}
                Command::Model {
                    spell,
                    binding,
                    placement,
                } => {
                    self.spawn(
                        None,
                        spell,
                        binding,
                        false,
                        Class::Hold,
                        false,
                        now,
                        effects,
                        Some(placement),
                    );
                }
            }
        }
        let aura_edges = std::mem::take(&mut self.aura_edges);
        let mut aura_tail = Vec::new();
        // Aura occupancy follows cast and impact routing, as source arm_aura_state_fx.
        for event in aura_edges {
            let owner = match event {
                super::aura_state::AuraEvent::Reap(key)
                | super::aura_state::AuraEvent::Begin(key) => key.owner,
            };
            if !self.aura_stamps.contains_key(&owner) {
                aura_tail.push(event);
                continue;
            }
            self.resolve_aura_edge(event, units, &rebuilds, now, effects);
        }
        // Stable at=None FX producer order: KitPush, old CastEvents, the
        // channel poll, aura watcher, then morph. Every packet cut ran first.
        self.resolve_unstamped_with_loot(
            push_tail, kit_tail, loot_tail, aura_tail, units, &rebuilds, now, effects,
        );
        self.resolve_post_aura(morph_tail, blood_tail, now, effects);
        // Source rebuild replays channel's kind-2 sound without rearming its
        // animation hold, body nodes or one-shot casts.
        for (owner, at) in &rebuilds {
            if let Some(unit) = units.iter().find(|u| u.owner == *owner) {
                for definition in &unit.auras {
                    if let Some(sound) = definition.kit(Stage::State).and_then(|k| k.sound) {
                        self.consequences.push(Consequence::ReplaySound {
                            owner: *owner,
                            spell: definition.spell_id,
                            kit: sound,
                            hold: false,
                            at: *at,
                        });
                    }
                }
                if unit.channel != 0 {
                    if let Some(sound) = unit
                        .channel_visual
                        .as_ref()
                        .and_then(|d| d.kit(Stage::Channel))
                        .and_then(|k| k.sound)
                    {
                        self.consequences.push(Consequence::ReplaySound {
                            owner: *owner,
                            spell: unit.channel,
                            kit: sound,
                            hold: true,
                            at: *at,
                        });
                    }
                }
            }
        }
        self.aura_stamps.clear();
        let frames: Vec<_> = self
            .dynamic_frames
            .iter()
            .cloned()
            .map(|mut f| {
                f.position -= self.origin;
                f
            })
            .collect();
        let edges = self.dynamic.frame(&frames, self.dynamic_level, dt);
        self.dynamic_edges(edges, now, effects);
        self.advance_flights(actors, units, now, dt, effects);
        let mut groups = self.draw(actors, now, dt, routing, eye, target, light, ground)?;
        self.chain_frame(actors, units, now, effects, eye, target, &mut groups);
        let frame = self.trails.after_animation(
            (now * 1000.) as u32,
            std::mem::take(&mut self.trail_frames),
            eye,
            target,
        );
        if !frame.batches.is_empty() {
            let serial = *self
                .trail_serial
                .get_or_insert_with(|| effects.reserve_owner_serial());
            groups.push(DrawGroup {
                depth: 0.,
                serial,
                far: false,
                frame,
            });
        }
        self.consequences.push(Consequence::ModelOwners(
            self.instances
                .iter()
                .filter(|i| i.attached && !i.retiring)
                .map(|i| i.serial)
                .collect(),
        ));
        self.drawn = groups.len();
        self.drawn_serials = groups.iter().map(|g| g.serial).collect();
        effects.append_client_groups(groups);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_frame_times[3] = work_started.elapsed();
        }
        self.prepared = false;
        self.inline_prepared.clear();
        Ok(())
    }
    /// Source at=None is stable within producer order: prior CastEvents, the
    /// current channel poll (including its cuts), then the unstamped aura watch.
    #[cfg(test)]
    fn resolve_unstamped_before_morph(
        &mut self,
        kit_tail: Vec<Command>,
        aura_tail: Vec<super::aura_state::AuraEvent<RenderOwner>>,
        units: &[Unit],
        rebuilds: &BTreeMap<RenderOwner, Option<u64>>,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        self.resolve_unstamped_with_loot(
            Vec::new(),
            kit_tail,
            Vec::new(),
            aura_tail,
            units,
            rebuilds,
            now,
            effects,
        );
    }
    fn resolve_post_aura(
        &mut self,
        morph_tail: Vec<(RenderOwner, u32, KitDefinition)>,
        blood_tail: Vec<(RenderOwner, EffectBinding)>,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        for (owner, spell, mut kit) in morph_tail {
            if let Some(sound) = kit.sound.take() {
                self.consequences.push(Consequence::MorphSound {
                    owner,
                    spell,
                    kit: sound,
                });
            }
            kit.animation_id = None;
            kit.char_proc_slots = kit.char_proc_slots.map(|p| p.filter(|p| p.ty != 8));
            self.play(
                owner,
                spell,
                kit,
                false,
                Class::Hold,
                false,
                now,
                effects,
                None,
            );
        }
        // Source blood_spurts follows the morph producer, while the shared
        // resolver applies every packet cut before any of these at=None plays.
        for (owner, effect) in blood_tail {
            self.play(
                owner,
                0,
                KitDefinition {
                    stage: Stage::Impact,
                    id: 0,
                    animation_id: None,
                    sound: None,
                    shake: None,
                    effects: vec![effect],
                    char_proc_slots: [None; benilla_formats::KIT_CHAR_PROCS],
                },
                false,
                Class::Hold,
                false,
                now,
                effects,
                None,
            );
        }
    }
    fn resolve_unstamped_with_loot(
        &mut self,
        push_tail: Vec<(RenderOwner, KitDefinition)>,
        kit_tail: Vec<Command>,
        loot_tail: Vec<Command>,
        aura_tail: Vec<super::aura_state::AuraEvent<RenderOwner>>,
        units: &[Unit],
        rebuilds: &BTreeMap<RenderOwner, Option<u64>>,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        for (owner, kit) in push_tail {
            self.play_push_models(owner, kit, None, now, effects);
        }
        self.resolve_arrivals(now, effects);
        for command in kit_tail {
            match command {
                Command::Kit {
                    owner,
                    spell,
                    kit,
                    persistent,
                    class,
                    follow_root,
                    ..
                } => {
                    self.play(
                        owner,
                        spell,
                        kit,
                        persistent,
                        class,
                        follow_root,
                        now,
                        effects,
                        None,
                    );
                }
                Command::ChannelCut {
                    owner,
                    stop_spell,
                    reap_spell,
                } => {
                    self.consequences.push(Consequence::ChannelStopSound {
                        owner,
                        spell: stop_spell,
                    });
                    if let Some(spell) = reap_spell {
                        self.reap(owner, spell, Class::Hold, true);
                        self.chains.reap(owner, Some(spell));
                    }
                }
                _ => unreachable!("only channel cuts and unstamped kits enter the source tail"),
            }
        }
        for command in loot_tail {
            self.resolve_loot(command, now, effects);
        }
        for event in aura_tail {
            self.resolve_aura_edge(event, units, rebuilds, now, effects);
        }
    }
    fn resolve_aura_edge(
        &mut self,
        event: super::aura_state::AuraEvent<RenderOwner>,
        units: &[Unit],
        rebuilds: &BTreeMap<RenderOwner, Option<u64>>,
        now: f64,
        effects: &super::EffectsRuntime,
    ) {
        match event {
            super::aura_state::AuraEvent::Reap(key) => {
                self.reap(key.owner, key.spell_id, Class::Aura, true);
                if let Some(kit) = self.aura_sounds.remove(&(key.owner, key.spell_id)) {
                    self.consequences.push(Consequence::StopKitSound {
                        owner: key.owner,
                        kit,
                        at: self.aura_stamps.get(&key.owner).copied(),
                    });
                }
            }
            super::aura_state::AuraEvent::Begin(key) => {
                let follow_root = units
                    .iter()
                    .find(|u| u.owner == key.owner)
                    .and_then(|u| u.auras.iter().find(|d| d.spell_id == key.spell_id))
                    .is_some_and(|d| d.root_aura);
                if let Some(kit) = units
                    .iter()
                    .find(|u| u.owner == key.owner)
                    .and_then(|u| u.auras.iter().find(|d| d.spell_id == key.spell_id))
                    .and_then(|d| d.kit(Stage::State))
                    .cloned()
                {
                    if let Some(sound) = kit.sound {
                        self.aura_sounds.insert((key.owner, key.spell_id), sound);
                    }
                    let mut kit = kit;
                    if rebuilds.contains_key(&key.owner) {
                        kit.sound = None;
                    }
                    if let Some(sound) = kit.sound.take() {
                        self.consequences.push(Consequence::KitSound {
                            producer: KitSoundProducer::Aura,
                            owner: key.owner,
                            spell: key.spell_id,
                            kit: sound,
                            hold: false,
                            at: self.aura_stamps.get(&key.owner).copied(),
                        });
                    }
                    kit.animation_id = None;
                    kit.shake = None;
                    kit.char_proc_slots = [None; 4];
                    self.play(
                        key.owner,
                        key.spell_id,
                        kit,
                        true,
                        Class::Aura,
                        follow_root,
                        now,
                        effects,
                        self.aura_stamps.get(&key.owner).copied(),
                    );
                }
            }
        }
    }
}
fn discrete_kit(mut kit: KitDefinition) -> KitDefinition {
    kit.stage = Stage::Cast;
    for binding in &mut kit.effects {
        binding.stage = Stage::Cast;
    }
    kit
}
fn command_at(command: &Command) -> Option<u64> {
    match command {
        Command::KitPush { at, .. }
        | Command::Kit { at, .. }
        | Command::Reap { at, .. }
        | Command::EntityRelease { at, .. }
        | Command::ReleaseGuid { at, .. }
        | Command::Rebuild { at, .. }
        | Command::StopSound { at, .. }
        | Command::LootSparkle { at, .. }
        | Command::LootReap { at, .. } => *at,
        Command::Go(go) => go.at,
        Command::AuraStamp { at, .. } => Some(*at),
        _ => None,
    }
}
fn aura_facts(unit: &Unit) -> impl Iterator<Item = super::aura_state::AuraFact<RenderOwner>> + '_ {
    unit.auras.iter().map(|d| super::aura_state::AuraFact {
        key: super::aura_state::AuraKey {
            owner: unit.owner,
            spell_id: d.spell_id,
        },
        definition: super::aura_state::AuraDefinition::from_spell(d),
    })
}
#[cfg(not(target_arch = "wasm32"))]
fn remap(model: &mut kernel::Model, map: &[usize]) {
    fn mesh(m: &mut kernel::Mesh, map: &[usize]) {
        m.texture = map[m.texture];
        m.stage1_texture = m.stage1_texture.map(|id| map[id]);
    }
    for m in &mut model.meshes {
        mesh(m, map);
    }
    for e in &mut model.emitters {
        e.texture = map[e.texture];
        for c in &mut e.children {
            c.texture = map[c.texture];
        }
        if let Some(g) = &mut e.geometry {
            for m in &mut g.meshes {
                mesh(m, map);
            }
        }
    }
    for r in &mut model.ribbons {
        r.texture = map[r.texture];
    }
}
