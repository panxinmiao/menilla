//! Opt-in, bounded measurements of the real viewer and renderer paths.
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use menilla_world::ModelPublicationProfile;
use myth::renderer::Renderer;
use serde_json::{json, Value};

const WARMUP: Duration = Duration::from_secs(10);
const MAX_SAMPLES: usize = 2048;
const MAX_MODEL_PUBLICATION_SAMPLES: usize = 16_384;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}

fn model_observer_qpc_frequency() -> Option<i64> {
    #[cfg(windows)]
    {
        let mut frequency = 0;
        // The OS call writes a counter frequency into this live out parameter.
        (unsafe { QueryPerformanceFrequency(&mut frequency) } != 0 && frequency > 0)
            .then_some(frequency)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn model_observer_qpc() -> Option<i64> {
    #[cfg(windows)]
    {
        let mut tick = 0;
        // The OS call writes the current QPC value into this live out parameter.
        (unsafe { QueryPerformanceCounter(&mut tick) } != 0).then_some(tick)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn elapsed_ns(elapsed: Duration) -> u64 {
    elapsed.as_nanos().min(u64::MAX as u128) as u64
}

struct ModelPublicationSample {
    engine_tick: u64,
    qpc: Option<i64>,
    elapsed: Duration,
    publication: ModelPublicationProfile,
}

impl ModelPublicationSample {
    fn report(&self) -> Value {
        let publication = &self.publication;
        let mut report = json!({
            "engine_tick": self.engine_tick,
            "qpc": self.qpc,
            "elapsed_ns": elapsed_ns(self.elapsed),
            "bindings": publication.bindings,
            "parts": publication.parts,
            "entities": publication.entities,
            "constant_publications": publication.constant_publications,
            "visible_parts": publication.visible_parts,
            "writer_reuses": publication.writer_reuses,
            "part_writes": publication.part_writes,
            "scene_visibility_reused": publication.scene_visibility_reused,
        });
        if publication.legacy_timings_available() {
            report["legacy_timings_ns"] = json!(publication
                .timings()
                .into_iter()
                .map(|(stage, duration)| (stage, elapsed_ns(duration)))
                .collect::<BTreeMap<_, _>>());
        }
        #[cfg(feature = "scene-profile")]
        if publication.classification_profiled {
            report["sampled_classification"] = json!({
                "phase": publication.classification_sample_phase,
                "stride": 64,
                "samples": publication.classification_samples,
                "missing_roots": publication.classification_missing_roots,
                "light_models": publication.classification_light_models,
                "geometry_changes": publication.classification_geometry_changes,
                "entities": publication.classification_entities,
                "fades": publication.classification_fades,
                "fade_radius_le7": publication.classification_fade_radius_le7,
                "fade_radius_gt7": publication.classification_fade_radius_gt7,
                "fade_radius_nonfinite": publication.classification_fade_radius_nonfinite,
                "no_authored_bounds": publication.classification_no_authored_bounds,
                "pure_static_rows": publication.classification_pure_static_rows,
                "props": publication.classification_props,
                "ground": publication.classification_ground,
                "empty_clock_pairs": publication.classification_empty_clock_pairs,
                "empty_clock_time_ns": elapsed_ns(publication.classification_empty_clock_time),
                "timing_sums_ns": publication.classification_timings().into_iter()
                    .map(|(stage, duration)| (stage, elapsed_ns(duration)))
                    .collect::<BTreeMap<_, _>>(),
            });
        }
        report
    }
}

struct ModelPublicationObserver {
    mode: &'static str,
    limit: usize,
    qpc_frequency: Option<i64>,
    last_tick: Option<u64>,
    observed: u64,
    samples: Vec<ModelPublicationSample>,
}

impl ModelPublicationObserver {
    fn from_environment() -> Option<Self> {
        let mode = ModelPublicationProfile::observer_mode()?;
        let limit = std::env::var("MENILLA_MODEL_PUBLICATION_OBSERVER_MAX_SAMPLES")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .map_or(MAX_MODEL_PUBLICATION_SAMPLES, |limit| {
                limit.clamp(1, MAX_MODEL_PUBLICATION_SAMPLES)
            });
        Some(Self {
            mode,
            limit,
            qpc_frequency: model_observer_qpc_frequency(),
            last_tick: None,
            observed: 0,
            samples: Vec::new(),
        })
    }

    fn report(&self) -> Value {
        json!({
            "mode": self.mode,
            "supported": self.mode != "sparse" || cfg!(feature = "scene-profile"),
            "qpc_frequency": self.qpc_frequency,
            "engine_tick_semantics": "Upcoming Engine update tick immediately after NativeClient update",
            "qpc_semantics": "Host capture after world update, not publication start or presentation",
            "elapsed_semantics": "Whole publish_models call from WorldView; legacy and sparse timings are diagnostic children",
            "sampled_classification_semantics": "Deterministic rotating 1/64 binding sample; counts overlap; timing sums cover sampled rows only and are not full-frame times",
            "retention": "First samples after warmup; observed_samples includes later publications",
            "sample_limit": self.limit,
            "observed_samples": self.observed,
            "retained_samples": self.samples.len(),
            "dropped_at_sample_limit": self.observed.saturating_sub(self.samples.len() as u64),
            "samples": self.samples.iter().map(ModelPublicationSample::report).collect::<Vec<_>>(),
        })
    }
}

struct Samples {
    values: Vec<f64>,
    count: u64,
    sum: f64,
    max: f64,
}
impl Default for Samples {
    fn default() -> Self {
        Self {
            values: Vec::new(),
            count: 0,
            sum: 0.,
            max: 0.,
        }
    }
}
impl Samples {
    fn record(&mut self, value: f64) {
        if !value.is_finite() {
            return;
        }
        self.count += 1;
        self.sum += value;
        self.max = self.max.max(value);
        if self.values.len() < MAX_SAMPLES {
            self.values.push(value);
        }
    }

    fn report(&self) -> Value {
        let mut sorted = self.values.clone();
        sorted.sort_unstable_by(f64::total_cmp);
        let percentile = |q: f64| {
            sorted
                .get(((sorted.len().saturating_sub(1)) as f64 * q).round() as usize)
                .copied()
        };
        json!({
            "count": self.count,
            "retained_samples": sorted.len(),
            "mean": if self.count == 0 { 0. } else { self.sum / self.count as f64 },
            "p50": percentile(0.5),
            "p95": percentile(0.95),
            "max": self.max,
        })
    }
}

pub(crate) struct FrameProfile {
    enabled: bool,
    created: Instant,
    warmup: Duration,
    stages: BTreeMap<String, Samples>,
    counters: BTreeMap<String, Samples>,
    last_attempt: Option<u64>,
    renderer_state: Value,
    model_publication: Option<ModelPublicationObserver>,
    #[cfg(any(test, feature = "test-support"))]
    current_stages: Option<BTreeMap<&'static str, u64>>,
    #[cfg(feature = "rdg-profile")]
    gpu: BTreeMap<String, Samples>,
    #[cfg(feature = "rdg-profile")]
    last_gpu_frame: Option<u64>,
}
impl Default for FrameProfile {
    fn default() -> Self {
        Self {
            enabled: std::env::var("MENILLA_PROFILE").is_ok_and(|value| value == "1"),
            created: Instant::now(),
            // A diagnostic observer delay only; source clocks and simulation
            // remain unchanged. Invalid or unrepresentable values keep 10 s.
            warmup: std::env::var("MENILLA_PROFILE_WARMUP_SECONDS")
                .ok()
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.)
                .and_then(|value| Duration::try_from_secs_f64(value).ok())
                .unwrap_or(WARMUP),
            stages: BTreeMap::new(),
            counters: BTreeMap::new(),
            last_attempt: None,
            renderer_state: Value::Null,
            model_publication: ModelPublicationObserver::from_environment(),
            #[cfg(any(test, feature = "test-support"))]
            current_stages: None,
            #[cfg(feature = "rdg-profile")]
            gpu: BTreeMap::new(),
            #[cfg(feature = "rdg-profile")]
            last_gpu_frame: None,
        }
    }
}
impl FrameProfile {
    /// Enable one diagnostic frame independently of aggregate profiling/warmup.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn begin_current_frame(&mut self) {
        self.current_stages
            .get_or_insert_with(BTreeMap::new)
            .clear();
    }

    /// Repeated sections with the same name contribute their summed CPU time.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn take_current_frame(&mut self) -> BTreeMap<&'static str, u64> {
        self.current_stages.take().unwrap_or_default()
    }

    pub(crate) fn configure_renderer(&self, _renderer: &mut Renderer) {
        #[cfg(feature = "rdg-profile")]
        if self.enabled {
            _renderer.set_rdg_gpu_timing_sample_interval(8);
        }
    }
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(crate) fn model_publication_observer_enabled(&self) -> bool {
        self.model_publication.is_some()
    }

    pub(crate) fn observe_model_publication(
        &mut self,
        engine_tick: u64,
        elapsed: Duration,
        publication: Option<ModelPublicationProfile>,
    ) {
        let (Some(observer), Some(publication)) = (&mut self.model_publication, publication)
        else {
            return;
        };
        if observer.last_tick == Some(engine_tick) || self.created.elapsed() < self.warmup {
            return;
        }
        observer.last_tick = Some(engine_tick);
        observer.observed = observer.observed.saturating_add(1);
        if observer.samples.len() < observer.limit {
            observer.samples.push(ModelPublicationSample {
                engine_tick,
                qpc: observer.qpc_frequency.and_then(|_| model_observer_qpc()),
                elapsed,
                publication,
            });
        }
    }

    pub(crate) fn counter(&mut self, name: &'static str, value: u64) {
        if self.ready() {
            self.counters
                .entry(name.into())
                .or_default()
                .record(value as f64);
        }
    }
    fn ready(&self) -> bool {
        self.enabled && self.created.elapsed() >= self.warmup
    }

    pub(crate) fn record(&mut self, name: &'static str, elapsed: Duration) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(stages) = self.current_stages.as_mut() {
            let stage = stages.entry(name).or_default();
            *stage = stage.saturating_add(elapsed.as_nanos().min(u64::MAX as u128) as u64);
        }
        if self.ready() {
            self.stages
                .entry(name.into())
                .or_default()
                .record(elapsed.as_secs_f64() * 1000.);
        }
    }

    pub(crate) fn observe_renderer(&mut self, renderer: &Renderer) {
        if !self.ready() {
            return;
        }
        if let Some(diagnostics) = renderer.latest_rdg_diagnostics() {
            if self.last_attempt != Some(diagnostics.attempt_id()) {
                self.last_attempt = Some(diagnostics.attempt_id());
                #[cfg(feature = "rdg-profile")]
                {
                    use myth::renderer::graph::core::{RdgDetailPhase, RdgFramePhase};
                    for phase in RdgFramePhase::ALL {
                        self.stages
                            .entry(format!("rdg_cpu/{phase:?}"))
                            .or_default()
                            .record(diagnostics.phase_elapsed_ns(phase) as f64 / 1_000_000.);
                    }
                    for phase in RdgDetailPhase::ALL {
                        self.stages
                            .entry(format!("rdg_cpu_detail/{phase:?}"))
                            .or_default()
                            .record(diagnostics.detail_elapsed_ns(phase) as f64 / 1_000_000.);
                    }
                }
                let world = diagnostics.render_world();
                for (name, value) in [
                    ("mutation_count", world.mutation_count()),
                    (
                        "hierarchy_dirty_roots",
                        world.hierarchy_dirty_roots_examined(),
                    ),
                    (
                        "hierarchy_parent_links",
                        world.hierarchy_dirty_parent_links_examined(),
                    ),
                    ("hierarchy_nodes_visited", world.hierarchy_nodes_visited()),
                    ("hierarchy_nodes_updated", world.hierarchy_nodes_updated()),
                    ("render_item_count", world.render_item_count()),
                    ("render_items_examined", world.render_items_examined()),
                    ("render_items_updated", world.render_items_updated()),
                    ("render_items_rebuilt", world.render_items_rebuilt()),
                    ("shadow_casters_examined", world.shadow_casters_examined()),
                ] {
                    self.counters
                        .entry(name.into())
                        .or_default()
                        .record(f64::from(value));
                }
                self.renderer_state = json!({
                    "renderer_frame": diagnostics.renderer_frame(),
                    "outcome": format!("{:?}", diagnostics.outcome()),
                    "declared_passes": diagnostics.declared_passes(),
                    "live_passes": diagnostics.live_passes(),
                    "executed_passes": diagnostics.executed_passes(),
                    "hierarchy_full_traversal": world.hierarchy_full_traversal(),
                    "rebuild_reason": format!("{:?}", world.rebuild_reason()),
                });
            }
        }
        #[cfg(feature = "rdg-profile")]
        if let Some(sample) = renderer.latest_rdg_gpu_timings() {
            if self.last_gpu_frame != Some(sample.renderer_frame()) {
                self.last_gpu_frame = Some(sample.renderer_frame());
                self.gpu
                    .entry("encoder_total".into())
                    .or_default()
                    .record(sample.gpu_total_ms());
                self.gpu
                    .entry("upload_prefix".into())
                    .or_default()
                    .record(sample.upload_prefix_ms());
                for pass in sample.passes() {
                    self.gpu
                        .entry(pass.name().into())
                        .or_default()
                        .record(pass.duration_ms());
                }
            }
        }
    }

    pub(crate) fn report(&self) -> Value {
        let stages: BTreeMap<_, _> = self
            .stages
            .iter()
            .map(|(name, values)| (name, values.report()))
            .collect();
        let counters: BTreeMap<_, _> = self
            .counters
            .iter()
            .map(|(name, values)| (name, values.report()))
            .collect();
        let mut report = json!({
            "enabled": self.enabled,
            "warmup_seconds": self.warmup.as_secs_f64(),
            "elapsed_seconds": self.created.elapsed().as_secs_f64(),
            "max_retained_samples_per_stage": MAX_SAMPLES,
            "percentiles": "first retained samples after warmup; means/counts include all observations",
            "stages_ms": stages,
            "renderer_counters": counters,
            "last_renderer": self.renderer_state,
            "stage_relationship": "client/world/UI parents include child intervals; RDG detail phases may nest inside macro phases; do not sum overlapping stages",
        });
        if let Some(observer) = &self.model_publication {
            report["model_publication_observer"] = observer.report();
        }
        #[cfg(feature = "rdg-profile")]
        {
            report["gpu_ms"] = self
                .gpu
                .iter()
                .map(|(name, values)| (name.clone(), values.report()))
                .collect::<serde_json::Map<_, _>>()
                .into();
        }
        report
    }
}
