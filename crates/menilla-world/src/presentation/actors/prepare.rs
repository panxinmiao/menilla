//! Bounded CPU-only source preparation. Actual entities and body clocks stay on the host.
use super::{source, ActorState};
use anyhow::{Context, Result};
use myth::{assets::SceneHandle, prelude::NodeHandle};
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
    pub key: String,
}
impl Ticket {
    pub fn matches(&self, scene: SceneHandle, actor: &ActorState) -> bool {
        self.scene == scene
            && self.entity == actor.entity
            && self.owner == actor.owner
            && self.display == actor.pending_display_row.or(actor.display)
            && self.revision == actor.prepare_revision
            && actor
                .preparing
                .as_ref()
                .is_some_and(|d| d.ticket.key == self.key)
    }
}

pub(super) struct Demand {
    pub ticket: Ticket,
    request: source::Request,
    cancel: Arc<AtomicBool>,
    dispatched: bool,
}
impl Demand {
    pub fn new(
        scene: SceneHandle,
        guid: u64,
        actor: &ActorState,
        request: source::Request,
    ) -> Self {
        Self {
            ticket: Ticket {
                scene,
                guid,
                entity: actor.entity,
                owner: actor.owner,
                display: actor.pending_display_row.or(actor.display),
                revision: actor.prepare_revision,
                key: request.key.clone(),
            },
            request,
            cancel: Arc::new(AtomicBool::new(false)),
            dispatched: false,
        }
    }
}
impl Drop for Demand {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Job {
    ticket: Ticket,
    request: source::Request,
    cancel: Arc<AtomicBool>,
}
pub(super) struct Finished {
    pub ticket: Ticket,
    pub result: Result<Arc<source::PreparedModel>>,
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
                    let result = match &mut chain {
                        Ok(chain) => source::prepare(chain, &job.request, true),
                        Err(error) => Err(anyhow::anyhow!("opening actor source: {error:#}")),
                    };
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if !job.cancel.load(Ordering::Relaxed)
                        && results
                            .send(Finished {
                                ticket: job.ticket,
                                result,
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
            request: demand.request.clone(),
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
        let Some(actor) = self
            .actors
            .get_mut(&finished.ticket.guid)
            .filter(|actor| finished.ticket.matches(scene, actor))
        else {
            worker.stats.stale += 1;
            return false;
        };
        actor.preparing = None;
        match finished.result {
            Ok(prepared) => {
                source::cache(&mut self.decoded_cache, finished.ticket.key, prepared);
                actor.pending_attach = true;
                self.errors.remove(&finished.ticket.guid);
            }
            Err(error) => {
                worker.stats.failed += 1;
                self.errors
                    .insert(finished.ticket.guid, format!("{error:#}"));
            }
        }
        true
    }
    pub(super) fn request_prepare(
        &mut self,
        scene: SceneHandle,
        guid: u64,
        actor: &mut ActorState,
        request: source::Request,
    ) -> Result<()> {
        if !actor
            .preparing
            .as_ref()
            .is_some_and(|d| d.ticket.key == request.key && d.ticket.matches(scene, actor))
        {
            actor.preparing = None;
            actor.prepare_revision = actor.prepare_revision.wrapping_add(1);
            actor.preparing = Some(Demand::new(scene, guid, actor, request));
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
        for actor in self.client_actors.actors.values_mut() {
            if let Some(demand) = &mut actor.preparing {
                if !worker.submit(demand)? {
                    break;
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
            .filter(|a| a.preparing.is_some())
            .count();
        stats
    }
    pub fn cancel_client_actor_preparation(&mut self) {
        self.client_actors.preparation = None;
        for actor in self.client_actors.actors.values_mut() {
            actor.preparing = None;
        }
    }
}
