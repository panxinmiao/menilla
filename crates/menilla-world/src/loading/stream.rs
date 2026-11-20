//! Live requests reuse initial source preparation and its placement publisher.
use super::*;
#[cfg(feature = "frame_timeline")]
use myth::frame_timeline::{self, FrameKeys};
use std::collections::VecDeque;

// One forest removal also walks the scene's root and behavior registries.
// Coalesce small placement subtrees so a busy tile retirement does fewer
// full walks. Terrain and WMO parents keep their individual boundaries.
const PLACEMENT_RELEASE_BATCH: usize = 32;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct StreamStats {
    pub generation: u64,
    pub source_steps: BTreeMap<&'static str, PublicationStepTotals>,
    pub stream_steps: BTreeMap<&'static str, PublicationStepTotals>,
}

// A canceled worker can finish after the main thread has changed its demand.
#[cfg(feature = "frame_timeline")]
#[derive(Copy, Clone)]
struct StreamTrace {
    scene: Option<u32>,
    generation: u64,
}

#[cfg(feature = "frame_timeline")]
impl StreamTrace {
    fn new(engine: &Engine, generation: u64) -> Self {
        Self {
            scene: if frame_timeline::enabled() {
                engine.scene_manager.active_scene().map(|scene| scene.id())
            } else {
                None
            },
            generation,
        }
    }

    #[inline]
    fn mark(self, event: &'static str, kind: &'static str) {
        if self.scene.is_some() {
            frame_timeline::mark(
                FrameKeys {
                    scene: self.scene,
                    ..Default::default()
                },
                event,
                format_args!("{}:{}", self.generation, kind),
            );
        }
    }
}

struct PreparedResidency {
    generation: u64,
    source: Arc<menilla_assets::environment_data::RegionEnvironment>,
    rooms: Option<interior::PreparedRoomRebuild>,
    collision: Option<presentation::actors::PreparedStaticCollision>,
    atmosphere: Option<atmosphere::ResidencyAssets>,
    #[cfg(feature = "ui")]
    minimap: Option<ui::minimap::interior::PreparedInterior>,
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
/// Detached immutable CPU query data. Per-entity caches/catalogs stay on their owner thread.
pub struct RetiredBodyQueryData {
    pub geometry: Arc<menilla_movement::BodyGeometry>,
    pub body: Arc<menilla_movement::BodyWorld>,
    pub ground: Option<Arc<menilla_assets::source_wmo_portal::SourceGroundQuery>>,
}
/// Observed branch only. It never changes queue admission or ownership policy.
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum QueryRetirementDisposition {
    Queued,
    QueuedUrgent,
    InlineUrgentFull,
    InlinePending,
    InlineFull,
    InlineDisconnected,
    NoWorker,
    NoStream,
    Empty,
}
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
pub type QueryRetirementResult = QueryRetirementDisposition;
#[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
pub type QueryRetirementResult = ();

macro_rules! query_disposition {
    ($variant:ident) => {{
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            QueryRetirementDisposition::$variant
        }
        #[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
        {
            ()
        }
    }};
}

#[derive(Default)]
struct RetiredResources {
    _model: Option<ModelEntry>,
    _wmo: Option<Arc<menilla_assets::scene::PreparedWmo>>,
    _query_bodies: Vec<RetiredBodyQueryData>,
    _collision_overlay: Option<presentation::actors::PreparedStaticOverlay>,
    _query_camera: Option<crate::runtime::camera::collision::CollisionWorld>,
    #[cfg(test)]
    _drop_probe: Option<retirement_query_tests::DropProbe>,
}
impl RetiredResources {
    fn camera_query_lease(query: Arc<crate::runtime::camera::collision::CollisionWorld>) -> Self {
        Self {
            _query_camera: Some(crate::runtime::camera::collision::CollisionWorld::with_prepared_dynamic(query, [])),
            ..Default::default()
        }
    }
}
/// CPU publications already detached from every scene. Keep resource-store
/// destructor walks off the window owner without an unbounded retirement list.
#[derive(Default)]
struct RetirementTail {
    urgent_query: Option<RetiredResources>,
    final_asset: Option<RetiredResources>,
}
struct RetirementQueue {
    sender: Option<SyncSender<RetiredResources>>,
    pending: Option<RetiredResources>,
    tail: Arc<parking_lot::Mutex<RetirementTail>>,
}
impl RetirementQueue {
    fn dispose_query(&self, resources: RetiredResources) -> QueryRetirementResult {
        // Query disposal may bypass asset pending, without changing asset-to-asset FIFO.
        let Some(sender) = self.sender.as_ref() else {
            drop(resources);
            return query_disposition!(NoWorker);
        };
        match sender.try_send(resources) {
            Ok(()) => query_disposition!(Queued),
            Err(mpsc::TrySendError::Full(resources)) => self.queue_urgent(sender, resources),
            Err(mpsc::TrySendError::Disconnected(resources)) => {
                drop(resources);
                query_disposition!(InlineDisconnected)
            }
        }
    }
    fn queue_urgent(
        &self,
        sender: &SyncSender<RetiredResources>,
        resources: RetiredResources,
    ) -> QueryRetirementResult {
        let overflow = {
            let mut tail = self.tail.lock();
            if tail.urgent_query.is_some() {
                Some(resources)
            } else {
                tail.urgent_query = Some(resources);
                None
            }
        };
        if let Some(resources) = overflow {
            // Keep the original synchronous fallback at this finite boundary.
            drop(resources);
            return query_disposition!(InlineUrgentFull);
        }
        // The receiver may have drained between Full and filling the priority slot.
        // A zero-payload wake prevents an urgent query waiting on an empty FIFO.
        match sender.try_send(RetiredResources::default()) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => query_disposition!(QueuedUrgent),
            Err(mpsc::TrySendError::Disconnected(_)) => {
                let abandoned = { self.tail.lock().urgent_query.take() };
                if let Some(resources) = abandoned {
                    drop(resources);
                    query_disposition!(InlineDisconnected)
                } else {
                    // The worker already took ownership before receiver loss.
                    query_disposition!(QueuedUrgent)
                }
            }
        }
    }
    fn start() -> Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(2);
        let tail = Arc::new(parking_lot::Mutex::new(RetirementTail::default()));
        let worker_tail = tail.clone();
        std::thread::Builder::new()
            .name("menilla-source-retire".into())
            .spawn(move || {
                loop {
                    let urgent = { worker_tail.lock().urgent_query.take() };
                    if let Some(resources) = urgent {
                        drop(resources);
                    }
                    // One urgent, then one FIFO: urgent refills cannot starve assets.
                    match receiver.recv() {
                        Ok(resources) => drop(resources),
                        Err(_) => break,
                    }
                }
                let urgent = { worker_tail.lock().urgent_query.take() };
                drop(urgent);
                let final_asset = { worker_tail.lock().final_asset.take() };
                drop(final_asset);
            })?;
        Ok(Self {
            sender: Some(sender),
            pending: None,
            tail,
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
        // The receiver drains FIFO/urgent work, then owns the final asset pending.
        // Never join or issue a potentially blocking send on map destruction.
        self.tail.lock().final_asset = self.pending.take();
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
            PLACEMENT_RELEASE_BATCH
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
    /// Best-effort disposal through this world's existing resource-retirement worker.
    /// No worker, full queue or disconnected receiver preserves synchronous disposal.
    pub fn retire_body_query_data(
        &mut self,
        queries: Vec<RetiredBodyQueryData>,
    ) -> QueryRetirementResult {
        if !queries.is_empty() {
            self.retire_query_resources(RetiredResources {
                _query_bodies: queries,
                ..Default::default()
            })
        } else {
            query_disposition!(Empty)
        }
    }
    /// Preserve every stale overlay owner until the existing retirement lane
    /// disposes it. Queue failure keeps the established synchronous fallback.
    pub(crate) fn retire_prepared_collision_overlay(
        &mut self,
        overlay: presentation::actors::PreparedStaticOverlay,
    ) -> QueryRetirementResult {
        self.retire_query_resources(RetiredResources {
            _collision_overlay: Some(overlay),
            ..Default::default()
        })
    }
    /// Move only an already detached immutable Arc through the existing lane.
    /// The empty prepared overlay retains the exact allocation without cloning geometry.
    pub fn retire_camera_query_lease(
        &mut self,
        query: Arc<crate::runtime::camera::collision::CollisionWorld>,
    ) -> QueryRetirementResult {
        self.retire_query_resources(RetiredResources::camera_query_lease(query))
    }
    pub fn retire_camera_query_data(
        &mut self,
        query: crate::runtime::camera::collision::CollisionWorld,
    ) {
        self.retire_query_resources(RetiredResources {
            _query_camera: Some(query),
            ..Default::default()
        });
    }
    fn retire_query_resources(&mut self, resources: RetiredResources) -> QueryRetirementResult {
        // This optional handoff never starts a worker or changes readiness.
        if let Some(stream) = self.stream_load.as_mut() {
            if let Some(queue) = stream.retirement.as_mut() {
                return queue.dispose_query(resources);
            }
            drop(resources);
            query_disposition!(NoWorker)
        } else {
            drop(resources);
            query_disposition!(NoStream)
        }
    }
    pub fn stream_load_progress(&self) -> Option<LoadProgress> {
        self.stream_load.as_ref().map(|stream| stream.progress)
    }
    pub fn stream_load_generation(&self) -> u64 {
        self.stream_load
            .as_ref()
            .map_or(0, |stream| stream.generation)
    }
    /// The room worker still depends on the walking hulls it captured.
    pub fn stream_environment_preparing(&self) -> bool {
        self.stream_load
            .as_ref()
            .is_some_and(|stream| matches!(stream.phase, 1 | 2))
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
            // Create the same one retirement worker at stream initialization,
            // before a later hot query exchange. Failure remains best-effort;
            // original asset collection retains its existing retry/error path.
            retirement: RetirementQueue::start().ok(),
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
        #[cfg(feature = "frame_timeline")]
        let trace = StreamTrace::new(engine, self.generation);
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
                        #[cfg(feature = "frame_timeline")]
                        trace,
                    )?);
                    (true, "request")
                }
            } else if !self.job.as_ref().unwrap().progress.complete {
                // This is the same initial-load placement/individual-MODD loop.
                // Do not stack another 4ms loop after it in this source frame.
                let job = self.job.as_mut().unwrap();
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_publish_begin", "source");
                let result =
                    job.tick_budget(engine, view, SPAWN_BUDGET.saturating_sub(tick.elapsed()));
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_publish_end", "source");
                result?;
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
                self.environment_step(
                    engine,
                    view,
                    #[cfg(feature = "frame_timeline")]
                    trace,
                )?
            };
            if worked {
                self.record_step(kind, step);
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_step_completed", kind);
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
        for _ in 0..PLACEMENT_RELEASE_BATCH {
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
        #[cfg(feature = "frame_timeline")] trace: StreamTrace,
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
                let assets = engine.assets.clone();
                let origin = view.origin;
                let lights = view.lights.bindings();
                let generation = self.generation;
                #[cfg(feature = "ui")]
                let origin_wow = view.origin_wow();
                let cancel = self.cancel.clone();
                let (sender, receiver) = mpsc::sync_channel(1);
                let permit = SourceWorkerPermit::acquire(&self.cpu_busy)?;
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_requested", "environment");
                std::thread::Builder::new()
                    .name("menilla-stream-environment".into())
                    .stack_size(8 * 1024 * 1024)
                    .spawn(move || {
                        let _permit = permit;
                        #[cfg(feature = "frame_timeline")]
                        trace.mark("stream_worker_begin", "environment");
                        let result = (|| {
                            ensure!(!cancel.load(Ordering::Relaxed), "stream demand canceled");
                            let rooms =
                                interior::PreparedRoomRebuild::prepare(source.clone(), hulls)?;
                            let mut chain = Chain::open(&data)?;
                            let collision = collision.prepare(&mut chain, source.clone())?;
                            #[cfg(feature = "ui")]
                            let minimap =
                                ui::minimap::interior::PreparedInterior::from_environment(
                                    &source, origin_wow,
                                )?;
                            let atmosphere = paths
                                .map(|paths| {
                                    let mut prepared = atmosphere::ResidencyAssets::read(
                                        &mut chain, &source, &paths,
                                        liquid.as_deref().map(Vec::as_slice),
                                    )?;
                                    prepared.prepare_liquids(&assets, &source, origin, lights)?;
                                    Ok::<_, anyhow::Error>(prepared)
                                })
                                .transpose()?;
                            Ok(PreparedResidency {
                                generation,
                                source,
                                rooms: Some(rooms),
                                collision: Some(collision),
                                atmosphere,
                                #[cfg(feature = "ui")]
                                minimap: Some(minimap),
                            })
                        })();
                        if !cancel.load(Ordering::Relaxed) {
                            let _ = sender.send(result);
                        }
                        #[cfg(feature = "frame_timeline")]
                        trace.mark("stream_worker_end", "environment");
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
                #[cfg(feature = "ui")]
                {
                    let prepared = self.prepared.as_mut().unwrap();
                    view.client_minimap_environment = Some((
                        view.client_static_collision_revision(),
                        prepared.source.clone(),
                        prepared.minimap.take().unwrap(),
                    ));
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
                        #[cfg(feature = "scene-profile")]
                        let mut liquid_profile = [None; 4];
                        if let Some(environment) = view.rooms.prepared().filter(|environment| {
                            std::ptr::eq(environment.source(), prepared.source.as_ref())
                        }) {
                            atmosphere.publish_prepared_residency(
                                engine, environment, view.origin, view.lights.bindings(), data,
                                #[cfg(feature = "scene-profile")] Some(&mut liquid_profile),
                            )?;
                        } else {
                            // Partial/legacy room state keeps the existing complete raw
                            // validation path; never pair unrelated raw input with a proof.
                            atmosphere.publish_residency(
                                engine, &prepared.source, view.origin, view.lights.bindings(), data,
                                #[cfg(feature = "scene-profile")] Some(&mut liquid_profile),
                            )?;
                        }
                        #[cfg(feature = "scene-profile")]
                        for (name, elapsed) in [
                            "liquid/environment_validation", "liquid/frames_validation",
                            "liquid/new_publication", "liquid/old_despawn",
                        ].into_iter().zip(liquid_profile) {
                            if let Some(elapsed) = elapsed {
                                record_publication_step(&mut self.stats.stream_steps, name,
                                    elapsed.as_secs_f64() * 1000.);
                            }
                        }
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
                    ..Default::default()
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
        #[cfg(feature = "frame_timeline")] trace: StreamTrace,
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
        let shared_source = view.rooms.shared_source_snapshot();
        let permit = SourceWorkerPermit::acquire(busy)?;
        #[cfg(feature = "frame_timeline")]
        trace.mark("stream_requested", "source");
        std::thread::Builder::new()
            .name("menilla-stream-source".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let _permit = permit;
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_worker_begin", "source");
                let result = (|| {
                    // Even an empty-locations eviction job must detach before
                    // Plan/Finish allow its normal tile_source_release stage.
                    // This reuses this worker and its bounded FIFO/cancel token.
                    if let Some(base) = shared_source {
                        ensure!(
                            !worker_cancel.load(Ordering::Relaxed),
                            "stream demand canceled"
                        );
                        send(
                            &sender,
                            &worker_cancel,
                            Prepared::OwnedSource(interior::OwnedRoomSource::prepare(base)),
                        )?;
                    }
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
                        false,
                    )
                })();
                if let Err(error) = result {
                    let _ = sender.send(Err(error));
                }
                #[cfg(feature = "frame_timeline")]
                trace.mark("stream_worker_end", "source");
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
#[cfg(test)]
mod retirement_query_tests {
    use super::*;
    use crate::runtime::camera::collision::CollisionWorld;
    use menilla_assets::source_wmo_portal::SourceGroundQuery;
    use menilla_movement::{BodyGeometry, BodyWorld};
    use std::sync::Weak;

    struct Pins {
        geometry: Weak<BodyGeometry>,
        body: Weak<BodyWorld>,
        ground: Weak<SourceGroundQuery>,
        camera: Weak<CollisionWorld>,
    }
    impl Pins {
        fn live(&self) -> bool {
            self.geometry.upgrade().is_some()
                && self.body.upgrade().is_some()
                && self.ground.upgrade().is_some()
                && self.camera.upgrade().is_some()
        }
        fn released(&self) -> bool {
            self.geometry.upgrade().is_none()
                && self.body.upgrade().is_none()
                && self.ground.upgrade().is_none()
                && self.camera.upgrade().is_none()
        }
    }
    fn resources(tag: f32) -> (RetiredResources, Pins) {
        let mut geometry = BodyGeometry::flat_floor(4.);
        geometry.world_origin_wow[0] = tag;
        let geometry = Arc::new(geometry);
        let body = Arc::new(BodyWorld::new(&geometry).unwrap());
        let ground = Arc::new(SourceGroundQuery::new(Arc::default()));
        let camera = Arc::new(
            CollisionWorld::new(
                vec![[
                    Vec3::new(-4., 0., -4.),
                    Vec3::new(4., 0., 4.),
                    Vec3::new(4., 0., -4.),
                ]],
                vec![],
                vec![],
            )
            .unwrap(),
        );
        let pins = Pins {
            geometry: Arc::downgrade(&geometry),
            body: Arc::downgrade(&body),
            ground: Arc::downgrade(&ground),
            camera: Arc::downgrade(&camera),
        };
        (
            RetiredResources {
                _query_bodies: vec![RetiredBodyQueryData {
                    geometry,
                    body,
                    ground: Some(ground),
                }],
                _query_camera: Some(CollisionWorld::with_dynamic(camera, &[], &[]).unwrap()),
                ..Default::default()
            },
            pins,
        )
    }
    fn queue() -> (RetirementQueue, Receiver<RetiredResources>) {
        let (sender, receiver) = mpsc::sync_channel(2);
        (
            RetirementQueue {
                sender: Some(sender),
                pending: None,
                tail: Arc::new(parking_lot::Mutex::new(RetirementTail::default())),
            },
            receiver,
        )
    }

    #[test]
    fn retired_queries_keep_shared_leases_until_receiver_disposes_pure_cpu_data() {
        let (queue, receiver) = queue();
        let (data, pins) = resources(1.);
        let _outcome = queue.dispose_query(data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::Queued);
        assert!(
            pins.live(),
            "the real immutable query data stays leased in the FIFO"
        );
        let transferred = receiver.try_recv().unwrap();
        // This also proves the complete payload is Send, including the camera's
        // Arc base and actual Parry geometry. No Rc/query shell enters the thread.
        std::thread::spawn(move || drop(transferred))
            .join()
            .unwrap();
        assert!(pins.released());
    }

    #[test]
    fn retired_pick_world_lease_releases_the_last_arc_on_the_existing_worker() {
        let owner_thread = std::thread::current().id();
        let mut queue = RetirementQueue::start().unwrap();
        let (events, received) = mpsc::channel();
        let (entered, waiting) = mpsc::channel();
        let gate = Arc::new(ReleaseGate::default());
        let _release_on_failure = ReleaseOnDrop(gate.clone());
        let (blocking, _pins) = watched(0, &events, Some(gate.clone()), Some(entered), None);
        queue.push(blocking).unwrap();
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let camera = Arc::new(CollisionWorld::new(vec![[
            Vec3::new(-4., 0., -4.), Vec3::new(4., 0., 4.), Vec3::new(4., 0., -4.),
        ]], vec![], vec![]).unwrap());
        let camera_weak = Arc::downgrade(&camera);
        let mut resources = RetiredResources::camera_query_lease(camera);
        resources._drop_probe = Some(DropProbe {
            tag: 1, events: events.clone(), entered: None, gate: None,
            check_unlocked: Some(queue.tail.clone()),
        });
        let _outcome = queue.dispose_query(resources);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::Queued);
        assert_eq!(camera_weak.strong_count(), 1, "the FIFO owns the sole real world lease");
        gate.release();
        let first = received.recv_timeout(Duration::from_secs(3)).unwrap();
        let retired = received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!((first.tag, retired.tag), (0, 1));
        assert_eq!(first.thread, retired.thread);
        assert_ne!(retired.thread, owner_thread);
        assert!(camera_weak.upgrade().is_none(), "event follows actual CollisionWorld/mesh release");
        drop(queue);
    }

    #[test]
    fn retired_query_priority_slot_is_bounded_and_disconnected_still_falls_back() {
        let (mut queue, receiver) = queue();
        queue.push(Default::default()).unwrap();
        queue.push(Default::default()).unwrap();
        let (data, pins) = resources(2.);
        let _outcome = queue.dispose_query(data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        assert!(pins.live());
        let (extra, extra_pins) = resources(3.);
        let _outcome = queue.dispose_query(extra);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::InlineUrgentFull);
        assert!(extra_pins.released());
        let urgent = { queue.tail.lock().urgent_query.take() };
        drop(urgent);
        assert!(pins.released());
        drop(receiver.try_recv().unwrap());
        drop(receiver.try_recv().unwrap());
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
        drop(receiver);
        let (data, pins) = resources(4.);
        let _outcome = queue.dispose_query(data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::InlineDisconnected);
        assert!(pins.released());
        queue.sender.take();
        let (data, pins) = resources(5.);
        let _outcome = queue.dispose_query(data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::NoWorker);
        assert!(pins.released());
    }

    #[test]
    fn retired_query_priority_preserves_asset_pending_fifo() {
        let (mut queue, receiver) = queue();
        let (first, first_pins) = resources(1.);
        let (second, second_pins) = resources(2.);
        let (pending, pending_pins) = resources(3.);
        queue.push(first).unwrap();
        queue.push(second).unwrap();
        queue.push(pending).unwrap();
        let (query, query_pins) = resources(4.);
        let _outcome = queue.dispose_query(query);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        assert!(query_pins.live() && pending_pins.live());
        let first = receiver.try_recv().unwrap();
        assert_eq!(first._query_bodies[0].geometry.world_origin_wow[0], 1.);
        assert!(queue.flush().unwrap());
        let second = receiver.try_recv().unwrap();
        let pending = receiver.try_recv().unwrap();
        assert_eq!(second._query_bodies[0].geometry.world_origin_wow[0], 2.);
        assert_eq!(pending._query_bodies[0].geometry.world_origin_wow[0], 3.);
        let urgent = { queue.tail.lock().urgent_query.take() };
        drop((first, second, pending, urgent));
        assert!(
            first_pins.released()
                && second_pins.released()
                && pending_pins.released()
                && query_pins.released()
        );
    }

    #[test]
    fn urgent_full_to_disconnected_race_keeps_no_abandoned_payload() {
        let (queue, receiver) = queue();
        drop(receiver);
        let (data, pins) = resources(1.);
        // Model receiver loss after the initial Full result, before the wake.
        let _outcome = queue.queue_urgent(queue.sender.as_ref().unwrap(), data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::InlineDisconnected);
        assert!(pins.released());
        assert!(queue.tail.lock().urgent_query.is_none());
    }

    #[test]
    fn urgent_full_to_empty_fifo_wake_releases_real_queries_on_real_worker() {
        let owner_thread = std::thread::current().id();
        let queue = RetirementQueue::start().unwrap();
        let (events, received) = mpsc::channel();
        let (data, pins) = watched(1, &events, None, None, Some(queue.tail.clone()));
        // Call the Full-path helper with the FIFO already empty, modelling its
        // concurrent drain between the original Full result and urgent publish.
        let _outcome = queue.queue_urgent(queue.sender.as_ref().unwrap(), data);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        let event = received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(event.tag, 1);
        assert_ne!(event.thread, owner_thread);
        assert!(pins.released());
        drop(queue);
    }

    struct DropEvent {
        tag: u32,
        thread: std::thread::ThreadId,
    }
    #[derive(Default)]
    struct ReleaseGate {
        open: std::sync::Mutex<bool>,
        changed: std::sync::Condvar,
    }
    impl ReleaseGate {
        fn wait(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.changed.wait(open).unwrap();
            }
        }
        fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }
    struct ReleaseOnDrop(Arc<ReleaseGate>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    pub(super) struct DropProbe {
        tag: u32,
        events: mpsc::Sender<DropEvent>,
        entered: Option<mpsc::Sender<()>>,
        gate: Option<Arc<ReleaseGate>>,
        check_unlocked: Option<Arc<parking_lot::Mutex<RetirementTail>>>,
    }
    impl Drop for DropProbe {
        fn drop(&mut self) {
            if let Some(tail) = &self.check_unlocked {
                assert!(
                    tail.try_lock().is_some(),
                    "CPU payload must drop outside tail mutex"
                );
            }
            if let Some(entered) = &self.entered {
                let _ = entered.send(());
            }
            if let Some(gate) = &self.gate {
                gate.wait();
            }
            let _ = self.events.send(DropEvent {
                tag: self.tag,
                thread: std::thread::current().id(),
            });
        }
    }
    fn watched(
        tag: u32,
        events: &mpsc::Sender<DropEvent>,
        gate: Option<Arc<ReleaseGate>>,
        entered: Option<mpsc::Sender<()>>,
        check_unlocked: Option<Arc<parking_lot::Mutex<RetirementTail>>>,
    ) -> (RetiredResources, Pins) {
        let (mut data, pins) = resources(tag as f32);
        // Last field: the event is sent after the actual geometry/body/ground/camera leases drop.
        data._drop_probe = Some(DropProbe {
            tag,
            events: events.clone(),
            gate,
            entered,
            check_unlocked,
        });
        (data, pins)
    }

    #[test]
    fn blocked_real_worker_prioritizes_query_bounds_fallback_and_drop_never_joins() {
        let owner_thread = std::thread::current().id();
        let mut queue = RetirementQueue::start().unwrap();
        let (events, received) = mpsc::channel();
        let (entered, waiting) = mpsc::channel();
        let gate = Arc::new(ReleaseGate::default());
        let _release_on_failure = ReleaseOnDrop(gate.clone());
        let (first, first_pins) = watched(1, &events, Some(gate.clone()), Some(entered), None);
        queue.push(first).unwrap();
        waiting
            .recv_timeout(Duration::from_secs(3))
            .expect("real retire worker reached blocking observer");
        let (second, second_pins) = watched(2, &events, None, None, None);
        let (third, third_pins) = watched(3, &events, None, None, None);
        let (pending, pending_pins) = watched(4, &events, None, None, None);
        queue.push(second).unwrap();
        queue.push(third).unwrap();
        queue.push(pending).unwrap();
        assert!(queue.pending.is_some());
        let (urgent, urgent_pins) = watched(5, &events, None, None, Some(queue.tail.clone()));
        let _outcome = queue.dispose_query(urgent);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        assert!(queue.tail.lock().urgent_query.is_some());
        assert!(
            second_pins.live() && third_pins.live() && pending_pins.live() && urgent_pins.live()
        );
        assert!(matches!(
            queue.sender.as_ref().unwrap().try_send(Default::default()),
            Err(mpsc::TrySendError::Full(_))
        ));
        // 2 FIFO + 1 pending + 1 urgent + the worker's current drop: no second urgent slot.
        let (overflow, overflow_pins) = watched(6, &events, None, None, Some(queue.tail.clone()));
        let _outcome = queue.dispose_query(overflow);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::InlineUrgentFull);
        let fallback = received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!((fallback.tag, fallback.thread), (6, owner_thread));
        assert!(overflow_pins.released());
        let (closed, closed_rx) = mpsc::channel();
        let dropper = std::thread::spawn(move || {
            drop(queue);
            let _ = closed.send(());
        });
        // Worker remains blocked: Drop must transfer pending and return without joining it.
        closed_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("queue Drop must not join blocked worker");
        dropper.join().unwrap();
        gate.release();
        let events = (0..5)
            .map(|_| received.recv_timeout(Duration::from_secs(3)).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            events.iter().map(|event| event.tag).collect::<Vec<_>>(),
            [1, 5, 2, 3, 4]
        );
        let worker_thread = events[0].thread;
        assert_ne!(worker_thread, owner_thread);
        assert!(events.iter().all(|event| event.thread == worker_thread));
        assert!(
            first_pins.released()
                && second_pins.released()
                && third_pins.released()
                && pending_pins.released()
                && urgent_pins.released()
        );
    }

    #[test]
    fn active_urgent_drop_keeps_five_bundle_bound_and_fifo_progress() {
        let owner_thread = std::thread::current().id();
        let mut queue = RetirementQueue::start().unwrap();
        let (events, received) = mpsc::channel();
        let (first_entered, first_waiting) = mpsc::channel();
        let (urgent_entered, urgent_waiting) = mpsc::channel();
        let first_gate = Arc::new(ReleaseGate::default());
        let urgent_gate = Arc::new(ReleaseGate::default());
        let _release_first = ReleaseOnDrop(first_gate.clone());
        let _release_urgent = ReleaseOnDrop(urgent_gate.clone());
        let (first, first_pins) = watched(
            1,
            &events,
            Some(first_gate.clone()),
            Some(first_entered),
            None,
        );
        queue.push(first).unwrap();
        first_waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let (second, second_pins) = watched(2, &events, None, None, None);
        let (third, third_pins) = watched(3, &events, None, None, None);
        let (pending, pending_pins) = watched(4, &events, None, None, None);
        queue.push(second).unwrap();
        queue.push(third).unwrap();
        queue.push(pending).unwrap();
        let (urgent, urgent_pins) = watched(
            5,
            &events,
            Some(urgent_gate.clone()),
            Some(urgent_entered),
            Some(queue.tail.clone()),
        );
        let _outcome = queue.dispose_query(urgent);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        first_gate.release();
        urgent_waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let first_event = received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(first_event.tag, 1);
        let worker_thread = first_event.thread;
        assert_ne!(worker_thread, owner_thread);
        // While urgent 5 is dropping, FIFO still has exactly its two payloads.
        // A worker that dequeued asset 2 before taking urgent would leave a free slot.
        assert!(matches!(
            queue.sender.as_ref().unwrap().try_send(Default::default()),
            Err(mpsc::TrySendError::Full(_))
        ));
        assert!(second_pins.live() && third_pins.live() && pending_pins.live());
        let (next_urgent, next_pins) = watched(6, &events, None, None, Some(queue.tail.clone()));
        let _outcome = queue.dispose_query(next_urgent);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::QueuedUrgent);
        assert!(next_pins.live() && queue.tail.lock().urgent_query.is_some());
        // 2 FIFO + 1 pending + 1 urgent 6 + only active drop 5 = five bundles.
        let (overflow, overflow_pins) = watched(7, &events, None, None, Some(queue.tail.clone()));
        let _outcome = queue.dispose_query(overflow);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        assert_eq!(_outcome, QueryRetirementDisposition::InlineUrgentFull);
        let fallback = received.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!((fallback.tag, fallback.thread), (7, owner_thread));
        assert!(overflow_pins.released());
        let (closed, closed_rx) = mpsc::channel();
        let dropper = std::thread::spawn(move || {
            drop(queue);
            let _ = closed.send(());
        });
        closed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        dropper.join().unwrap();
        urgent_gate.release();
        let events = (0..5)
            .map(|_| received.recv_timeout(Duration::from_secs(3)).unwrap())
            .collect::<Vec<_>>();
        // Even though urgent 6 was refilled during urgent 5, FIFO asset 2
        // makes progress before the worker takes the next urgent payload.
        assert_eq!(
            events.iter().map(|event| event.tag).collect::<Vec<_>>(),
            [5, 2, 6, 3, 4]
        );
        assert!(events.iter().all(|event| event.thread == worker_thread));
        assert!(
            first_pins.released()
                && second_pins.released()
                && third_pins.released()
                && pending_pins.released()
                && urgent_pins.released()
                && next_pins.released()
        );
    }
}


#[cfg(test)]
mod source_placement_metadata_tests {
    use super::*;

    fn bits(t: menilla_assets::environment_data::SourceTransform) -> ([u32; 3], [u32; 4], [u32; 3]) {
        (t.translation.map(f32::to_bits), t.rotation.map(f32::to_bits), t.scale.map(f32::to_bits))
    }

    #[test]
    #[ignore = "requires installed read-only MYTH_WOW_DATA and headless world; actual shared-tile placement lifetime"]
    fn installed_source_srt_survives_scene_edits_and_shared_tile_retirement() {
        let data = std::env::var_os("MYTH_WOW_DATA").map(std::path::PathBuf::from)
            .or_else(benilla_formats::wow_data).expect("installed read-only Data");
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(16, 16, None)).unwrap();
        let mut view = WorldView::load_client_at(&mut engine, crate::ViewOptions { data, ..Default::default() }, 123.25).unwrap();
        // Use a real MDDF unique-id with actual references in at least two resident tiles.
        let (identity, root, referrers, original_holders) = view.placements.iter()
            .filter(|(id, _)| !id.0)
            .find_map(|(&id, placement)| {
                let refs: Vec<_> = view.tiles.iter().filter_map(|(&location, tile)| {
                    let count = tile.objects.iter().filter(|&&object| object == id).count();
                    (count > 0).then_some((location, count))
                }).collect();
                (refs.len() >= 2 && refs.iter().map(|(_, n)| n).sum::<usize>() == placement.holders)
                    .then_some((id, placement.root, refs, placement.holders))
            }).expect("the installed fixture must contain an actual cross-tile MDDF holder");
        let saved = view.source_placement_transform(identity).expect("published source SRT");
        // Compare against original MDDF records, rather than reconstructing authority from Scene.
        let map = view.options.map.clone();
        let mut source_record_matches = false;
        for &(location, _) in &referrers {
            let tile = benilla_formats::load_tile_mesh(&mut view.chain, &map, location.0, location.1).unwrap();
            for d in tile.doodads.iter().filter(|d| d.unique_id == identity.1) {
                let actual = menilla_assets::environment_extract::source_transform(d.position, d.rotation, d.scale);
                source_record_matches |= bits(actual) == bits(saved);
            }
        }
        assert!(source_record_matches, "the frozen SRT must equal an actual MDDF source record");
        let wmo_namespace = view.placements.get(&(true, identity.1)).map(|p| bits(p.source_transform));
        assert_eq!(view.source_placement_transform((true, identity.1)).map(bits), wmo_namespace,
            "the same numeric MODF ID must not alias the MDDF namespace");
        {
            let scene = engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
            scene.edit_node(root).set_position(10., 20., 30.)
                .set_rotation(Quat::from_rotation_y(0.7)).set_scale(0.25);
        }
        assert_eq!(view.source_placement_transform(identity).map(bits), Some(bits(saved)),
            "a live scene transform edit must not rewrite the original input");
        // Exercise the actual duplicate-holder early return with different candidate SRT.
        // Complete its reference in the existing tile list, as placement_complete does.
        let path = view.placements[&identity].model_keys[0].clone();
        assert!(view.begin_placement(&mut engine, None, false, identity.1, &path,
            [101., 202., 303.], [1., 2., 3.], 2., 0, 0, None).unwrap().is_none());
        view.tiles.get_mut(&referrers[0].0).unwrap().objects.push(identity);
        assert_eq!(view.placements[&identity].holders, original_holders + 1);
        assert_eq!(view.source_placement_transform(identity).map(bits), Some(bits(saved)),
            "another holder of one unique-id must preserve first-published source authority");
        assert_eq!(view.source_placement_transform((true, identity.1)).map(bits), wmo_namespace);
        let mut stream = ClientWorldStream::new(&view);
        let mut remaining = original_holders + 1;
        for (index, &(location, references)) in referrers.iter().enumerate() {
            stream.begin_release(&mut view, location);
            let mut steps = 0;
            while stream.releasing.is_some() || stream.root_release.is_some() {
                steps += 1;
                assert!(steps < 100_000, "actual tile retirement must finish");
                if let Some(release) = stream.root_release.as_mut() {
                    let scene = engine.scene_manager.get_scene_mut(view.scene_handle).unwrap();
                    if release.advance(scene).0 { stream.root_release = None; }
                } else {
                    stream.release_placement(&mut view).unwrap();
                }
            }
            remaining -= references + usize::from(index == 0);
            if remaining > 0 {
                assert_eq!(view.placements[&identity].holders, remaining);
                assert_eq!(view.source_placement_transform(identity).map(bits), Some(bits(saved)));
                assert!(engine.scene_manager.get_scene(view.scene_handle).unwrap().node(root).is_some(),
                    "a shared source/root must remain until its last actual tile holder");
            } else {
                assert!(!view.placements.contains_key(&identity));
                assert!(view.source_placement_transform(identity).is_none());
                assert!(engine.scene_manager.get_scene(view.scene_handle).unwrap().node(root).is_none());
            }
        }
        assert_eq!(remaining, 0);
        drop(stream);
        view.unload(&mut engine);
    }
}
