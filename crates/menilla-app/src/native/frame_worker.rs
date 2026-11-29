//! Single in-flight native window frame with source-owned update and input.
use super::{Client, ClientState, nameplates::DrawnWitness};
use anyhow::{Context, Result, ensure};
use menilla_assets::{
    ui::{
        Draw, RenderData,
        gpu::{InstalledUiPaint, UiPaintFrame},
    },
    world_text::{WorldText, WorldTextPaint},
};
use menilla_world::{
    OwnedWorldComposition, WorldRenderCache, WorldView, presentation::SourceGammaPresentation,
};
use myth::{
    assets::SceneHandle,
    prelude::Engine,
    renderer::{
        OwnedViewExtractor, OwnedViewSnapshot, PreparedWindowSurface, RenderPath, Renderer,
        RendererSettings, ViewInstance,
        graph::core::HookStage,
        native_pipeline::{NativeRenderReceipt, NativeRenderWorker},
        pipeline::PipelineCompilationMode,
    },
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc::TryRecvError},
    thread::{self, ThreadId},
    time::{Duration, Instant},
};
use winit::{
    event::WindowEvent,
    keyboard::{KeyCode, PhysicalKey},
};

struct Overlay {
    paint: UiPaintFrame,
    render: RenderData,
}

struct Frame {
    view: PublishedView,
    labels: [Option<WorldTextPaint>; 2],
    overlay: Option<Overlay>,
    sample_input: bool,
    profile: bool,
}

struct RenderSample {
    compose: Duration,
    render: Duration,
    world: myth::renderer::graph::core::RdgRenderWorldSnapshot,
}

enum PublishedView {
    World(OwnedWorldComposition),
    Glue(OwnedViewSnapshot),
}

impl PublishedView {
    fn scene_id(&self) -> u32 {
        match self {
            Self::World(world) => world.scene_frame_id(),
            Self::Glue(view) => view.frame_id(),
        }
        .scene_id()
    }
}

#[derive(Clone, PartialEq)]
struct WindowConfig {
    settings: RendererSettings,
    mode: Option<wgpu::PresentMode>,
    size: (u32, u32),
}

struct RenderedOverlay {
    render: RenderData,
    installed: InstalledUiPaint,
}

struct RenderedFrame {
    overlay: Option<RenderedOverlay>,
    presented: bool,
    input_presented: Option<Instant>,
    failed_pipelines: usize,
    ready: bool,
    lost: bool,
    thread: ThreadId,
    profile: Option<RenderSample>,
}

enum Command {
    Frame(Box<Frame>),
    Attach(PreparedWindowSurface, WindowConfig),
    Configure(WindowConfig),
    Detach,
}

enum Reply {
    Frame(Box<RenderedFrame>),
    Attached,
    Configured,
    Detached(Option<PreparedWindowSurface>),
}

struct Owner {
    renderer: Renderer,
    view: ViewInstance,
    world: WorldRenderCache,
    labels: [WorldText; 2],
    glue: SourceGammaPresentation,
    presented_scene: Option<u32>,
}

impl Owner {
    fn consume(&mut self, command: Command) -> myth::Result<Reply> {
        match command {
            Command::Frame(frame) => self
                .render(*frame)
                .map_err(|error| myth::Error::General(format!("world render worker: {error:#}"))),
            Command::Attach(surface, config) => {
                self.configure(config);
                self.renderer.resume_with_prepared_surface(surface)?;
                Ok(Reply::Attached)
            }
            Command::Configure(config) => {
                self.configure(config);
                Ok(Reply::Configured)
            }
            Command::Detach => {
                let surface = self.renderer.take_prepared_window_surface();
                self.view = ViewInstance::default();
                Ok(Reply::Detached(surface))
            }
        }
    }

    fn configure(&mut self, config: WindowConfig) {
        self.renderer.update_settings(config.settings);
        self.renderer.set_surface_present_mode_override(config.mode);
        self.renderer.resize(config.size.0, config.size.1);
    }

    fn render(&mut self, frame: Frame) -> Result<Reply> {
        let Frame {
            view,
            labels: [names, marks],
            overlay,
            sample_input,
            profile,
        } = frame;
        let mut overlay = overlay.map(|Overlay { paint, mut render }| {
            let installed = render.install_paint(paint);
            RenderedOverlay { render, installed }
        });
        let mut presented = false;
        let mut render_times = None;
        let scene = view.scene_id();
        let scene_is_cold = self.presented_scene != Some(scene);
        if scene_is_cold {
            // The producer's loading cover warmed its own graphics cache.
            // Finish the worker's first graph before showing the new scene.
            self.renderer
                .set_pipeline_compilation_mode(PipelineCompilationMode::Synchronous);
        }
        if let Some(target) = self.renderer.snapshot_surface_target() {
            let font = if names.is_some() {
                let device = self
                    .renderer
                    .device()
                    .context("missing world label device")?;
                overlay
                    .as_mut()
                    .map(|ui| ui.render.world_font_texture(device))
            } else {
                None
            };
            let [name_renderer, mark_renderer] = &mut self.labels;
            let labels = [
                names.and_then(|paint| name_renderer.bind(paint, &self.renderer, font)),
                marks.and_then(|paint| mark_renderer.bind(paint, &self.renderer, None)),
            ];
            let compose_started = profile.then(Instant::now);
            let (view, gamma) = match view {
                PublishedView::World(world) => {
                    let (view, gamma) = world.compose(
                        &mut self.renderer,
                        &mut self.view,
                        target,
                        &mut self.world,
                        labels,
                    )?;
                    (view, Some(gamma))
                }
                PublishedView::Glue(snapshot) => {
                    self.glue.prepare(&mut self.renderer);
                    let view = self
                        .renderer
                        .begin_snapshot_surface_view(&mut self.view, target, snapshot)?
                        .add_custom_pass(HookStage::BeforePostProcess, |graph, bb| {
                            self.glue.wire(graph, bb)
                        });
                    (view, None)
                }
            };
            let render_started = profile.then(Instant::now);
            presented = view
                .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                    if let Some(ui) = overlay.as_mut() {
                        ui.render
                            .wire(graph, bb, gamma.and_then(|gamma| gamma.get()))
                    } else {
                        bb
                    }
                })
                .render_with_output()
                .is_some();
            render_times = compose_started
                .zip(render_started)
                .map(|(compose, render)| (render.duration_since(compose), render.elapsed()));
            for label in &mut self.labels {
                label.release_paint();
            }
        }
        let input_presented = (presented && sample_input).then(Instant::now);
        let profile = render_times
            .filter(|_| presented)
            .and_then(|(compose, render)| {
                Some(RenderSample {
                    compose,
                    render,
                    world: self.renderer.latest_rdg_diagnostics()?.render_world(),
                })
            });
        let status = self.renderer.pipeline_compilation_status();
        if scene_is_cold && presented && status.all_ready() {
            self.presented_scene = Some(scene);
            self.renderer
                .set_pipeline_compilation_mode(PipelineCompilationMode::Background);
        }
        self.renderer.maybe_prune();
        Ok(Reply::Frame(Box::new(RenderedFrame {
            overlay,
            presented,
            input_presented,
            failed_pipelines: status.failed,
            ready: status.all_ready(),
            lost: self.renderer.window_surface_needs_recovery(),
            thread: thread::current().id(),
            profile,
        })))
    }
}

struct Pending {
    reply: NativeRenderReceipt<Reply>,
    publication: Publication,
}

struct Publication {
    ui_epoch: Option<Arc<()>>,
    scene: SceneHandle,
    world: bool,
    size: (u32, u32),
    witness: DrawnWitness,
    sequence: u64,
    turn: Option<Turn>,
}

#[derive(Clone, Copy)]
pub(super) struct Turn {
    sequence: u32,
    received: Instant,
    projection: [f32; 16],
    key: &'static str,
}

#[derive(Default)]
struct TurnProbe {
    active: Option<Turn>,
    received: u32,
    samples: Vec<serde_json::Value>,
}

fn live_projection(client: &Client, engine: &Engine) -> Option<[f32; 16]> {
    Some(
        client
            .world
            .as_ref()?
            .client_camera_projection(engine, engine.size())?
            .view_projection
            .to_cols_array(),
    )
}

pub(super) struct Dispatch {
    enabled: bool,
    receipt_path: Option<PathBuf>,
    worker: Option<NativeRenderWorker<Command, Reply>>,
    owns_surface: bool,
    window_config: Option<WindowConfig>,
    pending: Option<Pending>,
    extractor: OwnedViewExtractor,
    blocked_scene: Option<SceneHandle>,
    fallback_reason: Option<String>,
    update_thread: ThreadId,
    render_thread: ThreadId,
    update_sequence: u64,
    last_render_sequence: u64,
    world_presented: u64,
    glue_presented: u64,
    world_fallback_frames: u64,
    non_fifo_frames: u64,
    max_in_flight: u64,
    turn_probe: Option<TurnProbe>,
}

impl Dispatch {
    pub(super) fn from_process() -> Self {
        let thread = thread::current().id();
        Self {
            enabled: std::env::var("MENILLA_RENDER_WORKER").as_deref() == Ok("1"),
            receipt_path: std::env::var_os("MENILLA_RENDER_MODE_RECEIPT").map(PathBuf::from),
            worker: None,
            owns_surface: false,
            window_config: None,
            pending: None,
            extractor: OwnedViewExtractor::default(),
            blocked_scene: None,
            fallback_reason: None,
            update_thread: thread,
            render_thread: thread,
            update_sequence: 0,
            last_render_sequence: 0,
            world_presented: 0,
            glue_presented: 0,
            world_fallback_frames: 0,
            non_fifo_frames: 0,
            max_in_flight: 0,
            turn_probe: (std::env::var("MENILLA_RENDER_TURN_PROBE").as_deref() == Ok("1"))
                .then(TurnProbe::default),
        }
    }

    pub(super) fn owns_surface(&self) -> bool {
        self.owns_surface
    }

    pub(super) fn eligible(&self, client: &Client, engine: &Engine) -> bool {
        self.enabled
            && client
                .worker_scene(engine)
                .is_some_and(|(scene, _)| self.blocked_scene != Some(scene))
            && engine.size().0 != 0
            && engine.size().1 != 0
            && !engine.renderer.window_surface_needs_recovery()
            && (self.owns_surface
                || engine
                    .renderer
                    .wgpu_ctx()
                    .is_some_and(|ctx| ctx.surface.is_some()))
    }

    pub(super) fn submit(
        &mut self,
        client: &mut Client,
        engine: &mut Engine,
        display_gamma: f32,
        cinematic: &[Draw],
        turn: Option<Turn>,
    ) -> Result<bool> {
        ensure!(
            self.pending.is_none(),
            "a window frame is already in flight"
        );
        let (scene, world) = client
            .worker_scene(engine)
            .context("missing render publication scene")?;
        self.extractor.enable_scene_stream();
        self.extractor
            .profile_capture(world && client.profile.enabled());
        let view = if world {
            client
                .world
                .as_mut()
                .context("missing world for render publication")?
                .capture_owned_composition(engine, &mut self.extractor)
                .map(|composition| {
                    for (name, duration) in composition.source_timings().into_iter().flatten() {
                        client.profile.record(name, duration);
                    }
                    PublishedView::World(composition)
                })
        } else {
            self.capture_glue(engine, scene).map(PublishedView::Glue)
        };
        let view = match view {
            Ok(view) => view,
            Err(error) => {
                let reason = format!("{error:#}");
                log::warn!("Using synchronous rendering for scene {scene:?}: {reason}");
                self.blocked_scene = Some(scene);
                self.fallback_reason = Some(reason);
                return Ok(false);
            }
        };
        if let Some(sample) = self.extractor.last_capture_profile() {
            use myth::renderer::graph::core::RdgRenderWorldRebuildReason as Reason;
            for (name, duration) in [
                ("owned_scene_rows", sample.scene_rows),
                ("owned_scene_companions", sample.companions),
                ("owned_scene_asset_selection", sample.asset_selection),
                ("owned_scene_skin_poses", sample.skin_poses),
            ] {
                client.profile.record(name, duration);
            }
            for (name, count) in [
                ("owned_scene_rebuilt_rows", sample.rebuilt_rows),
                ("owned_storage_owners", sample.frozen_storage_owners),
                (
                    "owned_mesh_registrations_read",
                    sample.mesh_registrations_read,
                ),
                (
                    "owned_material_recipes_examined",
                    sample.examined_material_recipes,
                ),
                (
                    "owned_material_shared_refreshes",
                    sample.refreshed_shared_materials,
                ),
                (
                    "owned_material_recipe_rebuilds",
                    sample.rebuilt_material_recipes,
                ),
            ] {
                client.profile.counter(name, u64::from(count));
            }
            let rebuild = match sample.rebuild_reason {
                None => "owned_scene_retained",
                Some(Reason::TopologyChanged) => "owned_scene_topology_rebuilt",
                Some(Reason::AssetAuthorityDrift) => "owned_scene_asset_drift_rebuilt",
                Some(Reason::AssetEpochChanged) => "owned_scene_asset_epoch_rebuilt",
                Some(Reason::MutationCursorDrift) => "owned_scene_journal_gap_rebuilt",
                Some(_) => "owned_scene_other_rebuilt",
            };
            client.profile.counter(rebuild, 1);
        }
        let witness = if world {
            client.nameplates.capture_witness(
                engine,
                client.world.as_ref(),
                &client.session,
                client.cinematic.playing(),
            )
        } else {
            DrawnWitness::default()
        };
        let labels = if world {
            client.nameplates.capture_world_labels()
        } else {
            [None, None]
        };
        let mut ui_epoch = None;
        let overlay = client.session.active_ui_mut().map(|ui| {
            ui.set_display_gamma(display_gamma);
            ui_epoch = Some(ui.paint_epoch());
            Overlay {
                paint: ui.capture_paint(cinematic),
                render: std::mem::take(&mut ui.render),
            }
        });
        let size = engine.size();
        let frame = Frame {
            view,
            labels,
            overlay,
            sample_input: turn.is_some(),
            profile: world && client.profile.enabled(),
        };
        // Surface configuration can wait for the shared GPU queue. Do it
        // between frames while the producer cannot submit another subview.
        self.configure_window(engine)?;
        let worker = self
            .worker
            .as_ref()
            .context("missing window render worker")?;
        let command = Command::Frame(Box::new(frame));
        let send_started = (world && client.profile.enabled()).then(Instant::now);
        let reply = worker.submit(command)?;
        if let Some(start) = send_started {
            client.profile.record("worker_packet_send", start.elapsed());
        }
        self.update_sequence += 1;
        self.pending = Some(Pending {
            reply,
            publication: Publication {
                ui_epoch,
                scene,
                world,
                size,
                witness,
                sequence: self.update_sequence,
                turn,
            },
        });
        self.max_in_flight = 1;
        Ok(true)
    }

    fn capture_glue(
        &mut self,
        engine: &mut Engine,
        scene: SceneHandle,
    ) -> Result<OwnedViewSnapshot> {
        engine.renderer.set_render_path(RenderPath::HighFidelity);
        let time = engine.frame_time();
        let scene = engine
            .scene_manager
            .get_scene_mut(scene)
            .context("missing Glue backdrop")?;
        SourceGammaPresentation::configure_scene(scene);
        let frame = scene.publish_frame();
        let scene = frame.scene();
        let sample = scene
            .active_camera
            .and_then(|node| {
                scene
                    .camera(node)?
                    .sample_for_world(&scene.world_transform(node)?)
            })
            .context("missing Glue camera sample")?;
        Ok(self
            .extractor
            .capture(&frame, &sample, &engine.assets, time)?)
    }

    fn configure_window(&mut self, engine: &mut Engine) -> Result<()> {
        let size = engine.size();
        let mode = engine.renderer.window_present_mode_override();
        let settings = engine.renderer.settings();
        if self.owns_surface
            && self.window_config.as_ref().is_some_and(|current| {
                current.size == size && current.mode == mode && &current.settings == settings
            })
        {
            return Ok(());
        }
        let config = WindowConfig {
            size,
            mode,
            settings: settings.clone(),
        };
        if self.owns_surface {
            let worker = self
                .worker
                .as_ref()
                .context("missing window render worker")?;
            ensure!(
                matches!(
                    worker.submit(Command::Configure(config.clone()))?.wait()?,
                    Reply::Configured
                ),
                "invalid window configuration receipt"
            );
        }
        if !self.owns_surface {
            if let Some(worker) = &self.worker {
                let surface = engine
                    .renderer
                    .take_prepared_window_surface()
                    .context("missing window surface for render worker")?;
                ensure!(
                    matches!(
                        worker
                            .submit(Command::Attach(surface, config.clone()))?
                            .wait()?,
                        Reply::Attached
                    ),
                    "invalid window attach receipt"
                );
            } else {
                let seed = engine.renderer.lend_window_renderer()?;
                self.worker = Some(NativeRenderWorker::spawn(
                    move || {
                        Ok(Owner {
                            renderer: Renderer::from_window_renderer_seed(seed),
                            view: ViewInstance::default(),
                            world: WorldRenderCache::default(),
                            labels: Default::default(),
                            glue: SourceGammaPresentation::default(),
                            presented_scene: None,
                        })
                    },
                    Owner::consume,
                )?);
            }
            self.owns_surface = true;
        }
        self.window_config = Some(config);
        Ok(())
    }

    pub(super) fn receive(&mut self, client: &mut Client, engine: &mut Engine) -> Result<()> {
        let Some(Pending { reply, publication }) = self.pending.take() else {
            return Ok(());
        };
        let started = client.profile.enabled().then(Instant::now);
        let reply = reply.wait()?;
        if let Some(started) = started {
            client
                .profile
                .record("worker_receipt_wait", started.elapsed());
        }
        self.finish(client, engine, publication, reply)
    }

    fn poll(&mut self, client: &mut Client, engine: &mut Engine) -> Result<()> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(());
        };
        let reply = match pending.reply.try_recv() {
            Ok(reply) => reply?,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => anyhow::bail!("world render worker disconnected"),
        };
        let publication = self.pending.take().expect("polled world frame").publication;
        self.finish(client, engine, publication, reply)
    }

    fn finish(
        &mut self,
        client: &mut Client,
        engine: &mut Engine,
        pending: Publication,
        reply: Reply,
    ) -> Result<()> {
        let Reply::Frame(frame) = reply else {
            anyhow::bail!("invalid world frame receipt");
        };
        if let Some(sample) = frame.profile {
            client.profile.record("worker_compose", sample.compose);
            client.profile.record("worker_render", sample.render);
            for (name, count) in [
                ("worker_render_items", sample.world.render_item_count()),
                (
                    "worker_items_examined",
                    sample.world.render_items_examined(),
                ),
                ("worker_items_updated", sample.world.render_items_updated()),
                ("worker_items_rebuilt", sample.world.render_items_rebuilt()),
            ] {
                client.profile.counter(name, u64::from(count));
            }
        }
        self.render_thread = frame.thread;
        if pending.sequence != self.last_render_sequence + 1 {
            self.non_fifo_frames += 1;
        }
        self.last_render_sequence = pending.sequence;
        let ui = client.session.active_ui_mut();
        let ui_epoch_matches = match (&pending.ui_epoch, &ui) {
            (None, None) => true,
            (Some(epoch), Some(ui)) => Arc::ptr_eq(epoch, &ui.paint_epoch()),
            _ => false,
        };
        if ui_epoch_matches {
            if let (Some(receipt), Some(ui)) = (frame.overlay, ui) {
                ui.render = receipt.render;
                ui.acknowledge_paint(receipt.installed);
            }
        }
        ensure!(
            frame.failed_pipelines == 0,
            "background world graphics pipeline compilation failed for {} request(s)",
            frame.failed_pipelines
        );
        if frame.presented {
            if let (Some(turn), Some(finished)) = (pending.turn, frame.input_presented) {
                self.record_turn(turn, finished);
            }
            if pending.world {
                self.world_presented += 1;
            } else {
                self.glue_presented += 1;
            }
            client.frames += 1;
            if ui_epoch_matches
                && pending.size == engine.size()
                && engine.lifecycle_state() == myth::app::AppLifecycleState::Active
                && client.worker_scene(engine) == Some((pending.scene, pending.world))
                && !client.cover.active
                && !client.present_held()
            {
                client.nameplates.apply_witness(if frame.ready {
                    pending.witness
                } else {
                    DrawnWitness::default()
                });
            }
        }
        if frame.lost {
            self.release_surface(engine, false)?;
            engine.renderer.request_window_surface_recovery();
        }
        Ok(())
    }

    pub(super) fn release_surface(
        &mut self,
        engine: &mut Engine,
        return_to_main: bool,
    ) -> Result<()> {
        if !self.owns_surface {
            return Ok(());
        }
        ensure!(
            self.pending.is_none(),
            "release requires receiving the world frame first"
        );
        let worker = self
            .worker
            .as_ref()
            .context("missing window render worker")?;
        let Reply::Detached(surface) = worker.submit(Command::Detach)?.wait()? else {
            anyhow::bail!("invalid window detach receipt");
        };
        self.owns_surface = false;
        if return_to_main {
            if let Some(surface) = surface {
                engine.renderer.resume_with_prepared_surface(surface)?;
            } else {
                engine.renderer.request_window_surface_recovery();
            }
        }
        Ok(())
    }

    pub(super) fn record_sync_world(&mut self) {
        if self.enabled {
            self.world_fallback_frames += 1;
        } else {
            self.world_presented += 1;
        }
    }

    pub(super) fn sample_turn(&self, client: &Client, engine: &Engine) -> Option<Turn> {
        let turn = self.turn_probe.as_ref()?.active?;
        if turn.received.elapsed() > Duration::from_millis(500) {
            return None;
        }
        let current = live_projection(client, engine)?;
        // Compare the camera basis. The translation column can change during
        // idle sway even when the turn has yet to reach the view.
        current[..12]
            .iter()
            .zip(&turn.projection[..12])
            .any(|(now, before)| (now - before).abs() > 0.0001)
            .then_some(turn)
    }

    pub(super) fn record_turn(&mut self, turn: Turn, finished: Instant) {
        let Some(probe) = &mut self.turn_probe else {
            return;
        };
        if probe
            .active
            .is_some_and(|current| current.sequence == turn.sequence)
        {
            probe.active = None;
        }
        probe.samples.push(serde_json::json!({
            "sequence": turn.sequence,
            "key": turn.key,
            "client_input_to_present_return_ms": (finished - turn.received).as_secs_f64() * 1000.0,
        }));
    }

    pub(super) fn write_receipt(&self) -> Result<()> {
        let Some(path) = &self.receipt_path else {
            return Ok(());
        };
        let receipt = serde_json::json!({
            "schema": 1,
            "pid": std::process::id(),
            "mode": if self.enabled { "worker" } else { "sync" },
            "update_thread": format!("{:?}", self.update_thread),
            "render_thread": format!("{:?}", self.render_thread),
            "world_presented": self.world_presented,
            "glue_presented": self.glue_presented,
            "world_fallback_frames": self.world_fallback_frames,
            "world_fallback_reason": self.fallback_reason,
            "non_fifo_frames": self.non_fifo_frames,
            "max_in_flight": self.max_in_flight,
            "client_turn_probe": self.turn_probe.as_ref().map(|probe| serde_json::json!({
                "non_repeat_key_presses": probe.received,
                "samples": probe.samples,
            })),
        });
        std::fs::write(path, serde_json::to_vec_pretty(&receipt)?)
            .with_context(|| format!("write render mode receipt {}", path.display()))
    }
}

impl Client {
    fn worker_scene(&self, engine: &Engine) -> Option<(SceneHandle, bool)> {
        let active = engine.scene_manager.active_handle()?;
        if self.window_world_active() {
            let scene = self.world.as_ref()?.client_actor_scene_handle();
            return (scene == active).then_some((scene, true));
        }
        (self.session.state != ClientState::InWorld
            && self.world.is_none()
            && !self.cover.active
            && active == self.empty_scene)
            .then_some((active, false))
    }

    pub(super) fn poll_window_worker(&mut self, engine: &mut Engine) -> Result<()> {
        let Some(mut dispatch) = self.window_dispatch.take() else {
            return Ok(());
        };
        let result = dispatch.poll(self, engine);
        self.window_dispatch = Some(dispatch);
        result
    }

    pub(super) fn probe_window_turn(&mut self, engine: &Engine, event: &WindowEvent) {
        if self
            .window_dispatch
            .as_ref()
            .is_none_or(|d| d.turn_probe.is_none())
            || !self.window_world_active()
        {
            return;
        }
        let WindowEvent::KeyboardInput { event, .. } = event else {
            return;
        };
        if !event.state.is_pressed() || event.repeat {
            return;
        }
        let key = match event.physical_key {
            PhysicalKey::Code(KeyCode::ArrowLeft) => "left",
            PhysicalKey::Code(KeyCode::ArrowRight) => "right",
            _ => return,
        };
        let received = Instant::now();
        if let Some(projection) = live_projection(self, engine) {
            if let Some(probe) = self
                .window_dispatch
                .as_mut()
                .and_then(|d| d.turn_probe.as_mut())
            {
                probe.received += 1;
                probe.active = Some(Turn {
                    sequence: probe.received,
                    received,
                    projection,
                    key,
                });
            }
        }
    }

    pub(super) fn window_world_active(&self) -> bool {
        self.session.state == ClientState::InWorld
            && !self.cover.active
            && !self.present_held()
            && !self.fx_waiting_for_world
            && self
                .world
                .as_ref()
                .is_some_and(WorldView::can_capture_owned_composition)
    }

    pub(super) fn release_window_worker(
        &mut self,
        engine: &mut Engine,
        return_to_main: bool,
        closing: bool,
    ) -> Result<()> {
        let Some(mut dispatch) = self.window_dispatch.take() else {
            return Ok(());
        };
        let result = (|| {
            dispatch.receive(self, engine)?;
            dispatch.release_surface(engine, return_to_main)?;
            if closing {
                dispatch.write_receipt()?;
            }
            Ok(())
        })();
        self.window_dispatch = Some(dispatch);
        result
    }
}
