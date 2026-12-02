use super::*;
use crate::interior::RoomBodyKind;
use crate::runtime::{
    actor_pose::{ActorPoseSource, CameraFrame},
    source_creature_animation::SourceCreatureAnimation,
};
use crate::{ModelEntry, WorldView};
use anyhow::{Context, Result, ensure};
use menilla_assets::{
    material_animation::ModelAnimationKind,
    source_creature_animation::{MovementState, Wielded},
};

impl WorldView {
    /// The guild cache or active tabard designer supplies the current body crest.
    pub fn set_client_actor_tabard(
        &mut self,
        guid: u64,
        tabard: Option<(benilla_formats::GuildEmblem, bool)>,
    ) -> bool {
        let held = &mut self.client_actors.guild_tabards;
        match tabard {
            Some(tabard) => held.insert(guid, tabard) != Some(tabard),
            None => held.remove(&guid).is_some(),
        }
    }

    pub fn observe_client_actor(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        change: ActorChange,
    ) -> Result<ActorStatus> {
        ensure!(
            self.client_mode,
            "network actors require WorldView::load_client"
        );
        ensure!(
            input.position_wow.iter().all(|v| v.is_finite()) && input.orientation.is_finite(),
            "nonfinite canonical actor pose"
        );
        let previous = self.client_actors.actors.remove(&input.guid);
        // Field delivery precedes CreateHook for new objects; never construct early.
        if previous.is_none()
            && !matches!(change, ActorChange::Create | ActorChange::ReactivatedEnd)
        {
            return Ok(ActorStatus::NoDisplay);
        }
        if self.client_actors.catalogs.is_none() {
            self.client_actors.catalogs = Some(source::Catalogs::load(&mut self.chain)?);
        }
        let catalogs = self.client_actors.catalogs.as_ref().unwrap();
        let requested_display = source::display(input);
        let initial_records = matches!(input.kind, EntityKind::Unit | EntityKind::Player)
            .then(|| catalogs.creatures.records_row(requested_display))
            .flatten();
        let mut actor = if let Some(actor) = previous {
            actor
        } else {
            let scene = engine
                .scene_manager
                .get_scene_mut(self.scene_handle)
                .context("client scene removed")?;
            let entity = scene.create_node_with_name("source-net-entity");
            scene.push_root_node(entity);
            let body_seat = scene.create_node_with_name("source-unit-display-facing");
            scene.attach(body_seat, entity);
            ActorState {
                entity,
                body_seat,
                owner: None,
                publish_ready: matches!(change, ActorChange::Create | ActorChange::ReactivatedEnd),
                kind: input.kind,
                display: Some(initial_records.unwrap_or(requested_display)),
                display_seeded: false,
                records: initial_records,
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
                worn_visibility: [None; 2],
                sheath: None,
                pose: None,
                conform: None,
                decoded: None,
                pick_model: None,
                locomotion: super::locomotion::Locomotion::new(input.orientation),
                lod: Default::default(),
                last_frame: None,
                retired_store: None,
                entity_intents: Default::default(),
                prepare_revision: 0,
                preparing: None,
                mount: Default::default(),
            }
        };
        let mut commit_display = false;
        if matches!(change, ActorChange::Create | ActorChange::ReactivatedEnd) {
            if !actor.publish_ready {
                if matches!(change, ActorChange::Create) || !actor.display_seeded {
                    actor.records = initial_records;
                }
                if !actor.display_seeded {
                    actor.display = Some(initial_records.unwrap_or(requested_display));
                    commit_display = true;
                }
            }
            actor.publish_ready = true;
            if input.kind == EntityKind::GameObject
                && matches!(input.fields.gameobject_type_id(), 11 | 15)
                && actor.root.is_none()
                && catalogs.gameobjects.model_path(actor.display.unwrap_or(0)).is_some_and(|path| {
                    path.rsplit_once('.').is_none_or(|(_, ext)| !ext.eq_ignore_ascii_case("wmo"))
                })
            {
                actor.unloaded_transport.get_or_insert_with(|| UnloadedTransport {
                    guid: input.guid,
                    readiness: self.gather_readiness.clone(),
                    chunk: None,
                });
            }
        }
        if !actor.publish_ready {
            self.client_actors.actors.insert(input.guid, actor);
            return Ok(ActorStatus::NoDisplay);
        }
        if let Some(facts) = &mut actor.last_frame {
            facts.refresh_descriptor(input, &self.client_actors.items);
        }
        if matches!(input.kind, EntityKind::Unit | EntityKind::Player) && source::rebuild(change) {
            let now = source::display(input);
            if actor
                .records
                .is_some_and(|held| catalogs.creatures.display_records_differ(now, held))
            {
                actor.records = catalogs.creatures.records_row(now);
                actor.pending_display_row = Some(actor.records.unwrap_or(now));
                actor.pending_display = true;
            }
        }
        // Native's visuals phase follows the old body's driver. A synchronous
        // viewer caller has no split phase and completes the rebuild here.
        if actor.pending_display && !self.client_actors.defer_displays {
            if let Some(row) = actor.pending_display_row.take() {
                actor.display = Some(row);
                commit_display = true;
            }
            if let Some(root) = actor.root.take() {
                if let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) {
                    scene.remove_node(root);
                }
            }
            actor.model_key = None;
            actor.driver = None;
            actor.pose = None;
            actor.conform = None;
            actor.decoded = None;
            actor.pick_model = None;
            actor.status = ActorStatus::NoDisplay;
            // DisplayRebuilt commits at this rung even when the new body's
            // CPU work is still outstanding. Completion is only attachment.
            if self.client_actors.preparation.is_some() {
                actor.pending_display = false;
            }
        }
        if commit_display && actor.committed_display().is_some() {
            self.client_actors.changed_displays.insert(input.guid);
        }
        if let Some(scale) = input
            .fields
            .object_scale_x()
            .filter(|scale| scale.is_finite() && *scale > 0.)
        {
            actor.scale.retarget(scale);
        }
        let desired = source::desired(
            catalogs,
            &self.client_actors.items,
            input,
            actor.pending_display_row.or(actor.display).unwrap_or(0),
            &self.client_actors.decoded_cache,
            self.client_actors.guild_tabards.get(&input.guid).copied(),
            actor.worn_visibility,
        )
        .and_then(|desired| match desired {
            source::Desired::Prepare(request) => {
                let handoff = actor
                    .preparing
                    .as_ref()
                    .filter(|demand| {
                        demand.publication_ready(
                            self.scene_handle,
                            &actor,
                            &request.key,
                            &engine.assets,
                            &self.lights.bindings(),
                        )
                    })
                    .and_then(prepare::Demand::prepared_source);
                if let Some(prepared) = handoff {
                    Ok(source::Desired::Model {
                        key: request.key,
                        prepared,
                    })
                } else if self.client_actors.preparation.is_none() {
                    let prepared = source::prepare(&mut self.chain, &request, false)?;
                    let key = request.key;
                    source::cache(
                        &mut self.client_actors.decoded_cache,
                        key.clone(),
                        prepared.clone(),
                    );
                    Ok(source::Desired::Model { key, prepared })
                } else {
                    Ok(source::Desired::Prepare(request))
                }
            }
            desired => Ok(desired),
        });
        let previous_root = actor.root;
        let solid = collision::gameobject_solid(input);
        if actor.gameobject_solid != solid {
            actor.gameobject_solid = solid;
            if previous_root.is_some() {
                self.note_go_collision_change(input.guid, "state");
            }
        }
        let result = desired.and_then(|desired| {
            match desired {
                source::Desired::Empty => {
                    actor.preparing = None;
                    if !actor.pending_display || !self.client_actors.defer_displays {
                        if let Some(root) = actor.root.take() {
                            if let Some(scene) =
                                engine.scene_manager.get_scene_mut(self.scene_handle)
                            {
                                scene.remove_node(root);
                            }
                        }
                        actor.model_key = None;
                        actor.gameobject_animation = None;
                        actor.driver = None;
                        actor.pose = None;
                        actor.conform = None;
                        actor.decoded = None;
                        actor.pick_model = None;
                        actor.status = ActorStatus::NoDisplay;
                        actor.pending_display = false;
                        actor.pending_attach = false;
                    }
                }
                source::Desired::Pending(entries) => {
                    actor.preparing = None;
                    actor.status = ActorStatus::PendingItems(entries);
                    actor.pending_attach = actor.root.is_none();
                }
                source::Desired::Prepare(request) => {
                    self.client_actors.request_prepare(
                        self.scene_handle,
                        input.guid,
                        &mut actor,
                        request,
                        prepare::PublicationContext::new(&engine.assets, self.lights.bindings()),
                    )?;
                    actor.status = actor
                        .root
                        .map_or(ActorStatus::NoDisplay, ActorStatus::Ready);
                    actor.pending_attach = false;
                }
                source::Desired::Model { key, prepared } => {
                    if self.client_actors.defer_displays && actor.root.is_none() {
                        // attach_entity_visuals follows the driver's source
                        // rung, including a body whose item reply just landed.
                        actor.pending_attach = true;
                    } else if !actor.pending_display || !self.client_actors.defer_displays {
                        let needs_install =
                            actor.model_key.as_deref() != Some(&key) || actor.root.is_none();
                        let lights = self.lights.bindings();
                        let published = self.models.contains_key(&key);
                        let handoff_ready = actor.preparing.as_ref().is_some_and(|demand| {
                            demand.publication_ready(
                                self.scene_handle,
                                &actor,
                                &key,
                                &engine.assets,
                                &lights,
                            )
                        });
                        if needs_install
                            && !published
                            && !handoff_ready
                            && self.client_actors.preparation.is_some()
                        {
                            self.client_actors.request_publication(
                                self.scene_handle,
                                input.guid,
                                &mut actor,
                                key,
                                prepared,
                                prepare::PublicationContext::new(&engine.assets, lights),
                            )?;
                            actor.status = actor
                                .root
                                .map_or(ActorStatus::NoDisplay, ActorStatus::Ready);
                            actor.pending_attach = false;
                        } else {
                            // Check the live ticket/domain again at the original
                            // visuals rung. A CPU-cache hit owns no asset lease.
                            let publication = if needs_install && !published && handoff_ready {
                                actor.preparing.as_mut().unwrap().take_publication()
                            } else {
                                None
                            };
                            actor.preparing = None;
                            let publication = publication.transpose()?;
                            if needs_install {
                                self.install_client_model(
                                    engine,
                                    input,
                                    &mut actor,
                                    key,
                                    prepared,
                                    publication,
                                )?;
                            }
                            actor.status = ActorStatus::Ready(actor.root.unwrap());
                            actor.pending_display = false;
                            actor.pending_attach = false;
                        }
                    }
                }
            }
            {
                let root = actor.entity;
                let scene = engine
                    .scene_manager
                    .get_scene_mut(self.scene_handle)
                    .context("client scene removed")?;
                let position = menilla_assets::wow_to_myth(input.position_wow) - self.origin;
                let rotation = actor.projected_rotation(input);
                let scale = actor.scale.sample();
                // A packet can seat an already attached GO before the normal
                // frame projection. Its visual transform and the collision
                // revision must change together; the later identical write
                // will correctly observe no change.
                let collision_change =
                    if actor.kind == EntityKind::GameObject && previous_root.is_some() {
                        if actor.root.is_none() {
                            Some("remove")
                        } else if actor.root == previous_root {
                            scene.node(root).and_then(|node| {
                                if node.transform.position != position
                                    || node.transform.rotation != rotation
                                {
                                    Some("move")
                                } else if node.transform.scale != Vec3::splat(scale) {
                                    Some("scale")
                                } else {
                                    None
                                }
                            })
                        } else {
                            None // The install already published the replacement's revision.
                        }
                    } else {
                        None
                    };
                scene
                    .edit_node(root)
                    .set_position_vec(position)
                    .set_rotation(rotation)
                    .set_scale(scale);
                if let Some(cause) = collision_change {
                    self.note_go_collision_change(input.guid, cause);
                }
            }
            if let ActorChange::Field {
                index: benilla_protocol::field::FIELD_GAMEOBJECT_STATE,
                new,
                ..
            } = change
            {
                if let Some(animation) = &actor.gameobject_animation {
                    animation.wire_state(new);
                }
            }
            if matches!(input.kind, EntityKind::Unit | EntityKind::Player) {
                self.observe_client_mount(engine, input, &mut actor);
            }
            Ok(actor.status.clone())
        });
        if result.is_err() || actor.root.is_some() || (actor.preparing.is_none() && !actor.pending_attach) {
            actor.unloaded_transport = None;
        } else if let Some(transport) = &mut actor.unloaded_transport {
            transport.place(input.position_wow);
        }
        match &result {
            Ok(_) => {
                self.client_actors.errors.remove(&input.guid);
            }
            Err(error) => {
                self.client_actors
                    .errors
                    .insert(input.guid, format!("{error:#}"));
            }
        }
        self.client_actors
            .entity_index
            .insert(actor.entity, input.guid);
        self.client_actors.actors.insert(input.guid, actor);
        result
    }
    /// The source animation stage precedes EntityVisualsSet's record rebuild.
    pub fn begin_client_actor_frame(&mut self) {
        self.client_actors.defer_displays = true;
    }
    /// Actual pending record rebuilds, not raw DISPLAYID words or equipment redress.
    pub fn client_actor_display_rebuilds(&self) -> Vec<(u64, Option<u64>)> {
        self.client_actors
            .actors
            .iter()
            .filter(|(_, actor)| actor.pending_display)
            .map(|(&guid, actor)| {
                (
                    guid,
                    actor
                        .driver
                        .as_ref()
                        .map(|driver| driver.animation_start_serial()),
                )
            })
            .collect()
    }
    /// Initial and late-ready bodies need the visuals rung, without inventing
    /// a DisplaySwapped/RebuildFx edge for a body that never existed.
    pub fn client_actor_pending_attachments(&self) -> Vec<u64> {
        self.client_actors
            .actors
            .iter()
            .filter_map(|(&guid, actor)| (actor.pending_attach || actor.mount.ready_to_attach()).then_some(guid))
            .collect()
    }
    /// End the old body after its one driver pass. Missing items leave no old
    /// root to accept effects; a later callback builds only in this same phase.
    pub fn finish_client_actor_frame(
        &mut self,
        engine: &mut Engine,
        inputs: &[ActorInput<'_>],
    ) -> Result<()> {
        // Per finish-call aggregates, never latest-operation values carried
        // into frames which did not install anything. Ordinary builds omit them.
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.diagnostic_update_phase_times[8..].fill(web_time::Duration::ZERO);
        self.client_actors.defer_displays = false;
        for input in inputs {
            if self
                .client_actors
                .actors
                .get(&input.guid)
                .is_some_and(|actor| actor.pending_display || actor.pending_attach || actor.mount.ready_to_attach())
            {
                self.observe_client_actor(engine, *input, ActorChange::Refresh)?;
            }
        }
        Ok(())
    }
    fn install_client_model(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        actor: &mut ActorState,
        key: String,
        prepared: std::sync::Arc<source::PreparedModel>,
        publication: Option<menilla_assets::PublishedModel>,
    ) -> Result<()> {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let publication_started = web_time::Instant::now();
        let decoded = prepared.decoded.clone();
        // Publish the same completed WMO source before its GO root can enter
        // collision. A retained physical hull alone is not its camera lease.
        if let Some(wmo) = &prepared.wmo {
            self.wmo_sources
                .insert(wmo.source.to_ascii_lowercase(), wmo.clone());
        }
        if !self.models.contains_key(&key) {
            let model = match publication {
                Some(model) => model,
                None => menilla_assets::publish_decoded_appearance_source(
                    &engine.assets,
                    &key,
                    &decoded,
                    self.lights.bindings(),
                )?,
            };
            model.set_source_origin(&engine.assets, self.origin);
            if let Some(ancillary) = &prepared.ancillary {
                self.effects
                    .register_prepared_model(&model, &ancillary.effects)?;
                if let Some(lights) = &ancillary.lights {
                    self.rooms.register_prepared_m2(&model.path, lights.clone());
                }
            } else {
                self.effects.register_model(&self.chain, &model)?;
                self.rooms.register_m2(&self.chain, &model)?;
            }
            self.models.insert(key.clone(), ModelEntry { model });
        }
        if let (EntityKind::Player | EntityKind::Unit, Some(root), Some(previous)) =
            (input.kind, actor.root, actor.decoded.as_ref())
        {
            let display = |model: &menilla_assets::DecodedModel| {
                model
                    .source_info
                    .as_ref()
                    .and_then(|source| source.display.as_ref())
                    .map(|facts| facts.display_id)
            };
            if display(previous) == display(&decoded)
                && menilla_assets::client_redress::compatible(previous, &decoded)
            {
                let scene = engine
                    .scene_manager
                    .get_scene_mut(self.scene_handle)
                    .context("client scene removed")?;
                let model = &self.models[&key].model;
                let standing = actor.model_key.as_ref().and_then(|key| self.models.get(key))
                    .and_then(|old| self.rooms.pick_parts(root,&old.model))
                    .filter(|parts| parts.within_root(scene,root,|node|self.rooms.is_model_root(node)))
                    .map(|parts| parts.batches().collect::<Vec<_>>());
                let exact = if let Some(standing) = standing {
                    model.redress_character_for_runtime(scene,&engine.assets,root,previous,&decoded,&standing)?
                } else {
                    model.redress_character(scene, &engine.assets, root, previous, &decoded)?;
                    None
                };
                // Item-dependent drivers receive the new props, retaining the
                // body's mixer and its source animation/committed sheath word.
                crate::runtime::source_equipment::redress(
                    scene,
                    root,
                    &decoded,
                    &crate::runtime::wow_material_animation::SceneClock::from_shared(
                        self.scene_clock.clone(),
                    ),
                )?;
                if let Some(driver) = &mut actor.driver {
                    driver.refresh_equipment(scene);
                    driver.seat_equipment(
                        scene,
                        input.fields.unit_sheath_state().unwrap_or(0),
                        &actor.last_frame.map(|f| f.wielded).unwrap_or_default(),
                    );
                }
                self.effects.redress_equipment(
                    scene,
                    &engine.assets,
                    root,
                    self.camera.node,
                    model,
                    self.scene_clock.clone(),
                )?;
                self.effects.order_after_pose(scene, root)?;
                if let Some(parts) = exact {
                    self.rooms.redress_model_with_parts(scene,&engine.assets,root,model,parts)?;
                    self.rooms.publish_pick_source(root,model,&decoded)?;
                } else {
                    self.rooms.redress_model(scene, &engine.assets, root, model)?;
                }
                actor.model_key = Some(key);
                actor.pick_model = Some(prepared.picking.clone());
                actor.decoded = Some(decoded);
                self.refresh_stats();
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    self.diagnostic_update_phase_times[8] += publication_started.elapsed();
                }
                return Ok(());
            }
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[8] += publication_started.elapsed();
        }
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let instantiate_started = web_time::Instant::now();
        let (root, instance_parts) = self.models[&key].model.instantiate_for_runtime(scene,&engine.assets)?;
        let exact_instance=instance_parts.is_some();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[9] += instantiate_started.elapsed();
        }

        scene.attach(root, actor.body_seat);
        scene
            .edit_node(root)
            .set_position_vec(Vec3::ZERO)
            .set_rotation(Quat::IDENTITY)
            .set_scale(1.);
        let mut driver = None;
        let mut pose = None;
        let mut conform = None;
        let mut go_animation = None;
        let installed = (|| {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let runtime_started = web_time::Instant::now();
            self.attach_runtime_with_parts(
                scene,
                &engine.assets,
                root,
                &key,
                if input.kind == EntityKind::GameObject {
                    ModelAnimationKind::GameObject
                } else {
                    ModelAnimationKind::Unit
                },
                instance_parts,
            )?;
            // publish_world_units registers every wire body, including doors and corpses.
            let room_kind = match input.kind {
                EntityKind::GameObject if actor.transport_rotation.is_some() => {
                    RoomBodyKind::AnchoredTransport
                }
                EntityKind::GameObject => RoomBodyKind::GameObject,
                _ => RoomBodyKind::Unit,
            };
            self.rooms.set_body_kind(root, room_kind);
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.diagnostic_update_phase_times[10] += runtime_started.elapsed();
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let equipment_started = web_time::Instant::now();
            crate::runtime::source_equipment::install(
                scene,
                root,
                &decoded,
                &crate::runtime::wow_material_animation::SceneClock::from_shared(
                    self.scene_clock.clone(),
                ),
            )?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.diagnostic_update_phase_times[11] += equipment_started.elapsed();
            }
            if matches!(input.kind, EntityKind::Unit | EntityKind::Player) {
                if let Some(rig) = decoded
                    .source_rig
                    .as_ref()
                    .filter(|r| !r.skeleton.bones.is_empty())
                {
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    let source_animation_started = web_time::Instant::now();
                    let mut animation = SourceCreatureAnimation::attach(scene, root, &decoded)?;
                    animation.set_sheath(actor.sheath.clone());
                    animation.seat_equipment(
                        scene,
                        input.fields.unit_sheath_state().unwrap_or(0),
                        &actor.last_frame.map(|f| f.wielded).unwrap_or_default(),
                    );
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    {
                        self.diagnostic_update_phase_times[12] +=
                            source_animation_started.elapsed();
                    }
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    let source_pose_started = web_time::Instant::now();
                    let source = ActorPoseSource::from_prepared_rig(
                        &self.models[&key].model.path,
                        &decoded.metadata,
                        None,
                        rig,
                    )?;
                    let handle = source.install_with_camera(
                        scene,
                        root,
                        Some(CameraFrame::Node(self.camera.node)),
                    )?;
                    handle.enable_source_driver(&decoded)?;
                    self.rooms.claim_source_pose(root);
                    // The source sampler owns the body's normal/global pose;
                    // surviving equipment/card palettes share its park verdict.
                    scene.remove_behavior(&format!("menilla-global-sequences-{root:?}"));
                    menilla_assets::billboard::claim_source_pose_palette_with_admission(
                        scene,
                        root,
                        self.rooms.actor_pose_admission(root),
                    )?;
                    // Source arm_sequence_clock only inserts default player,
                    // transitions and driver here. The first real driver pass
                    // is next frame; dt=0 is still a pass (death/RNG/edges).
                    handle.seed_source_driver_clock(self.seconds, !input.fields.unit_is_dead());
                    conform = crate::runtime::source_conform::TerrainConform::for_pose(
                        scene, root, &decoded, &handle,
                    )?;
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    {
                        self.diagnostic_update_phase_times[13] += source_pose_started.elapsed();
                    }
                    driver = Some(animation);
                    pose = Some(handle);
                }
            } else if input.kind == EntityKind::Corpse {
                // Unprobed source corpse nodes choose Dead; the source fallback
                // directory resolves a character's missing Dead to Death.
                if let Ok(prepared) =
                    menilla_assets::source_creature_animation::PreparedAnimations::from_metadata(
                        &decoded.metadata,
                        false,
                    )
                {
                    if let Some(clip) = menilla_assets::source_creature_animation::find_resolved(
                        &prepared.animations,
                        6,
                        prepared.catalog.as_ref(),
                    ) {
                        if let Some(action) = scene
                            .animation_mixers
                            .get_mut(root)
                            .and_then(|m| m.action(&clip.clip_name))
                        {
                            action
                                .play()
                                .set_loop_mode(LoopMode::Once)
                                .set_time(clip.duration)
                                .pause();
                        }
                    }
                }
            } else if input.kind == EntityKind::GameObject {
                use super::gameobject_animation::{GameObjectAnimation, Sequences, handles, seed_idle};
                use std::sync::Arc;

                let model = &self.models[&key].model;
                if let Some(mixer) = scene.animation_mixers.get_mut(root) {
                    seed_idle(model, mixer);
                    if handles(input.fields.gameobject_type_id()) {
                        let sequences = if let Some(ancillary) = &prepared.ancillary {
                            ancillary.go_animations.clone()
                        } else if let Some(file) = benilla_formats::m2_file_name(&model.path) {
                            Some(Arc::new(Sequences::read(&self.chain.read(&file)?)?))
                        } else {
                            None
                        };
                        if let (Some(sequences), Some(rig)) = (sequences, decoded.source_rig.as_ref()) {
                            let state = input.fields.gameobject_state().unwrap_or(0);
                            go_animation = Some(Box::new(GameObjectAnimation::new(
                                sequences, state, mixer, rig, &mut self.client_actors.rng,
                            )));
                        }
                    }
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let effect_order_started = web_time::Instant::now();
            self.effects.order_after_pose(scene, root)?;
            if exact_instance { self.rooms.publish_pick_source(root,&self.models[&key].model,&decoded)?; }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.diagnostic_update_phase_times[14] += effect_order_started.elapsed();
            }
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = installed {
            scene.remove_node(root);
            return Err(error);
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let finalize_started = web_time::Instant::now();
        if let Some(previous) = actor.root.replace(root) {
            scene.remove_node(previous);
        }
        if let Some(props) = &prepared.ship_props {
            self.install_client_carrier(engine, root, props);
        }
        actor.model_key = Some(key);
        actor.driver = driver;
        actor.gameobject_animation = go_animation;
        actor.pose = pose;
        actor.conform = conform;
        actor.pick_model = Some(prepared.picking.clone());
        actor.decoded = Some(decoded);
        if actor.driver.is_some() {
            let mut facts = super::lifecycle::DriverFacts {
                guid: input.guid,
                movement: MovementState::default(),
                walk_speed: 0.,
                dead: input.fields.unit_is_dead(),
                engaged: false,
                looting: false,
                wielded: Wielded::default(),
                cast_hold: None,
            };
            facts.refresh_descriptor(input, &self.client_actors.items);
            actor.last_frame = Some(facts);
        }
        if input.kind == EntityKind::GameObject {
            self.note_go_collision_change(input.guid, "create");
        }
        self.refresh_stats();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_update_phase_times[15] += finalize_started.elapsed();
        }
        Ok(())
    }
    /// Absolute projection of the session's already-integrated pose, never a movement tick.
    pub fn update_client_pose(
        &mut self,
        engine: &mut Engine,
        guid: u64,
        position_wow: [f32; 3],
        orientation: f32,
    ) -> Result<bool> {
        ensure!(
            position_wow.iter().all(|v| v.is_finite()) && orientation.is_finite(),
            "nonfinite canonical actor pose"
        );
        let rotation = self
            .client_actors
            .actors
            .get(&guid)
            .and_then(|actor| actor.transport_rotation)
            .unwrap_or_else(|| Quat::from_rotation_y(orientation));
        self.write_client_pose(engine, guid, position_wow, rotation, true)
    }

    /// Project a sampled transport deck onto its existing canonical GO.
    /// The quaternion uses WoW axes. Only this allocation keeps the timetable
    /// orientation across later descriptor/rebuild projections; position still
    /// arrives from the authoritative object pose.
    pub fn update_client_transport_pose(
        &mut self,
        engine: &mut Engine,
        guid: u64,
        position_wow: [f32; 3],
        rotation_wow: [f32; 4],
    ) -> Result<bool> {
        let draw_rotation = Quat::from_array(rotation_wow);
        let magnitude = draw_rotation.length_squared();
        ensure!(
            position_wow.iter().all(|value| value.is_finite())
                && magnitude.is_finite()
                && magnitude > 1e-10,
            "nonfinite or degenerate transport pose"
        );
        if !self
            .client_actors
            .actors
            .get(&guid)
            .is_some_and(|actor| actor.kind == EntityKind::GameObject)
        {
            return Ok(false);
        }
        let rotation = menilla_assets::coords::wow_rotation(rotation_wow);
        self.write_client_pose(engine, guid, position_wow, rotation, true)?;
        let actor = self
            .client_actors
            .actors
            .get_mut(&guid)
            .expect("current transport game object");
        if let (None, Some(root)) = (actor.transport_rotation.replace(rotation), actor.root) {
            self.rooms.set_body_kind(root, RoomBodyKind::AnchoredTransport);
        }
        Ok(true)
    }

    fn write_client_pose(
        &mut self,
        engine: &mut Engine,
        guid: u64,
        position_wow: [f32; 3],
        rotation: Quat,
        reset_display: bool,
    ) -> Result<bool> {
        let Some(actor) = self.client_actors.actors.get_mut(&guid) else {
            return Ok(false);
        };
        let root = actor.entity;
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        let position = menilla_assets::wow_to_myth(position_wow) - self.origin;
        if let Some(transport) = &mut actor.unloaded_transport {
            transport.place(position_wow);
        }
        let changed = scene
            .node(root)
            .is_some_and(|n| n.transform.position != position || n.transform.rotation != rotation);
        scene
            .edit_node(root)
            .set_position_vec(position)
            .set_rotation(rotation);
        if reset_display {
            actor.set_display_rotation(scene, Quat::IDENTITY);
        }
        if changed && actor.kind == EntityKind::GameObject {
            self.note_go_collision_change(guid, "move");
        }
        Ok(true)
    }
    /// Full descriptor projection keeps GameObject quaternion rotation as well as its canonical seat.
    pub fn update_client_actor_pose(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
    ) -> Result<bool> {
        self.project_actor_pose(engine, input, false)
    }

    fn project_actor_pose(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        facing_will_run: bool,
    ) -> Result<bool> {
        ensure!(
            input.position_wow.iter().all(|v| v.is_finite()) && input.orientation.is_finite(),
            "nonfinite actor pose"
        );
        let Some(actor) = self.client_actors.actors.get(&input.guid) else {
            return Ok(false);
        };
        let rotation = actor.projected_rotation(input);
        let has_display_driver =
            actor.root.is_some() && actor.driver.is_some() && actor.pose.is_some();
        self.write_client_pose(
            engine,
            input.guid,
            input.position_wow,
            rotation,
            !(facing_will_run && has_display_driver),
        )
    }

    /// Project the canonical pose and drive its visual facing before any scene reader.
    /// A driven body or mount receives just the final offset. A standalone
    /// descriptor update still restores the raw heading.
    pub fn update_and_animate_client_actor_combat(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        frame: ActorMotionFrame,
        combat: ActorCombatFrame,
    ) -> Result<Option<ActorCombatReport>> {
        let facing_will_run = frame.facing.is_some() && frame.dt.is_finite() && frame.dt >= 0.;
        self.project_actor_pose(engine, input, facing_will_run)?;
        self.animate_client_actor_combat(engine, input, frame, combat)
    }
    /// Source player/body driver before the one Engine update; the caller supplies canonical motion.
    pub fn animate_client_actor(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        frame: ActorMotionFrame,
    ) -> Result<bool> {
        self.animate_client_actor_combat(
            engine,
            input,
            frame,
            ActorCombatFrame {
                engaged: input.fields.unit_flags() & 0x80000 != 0,
                ..Default::default()
            },
        )
        .map(|report| report.is_some())
    }
    pub fn remove_client_actor(&mut self, engine: &mut Engine, guid: u64) -> bool {
        self.client_actors.changed_displays.remove(&guid);
        self.client_actors.errors.remove(&guid);
        self.client_actors.guild_tabards.remove(&guid);
        let Some(actor) = self.client_actors.actors.remove(&guid) else {
            return false;
        };
        self.client_actors.entity_index.remove(&actor.entity);
        if let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) {
            scene.remove_node(actor.entity);
        }
        if actor.kind == EntityKind::GameObject {
            self.note_go_collision_change(guid, "remove");
        }
        true
    }
    pub fn client_actor_root(&self, guid: u64) -> Option<NodeHandle> {
        self.client_actors.actors.get(&guid)?.root
    }
    /// Authored attachment/box pivot at native SCALE_X. The source camera owns
    /// its own height chase, independent of the body's render-scale ease.
    pub fn client_camera_pivot(&self, guid: u64, swimming: bool) -> Option<f32> {
        let actor = self.client_actors.actors.get(&guid)?;
        crate::runtime::camera::model_pivot_height(
            actor.decoded.as_deref()?,
            actor.scale.to,
            swimming,
        )
    }
    /// The audio listener takes the standing preset at rendered SCALE_X;
    /// camera framing separately reads the raw descriptor's target scale.
    pub fn client_audio_head_height(&self, guid: u64) -> f32 {
        self.client_actors
            .actors
            .get(&guid)
            .and_then(|actor| {
                crate::runtime::camera::model_pivot_height(
                    actor.decoded.as_deref()?,
                    actor.scale.sample(),
                    false,
                )
            })
            .unwrap_or(1.8)
    }
    pub fn client_actor_model(&self, guid: u64) -> Option<&menilla_assets::PublishedModel> {
        let actor = self.client_actors.actors.get(&guid)?;
        Some(&self.models.get(actor.model_key.as_ref()?)?.model)
    }
    /// Inspect the actual instance surfaces, rather than the immutable source descriptor.
    pub fn client_actor_material_diagnostics(
        &self,
        engine: &Engine,
        guid: u64,
    ) -> serde_json::Value {
        use myth::resources::RenderableMaterialTrait;
        let Some(actor) = self.client_actors.actors.get(&guid) else {
            return serde_json::Value::Null;
        };
        let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) else {
            return serde_json::Value::Null;
        };
        let mut parts = Vec::new();
        let mut pending = actor.root.into_iter().collect::<Vec<_>>();
        while let Some(node) = pending.pop() {
            if let Some(view) = scene.node(node) {
                pending.extend_from_slice(view.children());
            }
            let Some(mesh) = scene.mesh(node) else {
                continue;
            };
            let Some(material) = engine.assets.materials.get(mesh.material) else {
                continue;
            };
            let Some(surface) =
                material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
            else {
                continue;
            };
            let map = surface
                .map()
                .and_then(|handle| engine.assets.textures.get(handle));
            parts.push(serde_json::json!({"node":scene.name(node),"has_map":surface.shader_defines().contains("HAS_MAP"),
                "map":map.as_ref().map(|map|format!("{:?}",map.image)),"image_resident":map.as_ref().is_some_and(|map|engine.assets.images.get(map.image).is_some()),
                "instance":surface.instance().to_array(),"modes":surface.modes().to_array(),"source_tag":surface.source_tag(),
                "model_flags":surface.model_flags().to_array(),"sun_scale":surface.sun_scale().to_array(),
                "source_enabled":surface.source_enabled(),"uv_offset":surface.uv_offset().to_array(),"uv_affine":surface.uv_affine().to_array()}));
        }
        serde_json::json!({"parts":parts,"light_header":self.last_light.map(|light|menilla_assets::model_lighting::ModelLightHeader::pack(&light,true).rows)})
    }
    pub fn pending_client_items(&self) -> Vec<u32> {
        self.client_actors
            .actors
            .values()
            .flat_map(|a| match &a.status {
                ActorStatus::PendingItems(items) => items.as_slice(),
                _ => &[],
            })
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    /// Actors whose source slot reads are waiting for this particular item reply.
    /// The caller retains canonical `listed` ordering when dispatching their refreshes.
    pub fn client_actors_waiting_for(&self, entry: u32) -> Vec<u64> {
        self.client_actors
            .actors
            .iter()
            .filter_map(|(&guid, actor)| match &actor.status {
                ActorStatus::PendingItems(items) if items.contains(&entry) => Some(guid),
                _ => None,
            })
            .collect()
    }
    pub fn cache_client_item(&mut self, entry: u32, item: &ItemInfo) {
        self.client_actors.cache_item(entry, item);
    }
    pub fn clear_client_item_cache(&mut self) {
        self.client_actors.items.clear();
    }
    /// The source refusal callback decrements its pending ask and draws without that slot.
    pub fn cache_client_item_missing(&mut self, entry: u32) {
        self.client_actors.items.insert(
            entry,
            menilla_assets::appearance::virtual_items::VirtualItem::default(),
        );
    }
    pub fn seed_client_animation_rng(&mut self, seed: u32) {
        self.client_actors.rng.seed(seed);
    }
    /// A pane copy rolls its animations from the same sequence as the actors it mirrors.
    pub fn client_animation_rng(&mut self) -> &mut AnimRng {
        &mut self.client_actors.rng
    }
    /// Explicit camera projection from the source camera owner, without free-fly integration.
    pub fn set_client_camera(
        &mut self,
        engine: &mut Engine,
        eye_wow: [f32; 3],
        rotation: Quat,
    ) -> Result<()> {
        ensure!(
            eye_wow.iter().all(|v| v.is_finite())
                && rotation.is_finite()
                && rotation.length_squared() > 1e-10,
            "invalid client camera"
        );
        self.camera.position = menilla_assets::wow_to_myth(eye_wow) - self.origin;
        let (yaw, pitch, _) = rotation.to_euler(EulerRot::YXZ);
        self.camera.yaw = yaw;
        self.camera.pitch = pitch;
        engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?
            .edit_node(self.camera.node)
            .set_position_vec(self.camera.position)
            .set_rotation(rotation.normalize());
        Ok(())
    }
    pub fn set_client_camera_lens(&mut self, engine: &mut Engine, camera: Camera) -> Result<()> {
        engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?
            .set_camera(self.camera.node, camera);
        Ok(())
    }
    /// Updates the source follow camera without replacing its identity.
    pub fn set_client_follow_camera_lens(
        &mut self,
        engine: &mut Engine,
        aspect: f32,
        near: f32,
        mark_cut: bool,
    ) -> Result<()> {
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        self.camera.set_follow_lens(scene, aspect, near, mark_cut)
    }
    /// The actual diagonal FOV changes for a local scope while preserving camera identity.
    pub fn set_client_scoped_camera_lens(
        &mut self,
        engine: &mut Engine,
        aspect: f32,
        near: f32,
        mark_cut: bool,
        fov_scale: f32,
    ) -> Result<()> {
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        self.camera.set_follow_lens_with_zoom(scene, aspect, near, mark_cut, fov_scale)
    }
    pub fn client_presentable(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.initial_load.is_some() {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .stream_load_progress()
            .is_some_and(|load| !load.complete)
        {
            return false;
        }
        self.client_mode
            && self.collision_ready_revision == Some(self.collision_revision)
            && self.rooms.prepared().is_some()
        // Source terrain readiness excludes unrelated actor/item handles and
        // settled asset failures; those retain their independent diagnostics.
    }
    pub fn client_load_facts(&self) -> ClientWorldLoadFacts {
        let focus = self.last_tile;
        let at = self.client_focus_wow.unwrap_or_else(|| self.camera_wow());
        let focus_resident = self.tiles.contains_key(&focus)
            || self.failed_tiles.contains(&focus)
            || (self.source_window(at).is_some() && !self.wanted_tiles(at).contains(&focus));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(load) = self.initial_load {
            return ClientWorldLoadFacts {
                focus_tile: Some((focus.0 as i32, focus.1 as i32)),
                focus_resident,
                presentable: false,
                counters: [
                    load.ready,
                    load.total,
                    1,
                    0,
                    load.total.saturating_sub(load.ready),
                    0,
                ],
            };
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(load) = self.stream_load_progress().filter(|load| !load.complete) {
            return ClientWorldLoadFacts {
                focus_tile: Some((focus.0 as i32, focus.1 as i32)),
                focus_resident,
                presentable: false,
                counters: [
                    load.ready,
                    load.total,
                    1,
                    0,
                    load.total.saturating_sub(load.ready),
                    0,
                ],
            };
        }
        let (ready, total, resident) = if self.map_tiles.is_some() {
            let wanted = self.wanted_tiles(at);
            (
                wanted
                    .iter()
                    .filter(|tile| {
                        self.tiles.contains_key(tile) || self.failed_tiles.contains(tile)
                    })
                    .count(),
                wanted.len(),
                focus_resident,
            )
        } else {
            (
                usize::from(
                    !self.placements.is_empty() || self.failed_placements.contains(&(true, 0)),
                ),
                1,
                !self.placements.is_empty() || self.failed_placements.contains(&(true, 0)),
            )
        };
        // Failed source reads remain explicit errors rather than invented queue work.
        let collision = usize::from(self.collision_ready_revision != Some(self.collision_revision));
        ClientWorldLoadFacts {
            focus_tile: Some((focus.0 as i32, focus.1 as i32)),
            focus_resident: resident,
            presentable: total > 0 && ready == total && resident && self.client_presentable(),
            counters: [ready, total, collision, 0, 0, 0],
        }
    }
    /// Ordinary client streaming follows the canonical controlled body, while
    /// camera rooms, lighting and draw admission continue to use the source eye.
    pub fn set_client_focus(&mut self, position_wow: [f32; 3]) -> Result<()> {
        ensure!(self.client_mode, "body focus requires a client world");
        ensure!(
            position_wow.iter().all(|v| v.is_finite()),
            "nonfinite client focus"
        );
        self.client_focus_wow = Some(position_wow);
        Ok(())
    }
    /// Publish the one application-owned virtual clock before packet notices,
    /// animation and world update. It never adds another delta on update.
    pub fn set_client_clock(&mut self, virtual_seconds: f64) -> Result<()> {
        ensure!(
            self.client_mode && self.client_external_clock,
            "external client clock requires load_client_at"
        );
        ensure!(
            virtual_seconds.is_finite() && virtual_seconds >= self.seconds,
            "nonmonotonic client virtual clock"
        );
        self.seconds = virtual_seconds;
        self.scene_clock.set(virtual_seconds);
        Ok(())
    }
    pub fn client_progress(&self) -> serde_json::Value {
        #[cfg(not(target_arch = "wasm32"))]
        let stream = self.stream_load_progress();
        #[cfg(target_arch = "wasm32")]
        let stream: Option<()> = None;
        #[cfg(not(target_arch = "wasm32"))]
        let stream_stats = self.stream_load_stats();
        #[cfg(target_arch = "wasm32")]
        let stream_stats: Option<()> = None;
        let sources = self.client_actors.actors.iter().filter_map(|(guid,actor)| {
            let decoded = actor.decoded.as_ref()?;
            Some(serde_json::json!({"guid":guid,"display":actor.display,
                "source":decoded.metadata["source_m2"],"race":decoded.metadata["appearance"]["race"],
                "skin":decoded.metadata["appearance"]["skin"],"body_sources":decoded.metadata["appearance"]["body_texture_sources"],
                "textures":decoded.textures.keys().collect::<std::collections::BTreeSet<_>>(),
                "colored_texels":decoded.textures.iter().map(|(name,texture)|(name,texture.mips.first().map_or(0,|mip|mip.chunks_exact(4).filter(|c|c[0].abs_diff(c[1])>8||c[1].abs_diff(c[2])>8).count()))).collect::<std::collections::BTreeMap<_,_>>(),
                "uv_range":decoded.meshes.iter().map(|mesh|mesh.uvs.iter().fold(([f32::INFINITY;2],[f32::NEG_INFINITY;2]),|(mut lo,mut hi),uv|{for i in 0..2 {lo[i]=lo[i].min(uv[i]);hi[i]=hi[i].max(uv[i]);}(lo,hi)})).collect::<Vec<_>>(),
                "mesh_textures":decoded.meshes.iter().map(|mesh|&mesh.texture).collect::<Vec<_>>()}))
        }).collect::<Vec<_>>();
        serde_json::json!({"stream_load":stream,"stream_stats":stream_stats,"resident_tiles":self.tiles.len(),"terrain_chunks":self.stats.terrain_chunks,
            "placements":self.placements.len(),"actors":self.client_actors.actors.len(),
            "virtual_seconds":self.seconds,"external_virtual_clock":self.client_external_clock,
            "actor_sources":sources,
            "actor_preparation":self.client_actor_preparation_stats(),"static_gx":self.static_gx_stats(),
            "pending_actor_items":self.pending_client_items(),"collision_revision":self.collision_revision,
            "collision_ready":self.collision_ready_revision==Some(self.collision_revision),
            "errors":self.stats.load_errors,"actor_errors":self.client_actors.errors,"presentable":self.client_presentable()})
    }
    /// Removes only this view's scene. Loading another view never disposes the previous scene implicitly.
    pub fn unload(self, engine: &mut Engine) {
        engine.scene_manager.remove_scene(self.scene_handle);
    }
    pub fn client_gameobject_animation(
        &self,
        owner: crate::effects::client::Owner,
    ) -> Option<GameObjectAnimationHandle> {
        let actor = self.client_actors.actors.get(&owner.guid)?;
        (actor.owner == Some(owner)).then_some(())?;
        actor.gameobject_animation.as_ref().map(|animation| animation.handle())
    }

    pub(crate) fn tick_client_scales(&mut self, engine: &mut Engine, dt: f32) {
        let mut changed = Vec::new();
        if let Some(scene) = engine.scene_manager.get_scene_mut(self.scene_handle) {
            for (&guid, actor) in &mut self.client_actors.actors {
                if actor.root.is_some() {
                    let root = actor.entity;
                    let scale = actor.scale.advance(dt);
                    if actor.kind == EntityKind::GameObject
                        && scene
                            .node(root)
                            .is_some_and(|node| node.transform.scale != Vec3::splat(scale))
                    {
                        changed.push(guid);
                    }
                    scene.edit_node(root).set_scale(scale);
                    if let (Some(animation), Some(rig), Some(root)) = (
                        &mut actor.gameobject_animation,
                        actor.decoded.as_ref().and_then(|model| model.source_rig.as_ref()),
                        actor.root,
                    ) {
                        if let Some(mixer) = scene.animation_mixers.get_mut(root) {
                            animation.tick(mixer, rig, &mut self.client_actors.rng);
                        }
                    }
                }
            }
            for retired in self.client_actors.retired.values_mut() {
                let actor = &mut retired.actor;
                if actor.root.is_some() {
                    scene
                        .edit_node(actor.entity)
                        .set_scale(actor.scale.advance(dt));
                }
            }
        }
        for guid in changed {
            self.note_go_collision_change(guid, "scale");
        }
    }
}
impl ActorState {
    pub(super) fn projected_rotation(&self, input: ActorInput<'_>) -> Quat {
        self.transport_rotation.unwrap_or_else(|| actor_rotation(input))
    }
}
pub(super) fn actor_rotation(input: ActorInput<'_>) -> Quat {
    if input.kind == EntityKind::GameObject {
        if let Some(rotation) = input.fields.gameobject_rotation() {
            if rotation.iter().all(|v| v.is_finite())
                && Quat::from_array(rotation).length_squared() > 1e-10
            {
                return menilla_assets::coords::wow_rotation(rotation);
            }
        }
    }
    Quat::from_rotation_y(input.orientation)
}
