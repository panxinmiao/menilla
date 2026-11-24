//! Headless timing for the same fixed-tick scene in each rendering mode.
//! Queue acceptance is observed on return from successful submission. GPU
//! completion is observed after an equal per-frame device fence in each mode.

use std::time::{Duration, Instant};

use anyhow::{Result, bail, ensure};
use myth::scene::SceneFrameId;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimingMode {
    Live,
    Serial,
    Threaded,
}

impl TimingMode {
    pub fn parse(mode: &str) -> Result<Self> {
        match mode {
            "live" => Ok(Self::Live),
            "serial" => Ok(Self::Serial),
            "threaded" => Ok(Self::Threaded),
            _ => bail!("unknown timing mode {mode:?}. Expected live, serial or threaded"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Serial => "serial",
            Self::Threaded => "threaded",
        }
    }
}

#[derive(Clone, Copy)]
pub struct TimingConfig {
    pub warmup: u32,
    pub samples: u32,
    pub gpu_fence: bool,
}

impl Default for TimingConfig {
    fn default() -> Self {
        Self {
            warmup: 60,
            samples: 600,
            gpu_fence: true,
        }
    }
}

impl TimingConfig {
    pub fn total_frames(self) -> Result<u32> {
        ensure!(self.samples >= 2, "timing requires two sampled frames");
        self.warmup
            .checked_add(self.samples)
            .ok_or_else(|| anyhow::anyhow!("timing frame count overflow"))
    }
}

/// All phases use the same monotonic clock, including the worker's timestamps.
#[derive(Clone, Copy)]
pub struct ProducerTimes {
    pub tick: u64,
    pub scene_frame: SceneFrameId,
    pub input: Instant,
    pub world_ready: Instant,
    /// End of publication or snapshot capture, immediately before dispatch.
    pub producer_ready: Instant,
    pub source_order_anchor_capture: Option<(Duration, usize)>,
}

#[derive(Clone, Copy)]
pub struct RenderTimes {
    pub scene_frame: SceneFrameId,
    pub submission_serial: u64,
    pub prepare_started: Instant,
    pub queue_accepted: Instant,
    pub gpu_complete: Option<Instant>,
}

pub struct TimingRun {
    mode: TimingMode,
    config: TimingConfig,
    total_frames: u32,
    completed: u32,
    first_sample: Option<Instant>,
    previous: Option<(ProducerTimes, RenderTimes)>,
    rows: Vec<Row>,
}

impl TimingRun {
    pub fn new(mode: TimingMode, config: TimingConfig) -> Result<Self> {
        let total_frames = config.total_frames()?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(config.samples as usize)?;
        Ok(Self {
            mode,
            config,
            total_frames,
            completed: 0,
            first_sample: None,
            previous: None,
            rows,
        })
    }

    /// Record every receipt in order, including warmup, to detect dropped,
    /// duplicated or mismatched publications before computing any statistics.
    pub fn record(&mut self, producer: ProducerTimes, render: RenderTimes) -> Result<()> {
        let tick = producer.tick;
        ensure!(
            self.completed < self.total_frames,
            "extra receipt at tick {tick}"
        );
        ensure!(
            producer.scene_frame == render.scene_frame
                && render.scene_frame.publication() > 0
                && render.submission_serial > 0,
            "publication identity mismatch at tick {tick}"
        );
        ensure!(
            producer.input <= producer.world_ready
                && producer.world_ready <= producer.producer_ready
                && producer.producer_ready <= render.prepare_started
                && render.prepare_started <= render.queue_accepted
                && render
                    .gpu_complete
                    .is_none_or(|time| render.queue_accepted <= time),
            "invalid phase order at tick {tick}"
        );
        ensure!(
            render.gpu_complete.is_some() == self.config.gpu_fence,
            "inconsistent GPU fence policy at tick {tick}"
        );
        if let Some((previous_input, previous_render)) = self.previous {
            ensure!(
                previous_input.tick.checked_add(1) == Some(tick)
                    && previous_render.submission_serial.checked_add(1)
                        == Some(render.submission_serial)
                    && previous_render.scene_frame.scene_id() == render.scene_frame.scene_id()
                    && previous_render.scene_frame.publication() < render.scene_frame.publication(),
                "non-FIFO receipt at tick {tick}"
            );
            ensure!(
                previous_input.input <= producer.input
                    && previous_render.queue_accepted <= render.queue_accepted
                    && previous_render.gpu_complete <= render.gpu_complete,
                "non-monotonic clock observation at tick {tick}"
            );
        }
        if self.completed >= self.config.warmup {
            let first_sample = *self.first_sample.get_or_insert(producer.input);
            let cadence =
                self.rows.last().and(self.previous).map(|(_, previous)| {
                    elapsed_ms(previous.queue_accepted, render.queue_accepted)
                });
            self.rows.push(Row {
                tick,
                scene_id: producer.scene_frame.scene_id(),
                publication: producer.scene_frame.publication(),
                submission_serial: render.submission_serial,
                input_ms: elapsed_ms(first_sample, producer.input),
                world_ready_ms: elapsed_ms(first_sample, producer.world_ready),
                producer_ready_ms: elapsed_ms(first_sample, producer.producer_ready),
                source_order_anchor_capture_ms: producer
                    .source_order_anchor_capture
                    .map(|(duration, _)| duration.as_secs_f64() * 1000.),
                source_order_anchor_count: producer
                    .source_order_anchor_capture
                    .map(|(_, count)| count),
                prepare_started_ms: elapsed_ms(first_sample, render.prepare_started),
                queue_accepted_ms: elapsed_ms(first_sample, render.queue_accepted),
                gpu_complete_ms: render
                    .gpu_complete
                    .map(|time| elapsed_ms(first_sample, time)),
                queue_accept_cadence_ms: cadence,
                input_to_submit_ms: elapsed_ms(producer.input, render.queue_accepted),
                input_to_gpu_complete_ms: render
                    .gpu_complete
                    .map(|time| elapsed_ms(producer.input, time)),
            });
        }
        self.previous = Some((producer, render));
        self.completed += 1;
        Ok(())
    }

    pub fn finish(self) -> Result<Value> {
        ensure!(
            self.completed == self.total_frames,
            "got {} of {} expected timing receipts",
            self.completed,
            self.total_frames
        );
        let cadence = summarize(
            self.rows
                .iter()
                .filter_map(|row| row.queue_accept_cadence_ms),
        );
        let submit = summarize(self.rows.iter().map(|row| row.input_to_submit_ms));
        let gpu_complete = summarize(
            self.rows
                .iter()
                .filter_map(|row| row.input_to_gpu_complete_ms),
        );
        let submission_overlap = producer_overlap(&self.rows, |row| Some(row.queue_accepted_ms));
        let fenced_overlap = self
            .config
            .gpu_fence
            .then(|| producer_overlap(&self.rows, |row| row.gpu_complete_ms));
        Ok(json!({
            "mode": self.mode.as_str(),
            "warmup_frames": self.config.warmup,
            "sample_frames": self.config.samples,
            "per_frame_gpu_fence": self.config.gpu_fence,
            "clock": "monotonic wall clock relative to the first sampled input",
            "input_ms": "fixed simulation tick starts on the producer",
            "producer_ready_ms": "publication or snapshot finished before dispatch",
            "source_order_anchor_capture_ms": "owned source-order capture on the producer, inside publication",
            "queue_accepted_ms": "successful renderer submission returned",
            "gpu_complete_ms": "device fence returned, including GPU queue wait",
            "percentiles": "nearest rank",
            "summary": {
                "queue_accept_cadence_ms": cadence,
                "input_to_submit_ms": submit,
                "input_to_gpu_complete_ms": gpu_complete,
            },
            "producer_update_overlap_with_previous_render": {
                "frame_pairs_observed": self.rows.len() - 1,
                "through_queue_accept": submission_overlap,
                "through_gpu_fence": fenced_overlap,
            },
            "frames": self.rows,
        }))
    }
}

#[derive(Serialize)]
struct Row {
    tick: u64,
    scene_id: u32,
    publication: u64,
    submission_serial: u64,
    input_ms: f64,
    world_ready_ms: f64,
    producer_ready_ms: f64,
    source_order_anchor_capture_ms: Option<f64>,
    source_order_anchor_count: Option<usize>,
    prepare_started_ms: f64,
    queue_accepted_ms: f64,
    gpu_complete_ms: Option<f64>,
    queue_accept_cadence_ms: Option<f64>,
    input_to_submit_ms: f64,
    input_to_gpu_complete_ms: Option<f64>,
}

#[derive(Serialize)]
struct Summary {
    count: usize,
    mean: f64,
    p95: f64,
    p99: f64,
}

#[derive(Default, Serialize)]
struct Overlap {
    pairs_overlapped: usize,
    total_ms: f64,
}

fn producer_overlap(rows: &[Row], consumer_end: impl Fn(&Row) -> Option<f64>) -> Overlap {
    let mut overlap = Overlap::default();
    for pair in rows.windows(2) {
        let previous = &pair[0];
        let next = &pair[1];
        if let Some(end) = consumer_end(previous) {
            let start = previous.prepare_started_ms.max(next.input_ms);
            let end = end.min(next.world_ready_ms);
            if end > start {
                overlap.pairs_overlapped += 1;
                overlap.total_ms += end - start;
            }
        }
    }
    overlap
}

fn summarize(samples: impl Iterator<Item = f64>) -> Option<Summary> {
    let mut samples: Vec<_> = samples.collect();
    let count = samples.len();
    if count == 0 {
        return None;
    }
    samples.sort_unstable_by(f64::total_cmp);
    let percentile = |rank: u64| samples[(count as u64 * rank).div_ceil(100) as usize - 1];
    Some(Summary {
        count,
        mean: samples.iter().sum::<f64>() / count as f64,
        p95: percentile(95),
        p99: percentile(99),
    })
}

fn elapsed_ms(start: Instant, end: Instant) -> f64 {
    end.duration_since(start).as_secs_f64() * 1000.
}
