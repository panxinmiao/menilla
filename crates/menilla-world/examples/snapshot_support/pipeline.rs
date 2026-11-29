use super::{
    mixed::{GxPublication, Mixed},
    native::{HEIGHT, WIDTH, advance, depth_buffer, depth_witness, read_attachments, sync_cells},
    timing::{ProducerTimes, RenderTimes, TimingConfig, TimingMode, TimingRun},
};
use anyhow::{Context, Result, ensure};
use menilla_assets::static_gx::StaticGxPass;
use menilla_world::{WorldView, runtime::source_order::FrozenSourceOrder};
use myth::{
    prelude::{Engine, NodeHandle, Scene},
    renderer::{
        OwnedViewExtractor, OwnedViewSnapshot, Renderer, RendererInitConfig, RendererSettings,
        ViewInstance,
        graph::core::HookStage,
        native_pipeline::{NativeRenderReceipt, NativeRenderWorker},
    },
    wgpu,
};
use serde_json::Value;
use std::{cell::Cell, collections::VecDeque, ffi::OsString, time::Instant};

#[derive(Clone, Copy)]
pub enum HarnessMode {
    Borrowed,
    Serial,
    Threaded,
    Timing(TimingMode, TimingConfig),
}

impl HarnessMode {
    pub fn parse(mut args: impl Iterator<Item = OsString>, usage: &'static str) -> Result<Self> {
        let Some(flag) = args.next() else {
            return Ok(Self::Borrowed);
        };
        let mode = args.next().context(usage)?;
        let mode = TimingMode::parse(mode.to_str().context(usage)?)?;
        let result = match (flag.to_str(), mode) {
            (Some("--snapshot"), TimingMode::Serial) => Self::Serial,
            (Some("--snapshot"), TimingMode::Threaded) => Self::Threaded,
            (Some("--timing"), mode) => {
                let mut config = TimingConfig::default();
                if let Some(warmup) = args.next() {
                    config.warmup = warmup.to_str().context(usage)?.parse()?;
                    let samples = args.next().context(usage)?;
                    config.samples = samples.to_str().context(usage)?.parse()?;
                }
                config.total_frames()?;
                Self::Timing(mode, config)
            }
            _ => anyhow::bail!("{usage}"),
        };
        ensure!(args.next().is_none(), "{usage}");
        Ok(result)
    }
}

pub struct OwnedFrame {
    pub view: OwnedViewSnapshot,
    pub gx_and_order: Option<(GxPublication, FrozenSourceOrder)>,
    pub report_gx: bool,
}

pub struct ConsumedFrame {
    pub times: RenderTimes,
    pub attachments: Option<(Vec<u8>, Vec<u8>)>,
    pub ordered: usize,
    pub gx_evidence: Option<Value>,
}

pub struct OwnedConsumer {
    renderer: Renderer,
    view: ViewInstance,
    gx: StaticGxPass,
    depth: Option<wgpu::Buffer>,
    gpu_fence: bool,
}

impl OwnedConsumer {
    pub fn new(
        init: RendererInitConfig,
        settings: RendererSettings,
        adapter: &wgpu::AdapterInfo,
        read_pixels: bool,
        gpu_fence: bool,
    ) -> Result<Self> {
        let renderer = start_renderer(init, settings, adapter)?;
        let depth = read_pixels.then(|| depth_buffer(&renderer)).transpose()?;
        Ok(Self {
            renderer,
            view: ViewInstance::new(),
            gx: StaticGxPass::default(),
            depth,
            gpu_fence,
        })
    }

    pub fn consume(&mut self, frame: OwnedFrame) -> Result<ConsumedFrame> {
        let scene_frame = frame.view.frame_id();
        let ordered_count = Cell::new(0);
        let prepare_started = Instant::now();
        let mut view = self
            .renderer
            .begin_snapshot_view(&mut self.view, frame.view)?;
        let mixed = frame.gx_and_order.is_some();
        if let Some((gx, order)) = frame.gx_and_order {
            view = gx.wire_extracted(
                &mut self.gx,
                view,
                scene_frame.scene_id(),
                order,
                &ordered_count,
            )?;
        }
        if let Some(depth) = &self.depth {
            view = view.add_custom_pass(HookStage::BeforePostProcess, depth_witness(depth));
        }
        let output = view
            .render_with_output()
            .context("owned view did not submit")?;
        let queue_accepted = Instant::now();
        let gpu_complete = fence_gpu(&self.renderer, self.gpu_fence)?;
        ensure!(
            output.scene_frame == scene_frame && output.is_valid(),
            "owned view submitted a different scene publication"
        );
        let attachments = self
            .depth
            .as_ref()
            .map(|depth| read_attachments(&mut self.renderer, depth))
            .transpose()?;
        let gx_evidence = (mixed && frame.report_gx).then(|| self.gx.stats());
        Ok(ConsumedFrame {
            times: RenderTimes {
                scene_frame,
                submission_serial: output.submission_serial,
                prepare_started,
                queue_accepted,
                gpu_complete,
            },
            attachments,
            ordered: ordered_count.get(),
            gx_evidence,
        })
    }
}

pub type RenderWorker = NativeRenderWorker<OwnedFrame, ConsumedFrame>;

pub fn start_worker(
    init: RendererInitConfig,
    settings: RendererSettings,
    adapter: wgpu::AdapterInfo,
    read_pixels: bool,
    gpu_fence: bool,
) -> Result<RenderWorker> {
    Ok(RenderWorker::spawn(
        move || {
            OwnedConsumer::new(init, settings, &adapter, read_pixels, gpu_fence)
                .map_err(|error| myth::Error::General(format!("{error:#}")))
        },
        |owner, frame| {
            owner
                .consume(frame)
                .map_err(|error| myth::Error::General(format!("{error:#}")))
        },
    )?)
}

pub enum ParityConsumer {
    Serial(Box<OwnedConsumer>),
    Threaded(RenderWorker),
}

impl ParityConsumer {
    pub fn start(
        mode: HarnessMode,
        init: RendererInitConfig,
        settings: RendererSettings,
        adapter: &wgpu::AdapterInfo,
    ) -> Result<Option<Self>> {
        match mode {
            HarnessMode::Borrowed => Ok(None),
            HarnessMode::Serial => Ok(Some(Self::Serial(Box::new(OwnedConsumer::new(
                init, settings, adapter, true, false,
            )?)))),
            HarnessMode::Threaded => Ok(Some(Self::Threaded(start_worker(
                init,
                settings,
                adapter.clone(),
                true,
                false,
            )?))),
            HarnessMode::Timing(..) => unreachable!("timing owns a separate loop"),
        }
    }

    pub fn consume(&mut self, frame: OwnedFrame) -> Result<ConsumedFrame> {
        match self {
            Self::Serial(owner) => owner.consume(frame),
            Self::Threaded(worker) => Ok(worker.submit(frame)?.wait()?),
        }
    }

    pub fn finish(self) -> Result<()> {
        if let Self::Threaded(worker) = self {
            worker.finish()?;
        }
        Ok(())
    }
}

pub fn fence_gpu(renderer: &Renderer, enabled: bool) -> Result<Option<Instant>> {
    if !enabled {
        return Ok(None);
    }
    renderer
        .device()
        .context("missing Vulkan device")?
        .poll(wgpu::PollType::wait_indefinitely())?;
    Ok(Some(Instant::now()))
}

fn start_renderer(
    init: RendererInitConfig,
    settings: RendererSettings,
    adapter: &wgpu::AdapterInfo,
) -> Result<Renderer> {
    let mut renderer = Renderer::new(init, settings);
    pollster::block_on(renderer.init_headless(WIDTH, HEIGHT, None))?;
    ensure!(
        renderer.wgpu_ctx().and_then(|ctx| ctx.adapter_info()) == Some(adapter),
        "snapshot consumer selected a different Vulkan adapter"
    );
    Ok(renderer)
}

enum TimingConsumer {
    Live(Box<Renderer>, ViewInstance),
    Serial(Box<OwnedConsumer>),
    Threaded(RenderWorker),
}

pub struct TimingFixture<'a> {
    pub world: &'a mut WorldView,
    pub engine: &'a mut Engine,
    pub scene: &'a mut Scene,
    pub cells: &'a [(NodeHandle, NodeHandle)],
    pub mixed: &'a mut Mixed,
}

impl TimingFixture<'_> {
    pub fn measure(
        self,
        mode: TimingMode,
        config: TimingConfig,
        init: RendererInitConfig,
        settings: RendererSettings,
        adapter: &wgpu::AdapterInfo,
    ) -> Result<Value> {
        let mut consumer = match mode {
            TimingMode::Live => TimingConsumer::Live(
                Box::new(start_renderer(init, settings, adapter)?),
                ViewInstance::new(),
            ),
            TimingMode::Serial => TimingConsumer::Serial(Box::new(OwnedConsumer::new(
                init,
                settings,
                adapter,
                false,
                config.gpu_fence,
            )?)),
            TimingMode::Threaded => TimingConsumer::Threaded(start_worker(
                init,
                settings,
                adapter.clone(),
                false,
                config.gpu_fence,
            )?),
        };
        let mut capture = OwnedViewExtractor::default();
        let mut timing = TimingRun::new(mode, config)?;
        let mut pending = VecDeque::<(ProducerTimes, NativeRenderReceipt<ConsumedFrame>)>::new();
        let total = config.total_frames()?;
        let mut last_witness = None;
        for tick in 1..=total {
            // One rendering and one waiting snapshot are the maximum. Wait
            // before sampling the next input so stale input cannot accumulate.
            if pending.len() == 2 {
                let (producer, receipt) = pending.pop_front().unwrap();
                record_consumed(&mut timing, &mut last_witness, producer, receipt.wait()?)?;
            }
            let input = Instant::now();
            advance(self.world, self.engine, tick)?;
            let world_ready = Instant::now();
            let source = self
                .engine
                .scene_manager
                .active_scene()
                .context("no streamed world")?;
            sync_cells(source, self.scene, self.cells)?;
            let gx = self
                .mixed
                .prepare(self.world, source, &self.engine.assets, self.scene)?;
            let camera = source.active_camera.context("no streamed camera")?;
            let camera_world = source
                .world_transform(camera)
                .context("invalid streamed camera pose")?;
            let sample = source
                .camera(camera)
                .and_then(|camera| camera.sample_for_world(&camera_world))
                .context("invalid streamed camera sample")?;
            let time = self.engine.frame_time();
            let frame = self.scene.publish_frame();
            let scene_frame = frame.id();

            let producer_times = |source_order_anchor_capture| ProducerTimes {
                tick: u64::from(time.frame_count),
                scene_frame,
                input,
                world_ready,
                producer_ready: Instant::now(),
                source_order_anchor_capture,
            };
            if let TimingConsumer::Live(renderer, view) = &mut consumer {
                let producer = producer_times(None);
                let prepare_started = Instant::now();
                let order = self.mixed.freeze_order(&frame, camera_world)?;
                let composer = renderer
                    .begin_view(
                        myth::renderer::ViewWorld::with_transparent_companions(
                            &frame,
                            order.depth_companions(),
                        ),
                        view,
                        &sample,
                        &self.engine.assets,
                        time,
                    )
                    .context("ordinary projected view unavailable")?;
                self.mixed
                    .wire_live(
                        composer,
                        gx,
                        frame.id().scene_id(),
                        &self.engine.assets,
                        &order,
                    )?
                    .render();
                let queue_accepted = Instant::now();
                ensure!(
                    renderer
                        .latest_rdg_diagnostics()
                        .is_some_and(|result| result.queue_submitted()),
                    "ordinary projected view did not submit"
                );
                timing.record(
                    producer,
                    RenderTimes {
                        scene_frame,
                        submission_serial: view.submission_serial(),
                        prepare_started,
                        queue_accepted,
                        gpu_complete: fence_gpu(renderer, config.gpu_fence)?,
                    },
                )?;
                if tick == total {
                    last_witness = Some(self.mixed.live_witness());
                }
                continue;
            }

            let anchor_started = Instant::now();
            let order = self.mixed.freeze_order(&frame, camera_world)?;
            let anchor_capture = (anchor_started.elapsed(), order.anchor_count());
            let view = capture.capture_with_transparent_companions(
                &frame,
                &sample,
                &self.engine.assets,
                time,
                order.depth_companions(),
            )?;
            drop(frame);
            let packet = OwnedFrame {
                view,
                gx_and_order: Some((gx, order)),
                report_gx: tick == total,
            };
            let producer = producer_times(Some(anchor_capture));
            match &mut consumer {
                TimingConsumer::Serial(owner) => {
                    record_consumed(
                        &mut timing,
                        &mut last_witness,
                        producer,
                        owner.consume(packet)?,
                    )?;
                }
                TimingConsumer::Threaded(worker) => {
                    pending.push_back((producer, worker.submit(packet)?))
                }
                TimingConsumer::Live(..) => {
                    unreachable!("live submission consumes the borrowed publication")
                }
            }
        }
        for (producer, receipt) in pending {
            record_consumed(&mut timing, &mut last_witness, producer, receipt.wait()?)?;
        }
        if let TimingConsumer::Threaded(worker) = consumer {
            worker.finish()?;
        }
        let (gx, ordered) = last_witness.context("missing final draw witness")?;
        ensure!(
            gx["replacement_frames"].as_u64() == Some(u64::from(total))
                && gx["last_replaced_items"].as_u64().is_some_and(|n| n > 0)
                && gx["texture_layer_copies"].as_u64().is_some_and(|n| n > 0)
                && ordered > 0,
            "timed render drifted from the mixed GX and transparent workload"
        );
        let mut report = timing.finish()?;
        report["draw_witness"] = serde_json::json!({
            "retained_gx": gx,
            "source_order_entries": ordered,
        });
        Ok(report)
    }
}

fn record_consumed(
    timing: &mut TimingRun,
    last_witness: &mut Option<(Value, usize)>,
    producer: ProducerTimes,
    rendered: ConsumedFrame,
) -> Result<()> {
    if let Some(gx) = rendered.gx_evidence {
        *last_witness = Some((gx, rendered.ordered));
    }
    timing.record(producer, rendered.times)
}
