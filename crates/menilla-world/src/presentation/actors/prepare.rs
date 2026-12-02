//! Bounded CPU-only source preparation. Actual entities and body clocks stay on the host.
use super::{source, ActorState};
use anyhow::{Context, Result};
use menilla_assets::{source_light_gpu::SourceLightBindings, PublishedModel};
use myth::{
    assets::{AssetServer, SceneHandle},
    prelude::NodeHandle,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc,
    },
    time::Instant,
};

const CAPACITY: usize = 2;

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct ActorPreparationStats {
    pub asynchronous: bool,
    pub pending: usize,
    pub submitted: u64,
    pub completed: u64,
    pub stale: u64,
    pub failed: u64,
    pub full_retries: u64,
    pub max_prepare_ms: f64,
    pub max_poll_ms: f64,
    pub request_capacity: usize,
    pub result_capacity: usize,
}

#[derive(Clone)]
pub(super) struct Ticket {
    scene: SceneHandle,
    pub guid: u64,
    entity: NodeHandle,
    owner: Option<crate::effects::client::Owner>,
    display: Option<u32>,
    revision: u64,
    mount: bool,
    pub key: String,
}
impl Ticket {
    pub fn matches(&self, scene: SceneHandle, actor: &ActorState) -> bool {
        let (display, revision, pending) = if self.mount {
            (Some(actor.mount.display), actor.mount.revision, actor.mount.preparing.as_ref())
        } else {
            (actor.pending_display_row.or(actor.display), actor.prepare_revision, actor.preparing.as_ref())
        };
        self.scene == scene
            && self.entity == actor.entity
            && self.owner == actor.owner
            && self.display == display
            && self.revision == revision
            && pending.is_some_and(|d| d.ticket.key == self.key)
    }
}

/// The actual publication stores/light domain; never a substitute world or
/// worker-created lighting binding. Source origin remains a host install write.
#[derive(Clone)]
pub(super) struct PublicationContext {
    assets: AssetServer,
    lights: Arc<SourceLightBindings>,
}
impl PublicationContext {
    pub fn new(assets: &AssetServer, lights: Arc<SourceLightBindings>) -> Self {
        Self {
            assets: assets.clone(),
            lights,
        }
    }
    fn matches(&self, assets: &AssetServer, lights: &Arc<SourceLightBindings>) -> bool {
        Arc::ptr_eq(&self.assets.prefabs, &assets.prefabs) && Arc::ptr_eq(&self.lights, lights)
    }
    fn same(&self, other: &Self) -> bool {
        self.matches(&other.assets, &other.lights)
    }
    fn publish(&self, key: &str, prepared: &source::PreparedModel) -> Result<PublishedModel> {
        menilla_assets::publish_decoded_appearance_source(
            &self.assets,
            key,
            &prepared.decoded,
            self.lights.clone(),
        )
    }
}

#[derive(Clone)]
enum Work {
    Decode(source::Request),
    /// A CPU-cache hit can still need a cold asset publication after residency
    /// released its old model. Reuse the same bounded worker without redecoding.
    Publish(Arc<source::PreparedModel>),
}

pub(super) struct Demand {
    pub ticket: Ticket,
    work: Work,
    context: PublicationContext,
    // One completed handoff, not a cache entry. Dropping/replacing this demand
    // releases unused assets; the 64-entry source cache stays CPU-only.
    publication: Option<Result<PublishedModel>>,
    cancel: Arc<AtomicBool>,
    dispatched: bool,
}
impl Demand {
    fn new(
        scene: SceneHandle,
        guid: u64,
        actor: &ActorState,
        key: String,
        work: Work,
        context: PublicationContext,
    ) -> Self {
        Self {
            ticket: Ticket {
                scene,
                guid,
                entity: actor.entity,
                owner: actor.owner,
                display: actor.pending_display_row.or(actor.display),
                revision: actor.prepare_revision,
                mount: false,
                key,
            },
            work,
            context,
            publication: None,
            cancel: Arc::new(AtomicBool::new(false)),
            dispatched: false,
        }
    }
    pub fn publication_ready(
        &self,
        scene: SceneHandle,
        actor: &ActorState,
        key: &str,
        assets: &AssetServer,
        lights: &Arc<SourceLightBindings>,
    ) -> bool {
        self.publication.is_some()
            && self.ticket.key == key
            && self.ticket.matches(scene, actor)
            && self.context.matches(assets, lights)
    }
    pub fn take_publication(&mut self) -> Option<Result<PublishedModel>> {
        self.publication.take()
    }
    pub fn prepared_source(&self) -> Option<Arc<source::PreparedModel>> {
        self.publication.as_ref()?;
        match &self.work {
            Work::Publish(prepared) => Some(prepared.clone()),
            Work::Decode(_) => None,
        }
    }
    pub fn has_publication(&self) -> bool {
        self.publication.is_some()
    }
}
impl Drop for Demand {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Job {
    ticket: Ticket,
    work: Work,
    context: PublicationContext,
    cancel: Arc<AtomicBool>,
}
pub(super) struct Finished {
    pub ticket: Ticket,
    pub result: Result<Arc<source::PreparedModel>>,
    context: PublicationContext,
    publication: Option<Result<PublishedModel>>,
    elapsed_ms: f64,
}
pub(super) struct ActorPreparation {
    sender: SyncSender<Job>,
    receiver: Receiver<Finished>,
    cancel: Arc<AtomicBool>,
    pub stats: ActorPreparationStats,
}
impl ActorPreparation {
    pub fn start(data: std::path::PathBuf) -> Result<Self> {
        let (sender, requests) = mpsc::sync_channel::<Job>(CAPACITY);
        let (results, receiver) = mpsc::sync_channel(CAPACITY);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        std::thread::Builder::new()
            .name("menilla-actor-source".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let mut chain = benilla_formats::Chain::open(&data);
                while let Ok(job) = requests.recv() {
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if job.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    let started = Instant::now();
                    let result = match &job.work {
                        Work::Publish(prepared) => Ok(prepared.clone()),
                        Work::Decode(request) => match &mut chain {
                            Ok(chain) => source::prepare(chain, request, true),
                            Err(error) => Err(anyhow::anyhow!("opening actor source: {error:#}")),
                        },
                    };
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if job.cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    // Same scene-free asset publication already used by the
                    // world-source loader. No Scene, driver or source clock here.
                    let publication = result
                        .as_ref()
                        .ok()
                        .map(|prepared| job.context.publish(&job.ticket.key, prepared));
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if !job.cancel.load(Ordering::Relaxed)
                        && results
                            .send(Finished {
                                ticket: job.ticket,
                                result,
                                context: job.context,
                                publication,
                                elapsed_ms: started.elapsed().as_secs_f64() * 1000.,
                            })
                            .is_err()
                    {
                        break;
                    }
                }
            })
            .context("starting actor source worker")?;
        Ok(Self {
            sender,
            receiver,
            cancel,
            stats: ActorPreparationStats {
                asynchronous: true,
                request_capacity: CAPACITY,
                result_capacity: CAPACITY,
                ..Default::default()
            },
        })
    }
    pub fn submit(&mut self, demand: &mut Demand) -> Result<bool> {
        if demand.dispatched {
            return Ok(true);
        }
        let job = Job {
            ticket: demand.ticket.clone(),
            work: demand.work.clone(),
            context: demand.context.clone(),
            cancel: demand.cancel.clone(),
        };
        match self.sender.try_send(job) {
            Ok(()) => {
                demand.dispatched = true;
                self.stats.submitted += 1;
                Ok(true)
            }
            Err(TrySendError::Full(_)) => {
                self.stats.full_retries += 1;
                Ok(false)
            }
            Err(TrySendError::Disconnected(_)) => anyhow::bail!("actor source worker ended"),
        }
    }
    pub fn receive(&mut self) -> Result<Option<Finished>> {
        match self.receiver.try_recv() {
            Ok(finished) => {
                self.stats.completed += 1;
                self.stats.max_prepare_ms = self.stats.max_prepare_ms.max(finished.elapsed_ms);
                Ok(Some(finished))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => anyhow::bail!("actor source worker ended"),
        }
    }
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(super) fn receive_for_test(&mut self) -> Finished {
        let finished = self
            .receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("actual source actor preparation completed");
        self.stats.completed += 1;
        self.stats.max_prepare_ms = self.stats.max_prepare_ms.max(finished.elapsed_ms);
        finished
    }
}
impl Drop for ActorPreparation {
    fn drop(&mut self) {
        // Dropping the two channel endpoints wakes a blocked sender/receiver;
        // no window-thread join waits for an in-progress source decode.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl super::ClientActors {
    pub(super) fn accept_prepared(&mut self, scene: SceneHandle, finished: Finished) -> bool {
        let worker = self.preparation.as_mut().unwrap();
        let mount = finished.ticket.mount;
        let Some(actor) = self.actors.get_mut(&finished.ticket.guid).filter(|actor| {
            let pending = if mount { &actor.mount.preparing } else { &actor.preparing };
            finished.ticket.matches(scene, actor)
                && pending.as_ref().is_some_and(|d| d.context.same(&finished.context))
        }) else {
            worker.stats.stale += 1;
            return false;
        };
        let pending = if mount { &mut actor.mount.preparing } else { &mut actor.preparing };
        match finished.result {
            Ok(prepared) => {
                source::cache(
                    &mut self.decoded_cache,
                    finished.ticket.key,
                    prepared.clone(),
                );
                // Keep this one handoff coherent even if another result evicts
                // its CPU-cache key before the visuals rung consumes it.
                let demand = pending.as_mut().unwrap();
                demand.work = Work::Publish(prepared);
                demand.publication = finished.publication;
                if !mount {
                    actor.pending_attach = true;
                    self.errors.remove(&finished.ticket.guid);
                }
            }
            Err(error) => {
                *pending = None;
                worker.stats.failed += 1;
                if mount {
                    actor.mount.failed = true;
                    log::warn!("mount display {}: {error:#}", actor.mount.display);
                } else {
                    actor.unloaded_transport = None;
                    self.errors.insert(finished.ticket.guid, format!("{error:#}"));
                }
            }
        }
        true
    }
    pub(super) fn request_mount(
        &mut self,
        scene: SceneHandle,
        guid: u64,
        actor: &mut ActorState,
        key: String,
        request: source::Request,
        prepared: Option<Arc<source::PreparedModel>>,
        context: PublicationContext,
    ) -> Result<()> {
        if !actor.mount.preparing.as_ref().is_some_and(|d| {
            d.ticket.key == key && d.ticket.matches(scene, actor) && d.context.same(&context)
        }) {
            let work = prepared.map_or_else(|| Work::Decode(request), Work::Publish);
            let mut demand = Demand::new(scene, guid, actor, key, work, context);
            demand.ticket.mount = true;
            demand.ticket.display = Some(actor.mount.display);
            demand.ticket.revision = actor.mount.revision;
            actor.mount.preparing = Some(demand);
        }
        self.preparation.as_mut().unwrap().submit(actor.mount.preparing.as_mut().unwrap())?;
        Ok(())
    }
    pub(super) fn request_prepare(
        &mut self,
        scene: SceneHandle,
        guid: u64,
        actor: &mut ActorState,
        request: source::Request,
        context: PublicationContext,
    ) -> Result<()> {
        let key = request.key.clone();
        self.request_work(scene, guid, actor, key, Work::Decode(request), context)
    }
    pub(super) fn request_publication(
        &mut self,
        scene: SceneHandle,
        guid: u64,
        actor: &mut ActorState,
        key: String,
        prepared: Arc<source::PreparedModel>,
        context: PublicationContext,
    ) -> Result<()> {
        self.request_work(scene, guid, actor, key, Work::Publish(prepared), context)
    }
    fn request_work(
        &mut self,
        scene: SceneHandle,
        guid: u64,
        actor: &mut ActorState,
        key: String,
        work: Work,
        context: PublicationContext,
    ) -> Result<()> {
        if !actor.preparing.as_ref().is_some_and(|d| {
            d.ticket.key == key && d.ticket.matches(scene, actor) && d.context.same(&context)
        }) {
            actor.preparing = None;
            actor.prepare_revision = actor.prepare_revision.wrapping_add(1);
            actor.preparing = Some(Demand::new(scene, guid, actor, key, work, context));
        }
        self.preparation
            .as_mut()
            .unwrap()
            .submit(actor.preparing.as_mut().unwrap())?;
        Ok(())
    }
}

impl crate::WorldView {
    /// Native opt-in; direct synchronous viewer and browser entry points retain
    /// their existing loading contract.
    pub fn enable_client_actor_preparation(&mut self) -> Result<()> {
        anyhow::ensure!(
            self.client_mode,
            "actor preparation requires a client world"
        );
        anyhow::ensure!(
            !cfg!(target_arch = "wasm32"),
            "native actor worker unavailable on Web"
        );
        if self.client_actors.preparation.is_none() {
            self.client_actors.preparation =
                Some(ActorPreparation::start(self.options.data.clone())?);
        }
        Ok(())
    }
    /// Accept only the current actual render incarnation. This method creates
    /// no scene nodes and advances no driver; the visuals rung does that later.
    pub fn poll_client_actor_preparation(&mut self) -> Result<()> {
        if self.client_actors.preparation.is_none() {
            return Ok(());
        }
        let started = Instant::now();
        for _ in 0..CAPACITY {
            let Some(finished) = self.client_actors.preparation.as_mut().unwrap().receive()? else {
                break;
            };
            self.client_actors
                .accept_prepared(self.scene_handle, finished);
        }
        let worker = self.client_actors.preparation.as_mut().unwrap();
        'actors: for actor in self.client_actors.actors.values_mut() {
            for demand in [&mut actor.preparing, &mut actor.mount.preparing].into_iter().flatten() {
                if !worker.submit(demand)? {
                    break 'actors;
                }
            }
        }
        worker.stats.max_poll_ms = worker
            .stats
            .max_poll_ms
            .max(started.elapsed().as_secs_f64() * 1000.);
        Ok(())
    }
    pub fn client_actor_preparation_stats(&self) -> ActorPreparationStats {
        let mut stats = self
            .client_actors
            .preparation
            .as_ref()
            .map_or_default(|w| w.stats);
        stats.pending = self
            .client_actors
            .actors
            .values()
            .flat_map(|a| [a.preparing.as_ref(), a.mount.preparing.as_ref()])
            .flatten()
            .filter(|d| d.publication.is_none())
            .count();
        stats
    }
    pub fn cancel_client_actor_preparation(&mut self) {
        self.client_actors.preparation = None;
        for actor in self.client_actors.actors.values_mut() {
            actor.preparing = None;
            actor.mount.preparing = None;
            actor.unloaded_transport = None;
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "prepare_publication_tests.rs"]
mod publication_tests;
