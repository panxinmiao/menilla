//! Source terrain-stream resource work off the window thread, 4 ms spawn budget.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};

/// Pinned terrain_stream.rs SPAWN_BUDGET; work finishes at an asset boundary.
const SPAWN_BUDGET: Duration = Duration::from_millis(4);
mod stream;
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
pub use stream::QueryRetirementDisposition;
pub use stream::{ClientWorldStream, QueryRetirementResult, RetiredBodyQueryData, StreamStats};

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct PublicationStepTotals {
    pub steps: u64,
    pub total_ms: f64,
    pub max_ms: f64,
}
fn record_publication_step(
    totals: &mut BTreeMap<&'static str, PublicationStepTotals>,
    kind: &'static str,
    elapsed: f64,
) {
    let total = totals.entry(kind).or_default();
    total.steps += 1;
    total.total_ms += elapsed;
    total.max_ms = total.max_ms.max(elapsed);
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct LoadProgress {
    pub ready: usize,
    pub total: usize,
    pub complete: bool,
    pub ticks: u64,
    pub elapsed_ms: f64,
    pub publication_ms: f64,
    pub wmo_prop_steps: u64,
    pub max_tick_ms: f64,
    pub max_step_ms: f64,
    pub max_step_kind: &'static str,
}
impl LoadProgress {
    pub fn fraction(self) -> f32 {
        if self.total == 0 {
            0.
        } else {
            (self.ready as f32 / self.total as f32).clamp(0., 1.)
        }
    }
}

#[derive(Clone)]
struct Placement {
    wmo: bool,
    id: u32,
    path: String,
    at: [f32; 3],
    rotation: [f32; 3],
    scale: f32,
    doodad_set: u16,
    name_set: u16,
    ground_shadow: Option<bool>,
}
impl Placement {
    fn doodad(d: &benilla_formats::Doodad, ground_shadow: Option<bool>) -> Self {
        Self {
            wmo: false,
            id: d.unique_id,
            path: d.model.clone(),
            at: d.position,
            rotation: d.rotation,
            scale: d.scale,
            doodad_set: 0,
            name_set: 0,
            ground_shadow,
        }
    }
    fn wmo(w: &benilla_formats::WmoInstance) -> Self {
        Self {
            wmo: true,
            id: w.unique_id,
            path: w.model.clone(),
            at: w.position,
            rotation: w.rotation,
            scale: 1.,
            doodad_set: w.doodad_set,
            name_set: w.name_set,
            ground_shadow: None,
        }
    }
    fn identity(&self) -> (bool, u32) {
        (self.wmo, self.id)
    }
}

enum Prepared {
    OwnedSource(interior::OwnedRoomSource),
    Plan(usize),
    FailedTile {
        location: (u32, u32),
        error: String,
    },
    Terrain {
        location: (u32, u32),
        source: String,
        chunks: Vec<benilla_formats::ChunkMesh>,
        buildings: Vec<(u32, [[f32; 3]; 2])>,
        terrain: PublishedTerrainTile,
    },
    Model {
        key: String,
        model: PublishedModel,
        wmo: Option<Arc<menilla_assets::scene::PreparedWmo>>,
        effects: effects::PreparedModelEffects,
        light: Option<Arc<menilla_assets::source_world_lights::StaticM2LightInput>>,
    },
    FailedModel {
        key: String,
        error: String,
    },
    Placement {
        tile: Option<(u32, u32)>,
        placement: Placement,
        prepared_prop_lights: Option<interior::PreparedWmoPropLights>,
    },
    ReadyDoodads {
        tile: (u32, u32),
        placements: Vec<Placement>,
    },
    TileComplete((u32, u32)),
    Finish(LayerCache),
}
impl Prepared {
    fn publication_kind(&self) -> &'static str {
        match self {
            Self::OwnedSource(_) => "source_detach",
            Self::Plan(_) => "plan",
            Self::Terrain { .. } => "terrain_scene",
            Self::Model { .. } => "model_registration",
            Self::FailedTile { .. } | Self::FailedModel { .. } => "failed_asset",
            Self::Placement { .. } => "placement_root",
            Self::ReadyDoodads { .. } => "m2_placement_batch",
            Self::TileComplete(_) => "tile_ready",
            Self::Finish(_) => "source_complete",
        }
    }
}

/// One initial source/body epoch: reject the whole result before either owner publishes.
struct PreparedInitialRooms {
    scene: myth::assets::SceneHandle,
    epoch: u64,
    source: Arc<menilla_assets::environment_data::RegionEnvironment>,
    hulls: Arc<interior::BodyHullPublication>,
    rooms: interior::PreparedRoomRebuild,
    collision: presentation::actors::PreparedStaticCollision,
    #[cfg(feature = "ui")]
    minimap: ui::minimap::interior::PreparedInterior,
}
impl PreparedInitialRooms {
    fn publish(self, view: &mut WorldView) -> bool {
        let (source, hulls) = view.rooms.rebuild_inputs();
        if self.scene != view.scene_handle
            || self.epoch != view.client_static_collision_revision()
            || !Arc::ptr_eq(&source, &self.source)
            || !Arc::ptr_eq(&hulls, &self.hulls)
        {
            return false;
        }
        // Both original predicates were checked together. No callback or yield
        // can change their scene/source/body epoch during this exclusive turn.
        assert!(view.rooms.publish_rebuild(self.rooms));
        assert!(view.publish_client_static_collision(self.collision));
        #[cfg(feature = "ui")]
        {
            view.client_minimap_environment = Some((
                view.client_static_collision_revision(),
                self.source,
                self.minimap,
            ));
        }
        true
    }
}

/// Own this demand while the actual WorldView exists. Drop cancels outstanding
/// CPU work without joining a worker on the window thread. Every resource is
/// leased; undelivered or canceled results release their own publications.
pub struct ClientWorldLoad {
    scene: myth::assets::SceneHandle,
    receiver: Receiver<Result<Prepared>>,
    cancel: Arc<AtomicBool>,
    progress: LoadProgress,
    counted: BTreeSet<(bool, u32)>,
    finishing: u8,
    pending_placement: Option<(Option<(u32, u32)>, Placement, PlacementBuild)>,
    pending_doodads: Option<((u32, u32), std::vec::IntoIter<Placement>)>,
    rooms: Option<Receiver<Result<PreparedInitialRooms>>>,
    atmosphere: Option<
        Receiver<
            Result<(
                menilla_assets::environment::atmosphere_assets::EnvironmentAssets,
                Arc<Vec<u8>>,
            )>,
        >,
    >,
    started: Instant,
    streaming: bool,
    touched_tiles: BTreeSet<(u32, u32)>,
    complete_tiles: BTreeSet<(u32, u32)>,
    steps: BTreeMap<&'static str, PublicationStepTotals>,
}
impl Drop for ClientWorldLoad {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl WorldView {
    /// Create the real map scene before subsequent packet notifications. Only
    /// source catalogs are read here; terrain/model decoding uses the worker.
    pub fn begin_client_load_at(
        engine: &mut Engine,
        options: ViewOptions,
        virtual_seconds: f64,
    ) -> Result<(Self, ClientWorldLoad)> {
        Self::begin_client_load_at_with_farclip(engine, options, virtual_seconds, 350.)
    }
    /// The accepted live CVar must precede the source worker's initial WDT plan.
    pub fn begin_client_load_at_with_farclip(
        engine: &mut Engine,
        options: ViewOptions,
        virtual_seconds: f64,
        farclip: f32,
    ) -> Result<(Self, ClientWorldLoad)> {
        let focus = options.anchor_wow;
        let mut view = Self::prepare_client_scene(engine, options, virtual_seconds, farclip)?;
        match view.start_client_load(engine, focus) {
            Ok(load) => Ok((view, load)),
            Err(error) => {
                view.unload(engine);
                Err(error)
            }
        }
    }

    /// Create packet-place owners while the first terrain focus is still pending.
    pub fn prepare_client_scene(
        engine: &mut Engine,
        options: ViewOptions,
        virtual_seconds: f64,
        farclip: f32,
    ) -> Result<Self> {
        ensure!(
            virtual_seconds.is_finite() && virtual_seconds >= 0.,
            "invalid client virtual clock"
        );
        ensure!(
            farclip.is_nan() || (177. ..=777.).contains(&farclip),
            "invalid client farclip"
        );
        let mut view = Self::load_client_kind(engine, options, Some(virtual_seconds), true)?;
        if let Err(error) = view.set_client_farclip(farclip) {
            view.unload(engine);
            return Err(error);
        }
        Ok(view)
    }

    /// Start initial terrain demand at the actual resolved body position.
    pub fn start_client_load(
        &mut self,
        engine: &Engine,
        focus_wow: [f32; 3],
    ) -> Result<ClientWorldLoad> {
        ensure!(self.initial_load.is_some(), "client scene is not awaiting initial load");
        self.set_client_focus(focus_wow)?;
        ClientWorldLoad::start(self, &engine.assets, focus_wow)
    }
    pub fn initial_load_progress(&self) -> Option<LoadProgress> {
        self.initial_load
    }
}
impl ClientWorldLoad {
    fn start(
        view: &WorldView,
        assets: &myth::assets::AssetServer,
        focus_wow: [f32; 3],
    ) -> Result<Self> {
        // A bounded FIFO prevents a paused window from retaining an unbounded
        // map's decoded textures. AssetServer clones share its real stores;
        // publications here create CPU resources, never GPU/scene objects.
        let (sender, receiver) = mpsc::sync_channel(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let options = view.options.clone();
        let locations = view.wanted_tiles(focus_wow);
        let assets = assets.clone();
        let lights = view.lights.bindings();
        let origin = view.origin;
        std::thread::Builder::new()
            .name("menilla-world-source".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                if let Err(error) = prepare(
                    &sender,
                    &worker_cancel,
                    options,
                    assets,
                    lights,
                    origin,
                    locations,
                ) {
                    let _ = sender.send(Err(error));
                }
            })?;
        Ok(Self {
            scene: view.scene_handle,
            receiver,
            cancel,
            progress: Default::default(),
            counted: BTreeSet::new(),
            finishing: 0,
            pending_placement: None,
            pending_doodads: None,
            rooms: None,
            atmosphere: None,
            started: Instant::now(),
            streaming: false,
            touched_tiles: BTreeSet::new(),
            complete_tiles: BTreeSet::new(),
            steps: BTreeMap::new(),
        })
    }
    pub fn progress(&self) -> LoadProgress {
        self.progress
    }
    /// Called once per source frame, never waiting for a decode or joining a
    /// thread. Scene mutation stays on the host; its actor driver is unchanged.
    pub fn tick(&mut self, engine: &mut Engine, view: &mut WorldView) -> Result<bool> {
        self.tick_budget(engine, view, SPAWN_BUDGET)
    }
    fn tick_budget(
        &mut self,
        engine: &mut Engine,
        view: &mut WorldView,
        budget: Duration,
    ) -> Result<bool> {
        ensure!(
            self.scene == view.scene_handle,
            "load demand belongs to a different world scene"
        );
        ensure!(
            self.streaming || view.initial_load.is_some(),
            "load demand has no matching initial world"
        );
        ensure!(
            engine.scene_manager.active_handle() == Some(view.scene_handle),
            "load publication requires its actual scene"
        );
        let tick = Instant::now();
        self.progress.ticks += 1;
        loop {
            let step = Instant::now();
            let (worked, kind) = if self.pending_placement.is_some() {
                let (tile, placement, mut build) = self.pending_placement.take().unwrap();
                if view.advance_placement(engine, &mut build)? {
                    view.finish_placement(build);
                    self.placement_complete(view, tile, &placement, true);
                } else {
                    self.pending_placement = Some((tile, placement, build));
                }
                (true, "wmo_prop")
            } else if self.streaming && self.finishing != 0 {
                ensure!(
                    self.progress.ready == self.progress.total,
                    "incomplete streamed source publication"
                );
                self.progress.complete = true;
                (true, "source_ready")
            } else if self.finishing != 0 {
                let kind = match self.finishing {
                    1 => "rooms",
                    2 => "atmosphere",
                    3 => "first_light",
                    _ => "ready",
                };
                (self.finish_step(engine, view)?, kind)
            } else {
                match self.receive_prepared()? {
                    Some(message) => {
                        let kind = message.publication_kind();
                        #[cfg(feature = "frame_timeline")]
                        myth::frame_timeline::mark(Default::default(), "source_received", kind);
                        self.publish(engine, view, message)?;
                        (true, kind)
                    }
                    None => (false, "waiting"),
                }
            };
            if worked {
                self.progress.wmo_prop_steps += u64::from(kind == "wmo_prop");
                let elapsed = step.elapsed().as_secs_f64() * 1000.;
                record_publication_step(&mut self.steps, kind, elapsed);
                if elapsed > self.progress.max_step_ms {
                    self.progress.max_step_ms = elapsed;
                    self.progress.max_step_kind = kind;
                }
            }
            if !worked || self.progress.complete || tick.elapsed() >= budget {
                break;
            }
        }
        let tick_ms = tick.elapsed().as_secs_f64() * 1000.;
        self.progress.max_tick_ms = self.progress.max_tick_ms.max(tick_ms);
        self.progress.publication_ms += tick_ms;
        self.progress.elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.;
        if !self.streaming {
            view.initial_load = (!self.progress.complete).then_some(self.progress);
        }
        Ok(self.progress.complete)
    }
    fn receive_prepared(&mut self) -> Result<Option<Prepared>> {
        loop {
            if let Some((tile, placements)) = &mut self.pending_doodads {
                if let Some(placement) = placements.next() {
                    return Ok(Some(Prepared::Placement {
                        tile: Some(*tile),
                        placement,
                        prepared_prop_lights: None,
                    }));
                }
                self.pending_doodads = None;
            }
            match self.receiver.try_recv() {
                Ok(Ok(Prepared::ReadyDoodads { tile, placements })) => {
                    self.pending_doodads = Some((tile, placements.into_iter()));
                }
                Ok(message) => return message.map(Some),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => {
                    anyhow::bail!("source world worker ended before completion")
                }
            }
        }
    }

    fn publish(
        &mut self,
        engine: &mut Engine,
        view: &mut WorldView,
        message: Prepared,
    ) -> Result<()> {
        match message {
            Prepared::OwnedSource(candidate) => {
                // The current job's FIFO/scene checks and cancel ownership are
                // unchanged. A later raw residency edit makes the CAS fail;
                // the original synchronous own_source path remains available.
                if !self.cancel.load(Ordering::Relaxed) {
                    view.rooms.adopt_owned_source(candidate);
                }
            }
            Prepared::Plan(total) => self.progress.total = total,
            Prepared::FailedTile { location, error } => {
                view.failed_tiles.insert(location);
                view.gather_readiness.fail_tile(location);
                view.record_error(error);
                self.progress.ready += 1;
            }
            Prepared::Terrain {
                location,
                source,
                chunks,
                buildings,
                terrain,
            } => {
                self.touched_tiles.insert(location);
                if self.streaming {
                    // Static WMO roots, props and tile hulls become collidable in one publication.
                    // An old snapshot must still wait for an incoming cross-tile building.
                    let registered = |key| {
                        view.placements.contains_key(&key) || view.failed_placements.contains(&key)
                    };
                    let buildings = buildings.into_iter()
                        .filter(|(id, _)| !registered((true, *id)))
                        .collect();
                    let half = benilla_formats::CHUNK_SIZE * 0.5;
                    let doodads = chunks.iter().filter_map(|chunk| {
                        let p = chunk.positions.first()?;
                        let ids: Vec<_> = chunk.doodad_uids.iter().copied()
                            .filter(|id| !registered((false, *id))).collect();
                        (!ids.is_empty()).then(|| (
                            menilla_movement::GatherReadiness::chunk(p[0] - half, p[1] - half),
                            ids,
                        ))
                    }).collect();
                    view.gather_readiness.admit_tile(location, buildings, doodads);
                }
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let room_started = Instant::now();
                view.rooms.add_tile(&source, &chunks);
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let room_elapsed = room_started.elapsed();
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let sound_started = Instant::now();
                view.seed_client_sound_terrain(&source, &chunks);
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let sound_elapsed = sound_started.elapsed();
                let prefab = engine
                    .assets
                    .prefabs
                    .get(terrain.handle)
                    .context("prepared terrain prefab missing")?;
                let scene = engine
                    .scene_manager
                    .active_scene_mut()
                    .context("loading scene missing")?;
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let instantiate_started = Instant::now();
                let root = scene.instantiate(prefab.as_ref());
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let instantiate_elapsed = instantiate_started.elapsed();
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let bind_started = Instant::now();
                view.rooms.bind_terrain(scene, &engine.assets, root);
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let bind_elapsed = bind_started.elapsed();
                if !self.streaming && view.client_mode && !terrain.chunks.is_empty() {
                    view.terrain_textures.enqueue(terrain.texture_handles());
                }
                view.tiles.insert(
                    location,
                    TileResident {
                        root,
                        _terrain: terrain,
                        chunks: chunks.len(),
                        source,
                        objects: Vec::new(),
                    },
                );
                self.progress.ready += 1;
                // Nested diagnostic totals, separate from the authoritative
                // terrain_scene step/progress and its asset-boundary budget.
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                for (name, elapsed) in [
                    ("terrain_detail_rooms", room_elapsed),
                    ("terrain_detail_sound", sound_elapsed),
                    ("terrain_detail_instantiate", instantiate_elapsed),
                    ("terrain_detail_bind", bind_elapsed),
                ] {
                    record_publication_step(&mut self.steps, name, elapsed.as_secs_f64() * 1000.);
                }
            }
            Prepared::Model {
                key,
                model,
                wmo,
                effects,
                light,
            } => {
                if let Some(wmo) = wmo {
                    view.wmo_sources.insert(key.clone(), wmo);
                }
                let registered = view.effects.register_prepared_model(&model, &effects);
                match registered {
                    Ok(()) => {
                        if let Some(light) = light {
                            view.rooms.register_prepared_m2(&model.path, light);
                        }
                        view.models.insert(key, ModelEntry { model });
                    }
                    Err(error) => {
                        view.model_failures.insert(key, format!("{error:#}"));
                    }
                }
            }
            Prepared::FailedModel { key, error } => {
                view.model_failures.insert(key, error);
            }
            Prepared::Placement { tile, placement: p, prepared_prop_lights } => {
                match view.begin_placement(
                    engine,
                    tile,
                    p.wmo,
                    p.id,
                    &p.path,
                    p.at,
                    p.rotation,
                    p.scale,
                    p.doodad_set,
                    p.name_set,
                    prepared_prop_lights,
                    p.ground_shadow,
                ) {
                    Ok(Some(build)) => {
                        if build.children.is_empty() {
                            view.finish_placement(build);
                            self.placement_complete(view, tile, &p, true);
                        } else {
                            self.pending_placement = Some((tile, p, build));
                        }
                    }
                    Ok(None) => self.placement_complete(view, tile, &p, true),
                    Err(error)
                        if tile.is_some()
                            || view
                                .model_failures
                                .contains_key(&p.path.to_ascii_lowercase()) =>
                    {
                        view.failed_placements.insert(p.identity());
                        view.gather_readiness.fail_placement(p.wmo, p.id);
                        view.record_error(format!(
                            "{} {}: {error:#}",
                            if p.wmo { "MODF" } else { "MDDF" },
                            p.id
                        ));
                        self.placement_complete(view, tile, &p, false);
                    }
                    Err(error) => return Err(error),
                }
            }
            Prepared::ReadyDoodads { .. } => unreachable!("expanded by the receiver"),
            Prepared::Finish(cache) => {
                view.layer_cache = cache;
                self.finishing = 1;
            }
            Prepared::TileComplete(location) => {
                self.complete_tiles.insert(location);
            }
        }
        Ok(())
    }
    fn placement_complete(
        &mut self,
        view: &mut WorldView,
        tile: Option<(u32, u32)>,
        placement: &Placement,
        success: bool,
    ) {
        if success {
            if let Some(tile) = tile.and_then(|tile| view.tiles.get_mut(&tile)) {
                tile.objects.push(placement.identity());
            }
        }
        if self.counted.insert(placement.identity()) {
            self.progress.ready += 1;
        }
    }
    fn finish_step(&mut self, engine: &mut Engine, view: &mut WorldView) -> Result<bool> {
        match self.finishing {
            1 => {
                if self.rooms.is_none() {
                    let (source, hulls) = view.rooms.rebuild_inputs();
                    let collision = view.client_static_collision_inputs(engine)?;
                    let scene = view.scene_handle;
                    let epoch = view.client_static_collision_revision();
                    #[cfg(feature = "ui")]
                    let origin_wow = view.origin_wow();
                    let data = view.options.data.clone();
                    let cancel = self.cancel.clone();
                    let (sender, receiver) = mpsc::sync_channel(1);
                    std::thread::Builder::new()
                        .name("menilla-initial-rooms".into())
                        .stack_size(8 * 1024 * 1024)
                        .spawn(move || {
                            let result = (|| {
                                ensure!(!cancel.load(Ordering::Relaxed), "source demand canceled");
                                let rooms = interior::PreparedRoomRebuild::prepare(
                                    source.clone(),
                                    hulls.clone(),
                                )?;
                                ensure!(!cancel.load(Ordering::Relaxed), "source demand canceled");
                                let mut chain = Chain::open(&data)?;
                                let collision = collision.prepare(&mut chain, source.clone())?;
                                #[cfg(feature = "ui")]
                                let minimap =
                                    ui::minimap::interior::PreparedInterior::from_environment(
                                        &source, origin_wow,
                                    )?;
                                Ok(PreparedInitialRooms {
                                    scene,
                                    epoch,
                                    source,
                                    hulls,
                                    rooms,
                                    collision,
                                    #[cfg(feature = "ui")]
                                    minimap,
                                })
                            })();
                            if !cancel.load(Ordering::Relaxed) {
                                let _ = sender.send(result);
                            }
                        })?;
                    self.rooms = Some(receiver);
                    return Ok(false);
                }
                let prepared = match self.rooms.as_ref().unwrap().try_recv() {
                    Ok(prepared) => prepared?,
                    Err(TryRecvError::Empty) => return Ok(false),
                    Err(TryRecvError::Disconnected) => {
                        anyhow::bail!("source rooms worker ended before completion")
                    }
                };
                self.rooms = None;
                // The same source/body snapshot guard as live streaming: late
                // residency or hull publication retries before atmosphere/ready.
                if !prepared.publish(view) {
                    return Ok(false);
                }
            }
            2 => {
                if self.atmosphere.is_none() {
                    let source = view.rooms.source_snapshot();
                    let options = view.options.clone();
                    let cancel = self.cancel.clone();
                    let (sender, receiver) = mpsc::sync_channel(1);
                    std::thread::Builder::new()
                        .name("menilla-environment-source".into())
                        .stack_size(8 * 1024 * 1024)
                        .spawn(move || {
                            let result = (|| {
                                ensure!(!cancel.load(Ordering::Relaxed), "source demand canceled");
                                let mut chain = Chain::open(&options.data)?;
                                let data = menilla_assets::environment::atmosphere_assets::load_environment_assets(
                                    &mut chain, &source, &options.map,
                                )?;
                                Ok((data, atmosphere::liquid_definition(&source)?))
                            })();
                            if !cancel.load(Ordering::Relaxed) { let _ = sender.send(result); }
                        })?;
                    self.atmosphere = Some(receiver);
                    return Ok(false);
                }
                let (data, liquid_definition) = match self.atmosphere.as_ref().unwrap().try_recv() {
                    Ok(data) => data?,
                    Err(TryRecvError::Empty) => return Ok(false),
                    Err(TryRecvError::Disconnected) => {
                        anyhow::bail!("source environment worker ended before completion")
                    }
                };
                environment::ffx::configure_source_view(engine);
                let scene = engine
                    .scene_manager
                    .active_scene_mut()
                    .context("loading atmosphere scene missing")?;
                let mut atmosphere = atmosphere::Atmosphere::from_assets(
                    &engine.assets,
                    scene,
                    &data,
                    view.rooms.source(),
                    view.origin,
                    view.lights.bindings(),
                )?;
                atmosphere.set_source_config(view.source_config);
                atmosphere.set_liquid_definition(liquid_definition);
                view.atmosphere = Some(atmosphere);
                self.atmosphere = None;
            }
            3 => view.publish_light(engine, 0.)?,
            4 => {
                view.refresh_stats();
                ensure!(
                    self.progress.total > 0 && self.progress.ready == self.progress.total,
                    "incomplete initial source publication"
                );
                self.progress.complete = true;
            }
            _ => unreachable!(),
        }
        self.finishing += 1;
        Ok(true)
    }
}

fn send(
    sender: &SyncSender<Result<Prepared>>,
    cancel: &AtomicBool,
    message: Prepared,
) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "source demand canceled");
    #[cfg(feature = "frame_timeline")]
    myth::frame_timeline::mark(Default::default(), "source_send_begin", "");
    let result = sender.send(Ok(message));
    #[cfg(feature = "frame_timeline")]
    myth::frame_timeline::mark(
        Default::default(),
        "source_send_end",
        if result.is_ok() { "ok" } else { "closed" },
    );
    result.map_err(|_| anyhow::anyhow!("source demand closed"))
}
fn prepare(
    sender: &SyncSender<Result<Prepared>>,
    cancel: &AtomicBool,
    options: ViewOptions,
    assets: myth::assets::AssetServer,
    lights: Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
    origin: Vec3,
    locations: Vec<(u32, u32)>,
) -> Result<()> {
    let mut chain = Chain::open(&options.data)?;
    let path = format!("World\\Maps\\{0}\\{0}.wdt", options.map);
    let wdt = WdtReader::new(Cursor::new(chain.read(&path)?), WowVersion::Classic).read()?;
    let mut tiles = Vec::new();
    let global = wdt.global_wmo().map(|w| Placement {
        wmo: true,
        id: 0,
        path: w.model.clone(),
        at: w.position,
        rotation: w.rotation,
        scale: 1.,
        doodad_set: w.doodad_set,
        name_set: w.name_set,
        ground_shadow: None,
    });
    if global.is_none() {
        ensure!(
            !locations.is_empty(),
            "no ADT tiles at client anchor on {}",
            options.map
        );
        for location in locations {
            ensure!(!cancel.load(Ordering::Relaxed), "source demand canceled");
            let tile =
                benilla_formats::load_tile_mesh(&mut chain, &options.map, location.0, location.1);
            tiles.push((location, tile));
        }
    }
    prepare_resources(
        sender,
        cancel,
        &options,
        &assets,
        &lights,
        origin,
        &mut chain,
        tiles,
        global,
        BTreeSet::new(),
        BTreeMap::new(),
        LayerCache::default(),
        true, // Batch covered initial/worldport publication, not live streaming.
    )
}

// Keep the 2-slot resource FIFO and the host time budget. Only consecutive
// ready MDDF descriptors share a message, and no batch crosses a tile.
const DOODADS_PER_MESSAGE: usize = 16;

struct SourcePublisher<'a> {
    sender: &'a SyncSender<Result<Prepared>>,
    cancel: &'a AtomicBool,
    doodads: Option<((u32, u32), Vec<Placement>)>,
    #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
    send_profile: Option<BTreeMap<&'static str, PublicationStepTotals>>,
}
impl<'a> SourcePublisher<'a> {
    fn new(sender: &'a SyncSender<Result<Prepared>>, cancel: &'a AtomicBool) -> Self {
        Self {
            sender,
            cancel,
            doodads: None,
            #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
            send_profile: std::env::var("MENILLA_PROFILE")
                .is_ok_and(|value| value == "1")
                .then(BTreeMap::new),
        }
    }

    fn send_doodad(&mut self, tile: (u32, u32), placement: Placement) -> Result<()> {
        debug_assert!(!placement.wmo);
        let (batch_tile, placements) = self
            .doodads
            .get_or_insert_with(|| (tile, Vec::with_capacity(DOODADS_PER_MESSAGE)));
        debug_assert_eq!(*batch_tile, tile);
        placements.push(placement);
        if placements.len() >= DOODADS_PER_MESSAGE {
            self.flush_doodads()?;
        }
        Ok(())
    }

    fn flush_doodads(&mut self) -> Result<()> {
        if let Some((tile, placements)) = self.doodads.take() {
            self.send(Prepared::ReadyDoodads { tile, placements })?;
        }
        Ok(())
    }

    fn send(&mut self, message: Prepared) -> Result<()> {
        #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
        let timed = self.send_profile.as_mut().map(|totals| {
            let kind = match &message {
                Prepared::Placement { placement, .. } if !placement.wmo => "m2_placement",
                Prepared::Placement { .. } => "wmo_placement",
                _ => message.publication_kind(),
            };
            (totals, kind, Instant::now())
        });
        let result = send(self.sender, self.cancel, message);
        #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
        if let Some((totals, kind, started)) = timed {
            record_publication_step(totals, kind, started.elapsed().as_secs_f64() * 1000.);
        }
        result
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_resources(
    sender: &SyncSender<Result<Prepared>>,
    cancel: &AtomicBool,
    options: &ViewOptions,
    assets: &myth::assets::AssetServer,
    lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
    origin: Vec3,
    chain: &mut Chain,
    tiles: Vec<((u32, u32), Result<benilla_formats::TileMesh>)>,
    global: Option<Placement>,
    mut models: BTreeSet<String>,
    mut wmos: BTreeMap<String, Arc<menilla_assets::scene::PreparedWmo>>,
    mut layers: LayerCache,
    batch_doodads: bool,
) -> Result<()> {
    let mut publisher = SourcePublisher::new(sender, cancel);
    #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
    let profile_started = publisher.send_profile.as_ref().map(|_| Instant::now());
    let tile_count = tiles.len();
    let mut identities = BTreeSet::new();
    if let Some(p) = &global {
        identities.insert(p.identity());
    }
    for (_, tile) in &tiles {
        let Ok(tile) = tile else {
            continue;
        };
        identities.extend(tile.doodads.iter().map(|d| (false, d.unique_id)));
        identities.extend(tile.wmos.iter().map(|w| (true, w.unique_id)));
    }
    publisher.send(Prepared::Plan(tile_count + identities.len()))?;
    let mut seen = BTreeSet::new();
    let global_placement = global.is_some();
    let mut dependencies = |publisher: &mut SourcePublisher<'_>, p: &Placement, chain: &mut Chain| -> Result<Option<interior::PreparedWmoPropLights>> {
        if !seen.insert(p.identity()) {
            return Ok(None);
        }
        prepare_model(
            publisher,
            chain,
            assets,
            lights,
            origin,
            &p.path,
            &mut models,
            &mut wmos,
        )?;
        if let Some(wmo) = wmos.get(&p.path.to_ascii_lowercase()).cloned() {
            // Keep the source set-0 then selected-set order, including repeated
            // authored entries. Failed children are reported by the same binder.
            for set in [0, usize::from(p.doodad_set)] {
                if let Some(set) = wmo.root.doodad_sets().get(set) {
                    for i in set.start..set.start.saturating_add(set.count) {
                        if let Some(d) = wmo.root.doodads().get(i as usize) {
                            prepare_model(
                                publisher,
                                chain,
                                assets,
                                lights,
                                origin,
                                &d.model,
                                &mut models,
                                &mut wmos,
                            )?;
                        }
                    }
                }
                if p.doodad_set == 0 {
                    break;
                }
            }
        }
        // Failure/unknown inputs keep the original main-thread path;
        // optional source errors are still reported at the same binder.
        Ok(if p.wmo {
            wmos.get(&p.path.to_ascii_lowercase()).cloned().and_then(|source| {
                let id = if global_placement {
                    menilla_assets::environment_extract::GLOBAL_PLACEMENT
                } else { PlacementId(u64::from(p.id)) };
                interior::PreparedWmoPropLights::prepare(source, id, p.name_set, p.at, p.rotation, p.scale).ok()
            })
        } else { None })
    };
    if let Some(p) = global {
        let prepared_prop_lights = dependencies(&mut publisher, &p, chain)?;
        publisher.send(Prepared::Placement {
            tile: None,
            placement: p,
            prepared_prop_lights,
        })?;
    }
    let shadows = adt_placement_shadows(&tiles);
    for (location, tile) in tiles {
        let tile = match tile {
            Ok(tile) => tile,
            Err(error) => {
                publisher.send(Prepared::FailedTile {
                    location,
                    error: format!("ADT {location:?}: {error:#}"),
                })?;
                continue;
            }
        };
        let source = format!(
            "World\\Maps\\{0}\\{0}_{1}_{2}.adt",
            options.map, location.0, location.1
        );
        let terrain = menilla_assets::publish_terrain_tile_cached(
            chain,
            &tile.chunks,
            &source,
            assets,
            origin,
            lights.clone(),
            &mut layers,
        )?;
        publisher.send(Prepared::Terrain {
            location,
            source,
            buildings: tile.wmos.iter().map(|w| (w.unique_id, w.bounds)).collect(),
            chunks: tile.chunks,
            terrain,
        })?;
        for d in tile.doodads {
            let key = (d.position[0].to_bits(), d.position[1].to_bits());
            let p = Placement::doodad(&d, shadows.get(&key).copied());
            let prepared_prop_lights = dependencies(&mut publisher, &p, chain)?;
            if batch_doodads {
                debug_assert!(prepared_prop_lights.is_none());
                publisher.send_doodad(location, p)?;
            } else {
                publisher.send(Prepared::Placement {
                    tile: Some(location),
                    placement: p,
                    prepared_prop_lights,
                })?;
            }
        }
        publisher.flush_doodads()?;
        for w in tile.wmos {
            let p = Placement::wmo(&w);
            let prepared_prop_lights = dependencies(&mut publisher, &p, chain)?;
            publisher.send(Prepared::Placement {
                tile: Some(location),
                placement: p,
                prepared_prop_lights,
            })?;
        }
        publisher.send(Prepared::TileComplete(location))?;
    }
    publisher.send(Prepared::Finish(layers))?;
    #[cfg(any(test, feature = "test-support", feature = "rdg-profile"))]
    if let Some((totals, started)) = publisher.send_profile.zip(profile_started) {
        // Time inside send includes synchronization and scheduling; it excludes
        // decoding and upload preparation performed before creating a message.
        eprintln!(
            "MENILLA_SOURCE_PUBLICATION {}",
            serde_json::json!({
                "map": options.map,
                "tile_count": tile_count,
                "global_wmo": global_placement,
                "batched_doodads": batch_doodads,
                "prepare_resources_ms": started.elapsed().as_secs_f64() * 1000.,
                "sender_ms_by_kind": totals,
            })
        );
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn prepare_model(
    publisher: &mut SourcePublisher<'_>,
    chain: &mut Chain,
    assets: &myth::assets::AssetServer,
    lights: &Arc<menilla_assets::source_light_gpu::SourceLightBindings>,
    origin: Vec3,
    path: &str,
    models: &mut BTreeSet<String>,
    wmos: &mut BTreeMap<String, Arc<menilla_assets::scene::PreparedWmo>>,
) -> Result<()> {
    let key = path.to_ascii_lowercase();
    if !models.insert(key.clone()) {
        return Ok(());
    }
    ensure!(!publisher.cancel.load(Ordering::Relaxed), "source demand canceled");
    // A new dependency never overtakes a ready descriptor or strands a batch
    // behind its potentially slow decode.
    publisher.flush_doodads()?;
    let prepared = if key.ends_with(".wmo") {
        menilla_assets::scene::PreparedWmo::read_permissive(chain, path)
            .map(Arc::new)
            .and_then(|wmo| {
                let model = menilla_assets::publish_prepared_wmo(
                    chain,
                    &wmo,
                    assets,
                    Some(lights.clone()),
                    true,
                )?;
                wmos.insert(key.clone(), wmo.clone());
                Ok((model, Some(wmo)))
            })
    } else {
        menilla_assets::load_doodad_model_with_lighting(
            chain,
            path,
            assets,
            &[],
            Some(lights.clone()),
        )
        .map(|model| (model, None))
    };
    let message = match prepared.with_context(|| format!("loading model {path}")) {
        Ok((model, wmo)) => {
            model.set_source_origin(assets, origin);
            let ancillary = (|| -> Result<_> {
                let effects = effects::PreparedModelEffects::read_published(chain, &model)?;
                let light = benilla_formats::m2_file_name(&model.path)
                    .map(|path| {
                        chain
                            .read(&path)
                            .map(|bytes| Arc::new(model.source_light_input(&bytes)))
                    })
                    .transpose()?;
                Ok((effects, light))
            })();
            match ancillary {
                Ok((effects, light)) => Prepared::Model {
                    key,
                    model,
                    wmo,
                    effects,
                    light,
                },
                Err(error) => Prepared::FailedModel {
                    key,
                    error: format!("{error:#}"),
                },
            }
        }
        Err(error) => Prepared::FailedModel {
            key,
            error: format!("{error:#}"),
        },
    };
    publisher.send(message)
}

#[cfg(test)]
#[path = "loading/tests.rs"]
mod tests;
