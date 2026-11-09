//! Live requests reuse initial source preparation and its placement publisher.
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct StreamStats {
    pub generation: u64,
    pub source_steps: BTreeMap<&'static str, PublicationStepTotals>,
    pub stream_steps: BTreeMap<&'static str, PublicationStepTotals>,
}

struct PreparedResidency {
    generation: u64,
    source: Arc<menilla_assets::environment_data::RegionEnvironment>,
    rooms: Option<interior::PreparedRoomRebuild>,
    collision: Option<presentation::actors::PreparedStaticCollision>,
    atmosphere: Option<atmosphere::ResidencyAssets>,
}
struct TileRelease {
    location: (u32, u32),
    tile: TileResident,
    objects: VecDeque<(bool, u32)>,
}
/// Source-authored model subtrees are release steps. Splitting individual rig
/// nodes repeats the scene/behavior scans and exposes half-removed live rigs.
struct RootRelease {
    roots: VecDeque<(NodeHandle, &'static str)>,
}
struct RetiredResources {
    _model: Option<ModelEntry>,
    _wmo: Option<Arc<menilla_assets::scene::PreparedWmo>>,
}
/// CPU publications already detached from every scene. Keep resource-store
/// destructor walks off the window owner without an unbounded retirement list.
struct RetirementQueue {
    sender: Option<SyncSender<RetiredResources>>,
    pending: Option<RetiredResources>,
    final_pending: Arc<parking_lot::Mutex<Option<RetiredResources>>>,
}
impl RetirementQueue {
    fn start() -> Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(2);
        let final_pending = Arc::new(parking_lot::Mutex::new(None));
        let final_worker = final_pending.clone();
        std::thread::Builder::new()
            .name("menilla-source-retire".into())
            .spawn(move || {
                for resources in receiver {
                    drop(resources);
                }
                let last = final_worker.lock().take();
                drop(last);
            })?;
        Ok(Self {
            sender: Some(sender),
            pending: None,
            final_pending,
        })
    }
    fn flush(&mut self) -> Result<bool> {
        if let Some(resources) = self.pending.take() {
            match self.sender.as_ref().unwrap().try_send(resources) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(resources)) => {
                    self.pending = Some(resources);
                    return Ok(false);
                }
                Err(mpsc::TrySendError::Disconnected(resources)) => {
                    self.pending = Some(resources);
                    anyhow::bail!("source resource retirement worker ended");
                }
            }
        }
        Ok(true)
    }
    fn push(&mut self, resources: RetiredResources) -> Result<()> {
        ensure!(
            self.pending.is_none(),
            "source resource retirement overflow"
        );
        match self.sender.as_ref().unwrap().try_send(resources) {
            Ok(()) => Ok(()),
            Err(mpsc::TrySendError::Full(resources)) => {
                self.pending = Some(resources);
                Ok(())
            }
            Err(mpsc::TrySendError::Disconnected(resources)) => {
                self.pending = Some(resources);
                anyhow::bail!("source resource retirement worker ended")
            }
        }
    }
}
impl Drop for RetirementQueue {
    fn drop(&mut self) {
        // The receiver drains its FIFO, then owns the last overflow payload.
        // Never join or issue a potentially blocking send on map destruction.
        *self.final_pending.lock() = self.pending.take();
        self.sender.take();
    }
}
struct SourceWorkerPermit(Arc<AtomicBool>);
impl SourceWorkerPermit {
    fn acquire(busy: &Arc<AtomicBool>) -> Result<Self> {
        ensure!(
            busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok(),
            "source worker already owns this world's preparation permit"
        );
        Ok(Self(busy.clone()))
    }
}
impl Drop for SourceWorkerPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}
impl RootRelease {
    fn terrain(root: NodeHandle) -> Self {
        Self {
            roots: [(root, "terrain_subtree_release")].into(),
        }
    }
    fn placement(wmo: bool, root: NodeHandle, colliders: &[(NodeHandle, String)]) -> Self {
        let mut roots = VecDeque::new();
        if wmo {
            roots.extend(
                colliders
                    .iter()
                    .map(|(node, _)| (*node, "modd_subtree_release")),
            );
        }
        roots.push_back((
            root,
            if wmo {
                "wmo_root_release"
            } else {
                "m2_subtree_release"
            },
        ));
        Self { roots }
    }
    fn advance(&mut self, scene: &mut Scene) -> (bool, &'static str) {
        let Some(&(_, kind)) = self.roots.front() else {
            return (true, "model_subtree_release");
        };
        let limit = if matches!(kind, "modd_subtree_release" | "m2_subtree_release") {
            8
        } else {
            1
        };
        let mut roots = Vec::with_capacity(limit);
        while roots.len() < limit && self.roots.front().is_some_and(|(_, next)| *next == kind) {
            roots.push(self.roots.pop_front().unwrap().0);
        }
        scene.remove_nodes(&roots);
        (self.roots.is_empty(), kind)
    }
}

/// One actual world's current tile demand. Dropping receivers cancels detached
/// CPU owners; no worker can address an Engine, scene node or GPU object.
pub struct ClientWorldStream {
    scene: myth::assets::SceneHandle,
    wanted: BTreeSet<(u32, u32)>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    cpu_busy: Arc<AtomicBool>,
    job: Option<ClientWorldLoad>,
    discard: VecDeque<PlacementBuild>,
    incomplete: BTreeSet<(u32, u32)>,
    cleanup: VecDeque<(u32, u32)>,
    evict: VecDeque<(u32, u32)>,
    evictions_ready: bool,
    releasing: Option<TileRelease>,
    root_release: Option<RootRelease>,
    collect: VecDeque<String>,
    retirement: Option<RetirementQueue>,
    residency: Option<Receiver<Result<PreparedResidency>>>,
    prepared: Option<PreparedResidency>,
    phase: u8,
    dirty: bool,
    progress: LoadProgress,
    stats: StreamStats,
    started: Instant,
}
impl Drop for ClientWorldStream {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl WorldView {
    pub fn stream_load_progress(&self) -> Option<LoadProgress> {
        self.stream_load.as_ref().map(|stream| stream.progress)
    }
    pub fn stream_load_generation(&self) -> u64 {
        self.stream_load
            .as_ref()
            .map_or(0, |stream| stream.generation)
    }
    pub fn stream_load_stats(&self) -> Option<&StreamStats> {
        self.stream_load.as_ref().map(|stream| &stream.stats)
    }
    pub(crate) fn tick_stream_load(&mut self, engine: &mut Engine, focus: [f32; 3]) -> Result<()> {
        let mut stream = self
            .stream_load
            .take()
            .unwrap_or_else(|| ClientWorldStream::new(self));
        let result = stream.tick(engine, self, focus);
        self.stream_load = Some(stream);
        result
    }
}
impl ClientWorldStream {
    fn new(view: &WorldView) -> Self {
        let at = view.client_focus_wow.unwrap_or_else(|| view.camera_wow());
        let wanted: BTreeSet<_> = view.wanted_tiles(at).into_iter().collect();
        let complete = wanted
            .iter()
            .all(|tile| view.tiles.contains_key(tile) || view.failed_tiles.contains(tile));
        Self {
            scene: view.scene_handle,
            wanted,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            cpu_busy: Arc::new(AtomicBool::new(false)),
            job: None,
            discard: VecDeque::new(),
            incomplete: BTreeSet::new(),
            cleanup: VecDeque::new(),
            evict: VecDeque::new(),
            evictions_ready: false,
            releasing: None,
            root_release: None,
            collect: VecDeque::new(),
            retirement: None,
            residency: None,
            prepared: None,
            phase: 0,
            dirty: false,
            progress: LoadProgress {
                complete,
                ..Default::default()
            },
            stats: StreamStats::default(),
            started: Instant::now(),
        }
    }
    fn retarget(&mut self, view: &WorldView, wanted: BTreeSet<(u32, u32)>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation = self.generation.wrapping_add(1);
        // Drop the old result receivers before any future poll. A canceled
        // decode can only release its own CPU publications when its send fails.
        if let Some(mut job) = self.job.take() {
            self.dirty |= !job.touched_tiles.is_empty();
            if let Some((_, _, build)) = job.pending_placement.take() {
                self.discard.push_back(build);
            }
            self.incomplete
                .extend(job.touched_tiles.difference(&job.complete_tiles).copied());
        }
        self.residency = None;
        self.prepared = None;
        self.collect.clear();
        self.phase = 0;
        self.wanted = wanted;
        self.cleanup = view
            .tiles
            .keys()
            .copied()
            .filter(|tile| self.incomplete.contains(tile))
            .collect();
        // Furnish the new tiles before releasing complete old ones, as the
        // synchronous source route does. Straddling placement holders and
        // their ever-visited liquid latches must survive an ordinary crossing.
        self.evict.clear();
        self.evictions_ready = false;
        self.dirty |= !self.cleanup.is_empty()
            || !self.discard.is_empty()
            || self.releasing.is_some()
            || self.root_release.is_some();
        self.started = Instant::now();
        self.progress = LoadProgress::default();
        self.stats = StreamStats {
            generation: self.generation,
            ..Default::default()
        };
    }
    fn tick(&mut self, engine: &mut Engine, view: &mut WorldView, focus: [f32; 3]) -> Result<()> {
        ensure!(
            self.scene == view.scene_handle,
            "stream demand belongs to a different world scene"
        );
        ensure!(
            engine.scene_manager.active_handle() == Some(self.scene),
            "stream publication requires its actual scene"
        );
        let tick = Instant::now();
        let wanted: BTreeSet<_> = view.wanted_tiles(focus).into_iter().collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let obsolete = view.tiles.keys().any(|&tile| !view.keeps_tile(focus, tile));
        if wanted != self.wanted || (self.progress.complete && obsolete) {
            let step = Instant::now();
            self.retarget(view, wanted);
            self.record_step("invalidate", step);
        }
        if self.progress.complete {
            self.collect_unused(view, tick)?;
            return Ok(());
        }
        self.progress.ticks += 1;
        loop {
            if tick.elapsed() >= SPAWN_BUDGET {
                break;
            }
            let step = Instant::now();
            let (worked, kind) = if let Some(release) = &mut self.root_release {
                let scene = engine
                    .scene_manager
                    .active_scene_mut()
                    .context("stream scene missing")?;
                let (complete, kind) = release.advance(scene);
                if complete {
                    self.root_release = None;
                }
                (true, kind)
            } else if let Some(build) = self.discard.pop_front() {
                if build.identity.0 {
                    view.rooms.remove_placement(build.placement_id);
                }
                self.root_release = Some(RootRelease::placement(
                    build.identity.0,
                    build.root,
                    &build.colliders,
                ));
                (true, "canceled_placement")
            } else if self.releasing.is_some() {
                self.release_placement(view)?;
                (true, "placement_release")
            } else if let Some(tile) = self.cleanup.pop_front() {
                self.begin_release(view, tile);
                (true, "canceled_tile_source_release")
            } else if self.job.is_none() {
                let mut locations = self
                    .wanted
                    .iter()
                    .copied()
                    .filter(|tile| {
                        !view.tiles.contains_key(tile) && !view.failed_tiles.contains(tile)
                    })
                    .collect::<Vec<_>>();
                view.prioritize_tiles(focus, &mut locations);
                let obsolete = view.tiles.keys().any(|&tile| !view.keeps_tile(focus, tile));
                if locations.is_empty() && !self.dirty && !obsolete {
                    view.refresh_stats();
                    self.progress.complete = true;
                    (true, "ready")
                } else if self.cpu_busy.load(Ordering::Acquire) {
                    (false, "waiting_for_canceled_worker")
                } else {
                    self.job = Some(ClientWorldLoad::start_stream(
                        view,
                        &engine.assets,
                        locations,
                        &self.cpu_busy,
                    )?);
                    (true, "request")
                }
            } else if !self.job.as_ref().unwrap().progress.complete {
                // This is the same initial-load placement/individual-MODD loop.
                // Do not stack another 4ms loop after it in this source frame.
                let job = self.job.as_mut().unwrap();
                job.tick_budget(engine, view, SPAWN_BUDGET.saturating_sub(tick.elapsed()))?;
                self.progress.ready = job.progress.ready;
                self.progress.total = job.progress.total;
                self.progress.wmo_prop_steps = job.progress.wmo_prop_steps;
                self.stats.source_steps = job.steps.clone();
                if job.progress.max_step_ms > self.progress.max_step_ms {
                    self.progress.max_step_ms = job.progress.max_step_ms;
                    self.progress.max_step_kind = job.progress.max_step_kind;
                }
                break;
            } else if !self.evictions_ready {
                self.evict = view
                    .tiles
                    .keys()
                    .copied()
                    .filter(|&tile| !view.keeps_tile(focus, tile))
                    .collect();
                self.evictions_ready = true;
                (true, "tile_release_plan")
            } else if let Some(tile) = self.evict.pop_front() {
                // A focus chunk can re-enter the keep band without changing
                // wanted membership while this bounded queue is draining.
                if view.keeps_tile(focus, tile) {
                    (true, "tile_release_retained")
                } else {
                    self.begin_release(view, tile);
                    (true, "tile_source_release")
                }
            } else {
                self.environment_step(engine, view)?
            };
            if worked {
                self.record_step(kind, step);
            }
            if !worked || self.progress.complete || tick.elapsed() >= SPAWN_BUDGET {
                break;
            }
        }
        let elapsed = tick.elapsed().as_secs_f64() * 1000.;
        self.progress.max_tick_ms = self.progress.max_tick_ms.max(elapsed);
        self.progress.publication_ms += elapsed;
        self.progress.elapsed_ms = self.started.elapsed().as_secs_f64() * 1000.;
        Ok(())
    }
    fn record_step(&mut self, kind: &'static str, started: Instant) {
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        record_publication_step(&mut self.stats.stream_steps, kind, elapsed);
        if elapsed > self.progress.max_step_ms {
            self.progress.max_step_ms = elapsed;
            self.progress.max_step_kind = kind;
        }
    }
    fn begin_release(&mut self, view: &mut WorldView, location: (u32, u32)) {
        let Some(mut tile) = view.tiles.remove(&location) else {
            return;
        };
        view.rooms.remove_tile(&tile.source);
        view.forget_client_sound_terrain(&tile.source);
        self.root_release = Some(RootRelease::terrain(tile.root));
        let objects = std::mem::take(&mut tile.objects).into();
        self.releasing = Some(TileRelease {
            location,
            tile,
            objects,
        });
        self.dirty = true;
    }
    fn release_placement(&mut self, view: &mut WorldView) -> Result<()> {
        let release = self.releasing.as_mut().unwrap();
        let mut roots = VecDeque::new();
        for _ in 0..8 {
            let Some(&next) = release.objects.front() else {
                break;
            };
            // Keep a WMO's final parent behind all of its own MODD batches.
            if next.0 && !roots.is_empty() {
                break;
            }
            let object = release.objects.pop_front().unwrap();
            if let Some(placement) = view.placements.get_mut(&object) {
                placement.holders -= 1;
                if placement.holders == 0 {
                    roots.extend(
                        RootRelease::placement(object.0, placement.root, &placement.colliders)
                            .roots,
                    );
                    view.placements.remove(&object);
                    if object.0 {
                        view.rooms
                            .remove_placement(PlacementId(u64::from(object.1)));
                        break;
                    }
                }
            }
        }
        if !roots.is_empty() {
            self.root_release = Some(RootRelease { roots });
        } else if release.objects.is_empty() {
            // All nodes have left before the terrain resource lease is freed.
            let released = self.releasing.take().unwrap();
            self.incomplete.remove(&released.location);
            drop(released.tile);
        }
        Ok(())
    }
    fn environment_step(
        &mut self,
        engine: &mut Engine,
        view: &mut WorldView,
    ) -> Result<(bool, &'static str)> {
        match self.phase {
            0 => {
                if self.cpu_busy.load(Ordering::Acquire) {
                    return Ok((false, "waiting_for_source_worker"));
                }
                let (source, hulls) = view.rooms.rebuild_inputs();
                let collision = view.client_static_collision_inputs(engine)?;
                let paths = view.atmosphere.as_ref().map(|a| a.residency_sky_paths());
                let liquid = view
                    .atmosphere
                    .as_ref()
                    .and_then(|a| a.residency_liquid_definition());
                let data = view.options.data.clone();
                let generation = self.generation;
                let cancel = self.cancel.clone();
                let (sender, receiver) = mpsc::sync_channel(1);
                let permit = SourceWorkerPermit::acquire(&self.cpu_busy)?;
                std::thread::Builder::new()
                    .name("menilla-stream-environment".into())
                    .stack_size(8 * 1024 * 1024)
                    .spawn(move || {
                        let _permit = permit;
                        let result = (|| {
                            ensure!(!cancel.load(Ordering::Relaxed), "stream demand canceled");
                            let rooms =
                                interior::PreparedRoomRebuild::prepare(source.clone(), hulls)?;
                            let mut chain = Chain::open(&data)?;
                            let collision = collision.prepare(&mut chain, source.clone())?;
                            let atmosphere = paths
                                .map(|paths| {
                                    atmosphere::ResidencyAssets::read(
                                        &mut chain,
                                        &source,
                                        &paths,
                                        liquid.as_deref().map(Vec::as_slice),
                                    )
                                })
                                .transpose()?;
                            Ok(PreparedResidency {
                                generation,
                                source,
                                rooms: Some(rooms),
                                collision: Some(collision),
                                atmosphere,
                            })
                        })();
                        if !cancel.load(Ordering::Relaxed) {
                            let _ = sender.send(result);
                        }
                    })?;
                self.residency = Some(receiver);
                self.phase = 1;
                Ok((true, "environment_request"))
            }
            1 => {
                let result = match self.residency.as_ref().unwrap().try_recv() {
                    Ok(result) => result?,
                    Err(TryRecvError::Empty) => return Ok((false, "waiting")),
                    Err(TryRecvError::Disconnected) => {
                        anyhow::bail!("stream environment worker ended before completion")
                    }
                };
                self.residency = None;
                ensure!(
                    result.generation == self.generation,
                    "stale stream environment generation"
                );
                self.prepared = Some(result);
                self.phase = 2;
                Ok((true, "environment_ready"))
            }
            2 => {
                if !view
                    .rooms
                    .publish_rebuild(self.prepared.as_mut().unwrap().rooms.take().unwrap())
                {
                    self.prepared = None;
                    self.phase = 0;
                    return Ok((true, "environment_invalidated"));
                }
                if !view.publish_client_static_collision(
                    self.prepared.as_mut().unwrap().collision.take().unwrap(),
                ) {
                    self.prepared = None;
                    self.phase = 0;
                    return Ok((true, "collision_invalidated"));
                }
                view.effects.set_ground(view.rooms.ground_callback());
                self.phase = 3;
                Ok((true, "rooms_publication"))
            }
            3 => {
                let prepared = self.prepared.as_mut().unwrap();
                if !Arc::ptr_eq(&view.rooms.source_snapshot(), &prepared.source) {
                    self.prepared = None;
                    self.phase = 0;
                    return Ok((true, "environment_invalidated"));
                }
                if let Some(atmosphere) = &mut view.atmosphere {
                    if let Some(data) = prepared.atmosphere.take() {
                        atmosphere.publish_residency(
                            engine,
                            &prepared.source,
                            view.origin,
                            view.lights.bindings(),
                            data,
                        )?;
                    }
                }
                self.phase = 4;
                Ok((true, "liquid_publication"))
            }
            4 => {
                view.publish_light(engine, 0.)?;
                self.collect = view
                    .models
                    .keys()
                    .chain(view.wmo_sources.keys())
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                self.phase = 5;
                Ok((true, "first_light"))
            }
            5 => {
                view.refresh_stats();
                self.progress.complete = true;
                self.dirty = false;
                self.prepared = None;
                self.job = None;
                Ok((true, "ready"))
            }
            _ => unreachable!(),
        }
    }
    fn model_used(view: &WorldView, key: &str) -> bool {
        view.actor_key == key
            || view
                .placements
                .values()
                .any(|placement| placement.model_keys.iter().any(|model| model == key))
            || view.client_actors.owns_model(key)
    }
    fn collect_unused(&mut self, view: &mut WorldView, tick: Instant) -> Result<()> {
        if self.collect.is_empty()
            && self
                .retirement
                .as_ref()
                .is_none_or(|queue| queue.pending.is_none())
        {
            return Ok(());
        }
        if self.retirement.is_none() {
            self.retirement = Some(RetirementQueue::start()?);
        }
        let mut changed = false;
        while tick.elapsed() < SPAWN_BUDGET {
            if !self.retirement.as_mut().unwrap().flush()? {
                break;
            }
            let Some(key) = self.collect.pop_front() else {
                break;
            };
            let step = Instant::now();
            // A live actor can acquire the old source while retirement spans
            // frames. Recheck current owners before detaching either lease.
            if Self::model_used(view, &key) {
                continue;
            }
            let model = view.models.remove(&key);
            let wmo = view.wmo_sources.remove(&key);
            if model.is_some() || wmo.is_some() {
                changed = true;
                self.retirement.as_mut().unwrap().push(RetiredResources {
                    _model: model,
                    _wmo: wmo,
                })?;
            }
            self.record_step("model_retirement_handoff", step);
        }
        if changed {
            let step = Instant::now();
            view.refresh_stats();
            self.record_step("retirement_stats", step);
        }
        Ok(())
    }
}
impl ClientWorldLoad {
    fn start_stream(
        view: &mut WorldView,
        assets: &myth::assets::AssetServer,
        locations: Vec<(u32, u32)>,
        busy: &Arc<AtomicBool>,
    ) -> Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(2);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let options = view.options.clone();
        let assets = assets.clone();
        let lights = view.lights.bindings();
        let origin = view.origin;
        let models = view
            .models
            .keys()
            .chain(view.model_failures.keys())
            .cloned()
            .collect();
        let wmos = view.wmo_sources.clone();
        let layers = std::mem::take(&mut view.layer_cache);
        let permit = SourceWorkerPermit::acquire(busy)?;
        std::thread::Builder::new()
            .name("menilla-stream-source".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let _permit = permit;
                let result = (|| {
                    let mut chain = Chain::open(&options.data)?;
                    let mut tiles = Vec::new();
                    for location in locations {
                        ensure!(
                            !worker_cancel.load(Ordering::Relaxed),
                            "stream demand canceled"
                        );
                        let tile = benilla_formats::load_tile_mesh(
                            &mut chain,
                            &options.map,
                            location.0,
                            location.1,
                        );
                        tiles.push((location, tile));
                    }
                    prepare_resources(
                        &sender,
                        &worker_cancel,
                        &options,
                        &assets,
                        &lights,
                        origin,
                        &mut chain,
                        tiles,
                        None,
                        models,
                        wmos,
                        layers,
                    )
                })();
                if let Err(error) = result {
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
            rooms: None,
            atmosphere: None,
            started: Instant::now(),
            streaming: true,
            touched_tiles: BTreeSet::new(),
            complete_tiles: BTreeSet::new(),
            steps: BTreeMap::new(),
        })
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
