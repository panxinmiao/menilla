//! Native world rendering profile. Run with --features ui -- --data <Data> --out <json>.
//! No actors, HUD, socket or fixed clock; one post-sample readback. Fine diagnostics are opt-in.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use anyhow::{ensure, Context, Result};
    use menilla_world::{
        runtime::source_environment_config::SourceEnvironmentConfig, ViewOptions, WorldView,
    };
    use myth::{
        app::{AppLifecycleState, Window},
        prelude::*,
        renderer::{
            core::{FrameReadback, FrameReadbackPixelFormat, FrameReadbackRequestId},
            RendererInitConfig, RendererSettings,
        },
    };
    use serde_json::{json, Value};
    use std::{
        collections::{BTreeMap, BTreeSet},
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            OnceLock,
        },
        time::Instant,
    };

    const EYE: [f32; 3] = [-8980., -160., 110.];
    const LOOK: [f32; 3] = [-8949.95, -132.49, 84.];
    const SIZE: (u32, u32) = (960, 640);
    const WORLD_SECTIONS: [&str; 5] = [
        "rooms_sample",
        "model_lighting",
        "model_publication",
        "policies_lights",
        "atmosphere",
    ];
    const RENDER_OUTER: [&str; 3] = ["prepare_render", "compose", "composer_render"];
    const RENDER_COMPOSE: [&str; 3] = [
        "compose_flush",
        "static_world_prepare",
        "atmosphere_compose",
    ];
    const SOURCE_ORDER: [&str; 5] = [
        "source_order_collect",
        "source_order_depth_primes",
        "source_order_flush",
        "source_order_keys",
        "source_order_sort",
    ];
    static OPTIONS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    static COMPLETED: AtomicBool = AtomicBool::new(false);

    fn requested(name: &str) -> bool {
        std::env::var(name).as_deref() == Ok("1")
    }

    // MT2 comparison only. This changes Scene's execution flags once after load;
    // it does not alter source clocks, App ordering, animation admission or dt.
    fn configure_scene_parallel(engine: &mut Engine) -> Result<&'static str> {
        let requested = std::env::var("MENILLA_COMPARE_SCENE_PARALLEL")
            .unwrap_or_else(|_| if cfg!(feature = "parallel-scene") {
                "transforms".into()
            } else {
                "serial".into()
            });
        let mode = match requested.as_str() {
            "serial" => "serial",
            "transforms" => "transforms",
            "all" => "all",
            _ => anyhow::bail!("MENILLA_COMPARE_SCENE_PARALLEL must be serial|transforms|all"),
        };
        #[cfg(feature = "parallel-scene")]
        {
            let scene = engine.scene_manager.active_scene_mut()
                .context("comparison active world Scene")?;
            scene.parallel_world_transforms = mode != "serial";
            scene.parallel_animation_sampling = mode == "all";
        }
        #[cfg(not(feature = "parallel-scene"))]
        {
            let _ = engine;
            ensure!(mode == "serial", "non-serial comparison requires parallel-scene");
        }
        println!("MENILLA_COMPARE_SCENE_PARALLEL feature={} mode={mode}",
            cfg!(feature = "parallel-scene"));
        Ok(mode)
    }

    fn gpu_interval() -> Result<u64> {
        std::env::var("MENILLA_RENDER_GPU_INTERVAL").map_or(Ok(0), |value| {
            value
                .parse()
                .context("MENILLA_RENDER_GPU_INTERVAL must be an unsigned integer")
        })
    }

    fn distribution(values: impl Iterator<Item = f64>) -> Value {
        let mut values: Vec<_> = values.collect();
        if values.is_empty() {
            return Value::Null;
        }
        values.sort_by(f64::total_cmp);
        let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
        json!({"count":values.len(),"mean":values.iter().sum::<f64>()/values.len() as f64,
        "p50":at(0.5),"p95":at(0.95),"p99":at(0.99),"max":at(1.)})
    }

    struct RenderFrame {
        engine_frame: u64,
        renderer_frame: Option<u64>,
        fresh_attempt: bool,
        outer: [f64; 3],
        compose: [f64; 3],
        source_order: [f64; 5],
        rdg: Option<myth::renderer::graph::core::RdgFrameDiagnostics>,
    }

    #[cfg(feature = "rdg-profile")]
    struct GpuObservation {
        observed_at_engine_frame: u64,
        observed_at_renderer_frame: Option<u64>,
        sample: myth::renderer::graph::core::RdgGpuFrameTimings,
    }

    struct RenderDiagnostics {
        gpu_interval: u64,
        frames: Vec<RenderFrame>,
        #[cfg(feature = "rdg-profile")]
        gpu_supported: bool,
        #[cfg(feature = "rdg-profile")]
        gpu: BTreeMap<u64, GpuObservation>,
        #[cfg(feature = "rdg-profile")]
        repeated_gpu_observations: u64,
        #[cfg(feature = "rdg-profile")]
        last_gpu_frame: Option<u64>,
        #[cfg(feature = "rdg-profile")]
        outside_gpu_observations: u64,
        first_renderer_frame: Option<u64>,
        last_render_attempt: Option<u64>,
    }
    impl RenderDiagnostics {
        fn new(engine: &mut Engine, gpu_interval: u64) -> Self {
            #[cfg(feature = "rdg-profile")]
            assert!(
                engine
                    .renderer
                    .set_rdg_gpu_timing_sample_interval(gpu_interval),
                "render diagnostics require an initialized renderer"
            );
            #[cfg(not(feature = "rdg-profile"))]
            let _ = engine;
            Self {
                gpu_interval,
                frames: Vec::with_capacity(600),
                #[cfg(feature = "rdg-profile")]
                gpu_supported: engine.renderer.rdg_gpu_timings_supported(),
                #[cfg(feature = "rdg-profile")]
                gpu: BTreeMap::new(),
                #[cfg(feature = "rdg-profile")]
                repeated_gpu_observations: 0,
                #[cfg(feature = "rdg-profile")]
                last_gpu_frame: None,
                #[cfg(feature = "rdg-profile")]
                outside_gpu_observations: 0,
                first_renderer_frame: None,
                last_render_attempt: None,
            }
        }

        fn observe_gpu(&mut self, _engine: &Engine, _renderer_frame: Option<u64>) {
            #[cfg(feature = "rdg-profile")]
            if let Some(sample) = _engine.renderer.latest_rdg_gpu_timings() {
                if self.last_gpu_frame == Some(sample.renderer_frame()) {
                    self.repeated_gpu_observations += 1;
                } else {
                    self.last_gpu_frame = Some(sample.renderer_frame());
                    let after_window = self.frames.len() == 600
                        && self
                            .frames
                            .iter()
                            .rev()
                            .find_map(|frame| frame.renderer_frame)
                            .is_some_and(|last| sample.renderer_frame() > last);
                    if self
                        .first_renderer_frame
                        .is_none_or(|first| sample.renderer_frame() < first)
                        || after_window
                    {
                        self.outside_gpu_observations += 1;
                    } else {
                        self.gpu.insert(
                            sample.renderer_frame(),
                            GpuObservation {
                                observed_at_engine_frame: _engine.frame_count(),
                                observed_at_renderer_frame: _renderer_frame,
                                sample: sample.clone(),
                            },
                        );
                    }
                }
            }
        }

        fn report(&self, samples: &[[f64; 4]]) -> Result<Value> {
            ensure!(
                self.frames.len() == samples.len(),
                "render diagnostics lost frame alignment"
            );
            use myth::renderer::graph::core::{
                RdgAttemptOutcome, RdgRenderWorldSnapshot, RdgSceneSubmissionFamily,
            };
            let mut attempts = BTreeSet::new();
            let mut frame_ids = BTreeSet::new();
            let mut valid = Vec::new();
            let mut invalid = Vec::new();
            let mut mapping = Vec::new();
            for frame in &self.frames {
                if let Some(rdg) = &frame.rdg {
                    let exact = frame.fresh_attempt
                        && frame.renderer_frame.is_some()
                        && rdg.renderer_frame() == frame.renderer_frame
                        && rdg.outcome() == RdgAttemptOutcome::Submitted
                        && attempts.insert(rdg.attempt_id())
                        && frame_ids.insert(frame.renderer_frame.unwrap());
                    let row = json!({"engine_frame":frame.engine_frame,"renderer_frame":frame.renderer_frame,
                        "attempt_id":rdg.attempt_id(),"snapshot_renderer_frame":rdg.renderer_frame(),
                        "outcome":format!("{:?}",rdg.outcome()),"exact_new_submitted_attempt":exact});
                    mapping.push(row.clone());
                    if exact {
                        valid.push(rdg);
                    } else {
                        invalid.push(row);
                    }
                } else {
                    let row = json!({"engine_frame":frame.engine_frame,"renderer_frame":frame.renderer_frame,
                        "attempt_id":Value::Null,"snapshot_renderer_frame":Value::Null,
                        "outcome":"missing_terminal_snapshot","exact_new_submitted_attempt":false});
                    mapping.push(row.clone());
                    invalid.push(row);
                }
            }
            for (frame, sample) in self.frames.iter().zip(samples) {
                ensure!(
                    frame
                        .outer
                        .iter()
                        .chain(&frame.compose)
                        .chain(&frame.source_order)
                        .all(|ms| ms.is_finite() && *ms >= 0.),
                    "invalid render CPU duration"
                );
                ensure!(
                    (frame.outer.iter().sum::<f64>() - sample[3]).abs() <= 1e-6,
                    "render outer intervals differ from their completed render"
                );
                ensure!(
                    frame.compose.iter().sum::<f64>() <= frame.outer[1] + 1e-6,
                    "world compose intervals exceed their own compose span"
                );
                ensure!(
                    frame.source_order[..3].iter().sum::<f64>() <= frame.compose[2] + 1e-6,
                    "source-order preparation exceeds its own atmosphere compose span"
                );
                ensure!(
                    frame.source_order[3..].iter().sum::<f64>() <= frame.outer[2] + 1e-6,
                    "source-order keys and sort exceed their completed composer render span"
                );
            }
            let stages = |names: &[&str], get: fn(&RenderFrame) -> &[f64]| {
                names
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        (
                            (*name).to_owned(),
                            distribution(self.frames.iter().map(|frame| get(frame)[i])),
                        )
                    })
                    .collect::<BTreeMap<_, _>>()
            };
            let world_counter = |get: fn(RdgRenderWorldSnapshot) -> u32| {
                distribution(valid.iter().map(|rdg| f64::from(get(rdg.render_world()))))
            };
            let mut rebuild_reasons: BTreeMap<String, usize> = BTreeMap::new();
            let mut outcomes: BTreeMap<String, usize> = BTreeMap::new();
            for rdg in &valid {
                *rebuild_reasons
                    .entry(format!("{:?}", rdg.render_world().rebuild_reason()))
                    .or_default() += 1;
            }
            for frame in &self.frames {
                let outcome = frame.rdg.as_ref().map_or_else(
                    || "missing_terminal_snapshot".to_owned(),
                    |rdg| format!("{:?}", rdg.outcome()),
                );
                *outcomes.entry(outcome).or_default() += 1;
            }
            let families: BTreeMap<_, _> = RdgSceneSubmissionFamily::ALL
                .iter()
                .map(|family| {
                    let mut states: BTreeMap<String, usize> = BTreeMap::new();
                    for rdg in &valid {
                        let state = rdg.scene_submission_family(*family);
                        *states
                            .entry(format!(
                                "selected={:?};live={:?};reason={:?}",
                                state.selected_backend(),
                                state.live_backend(),
                                state.selection_reason()
                            ))
                            .or_default() += 1;
                    }
                    (format!("{family:?}"), states)
                })
                .collect();
            #[allow(unused_mut)]
            let mut report = json!({
                "enabled":true,"diagnostic_only":true,"sample_frames":self.frames.len(),
                "run_valid":invalid.is_empty(),"valid_submitted_frames":valid.len(),
                "invalid_frames":invalid,"frame_attempts":mapping,
                "rdg_profile_compiled":cfg!(feature="rdg-profile"),
                "scene_section_timers_compiled":cfg!(any(feature="scene-profile",feature="rdg-profile")),
                "world_fine_requested":requested("MENILLA_PROFILE"),
                "scene_profile_requested":requested("MENILLA_SCENE_PROFILE"),
                "renderer_frames":frame_ids,
                "outer_milliseconds":stages(&RENDER_OUTER, |frame| &frame.outer),
                "world_compose_milliseconds":stages(&RENDER_COMPOSE, |frame| &frame.compose),
                "source_order_milliseconds":stages(&SOURCE_ORDER, |frame| &frame.source_order),
                "renderer":{
                    "outcome_counts":outcomes,"submission_family_state_counts":families,
                    "render_world":{
                        "mutation_count":world_counter(RdgRenderWorldSnapshot::mutation_count),
                        "render_item_count":world_counter(RdgRenderWorldSnapshot::render_item_count),
                        "render_items_examined":world_counter(RdgRenderWorldSnapshot::render_items_examined),
                        "render_items_updated":world_counter(RdgRenderWorldSnapshot::render_items_updated),
                        "render_items_rebuilt":world_counter(RdgRenderWorldSnapshot::render_items_rebuilt),
                        "hierarchy_nodes_visited":world_counter(RdgRenderWorldSnapshot::hierarchy_nodes_visited),
                        "hierarchy_nodes_updated":world_counter(RdgRenderWorldSnapshot::hierarchy_nodes_updated),
                        "hierarchy_full_traversal_frames":valid.iter().filter(|rdg|rdg.render_world().hierarchy_full_traversal()).count(),
                        "rebuild_reason_counts":rebuild_reasons},
                    "live_passes":distribution(valid.iter().filter_map(|rdg|rdg.live_passes()).map(|count|count as f64)),
                    "live_passes_unavailable_frames":valid.iter().filter(|rdg|rdg.live_passes().is_none()).count()},
                "rdg_cpu":Value::Null,
                "gpu":{"compiled":false,"supported":Value::Null,"sample_interval":self.gpu_interval,"status":"not_compiled"},
                "timing_contract":"The three outer CPU intervals partition the existing prepare/compose/render span of the same completed frame, paired with its following frame interval. World compose intervals are children of compose. Source-order collect/depth-primes/flush are children of atmosphere_compose; keys/sort resolve from accepted transparent draws during composer_render, after physical finalization. RDG macro phases are disjoint within an attempt but span compose (Begin, Extract, Maintenance) and composer_render (Cull through Complete); AwaitingRender crosses their boundary. RDG details nest inside macro phases. Never add either view to its parents or add macro and detail totals. Snapshot collection/bookkeeping runs after the render timer and remains in frame-interval residual. No per-binding fine observer is enabled by this switch. GPU durations are asynchronous encoder timings, not CPU wall time."
            });
            #[cfg(feature = "rdg-profile")]
            {
                use myth::renderer::graph::core::{RdgDetailPhase, RdgFramePhase};
                report["rdg_cpu"] = json!({"valid_submitted_frames":valid.len(),
                    "phase_milliseconds":RdgFramePhase::ALL.iter().map(|phase| (format!("{phase:?}"),
                        distribution(valid.iter().map(|rdg|rdg.phase_elapsed_ns(*phase) as f64/1_000_000.))))
                        .collect::<BTreeMap<_,_>>(),
                    "detail_milliseconds":RdgDetailPhase::ALL.iter().map(|phase| (format!("{phase:?}"),
                        distribution(valid.iter().map(|rdg|rdg.detail_elapsed_ns(*phase) as f64/1_000_000.))))
                        .collect::<BTreeMap<_,_>>()});
                let mut preparation_counters: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
                let mut extract_details: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
                let mut extract_skin_scans = Vec::with_capacity(valid.len());
                let mut preparation_raw = Vec::with_capacity(valid.len());
                for rdg in &valid {
                    let children: BTreeMap<_, _> = rdg.extract_detail_elapsed_ns().collect();
                    ensure!(
                        children.values().sum::<u64>()
                            <= rdg.phase_elapsed_ns(RdgFramePhase::Extract),
                        "Extract child intervals exceed their own completed Extract phase"
                    );
                    let skin_scan_ns = rdg.skin_bounds_dependency_scan_elapsed_ns();
                    ensure!(
                        skin_scan_ns <= children["journal_expand_skin_bounds"],
                        "Skin-bound dependency scan exceeds its own completed journal/skin child"
                    );
                    extract_skin_scans.push(skin_scan_ns as f64 / 1_000_000.);
                    let counts: BTreeMap<_, _> = rdg.preparation_counters().collect();
                    for (&name, &ns) in &children {
                        extract_details
                            .entry(name)
                            .or_default()
                            .push(ns as f64 / 1_000_000.);
                    }
                    for (&name, &count) in &counts {
                        preparation_counters
                            .entry(name)
                            .or_default()
                            .push(count as f64);
                    }
                    preparation_raw.push(json!({
                        "renderer_frame":rdg.renderer_frame(),"extract_parent_ns":rdg.phase_elapsed_ns(RdgFramePhase::Extract),
                        "extract_detail_ns":children,"counts":counts,
                        "nested_extract_ns":{"skin_bounds_dependency_scan":skin_scan_ns}
                    }));
                }
                report["preparation"] = json!({
                    "compiled":true,"valid_submitted_frames":valid.len(),
                    "extract_detail_milliseconds":extract_details.iter().map(|(key, values)|
                        (*key,distribution(values.iter().copied()))).collect::<BTreeMap<_,_>>(),
                    "nested_extract_milliseconds":{"skin_bounds_dependency_scan":
                        distribution(extract_skin_scans.iter().copied())},
                    "counters":preparation_counters.iter().map(|(key, values)|
                        (*key,distribution(values.iter().copied()))).collect::<BTreeMap<_,_>>(),
                    "samples":preparation_raw,
                    "scope":"Per-attempt counters from existing Extract and unique/live MaterialPlan loops; five disjoint CPU child intervals nest inside Extract. The skin_bounds_dependency_scan interval is nested inside journal_expand_skin_bounds and is never added to the five-child sum; skipped or empty scans remain zero. One clock pair surrounds the existing nonempty skin loop, including its profile counters. No per-resource clocks or additional resource traversal. Material recipe kinds count successful captures; resource_builder_capture_calls counts recipe-discovery ResourceBuilder construction, including failed capture attempts, and excludes later borrowed GPU builder reconstruction. Existing/rebuild/unavailable count prepared candidate kinds before publication; candidate_rejected counts final rejected candidates. uniform_page_uploads/bytes count actual primary material uniform-page Queue writes inside MaterialPlan only, excluding private/shared-buffer, texture and later pass uploads. Pool totals are reduced to this attempt's material-preparation interval. All serialization and parent-bound checks occur outside the timed render."
                });
                let expected: BTreeSet<_> = if self.gpu_supported && self.gpu_interval > 0 {
                    frame_ids
                        .iter()
                        .copied()
                        .filter(|id| id.is_multiple_of(self.gpu_interval))
                        .collect()
                } else {
                    BTreeSet::new()
                };
                let received: Vec<_> = self
                    .gpu
                    .iter()
                    .filter(|(id, _)| frame_ids.contains(*id))
                    .collect();
                ensure!(
                    received.iter().all(
                        |(id, _)| self.gpu_interval > 0 && id.is_multiple_of(self.gpu_interval)
                    ),
                    "GPU sample does not match configured renderer-frame cadence"
                );
                let received_ids: BTreeSet<_> = received.iter().map(|(id, _)| **id).collect();
                let missing: Vec<_> = expected.difference(&received_ids).copied().collect();
                let unobserved_tail: Vec<_> = missing
                    .iter()
                    .copied()
                    .filter(|id| received_ids.last().is_none_or(|last| id > last))
                    .collect();
                let last_cpu_frame = frame_ids.last().copied();
                let received_after_window = received
                    .iter()
                    .filter(|(_, observation)| {
                        observation
                            .observed_at_renderer_frame
                            .zip(last_cpu_frame)
                            .is_some_and(|(observed, last)| observed > last)
                    })
                    .count();
                let mut passes: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
                for (_, observation) in &received {
                    ensure!(
                        observation.sample.gpu_total_ms().is_finite()
                            && observation.sample.gpu_total_ms() >= 0.
                            && observation.sample.upload_prefix_ms().is_finite()
                            && observation.sample.upload_prefix_ms() >= 0.,
                        "invalid GPU encoder duration"
                    );
                    for pass in observation.sample.passes() {
                        ensure!(
                            pass.duration_ms().is_finite() && pass.duration_ms() >= 0.,
                            "invalid GPU pass duration"
                        );
                        passes
                            .entry(pass.name())
                            .or_default()
                            .push(pass.duration_ms());
                    }
                }
                let raw: Vec<_> = self.gpu.iter().map(|(id, observation)| {
                    let sample = &observation.sample;
                    json!({"renderer_frame":id,"observed_at_engine_frame":observation.observed_at_engine_frame,
                        "observed_at_renderer_frame":observation.observed_at_renderer_frame,
                        "inside_cpu_window":frame_ids.contains(id),"sample_lag":sample.sample_lag(),
                        "observed_lag":observation.observed_at_renderer_frame.and_then(|current|current.checked_sub(*id)),
                        "dropped_samples_cumulative":sample.dropped_samples(),"map_errors_cumulative":sample.map_errors(),
                        "encoder_total_ms":sample.gpu_total_ms(),"upload_prefix_ms":sample.upload_prefix_ms(),
                        "passes":sample.passes().iter().map(|pass|json!({"name":pass.name(),"milliseconds":pass.duration_ms()})).collect::<Vec<_>>()})
                }).collect();
                report["gpu"] = json!({"compiled":true,"supported":self.gpu_supported,
                    "sample_interval":self.gpu_interval,
                    "status":if self.gpu_interval==0 {"disabled"} else if !self.gpu_supported {"unsupported"}
                        else if received.is_empty() {"no_completed_samples_in_window"} else {"sampled"},
                    "expected_renderer_frames":expected,"received_renderer_frames":received_ids,
                    "expected_sample_slots":expected.len(),"received_samples":received.len(),
                    "missing_renderer_frames":missing,"missing_sample_slots":missing.len(),
                    "unobserved_tail_renderer_frames":unobserved_tail,
                    "received_after_cpu_window_end":received_after_window,
                    "outside_cpu_window_samples":self.outside_gpu_observations + (self.gpu.len()-received.len()) as u64,
                    "repeated_latest_observations":self.repeated_gpu_observations,
                    "encoder_total_milliseconds":distribution(received.iter().map(|(_,o)|o.sample.gpu_total_ms())),
                    "upload_prefix_milliseconds":distribution(received.iter().map(|(_,o)|o.sample.upload_prefix_ms())),
                    "pass_instance_milliseconds":passes.iter().map(|(name,values)|(*name,distribution(values.iter().copied()))).collect::<BTreeMap<_,_>>(),
                    "observations":raw,
                    "completion_contract":"Observed non-blockingly after ordinary renders, including existing final-readback renders; no extra frames or waits are added to recover timestamps. Results are deduplicated by their own renderer_frame and filtered to the exact accepted fresh Submitted CPU renderer-frame IDs; run_valid requires all 600. Eligible slots follow renderer_frame modulo sample_interval. Missing slots may be in flight, overwritten by the latest-only API, dropped, or mapping failures; these causes cannot be separated by this API. Unobserved tail only means missing eligible IDs beyond the greatest observed in-window ID, not a proven cause. Cumulative dropped/map counters include earlier frames and are not window-local. Encoder total includes upload-prefix staging copies and live RDG passes, excludes queue-owned external uploads and later framebuffer readback. Pass distributions contain observed pass instances, without invented zeros for absent passes."});
            }
            Ok(report)
        }
    }

    #[cfg(all(windows, feature = "ui"))]
    fn process_cpu() -> Option<f64> {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        unsafe {
            let (mut created, mut exited, mut kernel, mut user) = std::mem::zeroed();
            if GetProcessTimes(
                GetCurrentProcess(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            ) == 0
            {
                return None;
            }
            let secs = |t: windows_sys::Win32::Foundation::FILETIME| {
                ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) as f64 * 1e-7
            };
            Some(secs(kernel) + secs(user))
        }
    }
    #[cfg(not(all(windows, feature = "ui")))]
    fn process_cpu() -> Option<f64> {
        None
    }

    struct Diagnostics {
        scene: bool,
        world: bool,
        #[cfg(feature = "scene-profile")]
        classification: bool,
        #[cfg(feature = "scene-profile")]
        classification_counts: BTreeMap<&'static str, u64>,
        #[cfg(feature = "scene-profile")]
        classification_first_phase: Option<u8>,
        #[cfg(feature = "scene-profile")]
        classification_last_phase: Option<u8>,
        frames: usize,
        timings: BTreeMap<String, Vec<f64>>,
        callback_samples: Vec<Value>,
        #[cfg(feature = "scene-profile")]
        skeleton_samples: Vec<Value>,
        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
        hierarchy_samples: Vec<Value>,
        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
        hierarchy_parallel_subtree_jobs: u64,
        last_scene: Value,
        last_model_counts: Value,
    }
    impl Diagnostics {
        fn sample(&mut self, world: &WorldView, _engine: &Engine) {
            self.frames += 1;
            #[cfg(feature = "scene-profile")]
            if self.scene {
                if let Some(scene) = _engine.scene_manager.active_scene() {
                    let sample = menilla_world::presentation::preview::scene_profile_snapshot(
                        scene,
                        _engine.frame_count(),
                    );
                    if let Some(sections) = sample["sections_ms"].as_object() {
                        for (name, ms) in sections {
                            self.timings
                                .entry(format!("scene/{name}"))
                                .or_default()
                                .push(ms.as_f64().expect("scene section milliseconds"));
                        }
                    }
                    if sample["behavior_classes_sampled"] == true {
                        self.callback_samples.push(sample.clone());
                    }
                    self.skeleton_samples.push(json!({
                        "update_serial":sample["update_serial"],"skeletons":sample["skeletons"]
                    }));
                    self.last_scene = sample;
                }
            }
            #[cfg(feature = "scene-profile")]
            let classification = self.classification;
            #[cfg(not(feature = "scene-profile"))]
            let classification = false;
            if self.world || classification {
                if let Some(profile) = world.model_publication_profile() {
                    if self.world && !classification {
                        for (name, duration) in profile.timings() {
                            self.timings
                                .entry(name.into())
                                .or_default()
                                .push(duration.as_secs_f64() * 1000.);
                        }
                    }
                    self.last_model_counts = json!({"bindings":profile.bindings,"parts":profile.parts,
                        "entities":profile.entities,"visible_parts":profile.visible_parts,
                        "constant_publications":profile.constant_publications,"writer_reuses":profile.writer_reuses,
                        "part_writes":profile.part_writes,"scene_visibility_reused":profile.scene_visibility_reused});
                    #[cfg(feature = "scene-profile")]
                    if classification && profile.classification_profiled {
                        self.classification_first_phase
                            .get_or_insert(profile.classification_sample_phase);
                        self.classification_last_phase = Some(profile.classification_sample_phase);
                        for (name, duration) in profile.classification_timings() {
                            self.timings
                                .entry(format!("classification_sampled/{name}"))
                                .or_default()
                                .push(duration.as_secs_f64() * 1000.);
                        }
                        self.timings
                            .entry("classification_sampled/empty_adjacent_clock_pairs".into())
                            .or_default()
                            .push(profile.classification_empty_clock_time.as_secs_f64() * 1000.);
                        for (name, count) in [
                            ("frames", 1),
                            ("bindings", profile.classification_samples),
                            ("missing_roots", profile.classification_missing_roots),
                            ("light_models", profile.classification_light_models),
                            ("geometry_changes", profile.classification_geometry_changes),
                            ("entities", profile.classification_entities),
                            ("distance_fades", profile.classification_fades),
                            ("fade_radius_le7", profile.classification_fade_radius_le7),
                            ("fade_radius_gt7", profile.classification_fade_radius_gt7),
                            (
                                "fade_radius_nonfinite",
                                profile.classification_fade_radius_nonfinite,
                            ),
                            (
                                "no_authored_bounds",
                                profile.classification_no_authored_bounds,
                            ),
                            ("pure_static_rows", profile.classification_pure_static_rows),
                            ("props", profile.classification_props),
                            ("nonentity_ground", profile.classification_ground),
                            (
                                "empty_adjacent_clock_pairs",
                                profile.classification_empty_clock_pairs,
                            ),
                        ] {
                            *self.classification_counts.entry(name).or_default() += count;
                        }
                    }
                }
                if let Some(timings) = self.world.then(|| world.source_order_timings()).flatten() {
                    for (name, duration) in timings {
                        self.timings
                            .entry(name.into())
                            .or_default()
                            .push(duration.as_secs_f64() * 1000.);
                    }
                }
            }
        }
        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
        fn record_hierarchy(&mut self, sample: Option<Value>) {
            if let Some(sample) = sample {
                self.hierarchy_parallel_subtree_jobs += sample["parallel_subtree_jobs"]
                    .as_u64().expect("hierarchy jobs counter");
                self.last_scene["hierarchy_after_engine_update"] = sample.clone();
                self.hierarchy_samples.push(sample);
            }
        }
        fn report(&self) -> Value {
            #[allow(unused_mut)]
            let mut report = json!({"scene_requested":self.scene,"world_requested":self.world,"sample_frames":self.frames,
                "milliseconds":self.timings.iter().map(|(name, values)|(name,distribution(values.iter().copied()))).collect::<BTreeMap<_,_>>(),
                "last_scene":self.last_scene,"callback_samples":self.callback_samples,"last_model_counts":self.last_model_counts,
                "legacy_model_phase_timings_available":self.world,
                "scope":"Fine diagnostic run only; observer serialization and compiled scene timers perturb wall/CPU results. Scene sections include callbacks; sparse callback classes exclude scheduler matrix refreshes and must not be added to section totals. Exactly one Engine update precedes each sampled render; callback classes sample every120 updates. Do not compare these frame timings with primary builds without scene-profile and fine-profile flags."});
            #[cfg(feature = "scene-profile")]
            {
                report["skeleton_samples"] = json!(self.skeleton_samples);
                #[cfg(feature = "parallel-scene")]
                {
                    report["hierarchy_after_engine_update"] = json!({
                        "sample_count":self.hierarchy_samples.len(),
                        "parallel_subtree_jobs_sum":self.hierarchy_parallel_subtree_jobs,
                        "samples":self.hierarchy_samples,
                        "scope":"Diagnostic-only active-world pending hierarchy aggregate after Engine update and before prepare_render/compose. An explicit no-settlement flush publishes existing pending work; probe_flush_visited_nodes/changed_world_matrices identify any new work done by that probe. Counts subtree batches, not threads. Earlier extraction flushes may already have consumed work; not an all-scenes/all-flushes total. Absent without both scene-profile and parallel-scene."
                    });
                }
                report["raw_scene_milliseconds"] = json!(self
                    .timings
                    .iter()
                    .filter(|(name, _)| name.starts_with("scene/"))
                    .collect::<BTreeMap<_, _>>());
                report["publication_timing_contract"] = json!("Material/visibility child timers are sparse callback-frame observations nested inside their matching callback class. Skeleton child spans nest in the skeletons section. Never add children or sparse callback samples to parent or ordinary frame totals. Raw Scene samples retain all600 updates; no per-joint clocks are added.");
                report["legacy_model_phase_timings_available"] =
                    json!(self.world && !self.classification);
                report["classification"] = json!({
                    "requested":self.classification,"binding_stride":64,
                    "first_sample_phase":self.classification_first_phase,
                    "last_sample_phase":self.classification_last_phase,
                    "sample_counts":self.classification_counts,
                    "raw_sampled_milliseconds_sum":self.timings.iter()
                        .filter(|(name,_)|name.starts_with("classification_sampled/"))
                        .map(|(name,values)|(name,values.iter().sum::<f64>()))
                        .collect::<BTreeMap<_,_>>(),
                    "scope":"Raw durations of one rotating binding-index residue out of64 per valid publication pass. Each surviving sample records seven contiguous spans; missing roots record root lookup plus cleanup only. Branch counts are sampled, not whole-population counts. Following spans include prior checkpoint bookkeeping and sampled counters. One adjacent empty Instant pair per sampled binding is reported separately as a clock floor; it is not subtracted or scaled to shipping time. New classification mode suppresses the legacy five per-binding model phase clocks. Coarse world/publication clocks are unchanged. All classification observer code is absent without scene-profile."
                });
            }
            report
        }
    }

    struct CompletedFrame {
        phases: [f64; 3],
        world_sections: [f64; 5],
        render: Option<RenderFrame>,
    }
    struct Compare {
        world: WorldView,
        scene_parallel_mode: &'static str,
        started: Instant,
        previous_tick: Instant,
        update_done: Instant,
        update_ms: f64,
        world_sections_ms: [f64; 5],
        source_seconds: f64,
        warmup: u32,
        previous: Option<CompletedFrame>,
        samples: Vec<[f64; 4]>,
        world_samples: Vec<[f64; 5]>,
        cpu_start: Option<f64>,
        cpu_end: Option<f64>,
        sample_lifecycle_generation: Option<[u64; 2]>,
        sample_source_seconds: Option<[f64; 2]>,
        settled_at: Option<Instant>,
        capture: Option<FrameReadbackRequestId>,
        diagnostics: Option<Diagnostics>,
        render_diagnostics: Option<RenderDiagnostics>,
        done: bool,
    }
    impl Compare {
        fn finish(&self, engine: &Engine, window: &dyn Window, image: FrameReadback) -> Result<()> {
            ensure!(
                engine.size() == SIZE,
                "physical render size differs from 960x640"
            );
            ensure!(
                self.world.stats().load_errors.is_empty(),
                "world has load errors"
            );
            let scene = engine
                .scene_manager
                .active_scene()
                .context("no world scene")?;
            let (transform, camera) = scene.main_camera_bundle().context("no source camera")?;
            ensure!(
                matches!(camera.aa_mode, myth::resources::AntiAliasingMode::None),
                "world profiling requires MSAA1/Off"
            );
            let camera_world =
                Affine3A::from_rotation_translation(transform.rotation, transform.position);
            let gpu = engine.renderer.wgpu_ctx().context("no GPU")?;
            let adapter = gpu.adapter_info().context("no adapter metadata")?;
            ensure!(
                (image.width, image.height) == SIZE,
                "readback dimensions differ"
            );
            let rgb: Vec<_> = image
                .pixels
                .chunks_exact(4)
                .flat_map(|p| match image.pixel_format {
                    FrameReadbackPixelFormat::Rgba8 => [p[0], p[1], p[2]],
                    FrameReadbackPixelFormat::Bgra8 => [p[2], p[1], p[0]],
                })
                .collect();
            let first = &rgb[..3];
            let nonuniform = rgb.chunks_exact(3).filter(|p| *p != first).count();
            ensure!(nonuniform > 0, "final framebuffer is uniform");
            ensure!(
                self.world_samples.len() == self.samples.len(),
                "world sections lost frame alignment"
            );
            for (sample, sections) in self.samples.iter().zip(&self.world_samples) {
                ensure!(
                    sections.iter().all(|v| v.is_finite() && *v >= 0.)
                        && sections.iter().sum::<f64>() <= sample[1] + 1e-6,
                    "world sections must partition their own completed update"
                );
            }
            let ppm = OPTIONS.get().unwrap().1.with_extension("ppm");
            let mut pixels = format!("P6\n{} {}\n255\n", image.width, image.height).into_bytes();
            pixels.extend_from_slice(&rgb);
            std::fs::write(&ppm, pixels)?;
            let render_diagnostics = self
                .render_diagnostics
                .as_ref()
                .map(|diagnostics| diagnostics.report(&self.samples))
                .transpose()?;
            let mut report = json!({"scope":"P22 actual native window, world-only, no body/HUD/socket; no complete-client parity claim",
            "scene":"compare-ground-noon","map":0,"eye_wow":EYE,"look_wow":LOOK,"minute":720,"farclip":350.,"nearclip":0.1,
            "world_px":engine.size(),"window_physical":window.inner_size().to_array(),"window_scale":window.scale_factor(),"actors":0,"HUD":0,"UI":0,
            "adapter":{"name":adapter.name,"backend":format!("{:?}",adapter.backend),"vendor":adapter.vendor,"device":adapter.device},
            "aa":format!("{:?}",camera.aa_mode),"samples_per_pixel":camera.aa_mode.msaa_sample_count(),"vsync_requested":false,"present_mode":gpu.config.as_ref().map(|c|format!("{:?}",c.present_mode)),"surface_format":format!("{:?}",gpu.surface_view_format),
            "camera_world_local":camera_world.to_cols_array(),"projection":camera.unjittered_view_projection_for_world(&Affine3A::IDENTITY).context("camera projection")?.to_cols_array(),
            "settle_after_presentable_seconds":2.5,"warmup_presentable_frames":60,"sample_frames":self.samples.len(),"source_seconds":self.source_seconds,"clutter":"disabled for this profile",
            "clock":"ordinary App capped dt for Engine/source animation; independent monotonic wall for environment; no manual/frozen clock",
            "milliseconds":{"frame_interval":distribution(self.samples.iter().map(|v|v[0])),
                "app_world_update":distribution(self.samples.iter().map(|v|v[1])),
                "engine_phase_observed":distribution(self.samples.iter().map(|v|v[2])),
                "prepare_compose_submit_present":distribution(self.samples.iter().map(|v|v[3]))},
            "process_cpu_ms_per_frame":self.cpu_start.zip(self.cpu_end).map(|(a,b)|(b-a)*1000./self.samples.len() as f64),
            "world_update_sections":{
                "sample_frames":self.world_samples.len(),
                "milliseconds":WORLD_SECTIONS.iter().enumerate().map(|(i,name)|(*name,distribution(self.world_samples.iter().map(|v|v[i])))).collect::<BTreeMap<_,_>>(),
                "unclassified_world_ms":distribution(self.samples.iter().zip(&self.world_samples).map(|(sample,sections)|sample[1]-sections.iter().sum::<f64>())),
                "timing_contract":"Read existing WorldView::update_timings durations immediately after the completed update. Carry them with that frame's phases and pair with its following interval. Five mutually exclusive publish_light spans; other world work remains unclassified. No additional runtime timers; available with MENILLA_PROFILE=0. Fine model timers nest inside model_publication and are never added to these spans. Compare means for partition checks, never sum percentiles."},
            "timing_contract":"frame intervals include scheduling/present; phase values are wall spans, not summed process CPU. Previous frame phases align to its following interval. Engine span includes runner overhead.",
            "readback":{"ppm":ppm,"width":image.width,"height":image.height,"pixel_format":format!("{:?}",image.pixel_format),"color_space":format!("{:?}",image.color_space),"pixels_differing_from_first":nonuniform,"timing":"requested after 600 intervals; capture/encode excluded; normal clocks continue"},
            "residency_contract":"report the measured world and resident tile counts",
            "scene_parallel":{"feature_compiled":cfg!(feature="parallel-scene"),
                "selected_mode":self.scene_parallel_mode,
                "world_transforms_requested":self.scene_parallel_mode!="serial",
                "animation_sampling_requested":self.scene_parallel_mode=="all",
                "scope":"Initial active world Scene only; no frame pipeline. Sparse or ineligible transform work may take serial fallback. Actual dispatch requires the independent scene-profile hierarchy counter."},
            "scene_section_timers_compiled":cfg!(any(feature="scene-profile",feature="rdg-profile")),
            "rdg_profile_compiled":cfg!(feature="rdg-profile"),
            "diagnostic_build":cfg!(any(feature="scene-profile",feature="rdg-profile")),
            "diagnostics":self.diagnostics.as_ref().map(Diagnostics::report),
            "render_diagnostics":render_diagnostics,
            "world":self.world.audit(engine)});
            report["process_cpu_start_seconds"] = json!(self.cpu_start);
            report["process_cpu_end_seconds"] = json!(self.cpu_end);
            report["sample_window"] = json!({
                "samples_milliseconds":self.samples,
                "lifecycle_generation":self.sample_lifecycle_generation,
                "source_seconds":self.sample_source_seconds,
                "execution_contract":"Same-frame application update, engine update and render remain sequential. Process CPU includes background asset and driver threads; no whole-process single-thread claim."
            });
            std::fs::write(
                &OPTIONS.get().unwrap().1,
                serde_json::to_vec_pretty(&report)?,
            )?;
            COMPLETED.store(true, Ordering::Relaxed);
            println!("BACKEND_COMPARE {}", OPTIONS.get().unwrap().1.display());
            Ok(())
        }
    }
    impl AppHandler for Compare {
        #[cfg(feature = "ui")]
        fn on_window_created(window: &dyn Window) {
            let native = window
                .as_any()
                .downcast_ref::<winit::window::Window>()
                .unwrap();
            let _ = native.request_inner_size(winit::dpi::PhysicalSize::new(SIZE.0, SIZE.1));
        }
        fn init(engine: &mut Engine, _window: &dyn Window) -> Self {
            let started = Instant::now();
            let mut world = WorldView::load_client_at(
                engine,
                ViewOptions {
                    data: OPTIONS.get().unwrap().0.clone(),
                    anchor_wow: EYE,
                    minute: 720,
                    ..Default::default()
                },
                0.,
            )
            .expect("comparison world load");
            let scene_parallel_mode = configure_scene_parallel(engine)
                .expect("comparison Scene execution mode");
            world.set_source_environment_config(SourceEnvironmentConfig {
                farclip: 350.,
                ..Default::default()
            });
            let mut pose = Transform::default();
            pose.position = menilla_assets::wow_to_myth(EYE);
            pose.look_at(menilla_assets::wow_to_myth(LOOK), Vec3::Y);
            world
                .set_client_camera(engine, EYE, pose.rotation)
                .expect("source camera");
            let aspect = SIZE.0 as f32 / SIZE.1 as f32;
            let fovy = std::f32::consts::FRAC_PI_2 / (aspect * aspect + 1.).sqrt();
            let mut lens = Camera::new_perspective(fovy.to_degrees(), aspect, 0.1);
            lens.set_far(3000.);
            world
                .set_client_camera_lens(engine, lens)
                .expect("source lens");
            let render_diagnostics = requested("MENILLA_RENDER_PROFILE").then(|| {
                RenderDiagnostics::new(engine, gpu_interval().expect("validated GPU interval"))
            });
            Self {
                world,
                scene_parallel_mode,
                started,
                previous_tick: Instant::now(),
                update_done: Instant::now(),
                update_ms: 0.,
                world_sections_ms: [0.; 5],
                source_seconds: 0.,
                warmup: 0,
                previous: None,
                samples: Vec::with_capacity(600),
                world_samples: Vec::with_capacity(600),
                cpu_start: None,
                cpu_end: None,
                sample_lifecycle_generation: None,
                sample_source_seconds: None,
                settled_at: None,
                capture: None,
                diagnostics: {
                    let scene = requested("MENILLA_SCENE_PROFILE");
                    let world = requested("MENILLA_PROFILE");
                    #[cfg(feature = "scene-profile")]
                    let classification = requested("MENILLA_CLASSIFICATION_PROFILE");
                    #[cfg(not(feature = "scene-profile"))]
                    let classification = false;
                    (scene || world || classification).then(|| Diagnostics {
                        scene,
                        world,
                        #[cfg(feature = "scene-profile")]
                        classification,
                        #[cfg(feature = "scene-profile")]
                        classification_counts: BTreeMap::new(),
                        #[cfg(feature = "scene-profile")]
                        classification_first_phase: None,
                        #[cfg(feature = "scene-profile")]
                        classification_last_phase: None,
                        frames: 0,
                        timings: BTreeMap::new(),
                        callback_samples: Vec::new(),
                        #[cfg(feature = "scene-profile")]
                        skeleton_samples: Vec::new(),
                        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
                        hierarchy_samples: Vec::new(),
                        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
                        hierarchy_parallel_subtree_jobs: 0,
                        last_scene: Value::Null,
                        last_model_counts: Value::Null,
                    })
                },
                render_diagnostics,
                done: false,
            }
        }
        fn update(&mut self, engine: &mut Engine, _window: &dyn Window, frame: &FrameState) {
            let now = Instant::now();
            let interval = now.duration_since(self.previous_tick).as_secs_f64() * 1000.;
            self.previous_tick = now;
            assert!(
                self.started.elapsed().as_secs() < 300,
                "comparison did not become ready before deadline"
            );
            if let Some(previous) = self.previous.take() {
                self.samples.push([
                    interval,
                    previous.phases[0],
                    previous.phases[1],
                    previous.phases[2],
                ]);
                self.world_samples.push(previous.world_sections);
                if let Some(diagnostics) = &mut self.render_diagnostics {
                    diagnostics
                        .frames
                        .push(previous.render.expect("completed render diagnostics"));
                }
                if self.samples.len() == 600 {
                    self.cpu_end = process_cpu();
                    let generations = self.sample_lifecycle_generation.as_mut().unwrap();
                    generations[1] = engine.lifecycle_generation().get();
                    assert_eq!(
                        generations[0], generations[1],
                        "lifecycle changed inside CPU sample window"
                    );
                    assert_eq!(engine.lifecycle_state(), AppLifecycleState::Active);
                    self.sample_source_seconds.as_mut().unwrap()[1] = self.source_seconds;
                    self.capture = Some(engine.request_frame_readback().expect("final capture"));
                }
            }
            if self.warmup == 60 && self.cpu_start.is_none() {
                assert_eq!(engine.lifecycle_state(), AppLifecycleState::Active);
                let generation = engine.lifecycle_generation().get();
                self.sample_lifecycle_generation = Some([generation; 2]);
                self.sample_source_seconds = Some([self.source_seconds; 2]);
                self.cpu_start = process_cpu();
            }
            let started = Instant::now();
            self.source_seconds += f64::from(frame.dt);
            self.world
                .set_client_clock(self.source_seconds)
                .expect("source clock");
            self.world
                .update_at(engine, frame.dt, self.started.elapsed().as_secs_f64())
                .expect("world update");
            self.update_ms = started.elapsed().as_secs_f64() * 1000.;
            self.update_done = Instant::now();
            let sections = self.world.update_timings();
            assert_eq!(sections.map(|(name, _)| name), WORLD_SECTIONS);
            self.world_sections_ms = sections.map(|(_, duration)| duration.as_secs_f64() * 1000.);
        }
        fn render(&mut self, engine: &mut Engine, window: &dyn Window) {
            if self.done {
                return;
            }
            let engine_ms = self.update_done.elapsed().as_secs_f64() * 1000.;
            // The final clean behavior refresh replaces the last single-flush
            // sample. Publish pending work without a simulation/settlement tick.
            #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
            let hierarchy_engine_frame = engine.frame_count();
            #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
            let hierarchy_after_engine_update = self.diagnostics.as_ref()
                .filter(|diagnostics| diagnostics.scene)
                .and_then(|_| engine.scene_manager.active_scene_mut())
                .map(|scene| {
                    let probe = scene.flush_dirty_world_matrices();
                    let stats = scene.last_transform_update_stats();
                    json!({"engine_frame":hierarchy_engine_frame,"scene_id":scene.id(),
                        "probe_flush_visited_nodes":probe.visited_nodes,
                        "probe_flush_changed_world_matrices":probe.changed_world_matrices,
                        "probe_flush_updated_world_matrices":probe.updated_world_matrices,
                        "probe_flush_settled_previous_matrices":probe.settled_previous_matrices,
                        "probe_flush_full_traversal":probe.full_traversal,
                        "parallel_subtree_jobs":stats.parallel_subtree_jobs,
                        "visited_nodes":stats.visited_nodes,
                        "changed_world_matrices":stats.changed_world_matrices,
                        "settled_previous_matrices":stats.settled_previous_matrices,
                        "full_traversal":stats.full_traversal})
                });
            let started = Instant::now();
            self.world
                .prepare_render(engine)
                .expect("prepare source world");
            let prepare_done = self.render_diagnostics.as_ref().map(|_| Instant::now());
            let composer = self.world.compose(engine).expect("source composer").0;
            let compose_done = self.render_diagnostics.as_ref().map(|_| Instant::now());
            composer.render();
            let render_done = Instant::now();
            let render_ms = render_done.duration_since(started).as_secs_f64() * 1000.;
            // Observer copies and bookkeeping stay outside the timed renderer span.
            let sampling = self.warmup == 60 && self.capture.is_none();
            let render = self.render_diagnostics.as_mut().map(|diagnostics| {
                let rdg = engine.renderer.latest_rdg_diagnostics();
                let attempt = rdg.as_ref().map(|rdg| rdg.attempt_id());
                let fresh_attempt = attempt.is_some() && attempt != diagnostics.last_render_attempt;
                diagnostics.last_render_attempt = attempt;
                let renderer_frame = rdg.as_ref().and_then(|rdg| rdg.renderer_frame());
                if sampling
                    && fresh_attempt
                    && rdg.as_ref().is_some_and(|rdg| {
                        rdg.outcome() == myth::renderer::graph::core::RdgAttemptOutcome::Submitted
                    })
                {
                    if let Some(frame) = renderer_frame {
                        diagnostics.first_renderer_frame.get_or_insert(frame);
                    }
                }
                if diagnostics.first_renderer_frame.is_some() {
                    diagnostics.observe_gpu(engine, renderer_frame);
                }
                let prepare_done = prepare_done.expect("render prepare boundary");
                let compose_done = compose_done.expect("render compose boundary");
                let compose = self
                    .world
                    .render_preparation_timings()
                    .expect("world compose timings");
                assert_eq!(compose.map(|(name, _)| name), RENDER_COMPOSE);
                let source_order = self
                    .world
                    .source_order_timings()
                    .expect("source-order timings");
                assert_eq!(source_order.map(|(name, _)| name), SOURCE_ORDER);
                RenderFrame {
                    engine_frame: engine.frame_count(),
                    renderer_frame,
                    fresh_attempt,
                    outer: [
                        prepare_done.duration_since(started),
                        compose_done.duration_since(prepare_done),
                        render_done.duration_since(compose_done),
                    ]
                    .map(|duration| duration.as_secs_f64() * 1000.),
                    compose: compose.map(|(_, duration)| duration.as_secs_f64() * 1000.),
                    source_order: source_order.map(|(_, duration)| duration.as_secs_f64() * 1000.),
                    rdg,
                }
            });
            if let Some(request) = self.capture {
                engine.poll_device();
                if let Some(image) = engine
                    .try_take_frame_readback(request)
                    .expect("capture poll")
                {
                    self.finish(engine, window, image)
                        .expect("comparison report");
                    self.done = true;
                }
                return;
            }
            if self.warmup == 60 {
                self.previous = Some(CompletedFrame {
                    phases: [self.update_ms, engine_ms, render_ms],
                    world_sections: self.world_sections_ms,
                    render,
                });
                if let Some(diagnostics) = &mut self.diagnostics {
                    diagnostics.sample(&self.world, engine);
                    #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
                    diagnostics.record_hierarchy(hierarchy_after_engine_update);
                }
            } else if self.world.client_presentable()
                && self.world.stream_load_progress().is_none_or(|p| p.complete)
            {
                if self
                    .settled_at
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_secs_f64()
                    < 2.5
                {
                    return;
                } else {
                    if self.warmup == 0 {
                        println!("MYTH_COMPARE_READY settle_seconds=2.5 warmup_frames=60 ordinary_clocks=true");
                    }
                    self.warmup += 1;
                }
            }
        }
        fn should_exit(&self) -> bool {
            self.done
        }
    }
    pub fn run() -> Result<()> {
        ensure!(
            cfg!(feature = "ui"),
            "build this example with --features ui"
        );
        ensure!(
            !requested("MENILLA_SCENE_PROFILE") || cfg!(feature = "scene-profile"),
            "MENILLA_SCENE_PROFILE=1 requires --features ui,scene-profile; primary runs omit scene-profile"
        );
        ensure!(
            !requested("MENILLA_CLASSIFICATION_PROFILE") || cfg!(feature = "scene-profile"),
            "MENILLA_CLASSIFICATION_PROFILE=1 requires --features ui,scene-profile; primary runs omit scene-profile"
        );
        let gpu_interval = gpu_interval()?;
        ensure!(
            gpu_interval == 0 || cfg!(feature = "rdg-profile"),
            "MENILLA_RENDER_GPU_INTERVAL>0 requires --features ui,rdg-profile"
        );
        ensure!(
            gpu_interval == 0 || requested("MENILLA_RENDER_PROFILE"),
            "MENILLA_RENDER_GPU_INTERVAL>0 requires MENILLA_RENDER_PROFILE=1"
        );
        let mut args = std::env::args().skip(1);
        let (mut data, mut out) = (None, None);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--data" => data = args.next().map(PathBuf::from),
                "--out" => out = args.next().map(PathBuf::from),
                _ => anyhow::bail!("use --data <Data> --out <absolute report.json>"),
            }
        }
        let data = data.context("--data required")?.canonicalize()?;
        let out = out.context("--out required")?;
        ensure!(out.is_absolute(), "--out must be absolute");
        let out = out
            .parent()
            .context("output parent")?
            .canonicalize()?
            .join(out.file_name().context("output filename")?);
        ensure!(
            !out.starts_with(&data),
            "report must be outside the installation"
        );
        OPTIONS.set((data, out)).unwrap();
        App::new()
            .with_title("P22 Myth world comparison")
            .with_inner_size(SIZE.0, SIZE.1)
            .with_init_config(RendererInitConfig {
                backends: Some(wgpu::Backends::VULKAN),
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .with_settings(RendererSettings {
                vsync: false,
                ..Default::default()
            })
            .run::<Compare>()?;
        ensure!(
            COMPLETED.load(Ordering::Relaxed),
            "comparison ended without a report"
        );
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    native::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {
    eprintln!("backend_compare requires a native window");
}
