//! Pinned net::objects::tear_down and model_fade::DespawnFade on real scene nodes.
//! No descriptor table or logical object allocation is owned here.
use super::*;
use crate::{runtime::source_creature_animation::CreatureFrame, WorldView};
use anyhow::{ensure, Context, Result};
use menilla_assets::source_creature_animation::{MovementState, Wielded};

#[derive(Clone, Copy, Debug)]
pub struct ActorEntity {
    pub entity: NodeHandle,
    pub kind: EntityKind,
    pub owner: Option<crate::effects::client::Owner>,
    pub body: Option<NodeHandle>,
    pub retiring: bool,
}

/// Source movement component output for an already existing retiring Entity.
/// The component owner supplies its actual kernel result, never a replacement
/// trajectory or a copy of the canonical ObjectWorld registry.
pub struct RetiredActorFrame {
    pub entity: NodeHandle,
    pub position_wow: [f32; 3],
    pub rotation: Quat,
    pub movement: MovementState,
    pub walk_speed: f32,
    pub facing: Option<ActorFacingFrame>,
}

#[derive(Clone, Copy)]
pub(super) struct DriverFacts {
    pub guid: u64,
    pub movement: MovementState,
    pub walk_speed: f32,
    pub dead: bool,
    pub engaged: bool,
    pub looting: bool,
    pub wielded: Wielded,
    pub cast_hold: Option<u16>,
}
impl DriverFacts {
    pub(super) fn refresh_descriptor(
        &mut self,
        input: ActorInput<'_>,
        items: &BTreeMap<u32, VirtualItem>,
    ) {
        self.dead = input.fields.unit_is_dead();
        self.movement.stand_state = input.fields.unit_stand_state();
        self.movement.stealthed = input.fields.unit_is_stealthed();
        self.wielded = Self::wielded(input, items);
    }

    pub(super) fn wielded(input: ActorInput<'_>, items: &BTreeMap<u32, VirtualItem>) -> Wielded {
        let slots: [VirtualItem; 3] = std::array::from_fn(|slot| {
            if input.kind == EntityKind::Player {
                input
                    .fields
                    .player_visible_item_entry([15, 16, 17][slot])
                    .and_then(|entry| items.get(&entry))
                    .copied()
                    .unwrap_or_default()
            } else {
                source::virtual_item(input.fields, slot as u8)
            }
        });
        let [main, off, ranged] = slots;
        Wielded {
            main: main.class.zip(main.subclass),
            off: off.class.zip(off.subclass),
            ranged: ranged.class.zip(ranged.subclass),
            disarmed: input.fields.unit_flags() & 0x200000 != 0,
            main_sheath: main.sheath.unwrap_or(0),
            off_sheath: off.sheath.unwrap_or(0),
            ranged_sheath: ranged.sheath.unwrap_or(0),
            ranged_inv: ranged.inventory_type.unwrap_or(0),
            materials: slots.map(|item| item.material.unwrap_or(0)),
        }
    }

    pub(super) fn creature_frame(self, model_scale: f32, dt: f32) -> CreatureFrame {
        CreatureFrame {
            entity: self.guid,
            movement: self.movement,
            model_scale,
            walk_speed: self.walk_speed,
            dead: self.dead,
            engaged: self.engaged,
            looting: self.looting,
            wielded: self.wielded,
            cast_hold: self.cast_hold,
            melee_tick: None,
            melee_request: false,
            cast_request: None,
            dt,
        }
    }
}
pub(super) struct RetiredActor {
    pub actor: ActorState,
    fade: Option<crate::runtime::wow_material_animation::DespawnInputs>,
    started: Option<f64>,
}
#[cfg(test)]
impl RetiredActor {
    pub(super) fn retirement_snapshot(&self, seconds: f64) -> (f64, f32) {
        (
            seconds - self.started.unwrap(),
            self.fade.as_ref().unwrap().model_alpha(seconds),
        )
    }
}
impl super::ClientActors {
    pub(crate) fn owns_model(&self, key: &str) -> bool {
        self.actors
            .values()
            .chain(self.retired.values().map(|retired| &retired.actor))
            .any(|actor| {
                actor.model_key.as_deref() == Some(key)
                    || actor
                        .decoded
                        .as_ref()
                        .and_then(|decoded| decoded.metadata["source"].as_str())
                        .is_some_and(|source| source.eq_ignore_ascii_case(key))
            })
    }
}

/// Ephemeral driver messages for one actual Entity. The previous missile
/// reader precedes this frame's packet requests even when the handoff itself
/// was received first. These queues own no object or animation clock.
#[derive(Default)]
pub(super) struct EntityIntents {
    prior: Vec<EntityIntent>,
    combat: Vec<ActorCombatFrame>,
    tail: Vec<EntityIntent>,
    pub(super) aura: Option<(Option<u16>, Option<f32>, Option<u16>)>,
}
enum EntityIntent {
    Kit(menilla_assets::spell_visual::AnimationIntent),
    Request(menilla_assets::source_creature_animation::Request),
}
impl EntityIntents {
    fn flush(
        &mut self,
        driver: &mut crate::runtime::source_creature_animation::SourceCreatureAnimation,
    ) {
        // Set the current pin/rate before wound dispatch, but preserve the
        // source ordering of stage-2 recomputes instead of clearing a prior
        // arrival's request with an absent current recompute.
        let rate_node = self.aura.as_ref().map(|(_, rate, _)| rate.is_some());
        let aura_recompute = self.aura.take().and_then(|(pin, rate, recompute)| {
            driver.set_aura_state(pin, rate, None);
            recompute
        });
        let queue_request =
            |driver: &mut crate::runtime::source_creature_animation::SourceCreatureAnimation,
             mut request| {
                if let (
                    Some(rate_node),
                    menilla_assets::source_creature_animation::Request::Wound(wound),
                ) = (rate_node, &mut request)
                {
                    wound.proc11_rate_node = rate_node;
                }
                driver.queue_request(request);
            };
        let queue =
            |driver: &mut crate::runtime::source_creature_animation::SourceCreatureAnimation,
             intent| match intent {
                EntityIntent::Kit(intent) => driver.queue_kit_intent(intent),
                EntityIntent::Request(request) => queue_request(driver, request),
            };
        for intent in self.prior.drain(..) {
            queue(driver, intent);
        }
        for frame in self.combat.drain(..) {
            for request in frame.requests {
                queue_request(driver, request);
            }
            if let Some(anim) = frame.aura_recompute {
                driver.queue_kit_intent(menilla_assets::spell_visual::AnimationIntent::Recompute(
                    anim,
                ));
            }
        }
        if let Some(anim) = aura_recompute {
            driver.queue_kit_intent(menilla_assets::spell_visual::AnimationIntent::Recompute(
                anim,
            ));
        }
        for intent in self.tail.drain(..) {
            queue(driver, intent);
        }
    }
}

impl ActorState {
    pub(super) fn committed_display(&self) -> Option<(crate::effects::client::Owner, Option<u32>)> {
        matches!(self.kind, EntityKind::Unit | EntityKind::Player)
            .then_some((self.owner?, self.display))
    }

    pub(super) fn unpublished(
        entity: NodeHandle,
        body_seat: NodeHandle,
        input: ActorInput<'_>,
    ) -> Self {
        Self {
            entity,
            body_seat,
            owner: None,
            publish_ready: false,
            kind: input.kind,
            display: Some(source::display(input)),
            display_seeded: false,
            records: None,
            worn_visibility: [None; 2],
            pending_display: false,
            pending_display_row: None,
            pending_attach: false,
            model_key: None,
            root: None,
            status: ActorStatus::NoDisplay,
            scale: ScaleEase::new(source::scale(input)),
            transport_rotation: None,
            unloaded_transport: None,
            gameobject_solid: false,
            gameobject_animation: None,
            driver: None,
            sheath: None,
            pose: None,
            conform: None,
            decoded: None,
            pick_model: None,
            locomotion: locomotion::Locomotion::new(input.orientation),
            lod: Default::default(),
            last_frame: None,
            retired_store: None,
            entity_intents: Default::default(),
            prepare_revision: 0,
            preparing: None,
            mount: Default::default(),
        }
    }
}
impl WorldView {
    /// A ShowHelm/ShowCloak call re-dresses the active player's native model
    /// before the server changes the public PLAYER_FLAGS bits.
    pub fn set_client_actor_worn_visibility(
        &mut self,
        guid: u64,
        visibility: [Option<bool>; 2],
    ) -> bool {
        let Some(actor) = self.client_actors.actors.get_mut(&guid) else {
            return false;
        };
        std::mem::replace(&mut actor.worn_visibility, visibility) != visibility
    }

    pub fn client_actor_scene_handle(&self) -> myth::assets::SceneHandle {
        self.scene_handle
    }
    /// Source Landing::New creates an actual entity before its notify bridge.
    /// It has no M2 until CreateHook/ReactivatedEnd, exactly like the old API.
    pub fn begin_client_actor_entity(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        owner: crate::effects::client::Owner,
    ) -> Result<NodeHandle> {
        if let Some(actor) = self.client_actors.actors.get_mut(&input.guid) {
            let rebound = actor.owner != Some(owner);
            if actor.owner.is_some_and(|previous| previous != owner) {
                actor.transport_rotation = None;
                actor.unloaded_transport = None;
            }
            actor.owner = Some(owner);
            if rebound && actor.committed_display().is_some() {
                self.client_actors.changed_displays.insert(input.guid);
            }
            return Ok(actor.entity);
        }
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        let entity = scene.create_node_with_name("source-net-entity");
        scene.push_root_node(entity);
        let body_seat = scene.create_node_with_name("source-unit-display-facing");
        scene.attach(body_seat, entity);
        scene
            .edit_node(entity)
            .set_position_vec(menilla_assets::wow_to_myth(input.position_wow) - self.origin)
            .set_rotation(super::world::actor_rotation(input))
            .set_scale(source::scale(input));
        let mut actor = ActorState::unpublished(entity, body_seat, input);
        actor.owner = Some(owner);
        if actor.committed_display().is_some() {
            self.client_actors.changed_displays.insert(input.guid);
        }
        self.client_actors.entity_index.insert(entity, input.guid);
        self.client_actors.actors.insert(input.guid, actor);
        Ok(entity)
    }
    pub fn client_actor_entity(&self, guid: u64) -> Option<NodeHandle> {
        self.client_actors.actors.get(&guid).map(|a| a.entity)
    }
    /// Native source NetEntity metadata at Landing::New. The original Kept
    /// row is authoritative here; a later raw DISPLAYID is a different word.
    pub fn seed_client_actor_display(&mut self, guid: u64, display: Option<u32>) {
        if let Some(actor) = self
            .client_actors
            .actors
            .get_mut(&guid)
            .filter(|a| !a.publish_ready && !a.display_seeded)
        {
            if actor.display != display && actor.committed_display().is_some() {
                self.client_actors.changed_displays.insert(guid);
            }
            actor.display = display;
            actor.display_seeded = true;
        }
    }
    /// Derived HeldDisplay snapshot supplied by the unique NamesWatch owner
    /// after the new actual entity is bound, before its later slot-3 watch.
    pub fn seed_client_actor_display_records(&mut self, guid: u64, records: Option<u32>) {
        if let Some(actor) = self
            .client_actors
            .actors
            .get_mut(&guid)
            .filter(|a| !a.publish_ready)
        {
            actor.records = records;
        }
    }
    pub fn client_actor_committed_displays(
        &self,
    ) -> Vec<(crate::effects::client::Owner, Option<u32>)> {
        self.client_actors
            .actors
            .values()
            .filter_map(ActorState::committed_display)
            .collect()
    }
    /// A repeated wire create can replace the live NetEntity word without a
    /// field edge or new allocation. Keep its packet-visible value until commit.
    pub fn observe_client_actor_created_display(&mut self, guid: u64, display: Option<u32>) {
        if self.client_actors.actors.get(&guid).and_then(ActorState::committed_display)
            .is_some_and(|(_, current)| current != display)
        {
            self.client_actors.changed_displays.insert(guid);
        }
    }
    /// Yields only newly bound or changed rows, in the same GUID order as
    /// the full snapshot. Read the current allocation and final row at commit.
    pub fn drain_client_actor_displays(
        &mut self,
    ) -> impl Iterator<Item = (crate::effects::client::Owner, Option<u32>)> + '_ {
        let actors = &self.client_actors.actors;
        std::mem::take(&mut self.client_actors.changed_displays)
            .into_iter()
            .filter_map(move |guid| actors.get(&guid)?.committed_display())
    }
    pub fn client_actor_live_entity(&self, guid: u64) -> Option<ActorEntity> {
        let a = self.client_actors.actors.get(&guid)?;
        Some(ActorEntity {
            entity: a.entity,
            kind: a.kind,
            owner: a.owner,
            body: a.root,
            retiring: false,
        })
    }
    pub fn client_actor_entity_for_owner(
        &self,
        owner: crate::effects::client::Owner,
    ) -> Option<NodeHandle> {
        let actor = self.client_actors.actors.get(&owner.guid)?;
        actor
            .owner
            .filter(|o| o.guid == owner.guid && o.allocation == owner.allocation)?;
        Some(actor.entity)
    }
    pub fn client_actor_root_for_owner(
        &self,
        owner: crate::effects::client::Owner,
    ) -> Option<NodeHandle> {
        let actor = self.client_actors.actors.get(&owner.guid)?;
        actor
            .owner
            .filter(|bound| bound.guid == owner.guid && bound.allocation == owner.allocation)?;
        actor.root
    }
    pub fn client_actor_entities(&self) -> Vec<ActorEntity> {
        self.client_actors
            .actors
            .values()
            .map(|a| ActorEntity {
                entity: a.entity,
                kind: a.kind,
                owner: a.owner,
                body: a.root,
                retiring: false,
            })
            .chain(self.client_actors.retired.values().map(|r| ActorEntity {
                entity: r.actor.entity,
                kind: r.actor.kind,
                owner: r.actor.owner,
                body: r.actor.root,
                retiring: true,
            }))
            .collect()
    }
    pub fn contains_client_actor_entity(&self, entity: NodeHandle) -> bool {
        self.actor_entity(entity).is_some()
    }
    pub(super) fn actor_entity(&self, entity: NodeHandle) -> Option<&ActorState> {
        if let Some(retired) = self.client_actors.retired.get(&entity) {
            return Some(&retired.actor);
        }
        self.client_actors
            .entity_index
            .get(&entity)
            .and_then(|g| self.client_actors.actors.get(g))
    }
    pub(super) fn actor_entity_mut(&mut self, entity: NodeHandle) -> Option<&mut ActorState> {
        if let Some(guid) = self.client_actors.entity_index.get(&entity) {
            return self.client_actors.actors.get_mut(guid);
        }
        self.client_actors
            .retired
            .get_mut(&entity)
            .map(|r| &mut r.actor)
    }
    pub fn client_actor_entity_world(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Option<Affine3A> {
        self.actor_entity(entity)?;
        crate::runtime::source_visibility::live_world(
            engine.scene_manager.get_scene(self.scene_handle)?,
            entity,
        )
    }
    pub fn client_actor_entity_facing(&self, entity: NodeHandle) -> Option<ActorFacingFrame> {
        self.actor_entity(entity)?.lod.facts
    }
    pub fn client_actor_retired_store(&self, entity: NodeHandle) -> Option<&ObjectFields> {
        self.actor_entity(entity)?.retired_store.as_deref()
    }
    /// The original source Entity keeps a read-only ObjectStore while Kept
    /// owns its logical copy. This data never answers a GUID/token lookup.
    pub fn bind_retiring_actor_store(
        &mut self,
        engine: &mut Engine,
        entity: NodeHandle,
        fields: std::sync::Arc<ObjectFields>,
        position_wow: [f32; 3],
        orientation: f32,
        movement: MovementState,
        walk_speed: f32,
    ) -> Result<()> {
        let items = &self.client_actors.items;
        let Some(guid) = self.client_actors.entity_index.get(&entity).copied() else {
            return Ok(());
        };
        let Some(actor) = self.client_actors.actors.get_mut(&guid) else {
            return Ok(());
        };
        let input = ActorInput {
            guid,
            kind: actor.kind,
            fields: &fields,
            position_wow,
            orientation,
        };
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("retiring actor scene removed")?;
        scene
            .edit_node(entity)
            .set_position_vec(menilla_assets::wow_to_myth(position_wow) - self.origin)
            .set_rotation(actor.projected_rotation(input));
        let mut facts = actor.last_frame.unwrap_or(DriverFacts {
            guid,
            movement,
            walk_speed,
            dead: false,
            engaged: false,
            looting: false,
            wielded: Wielded::default(),
            cast_hold: None,
        });
        facts.movement = movement;
        facts.walk_speed = walk_speed;
        facts.refresh_descriptor(input, items);
        actor.last_frame = Some(facts);
        actor.retired_store = Some(fields);
        Ok(())
    }
    /// Logical unindexing ends picking/packet addressing immediately; move the
    /// existing actor, driver and M2 into its real entity's teardown lifetime.
    pub fn retire_client_actor(&mut self, _engine: &mut Engine, guid: u64) -> bool {
        self.client_actors.changed_displays.remove(&guid);
        self.client_actors.errors.remove(&guid);
        self.client_actors.guild_tabards.remove(&guid);
        let Some(mut actor) = self.client_actors.actors.remove(&guid) else {
            return false;
        };
        self.client_actors.entity_index.remove(&actor.entity);
        actor.pending_display = false; // refresh_live_display excludes DespawnFade.
        actor.unloaded_transport = None;
        actor.pending_display_row = None;
        actor.pending_attach = false;
        actor.preparing = None;
        actor.mount.preparing = None;
        if actor.kind == EntityKind::GameObject {
            self.note_go_collision_change(guid, "remove");
        }
        self.client_actors.retired.insert(
            actor.entity,
            RetiredActor {
                actor,
                fade: None,
                started: None,
            },
        );
        true
    }
    /// Fade arming reads the existing published parts, not a guessed alpha.
    /// The one material writer samples the source smoothstep; actual removal
    /// releases descendant poses, effects, cards and material registries once.
    pub fn update_retired_client_actors(&mut self, engine: &mut Engine) -> Result<()> {
        #[cfg(test)]
        if self.retired_individual_oracle {
            return self.update_retired_client_actors_impl::<false>(engine);
        }
        self.update_retired_client_actors_impl::<true>(engine)
    }

    fn update_retired_client_actors_impl<const BATCH: bool>(
        &mut self,
        engine: &mut Engine,
    ) -> Result<()> {
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("retired actor scene removed")?;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let arm_started = web_time::Instant::now();
        let mut expired = Vec::new();
        let mut armed = std::collections::BTreeMap::new();
        if BATCH {
            let roots = self
                .client_actors
                .retired
                .iter()
                .filter(|(entity, retired)| {
                    retired.started.is_none() && scene.node(**entity).is_some()
                })
                .map(|(_, retired)| retired.actor.fade_root())
                .collect::<Option<Vec<_>>>();
            if let Some(roots) = roots.filter(|roots| roots.len() > 1) {
                if let Some(inputs) = crate::runtime::wow_material_animation::arm_despawn_batch(
                    scene,
                    &roots,
                    self.seconds,
                ) {
                    armed.extend(roots.into_iter().zip(inputs));
                }
            }
        }
        self.client_actors.retired.retain(|&entity, retired| {
            if scene.node(entity).is_none() {
                return false;
            }
            if retired.started.is_none() {
                retired.fade = retired.actor.fade_root().and_then(|root| {
                    armed.remove(&root).or_else(|| {
                        crate::runtime::wow_material_animation::arm_despawn(scene, root, self.seconds)
                    })
                });
                if retired.fade.is_none() {
                    scene.remove_node(entity);
                    return false;
                }
                retired.started = Some(self.seconds);
            }
            if self.seconds - retired.started.unwrap() >= 2. {
                if BATCH {
                    expired.push(entity);
                } else {
                    scene.remove_node(entity);
                    return false;
                }
            }
            true
        });
        if BATCH && !expired.is_empty() {
            // This caller owns the fixed client actor behaviors: their Stop
            // hooks are no-ops and their Drops release only their own material
            // or FX owner. No callback observes another expiring actor between
            // deletions. Generic custom SceneLogic need not share that contract.
            // Keep the source controllers alive until the whole forest is gone.
            scene.remove_nodes(&expired);
            for entity in expired {
                self.client_actors.retired.remove(&entity);
            }
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[5] = arm_started.elapsed();
        }
        // Arm every newly retiring lease before taking the one frame snapshot.
        // Constant leases remain disabled; their existing room writer consumes
        // an absolute authored-alpha × source-ramp result rather than feeding
        // its last uniform back into the next frame.
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let constant_alpha_started = web_time::Instant::now();
        let constant_alphas = if self.client_actors.retired.is_empty() {
            Default::default()
        } else {
            menilla_assets::source_despawn_constant_alphas(scene, self.seconds)
        };
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[6] = constant_alpha_started.elapsed();
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let room_write_started = web_time::Instant::now();
        if BATCH {
            let actors: Vec<_> = self
                .client_actors
                .retired
                .values()
                .filter_map(|retired| {
                    let root = retired.actor.root?;
                    let fade = retired.fade.as_ref().unwrap();
                    Some((root, fade.model_alpha(self.seconds), &fade.nodes))
                })
                .collect();
            self.rooms
                .set_actor_despawn_alphas(&actors, &constant_alphas);
        } else {
            for retired in self.client_actors.retired.values() {
                if let Some(root) = retired.actor.root {
                    let fade = retired.fade.as_ref().unwrap();
                    self.rooms.set_actor_despawn_alpha(
                        root,
                        fade.model_alpha(self.seconds),
                        &fade.nodes,
                        &constant_alphas,
                    );
                }
            }
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[7] = room_write_started.elapsed();
        }
        Ok(())
    }
    /// Current-reader intents target their actual source Entity. The real
    /// retiring driver consumes them after the prior missile reader.
    pub fn queue_client_actor_entity_intent(
        &mut self,
        entity: NodeHandle,
        intent: menilla_assets::spell_visual::AnimationIntent,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        actor.entity_intents.tail.push(EntityIntent::Kit(intent));
        true
    }
    /// Preserve FIFO within the prior missile reader without prepending each
    /// individual intent in reverse order to the current-reader requests.
    pub fn queue_client_actor_entity_prior_intent(
        &mut self,
        entity: NodeHandle,
        intent: menilla_assets::spell_visual::AnimationIntent,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        actor.entity_intents.prior.push(EntityIntent::Kit(intent));
        true
    }
    pub fn queue_client_actor_entity_request(
        &mut self,
        entity: NodeHandle,
        request: menilla_assets::source_creature_animation::Request,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        actor
            .entity_intents
            .tail
            .push(EntityIntent::Request(request));
        true
    }
    pub fn queue_client_actor_entity_prior_request(
        &mut self,
        entity: NodeHandle,
        request: menilla_assets::source_creature_animation::Request,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        actor
            .entity_intents
            .prior
            .push(EntityIntent::Request(request));
        true
    }
    pub fn queue_client_actor_entity_combat(
        &mut self,
        entity: NodeHandle,
        frame: ActorCombatFrame,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        if let Some(facts) = &mut actor.last_frame {
            facts.cast_hold = frame.cast_hold;
        }
        actor.entity_intents.combat.push(frame);
        true
    }
    /// Original Entity components sampled immediately before logical unindex.
    /// These may have changed since the preceding actual driver pass.
    pub fn set_client_actor_entity_retiring_facts(
        &mut self,
        entity: NodeHandle,
        engaged: bool,
        looting: bool,
    ) {
        if let Some(facts) = self
            .actor_entity_mut(entity)
            .and_then(|actor| actor.last_frame.as_mut())
        {
            facts.engaged = engaged;
            facts.looting = looting;
        }
    }
    /// Before the single Engine update. Source old Entity drivers continue;
    /// motion frames come only from their transferred source components.
    pub fn animate_retired_client_actors(
        &mut self,
        engine: &mut Engine,
        dt: f32,
        frames: &[RetiredActorFrame],
    ) -> Result<()> {
        ensure!(dt.is_finite() && dt >= 0., "invalid retired actor delta");
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("retired actor scene removed")?;
        for retired in self.client_actors.retired.values_mut() {
            let actor = &mut retired.actor;
            let Some(mut facts) = actor.last_frame else {
                continue;
            };
            if let Some(frame) = frames.iter().find(|f| f.entity == actor.entity) {
                scene
                    .edit_node(actor.entity)
                    .set_position_vec(menilla_assets::wow_to_myth(frame.position_wow) - self.origin)
                    .set_rotation(frame.rotation);
                facts.movement = frame.movement;
                facts.walk_speed = frame.walk_speed;
                if let (Some(facing), Some(fields)) = (frame.facing, actor.retired_store.as_deref())
                {
                    actor.lod.facts = Some(facing);
                    let (yaw, _, _) = frame.rotation.to_euler(EulerRot::YXZ);
                    let input = ActorInput {
                        guid: facts.guid,
                        kind: actor.kind,
                        fields,
                        position_wow: frame.position_wow,
                        orientation: yaw,
                    };
                    let report = actor.locomotion.update(input, facing, facts.movement, dt);
                    facts.movement.flags = report.animation_flags;
                    if let Some(step) = report.facing_step.filter(|_| {
                        facts.movement.flags
                            & menilla_assets::source_creature_animation::move_flags::ANY_MOVE
                            == 0
                            && !facts.engaged
                            && facts.cast_hold.is_none()
                    }) {
                        facts.movement.flags |= if step > 0. {
                            menilla_assets::source_creature_animation::move_flags::TURN_LEFT
                        } else {
                            menilla_assets::source_creature_animation::move_flags::TURN_RIGHT
                        };
                    }
                    let rotation = if facing.has_spline {
                        Quat::IDENTITY
                    } else {
                        frame.rotation.conjugate()
                            * super::locomotion::rotation(
                                &report,
                                facts.movement.flags,
                                facing.pitch,
                            )
                    };
                    actor.set_display_rotation(scene, rotation);
                    if let Some(pose) = &actor.pose {
                        pose.set_source_body_twist(
                            report.yaw_gap,
                            fields.unit_mount_display_id() != 0,
                        );
                    }
                }
                actor.last_frame = Some(facts);
            }
            if let Some(mount) = actor.mount.visual.as_mut() {
                mount.animate(scene, facts, actor.scale.sample(), self.seconds, dt, &mut self.client_actors.rng)?;
            }
            let (Some(driver), Some(pose)) = (actor.driver.as_mut(), actor.pose.as_ref()) else {
                continue;
            };
            actor.entity_intents.flush(driver);
            driver.set_source_time(self.seconds as f32);
            let update = driver.sync(
                scene,
                facts.creature_frame(actor.scale.sample(), dt),
                &mut self.client_actors.rng,
            )?;
            pose.source_frame(&update, dt, self.seconds, !facts.dead, false, None);
        }
        Ok(())
    }
}
