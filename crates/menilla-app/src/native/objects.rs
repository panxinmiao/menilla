//! Render publication at the source object's synchronous notify place.
use crate::client::{control, BodyMotionWorld, ClientCatalogs, ClientHost, WorldHost};
use anyhow::{Context, Result};
use menilla_session::world::{ObjectBody, ObjectNotice, ObjectRecord, ObjectWorld};
use menilla_world::{
    presentation::actors::{ActorChange, ActorInput, ClientCollisionStats},
    ui::StockUi,
    WorldView,
};
use myth::prelude::Engine;
use std::time::{Duration, Instant};
#[path = "objects/combat_trace.rs"]
pub(super) mod combat_trace;
#[path = "objects/retiring.rs"]
mod retiring;
#[cfg(feature = "test-support")]
pub(super) use retiring::RetiredQueryHandoffDiagnostic;
pub(super) use retiring::RetiringMotions;

fn close_source_effects(
    notice: &ObjectNotice,
    actor: menilla_world::presentation::actors::ActorEntity,
    mut emit: impl FnMut(menilla_world::effects::client::Owner, myth::prelude::NodeHandle),
) {
    // tear_down: a unit's ReleaseEffects runs on release; other objects run
    // it only through their destructor. Neither operation removes the model.
    let cut = matches!(notice, ObjectNotice::Destroyed(_))
        || matches!(notice, ObjectNotice::Released(_))
            && matches!(
                actor.kind,
                benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
            );
    if cut {
        if let Some(owner) = actor.owner {
            emit(owner, actor.entity);
        }
    }
}

pub(super) fn load_facts(world: &WorldView) -> control::WorldLoadFacts {
    let facts = world.client_load_facts();
    control::WorldLoadFacts {
        focus_tile: facts.focus_tile,
        focus_resident: facts.focus_resident,
        presentable: facts.presentable,
        counters: facts.counters,
    }
}

pub(super) fn refresh_motion_world(
    engine: &mut Engine,
    world: &mut WorldView,
    motion: &mut Option<BodyMotionWorld>,
    catalogs: &std::rc::Rc<ClientCatalogs>,
) -> Result<()> {
    refresh_motion_world_profiled(engine, world, motion, catalogs, None)
}

#[derive(Default)]
pub(super) struct TransportFrameProfile {
    pass: Option<Duration>,
    refresh: Option<MotionRefreshProfile>,
}

#[derive(Default)]
struct MotionRefreshProfile {
    total: Duration,
    geometry: Duration,
    controller: Duration,
    retirement: Duration,
    collision_stats: (ClientCollisionStats, ClientCollisionStats),
    parallel_body_shapes: u64,
    body_top_level_bvh: Duration,
}

impl TransportFrameProfile {
    pub(super) fn report(self, profile: &mut crate::profiling::FrameProfile) {
        if let Some(elapsed) = self.pass {
            profile.record("session/transport_frame", elapsed);
        }
        profile.counter("session/transport_refresh_events", self.refresh.is_some() as u64);
        let Some(refresh) = self.refresh else { return };
        for (name, duration) in [
            ("session/transport_refresh", refresh.total),
            ("session/transport_body_geometry", refresh.geometry),
            ("session/transport_controller_world", refresh.controller),
            ("session/transport_retirement", refresh.retirement),
        ] {
            profile.record(name, duration);
        }
        let (before, after) = refresh.collision_stats;
        let dynamic_builds = after.dynamic_builds.saturating_sub(before.dynamic_builds);
        let static_builds = after.static_body_builds.saturating_sub(before.static_body_builds);
        for (name, count) in [
            ("session/collision_parallel_body_shapes", refresh.parallel_body_shapes),
            (
                "session/collision_parallel_go_pieces",
                after.go_collision_parallel_pieces.saturating_sub(before.go_collision_parallel_pieces),
            ),
            ("session/collision_dynamic_builds_delta", dynamic_builds),
            ("session/collision_dynamic_builds_total", after.dynamic_builds),
            ("session/collision_static_builds_delta", static_builds),
            (
                "session/collision_go_piece_builds_delta",
                after.go_camera_piece_builds.saturating_sub(before.go_camera_piece_builds),
            ),
            (
                "session/collision_go_piece_pose_updates_delta",
                after
                    .go_collision_pose_updates
                    .saturating_sub(before.go_collision_pose_updates),
            ),
        ] {
            profile.counter(name, count);
        }
        if dynamic_builds != 0 {
            profile.record("session/collision_dynamic_prepare", after.dynamic_prepare);
            profile.record("session/collision_body_top_level_bvh", refresh.body_top_level_bvh);
        }
        // Prepared collision may already be cached. In that case its old stage
        // times do not belong to this consumer's synchronous geometry call.
        let rebuilt = dynamic_builds != 0 || static_builds != 0;
        for (name, before, after) in [
            ("session/collision_geometry_clone", before.geometry_clone, after.geometry_clone),
            ("session/collision_prepared_overlay", before.prepared_overlay, after.prepared_overlay),
            ("session/collision_ground_publication", before.ground_publication, after.ground_publication),
        ] {
            if rebuilt || before != after {
                profile.record(name, after);
            }
        }
    }
}

fn refresh_motion_world_profiled(
    engine: &mut Engine,
    world: &mut WorldView,
    motion: &mut Option<BodyMotionWorld>,
    catalogs: &std::rc::Rc<ClientCatalogs>,
    mut profile: Option<&mut MotionRefreshProfile>,
) -> Result<()> {
    let profiling = profile.is_some();
    let timer = || profiling.then(Instant::now);
    let parallel_body_shapes = menilla_movement::collision::PreparedBodyShape::parallel_overlay_shape_count;
    let before = profiling.then(|| (world.client_collision_stats(), parallel_body_shapes()));
    let revision = world.client_collision_revision();
    let started = timer();
    let geometry = world.client_motion_collision_source(engine)?;
    if let (Some(profile), Some(started), Some((before, shapes_before))) =
        (profile.as_deref_mut(), started, before)
    {
        profile.geometry = started.elapsed();
        profile.collision_stats = (before, world.client_collision_stats());
        profile.parallel_body_shapes = parallel_body_shapes().saturating_sub(shapes_before);
    }
    let started = timer();
    let ground = world
        .client_ground_query()
        .context("resident world has no source ground query")?;
    let body = world
        .client_prepared_body_world()
        .context("resident collision publication has no prepared body world")?;
    if let Some(profile) = profile.as_deref_mut() {
        profile.body_top_level_bvh = body.preparation_stats().top_level_bvh;
    }
    let updated = BodyMotionWorld::new_with_prepared(
        geometry,
        ground,
        catalogs.clone(),
        revision,
        body,
    )?;
    if let Some((profile, started)) = profile.as_deref_mut().zip(started) {
        profile.controller = started.elapsed();
    }
    let started = timer();
    if let Some(previous) = motion.replace(updated) {
        world.retire_body_query_data(vec![previous.into_retired_query_data()]);
    }
    if let Some((profile, started)) = profile.zip(started) {
        profile.retirement = started.elapsed();
    }
    Ok(())
}

pub(super) struct Presentation<'a> {
    pub engine: &'a mut Engine,
    pub world: &'a mut Option<WorldView>,
    pub item_asks: &'a mut std::collections::HashSet<u32>,
    pub motion: &'a mut Option<BodyMotionWorld>,
    pub catalogs: &'a std::rc::Rc<ClientCatalogs>,
    pub transports: &'a mut super::transport_state::Transports,
    pub errors: &'a mut Vec<String>,
    pub controller: std::rc::Rc<std::cell::RefCell<control::SelfController>>,
    pub clock: control::ControlClock,
    pub mouse: control::MouseHandoff,
    /// Diagnostic only; nested in NativeClient's session_pump interval.
    pub control_frame_time: Option<&'a mut std::time::Duration>,
    pub transport_profile: Option<&'a mut TransportFrameProfile>,
    pub empty_scene: myth::assets::SceneHandle,
    pub loading: bool,
    pub portraits: &'a mut super::portraits::Portraits,
    pub death_loot: &'a mut super::death_loot::DeathLoot,
    pub hard_landings: &'a mut super::hard_landing::HardLandings,
    pub packet_audio: &'a mut super::packet_audio::PacketAudio,
    pub zone_audio: &'a mut super::zone_audio::ZoneAudioFacts,
    pub weather: &'a mut super::weather::WeatherVisual,
    pub audio: &'a mut crate::sound::ViewerAudio,
    pub cinematic: &'a mut super::cinematic::Cinematic,
    pub camera: &'a mut super::camera::FollowCamera,
    pub minimap_environment: &'a mut Option<(myth::assets::SceneHandle, u64)>,
    pub spell_consequences: &'a mut super::spell_fx_consequences::SpellConsequences,
    pub retiring: &'a mut RetiringMotions,
    pub data: &'a std::path::Path,
    pub maps: &'a benilla_formats::MapCatalog,
    pub world_load: &'a mut Option<menilla_world::loading::ClientWorldLoad>,
    pub virtual_seconds: f64,
}

struct DeckContacts<'a> {
    engine: &'a Engine,
    world: &'a WorldView,
}

impl Presentation<'_> {
    fn replace_world(
        &mut self,
        destination: &control::WorldDestination,
        deck: Option<control::CarriedWorldport>,
        farclip: f32,
    ) -> Result<()> {
        let directory = self
            .maps
            .directory(destination.map_id)
            .with_context(|| format!("unknown destination map {}", destination.map_id))?;
        crate::client::transfer_trace::event(
            "SCENE_BEGIN",
            format_args!(
                "map={} position={:?} carried={} replacing={}",
                destination.map_id,
                destination.position,
                deck.is_some(),
                self.world.is_some(),
            ),
        );
        self.hard_landings.clear();
        self.packet_audio.clear();
        self.audio.source_zone_hold();
        self.loading = true;
        self.world_load.take();
        self.retiring.clear();
        let mut retired_queries = self.retiring.take_retired_query_data();
        retired_queries.extend(
            self.motion
                .take()
                .map(BodyMotionWorld::into_retired_query_data),
        );
        self.death_loot.clear();
        if let Some(mut world) = self.world.take() {
            world.retire_body_query_data(retired_queries);
            world.unload(self.engine);
        }
        self.engine.scene_manager.set_active(self.empty_scene);
        let options = menilla_world::ViewOptions {
            data: self.data.to_path_buf(),
            map: directory.to_owned(),
            anchor_wow: deck.map_or(destination.position, |deck| deck.scene_origin),
            ..Default::default()
        };
        let (mut world, load) = if let Some(deck) = deck {
            self.transports.enter_on_deck(destination, deck);
            let world = WorldView::prepare_client_scene(
                self.engine,
                options,
                self.virtual_seconds,
                farclip,
            )?;
            (world, None)
        } else {
            self.transports.enter_map(Some(destination.map_id));
            let (world, load) = WorldView::begin_client_load_at_with_farclip(
                self.engine,
                options,
                self.virtual_seconds,
                farclip,
            )?;
            (world, Some(load))
        };
        if let Err(error) = world.enable_client_actor_preparation() {
            world.unload(self.engine);
            self.engine.scene_manager.set_active(self.empty_scene);
            return Err(error.context("destination actor preparation"));
        }
        world.begin_client_actor_frame();
        *self.world = Some(world);
        *self.world_load = load;
        if self.zone_audio.world_loaded(destination.map_id) {
            self.audio.evict_map_clips();
        }
        crate::client::transfer_trace::event(
            "SCENE_CREATED",
            format_args!(
                "map={} position={:?} active_scene={:?}",
                destination.map_id,
                destination.position,
                self.engine.scene_manager.active_handle(),
            ),
        );
        Ok(())
    }
}

impl control::DeckContacts for DeckContacts<'_> {
    fn supporting_transport(&self, support: u64) -> Option<u64> {
        self.world.client_transport_for_support(support)
    }
    fn transport_contains(&self, guid: u64, position_wow: [f32; 3]) -> bool {
        self.world
            .client_transport_contains(self.engine, guid, position_wow)
    }
}

impl WorldHost for Presentation<'_> {
    fn cinematic_playing(&self) -> bool {
        self.cinematic.playing()
    }

    fn mount_special(&mut self, guid: u64) {
        if let Some(world) = self.world.as_mut() {
            world.queue_client_mount_flourish(guid);
        }
    }

    fn transport_frame(
        &mut self,
        objects: &mut ObjectWorld,
        ship_path: &dyn Fn(&benilla_protocol::ObjectFields) -> Option<(u32, u32, u32)>,
        now: std::time::Instant,
    ) -> Result<()> {
        if let Some(world) = self.world.as_mut() {
            let ridden = self.controller.borrow().ridden_transport();
            let pass_started = self.transport_profile.is_some().then(Instant::now);
            let resident_deck = self.transports.frame(
                objects,
                ship_path,
                now,
                ridden,
                |guid, pose, rotation, animation| {
                    let actor = world.update_client_transport_pose(
                        self.engine,
                        guid,
                        pose.position,
                        rotation,
                    )?;
                    let carrier_ready = match animation {
                        Some(phase) => world.update_client_transport_animation(
                            self.engine,
                            guid,
                            phase.animation.id() as u16,
                            phase.first,
                        )?,
                        None => false,
                    };
                    Ok(super::transport_state::DeckPublication {
                        actor,
                        carrier_ready,
                    })
                },
            )?;
            if let Some((profile, started)) = self.transport_profile.as_deref_mut().zip(pass_started) {
                profile.pass = Some(started.elapsed());
            }
            if let Some(focus) = self.transports.take_arrival_focus(objects)? {
                *self.world_load = Some(world.start_client_load(self.engine, focus)?);
                self.loading = true;
                crate::client::transfer_trace::event(
                    "TRANSPORT_DESTINATION_FOCUS",
                    format_args!("position={focus:?}"),
                );
            }
            // VMaNGOS sends all map transports, including distant ships. Their
            // pose publication can continue while the room worker owns a hull
            // snapshot; refreshing their collision here would invalidate it.
            if resident_deck
                && !self.loading
                && (ridden.is_some() || !world.stream_environment_preparing())
                && self
                    .motion
                    .as_ref()
                    .is_some_and(|motion| motion.revision() != world.client_collision_revision())
            {
                let profiling = self.transport_profile.is_some();
                let mut refresh = profiling.then(MotionRefreshProfile::default);
                let started = profiling.then(Instant::now);
                refresh_motion_world_profiled(
                    self.engine, world, self.motion, self.catalogs, refresh.as_mut(),
                )?;
                if let (Some(profile), Some(mut refresh), Some(started)) =
                    (self.transport_profile.as_deref_mut(), refresh, started)
                {
                    refresh.total = started.elapsed();
                    profile.refresh = Some(refresh);
                }
            }
        }
        Ok(())
    }

    fn deactivating_motion(
        &mut self,
        handoff: menilla_session::world::motion::MotionHandoff,
        driver: Option<crate::client::RetiringDriverFacts>,
    ) {
        if let Some(world) = self.world.as_mut() {
            if let Err(error) =
                self.retiring
                    .capture(self.engine, world, handoff, self.motion.as_ref(), driver)
            {
                self.errors
                    .push(format!("retiring source component: {error:#}"));
            }
        }
    }
    fn retired_motion_frame(
        &mut self,
        objects: &menilla_session::world::ObjectWorld,
        now: std::time::Instant,
        delta: std::time::Duration,
    ) {
        if let Some(world) = self.world.as_mut() {
            self.retiring.frame(
                self.engine,
                world,
                objects,
                now,
                delta,
                self.motion.as_ref(),
            );
            // All source advances used the newly installed queries above.
            // Only the detached immutable data leaves in this one frame batch.
            let retired_queries = self.retiring.take_retired_query_data();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                let batch_count = retired_queries.len();
                let handoff_started = std::time::Instant::now();
                let disposition = world.retire_body_query_data(retired_queries);
                self.retiring.record_query_handoff(
                    disposition,
                    batch_count,
                    handoff_started.elapsed(),
                );
            }
            #[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
            world.retire_body_query_data(retired_queries);
            for (owner, descent) in self.retiring.take_hard_landings() {
                self.hard_landings.capture_entity(owner, descent);
            }
        } else {
            self.retiring.clear();
            drop(self.retiring.take_retired_query_data());
        }
    }
    fn name_debt(
        &mut self,
        debt: crate::client::NameDebt,
        _: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        if let crate::client::NameDebt::PortraitLanded { guid } = debt {
            self.portraits.name_landed(guid);
            true
        } else {
            false
        }
    }
    fn group_debt(
        &mut self,
        debt: crate::client::GroupDebt,
        _: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        if let crate::client::GroupEffect::Field(crate::client::GroupFieldNotice::PortraitMark {
            guid,
        }) = debt.effect
        {
            self.portraits.mark(guid);
            true
        } else {
            false
        }
    }
    fn before_world_leave(&mut self, _: &mut StockUi<ClientHost>) -> bool {
        false
    }
    fn ui_shutdown(&mut self) {
        self.portraits.free_store_callbacks();
        self.cinematic.abandon_for_ui_reload(self.audio);
        *self.minimap_environment = None;
    }
    fn reload_ui_camera(&mut self, _facing: f32) {
        self.camera.reload_ui();
        self.spell_consequences.clear_camera_shakes();
    }
    fn ui_reloaded(&mut self, _: &mut StockUi<ClientHost>) {
        self.portraits.invalidate_ui();
    }
    fn caster_outdoors(&self, objects: &menilla_session::world::ObjectWorld) -> Option<bool> {
        let guid = objects.active_player()?;
        if objects.mover() != Some(guid) {
            return None;
        }
        self.unit_outdoors(guid, objects.object(guid)?)
    }
    fn unit_outdoors(&self, guid: u64, record: &ObjectRecord) -> Option<bool> {
        self.motion.as_ref()?.caster_outdoors(guid, record)
    }
    fn resolve_carried_worldport(
        &self,
        destination: &control::WorldDestination,
        objects: &ObjectWorld,
        ridden: Option<(u64, u64)>,
    ) -> Result<Option<control::CarriedWorldport>> {
        anyhow::ensure!(
            destination.position.iter().all(|value| value.is_finite())
                && destination.orientation.is_finite()
                && self.maps.directory(destination.map_id).is_some(),
            "invalid carried worldport destination"
        );
        self.transports
            .retained_worldport(destination, objects, ridden)
            .map(Some)
            .with_context(|| format!("no eligible ridden transport to map {}", destination.map_id))
    }
    fn world_loaded(&mut self, destination: &control::WorldDestination) {
        self.world_loaded_with_farclip(destination, 350.);
    }
    fn world_loaded_with_farclip(&mut self, destination: &control::WorldDestination, farclip: f32) {
        if let Err(error) = self.replace_world(destination, None, farclip) {
            self.errors.push(format!(
                "destination scene map={} position={:?}: {error:#}",
                destination.map_id, destination.position
            ));
        }
    }
    fn world_loaded_on_transport(
        &mut self,
        destination: &control::WorldDestination,
        deck: control::CarriedWorldport,
        record: &ObjectRecord,
        farclip: f32,
    ) -> Result<()> {
        self.replace_world(destination, Some(deck), farclip)?;
        let world = self.world.as_mut().context("missing destination shell")?;
        publish(world, self.engine, deck.guid, record, ActorChange::Create)
    }
    fn cached_item_template(&mut self, entry: u32, info: &benilla_protocol::ItemInfo) {
        if let Some(world) = self.world.as_mut() {
            world.cache_client_item(entry, info);
        }
    }
    fn clear_cached_item_templates(&mut self) {
        self.item_asks.clear();
        if let Some(world) = self.world.as_mut() {
            world.clear_client_item_cache();
        }
    }
    fn control_frame_with_input(
        &mut self,
        objects: &mut ObjectWorld,
        commands: &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        far_sight: bool,
        on_axes: &mut dyn FnMut(bool, bool),
    ) -> control::ControlOutput {
        let load = self.world.as_ref().map(load_facts);
        let contacts = self
            .world
            .as_ref()
            .filter(|world| {
                !self.loading
                    && self.motion.as_ref().is_some_and(|motion| {
                        motion.revision() == world.client_collision_revision()
                    })
            })
            .map(|world| DeckContacts {
                engine: self.engine,
                world,
            });
        let control_started = self
            .control_frame_time
            .as_ref()
            .map(|_| std::time::Instant::now());
        let out = self.controller.borrow_mut().frame_with_deck_contacts(
            objects,
            if self.loading {
                None
            } else {
                self.motion.as_ref()
            },
            commands,
            self.clock,
            self.mouse,
            far_sight,
            load,
            contacts
                .as_ref()
                .map(|contacts| contacts as &dyn control::DeckContacts),
            on_axes,
        );
        if let (Some(start), Some(total)) =
            (control_started, self.control_frame_time.as_deref_mut())
        {
            *total += start.elapsed();
        }
        if let Some(world) = self.world.as_ref() {
            for &(guid, descent) in &out.hard_landings {
                self.hard_landings.capture(world, guid, descent);
            }
        }
        out
    }
    fn motion_effect(
        &mut self,
        effect: &menilla_session::world::motion::MotionEffect,
        _: Option<&mut StockUi<ClientHost>>,
    ) -> bool {
        if let menilla_session::world::motion::MotionEffect::HardLanding { guid, descent } = *effect
        {
            return self
                .world
                .as_ref()
                .is_some_and(|world| self.hard_landings.capture(world, guid, descent));
        }
        false
    }
    fn event(
        &mut self,
        event: &benilla_protocol::SessionEvent,
        _: &[ObjectNotice],
        _: bool,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        if let Some(ui) = ui.as_ref() {
            combat_trace::packet(event, &ui.host, self.world.as_ref(), self.engine);
        }
        if let benilla_protocol::SessionEvent::ObjectCreate { guid, display_id, .. } = event {
            if let Some(world) = self.world.as_mut() {
                world.observe_client_actor_created_display(*guid, *display_id);
            }
        }
        self.transports.observe(event);
        self.zone_audio.weather(event);
        self.weather.observe(event);
        if let Some(world) = self.world.as_ref() {
            self.packet_audio.capture(world, event, || {
                let objects = ui.as_ref()?.host.objects();
                let race = objects.object(objects.self_guid()?)?.fields.unit_race()?;
                self.catalogs.exploration_sounds.as_ref()?.kit(u32::from(race))
            });
            use super::creature_audio::CreaturePacket as C;
            use benilla_protocol::SessionEvent as E;
            let owner = |guid| {
                world
                    .client_actor_live_entity(guid)
                    .and_then(|a| a.owner.map(|o| o.at_entity(a.entity)))
            };
            let cue = match event {
                E::AiReaction { unit, reaction: 2 } => {
                    owner(*unit).map(|owner| C::Bark { owner, state: 0 })
                }
                E::AiReaction { unit, reaction: 0 } => owner(*unit).map(|owner| C::Alert { owner }),
                E::PetActionSound { pet_guid, talk } if *talk <= 1 => {
                    owner(*pet_guid).map(|owner| C::Bark {
                        owner,
                        state: if *talk == 0 { 1 } else { 2 },
                    })
                }
                E::PetDismissSound { model_id, position } => Some(C::Dismiss {
                    model_id: *model_id,
                    position: *position,
                }),
                E::TextEmote {
                    guid, text_emote, ..
                } => owner(*guid).map(|owner| C::TextEmote {
                    owner,
                    text_id: *text_emote,
                    ignored: ui.as_ref().map(|ui| ui.host.text_emote_ignored(*guid)),
                }),
                _ => None,
            };
            if let Some(cue) = cue {
                self.packet_audio.queue_creature(cue);
            }
        }
        if let (Some(world), Some(ui)) = (self.world.as_ref(), ui.as_ref()) {
            let packet = { self.hard_landings.packet(world, &ui.host.objects(), event) };
            if let Some((owner, kit)) = packet {
                ui.host.spell_fx_environmental_kit(owner.logical(), kit);
            }
        }
        if matches!(
            event,
            benilla_protocol::SessionEvent::LoggedOut
                | benilla_protocol::SessionEvent::Disconnected { .. }
        ) {
            self.portraits.clear();
        }
        let benilla_protocol::SessionEvent::ItemTemplate { entry, info } = event else {
            return;
        };
        let (Some(world), Some(ui)) = (self.world.as_mut(), ui) else {
            return;
        };
        let waiting = world.client_actors_waiting_for(*entry);
        match info.as_deref() {
            Some(item) => world.cache_client_item(*entry, item),
            None => world.cache_client_item_missing(*entry),
        }
        // A query callback re-runs the source slot reads at this packet place.
        // A refusal is a completed read with display zero, never a retry loop.
        let objects = ui.host.objects();
        let mut waiting: Vec<_> = waiting
            .into_iter()
            .filter_map(|guid| objects.object(guid).map(|object| (guid, object)))
            .collect();
        waiting.sort_by_key(|(_, object)| object.listed);
        for (guid, object) in waiting {
            if objects.active_player() == Some(guid) {
                sync_worn_display(world, &ui.host);
            }
            if let Err(error) = publish(world, self.engine, guid, object, ActorChange::Refresh) {
                self.errors.push(format!("item presentation: {error:#}"));
            } else {
                self.portraits.body_ready(guid, object, world);
            }
        }
    }
    fn motion_world(&self) -> Option<&dyn menilla_session::world::motion::MotionWorld> {
        self.motion
            .as_ref()
            .filter(|_| !self.loading)
            .map(|motion| motion as &dyn menilla_session::world::motion::MotionWorld)
    }
    fn object_notice(&mut self, notice: &ObjectNotice, ui: Option<&mut StockUi<ClientHost>>) {
        if let ObjectNotice::Destroyed(guid) = *notice {
            self.transports.destroyed(guid);
        }
        if let Some(ui) = ui.as_ref() {
            combat_trace::notice(notice, &ui.host, self.world.as_ref());
            self.portraits.observe_object(notice, &ui.host.objects());
        }
        if let Some(motion) = self.motion.as_ref() {
            motion.observe(notice);
        }
        let Some(world) = self.world.as_mut() else {
            return;
        };
        if let ObjectNotice::Field {
            guid,
            kind,
            index,
            old,
            new,
            ..
        } = notice
        {
            use benilla_protocol::{field::*, messages::ObjectType};
            if matches!(kind, ObjectType::Unit | ObjectType::Player) {
                if let Some(actor) = world.client_actor_live_entity(*guid) {
                    if let Some(owner) = actor.owner.map(|o| o.at_entity(actor.entity)) {
                        if (*index == FIELD_UNIT_HEALTH && *old > 0 && *new == 0)
                            || (*index == FIELD_UNIT_DYNAMIC_FLAGS
                                && old & UNIT_DYNFLAG_DEAD == 0
                                && new & UNIT_DYNFLAG_DEAD != 0)
                        {
                            self.packet_audio.queue_creature(
                                super::creature_audio::CreaturePacket::Bark { owner, state: 4 },
                            );
                        }
                        if *index == FIELD_UNIT_MOUNTDISPLAYID && *new == 0 {
                            self.packet_audio.queue_creature(
                                super::creature_audio::CreaturePacket::Dismount { owner },
                            );
                        }
                    }
                }
            }
        }
        if !matches!(
            notice,
            ObjectNotice::Allocated(_) | ObjectNotice::Reactivated(_)
        ) {
            if let Some(ui) = ui.as_ref() {
                self.death_loot.notice(world, notice, &ui.host.objects());
            }
        }
        let (guid, change) = match *notice {
            ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid) => {
                if let (Some(actor), Some(ui)) = (world.client_actor_live_entity(guid), ui) {
                    close_source_effects(notice, actor, |owner, entity| {
                        ui.host.spell_fx_release_entity(owner, entity)
                    });
                }
                world.retire_client_actor(self.engine, guid);
                return;
            }
            ObjectNotice::Allocated(guid) | ObjectNotice::Reactivated(guid) => {
                if let Some(ui) = ui {
                    // End the canonical read before appending the mutable
                    // presentation FIFO bind to that same unique session.
                    let created = {
                        let objects = ui.host.objects();
                        objects.object(guid).and_then(|object| {
                            let input = input(guid, object)?;
                            let owner = menilla_world::effects::client::Owner {
                                guid,
                                allocation: object.allocation,
                            };
                            let result = world.begin_client_actor_entity(self.engine, input, owner);
                            if result.is_ok() {
                                world.seed_client_actor_display(guid, display(object));
                            }
                            Some((owner, result))
                        })
                    };
                    if let Some((owner, result)) = created {
                        match result {
                            Ok(entity) => ui.host.spell_fx_bind_entity(owner, entity),
                            Err(error) => self.errors.push(format!("object entity: {error:#}")),
                        }
                    }
                    self.death_loot.notice(world, notice, &ui.host.objects());
                }
                return;
            }
            ObjectNotice::CreateHook(guid) => (guid, ActorChange::Create),
            ObjectNotice::ReactivatedEnd(guid) => (guid, ActorChange::ReactivatedEnd),
            ObjectNotice::Field {
                guid,
                index,
                old,
                new,
                ..
            } => (guid, ActorChange::Field { index, old, new }),
            _ => return,
        };
        let Some(ui) = ui else {
            return;
        };
        let objects = ui.host.objects();
        let mut go_actor = None;
        let attaching = matches!(&change, ActorChange::Create | ActorChange::ReactivatedEnd);
        if let Some(object) = objects.object(guid) {
            if objects.active_player() == Some(guid) {
                sync_worn_display(world, &ui.host);
            }
            world.set_client_actor_tabard(guid, ui.host.tabard_for(guid, ui.script.tabard_design()));
            if let Err(error) = publish(world, self.engine, guid, object, change) {
                self.errors.push(format!("object presentation: {error:#}"));
            } else {
                self.portraits.body_ready(guid, object, world);
                if attaching
                    && object.fields.object_type()
                        == Some(benilla_protocol::messages::ObjectType::GameObject)
                {
                    go_actor = Some(menilla_world::effects::client::Owner {
                        guid,
                        allocation: object.allocation,
                    });
                }
            }
        }
        drop(objects);
        if let Some(owner) = go_actor {
            ui.host.bind_gameobject_animation(owner, world);
        }
    }
    fn object_display_records(&mut self, guid: u64, records: Option<u32>) {
        if let Some(world) = self.world.as_mut() {
            world.seed_client_actor_display_records(guid, records);
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use menilla_world::{effects::client::Owner, presentation::actors::ActorEntity};
    use myth::prelude::Scene;

    #[test]
    fn source_teardown_closes_units_on_release_but_nonunits_only_when_freed() {
        let mut scene = Scene::new();
        let logical = Owner {
            guid: 7,
            allocation: 11,
        };
        let old = scene.create_node();
        let new = scene.create_node();
        let mut cuts = Vec::new();
        let mut actor = ActorEntity {
            entity: old,
            kind: benilla_protocol::EntityKind::GameObject,
            owner: Some(logical),
            body: None,
            retiring: false,
        };
        close_source_effects(&ObjectNotice::Released(7), actor, |o, e| cuts.push((o, e)));
        assert!(
            cuts.is_empty(),
            "a regular game-object release keeps its effect list during the real model fade"
        );
        close_source_effects(&ObjectNotice::Destroyed(7), actor, |o, e| cuts.push((o, e)));
        actor.entity = new;
        actor.kind = benilla_protocol::EntityKind::Unit;
        close_source_effects(&ObjectNotice::Released(7), actor, |o, e| cuts.push((o, e)));
        assert_eq!(
            cuts,
            [(logical, old), (logical, new)],
            "cuts name the actual entity at their own source notice"
        );
        assert!(
            scene.node(old).is_some() && scene.node(new).is_some(),
            "effect-list closure does not destroy either retained model owner"
        );
    }
}
// When the same packet already redresses the body, pass it the call's latest
// state. A standalone Options change needs its own render refresh.
fn sync_worn_display(world: &mut WorldView, host: &ClientHost) -> Option<u64> {
    let (guid, visibility) = host.worn_visibility()?;
    world
        .set_client_actor_worn_visibility(guid, visibility)
        .then_some(guid)
}

pub(super) fn refresh_worn_display(
    world: &mut WorldView,
    engine: &mut Engine,
    host: &ClientHost,
    portraits: &mut super::portraits::Portraits,
) -> Result<()> {
    if let Some(guid) = sync_worn_display(world, host) {
        let objects = host.objects();
        if let Some(object) = objects.object(guid) {
            publish(world, engine, guid, object, ActorChange::Refresh)?;
            portraits.body_ready(guid, object, world);
        }
    }
    Ok(())
}

pub(super) fn publish(
    world: &mut WorldView,
    engine: &mut Engine,
    guid: u64,
    object: &ObjectRecord,
    change: ActorChange,
) -> Result<()> {
    if let Some(input) = input(guid, object) {
        world.begin_client_actor_entity(
            engine,
            input,
            menilla_world::effects::client::Owner {
                guid,
                allocation: object.allocation,
            },
        )?;
        world.seed_client_actor_display(guid, display(object));
        world.observe_client_actor(engine, input, change)?;
    }
    Ok(())
}

fn display(object: &ObjectRecord) -> Option<u32> {
    match &object.body {
        ObjectBody::World { display_id, .. } => *display_id,
        _ => None,
    }
}

pub(super) fn input(guid: u64, object: &ObjectRecord) -> Option<ActorInput<'_>> {
    if let ObjectBody::World {
        kind,
        position,
        orientation,
        ..
    } = &object.body
    {
        Some(ActorInput {
            guid,
            kind: *kind,
            fields: &object.fields,
            position_wow: *position,
            orientation: *orientation,
        })
    } else {
        None
    }
}
