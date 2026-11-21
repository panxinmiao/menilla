//! Controlled motion through the real NativeClient and window surface.
//! Synthetic runs use channel ingress; live runs use the ordinary session transport.
use super::*;
use benilla_protocol::{Character, ObjectFields, RealmInfo, RosterCause, messages::ObjectType};
use benilla_ui::script::GlueNotice;
use crossbeam_channel::{Receiver, Sender};
use menilla_session::{
    CharRequest, ClientCommand, ParkRequest, ParkSender,
    io::{LoginRequest, NetHandles, PingClock},
};
use myth::renderer::graph::core::RdgRenderTargetKind;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    io::Read,
    sync::{Arc, atomic::AtomicU64},
};

const SELF_GUID: u64 = 0x42;
const POSITION: [f32; 3] = [-8949.95, -132.49, 83.53];
const WARMUP_SECONDS: f64 = 5.;
const MAX_ROWS: usize = 32_768;
const DRAIN_RENDERS: u32 = 10;
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

#[derive(Clone, Parser)]
struct ProbeOptions {
    #[arg(long)]
    data: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[arg(long, default_value = "1440x900")]
    size: String,
    #[arg(long, default_value = "on", value_parser = ["on", "off"])]
    vsync: String,
    #[arg(long, default_value = "auto", value_parser = ["auto", "vulkan", "dx12"])]
    backend: String,
    /// Live "all" excludes movement; walk and walk-turn require explicit selection.
    #[arg(long, default_value = "all", value_parser = ["stand", "walk", "turn", "walk-turn", "all"])]
    scenario: String,
    /// Connect using the ordinary environment login policy.
    #[arg(long)]
    live: bool,
    /// Start the walking scenario on a non-repeated W press from the focused window.
    #[arg(long)]
    window_input: bool,
    /// Use an explicit live-session state directory, such as a caller-owned profile copy.
    #[arg(long)]
    state: Option<PathBuf>,
    /// Wait up to ten seconds before graphics initialization for a capture-ready file.
    #[arg(long)]
    start_gate: Option<PathBuf>,
    /// Read existing cvars once, without changing or persisting the profile.
    #[arg(long)]
    read_config: Option<PathBuf>,
    #[arg(skip)]
    read_config_cvars: BTreeMap<String, String>,
    /// Measured seconds per scenario, after its five-second warmup.
    #[arg(long, default_value_t = 12.)]
    seconds: f64,
}
static CONFIG: OnceLock<ProbeOptions> = OnceLock::new();
static START_GATE_OPEN_QPC: OnceLock<i64> = OnceLock::new();

fn read_config_cvars(path: &std::path::Path) -> Result<BTreeMap<String, String>> {
    #[derive(serde::Deserialize)]
    struct ReadConfig {
        cvars: BTreeMap<String, String>,
    }

    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .context("open read-only motion probe config")?
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("read motion probe config")?;
    anyhow::ensure!(
        bytes.len() <= MAX_CONFIG_BYTES as usize,
        "motion probe config exceeds 64 KiB"
    );
    let text = std::str::from_utf8(&bytes).context("motion probe config is not UTF-8")?;
    Ok(toml::from_str::<ReadConfig>(text)
        .context("parse motion probe config cvars")?
        .cvars)
}

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ThreadFileTime {
    low: u32,
    high: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn GetThreadTimes(
        thread: *mut std::ffi::c_void,
        creation: *mut ThreadFileTime,
        exit: *mut ThreadFileTime,
        kernel: *mut ThreadFileTime,
        user: *mut ThreadFileTime,
    ) -> i32;
}

/// Cumulative kernel + user CPU time of this thread, independent of QPC wall time.
/// FILETIME uses 100 ns units; accounting precision may be coarser than that unit.
fn thread_cpu_ns() -> Option<u64> {
    #[cfg(windows)]
    {
        let mut creation = ThreadFileTime::default();
        let mut exit = ThreadFileTime::default();
        let mut kernel = ThreadFileTime::default();
        let mut user = ThreadFileTime::default();
        // GetCurrentThread returns a pseudo-handle; it must not be closed.
        if unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        } == 0
        {
            return None;
        }
        let kernel = (u64::from(kernel.high) << 32) | u64::from(kernel.low);
        let user = (u64::from(user.high) << 32) | u64::from(user.low);
        kernel.checked_add(user)?.checked_mul(100)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn thread_cpu_elapsed(start: Option<u64>, end: Option<u64>) -> Option<u64> {
    end?.checked_sub(start?)
}

fn qpc() -> i64 {
    #[cfg(windows)]
    {
        let mut value = 0;
        assert_ne!(unsafe { QueryPerformanceCounter(&mut value) }, 0);
        value
    }
    #[cfg(not(windows))]
    {
        0
    }
}
fn qpc_frequency() -> Result<i64> {
    #[cfg(windows)]
    {
        let mut value = 0;
        anyhow::ensure!(
            unsafe { QueryPerformanceFrequency(&mut value) } != 0 && value > 0,
            "QueryPerformanceFrequency failed"
        );
        Ok(value)
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("this window-presentation probe requires Windows QPC")
    }
}

/// A separate diagnostics example; the ordinary NativeClient entry has no probe flow.
pub fn run() -> Result<()> {
    let mut config = ProbeOptions::parse();
    anyhow::ensure!(
        config.seconds.is_finite() && (1.0..=20.).contains(&config.seconds),
        "--seconds must be 1..20"
    );
    anyhow::ensure!(
        config.live || config.state.is_none(),
        "--state requires --live"
    );
    qpc_frequency()?;
    anyhow::ensure!(
        !config.window_input || config.scenario == "walk",
        "--window-input requires --scenario walk"
    );
    crate::worldview::guard_output_path(&config.output, &config.data)?;
    if let Some(path) = &config.read_config {
        config.read_config_cvars = read_config_cvars(path)?;
    }
    if let Some(gate) = &config.start_gate {
        let waiting = Instant::now();
        while !gate.is_file() {
            anyhow::ensure!(
                waiting.elapsed() < Duration::from_secs(10),
                "capture start gate did not open within ten seconds"
            );
            // Startup only: the frame loop never polls the filesystem.
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = START_GATE_OPEN_QPC.set(qpc());
    }
    let options = Options {
        data: Some(config.data.clone()),
        state: config.state.clone(),
        host: None,
        size: Some(config.size.clone()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 0.,
    };
    let size = options.size()?;
    let backends = match config.backend.as_str() {
        "vulkan" => Some(wgpu::Backends::VULKAN),
        "dx12" => Some(wgpu::Backends::DX12),
        _ => None,
    };
    let settings = myth::renderer::RendererSettings {
        vsync: config.vsync == "on",
        ..Default::default()
    };
    CONFIG
        .set(config)
        .map_err(|_| anyhow::anyhow!("probe already initialized"))?;
    OPTIONS
        .set(options)
        .map_err(|_| anyhow::anyhow!("native options already initialized"))?;
    std::env::set_var("WOW_NOSOUND", "1");
    App::new()
        .with_title("Menilla native motion probe")
        .with_physical_size(size.0, size.1)
        .with_init_config(myth::renderer::RendererInitConfig {
            backends,
            ..Default::default()
        })
        .with_settings(settings)
        .with_max_frame_delta(Duration::from_millis(250))
        .run::<ProbeClient>()?;
    if let Some(error) = FAILURE.lock().unwrap().take() {
        bail!(error);
    }
    Ok(())
}

// The same channel transport shape as client/tests.rs. Receivers stay alive and are drained;
// there is no socket worker, credential store or persistent player state.
struct Transport {
    events: Sender<SessionEvent>,
    login: Receiver<LoginRequest>,
    park: Receiver<ParkRequest>,
    commands: Receiver<ClientCommand>,
}
fn transport() -> (NetHandles, Transport) {
    let (events, event_rx) = crossbeam_channel::unbounded();
    let (login_tx, login) = crossbeam_channel::unbounded();
    let (park_tx, park) = crossbeam_channel::unbounded();
    let (command_tx, commands) = crossbeam_channel::unbounded();
    (
        NetHandles {
            events: event_rx,
            commands: command_tx,
            pick: ParkSender::park(park_tx.clone()),
            realm: ParkSender::park(park_tx),
            login: login_tx,
            login_abandon: Arc::new(AtomicU64::new(0)),
            ping: Arc::new(Mutex::new(PingClock::default())),
        },
        Transport {
            events,
            login,
            park,
            commands,
        },
    )
}
fn realm() -> RealmInfo {
    RealmInfo {
        name: "MotionProbe".into(),
        address: "127.0.0.1:0".into(),
        realm_type: 0,
        flags: 0,
        population: 1.,
        characters: 1,
        category: 1,
        id: 0,
    }
}
fn character() -> Character {
    Character {
        guid: SELF_GUID,
        name: "Motionprobe".into(),
        race: 1,
        class: 1,
        gender: 0,
        skin: 0,
        face: 0,
        hair_style: 0,
        hair_color: 0,
        facial_hair: 0,
        level: 1,
        new_character: false,
        zone: 0,
        map: 0,
        position: benilla_protocol::wire::Vector3d {
            x: POSITION[0],
            y: POSITION[1],
            z: POSITION[2],
        },
        guild_id: 0,
        flags: 0,
        equipment: [benilla_protocol::CharEnumItem::default(); 19],
        pet_display_id: 0,
        pet_level: 0,
        pet_family: 0,
    }
}

#[derive(Clone, Serialize)]
struct PipelineCacheSnapshot {
    render_pipeline_count: usize,
    compute_pipeline_count: usize,
    shader_module_count: usize,
    pipeline_settings_version: u64,
    driver_cache_created: bool,
    scene_graphics_pending: usize,
    scene_graphics_deferred: usize,
    scene_graphics_failed: usize,
    scene_graphics_completed: u64,
    scene_graphics_create_ns: u64,
    mipmap_pipeline_count: usize,
    mipmap_pipeline_builds: u64,
    mipmap_shader_builds: u64,
    mipmap_last_pipeline_format: Option<String>,
    mipmap_pipeline_factory_ns: u64,
    mipmap_static_resource_factory_ns: u64,
}

fn pipeline_cache_snapshot(renderer: &myth::renderer::Renderer) -> Option<PipelineCacheSnapshot> {
    #[cfg(feature = "rdg-profile")]
    {
        renderer
            .rdg_pipeline_cache_snapshot()
            .map(|snapshot| PipelineCacheSnapshot {
                render_pipeline_count: snapshot.render_pipeline_count(),
                compute_pipeline_count: snapshot.compute_pipeline_count(),
                shader_module_count: snapshot.shader_module_count(),
                pipeline_settings_version: snapshot.pipeline_settings_version(),
                driver_cache_created: snapshot.driver_cache_created(),
                scene_graphics_pending: renderer.pipeline_compilation_status().pending,
                scene_graphics_deferred: renderer.pipeline_compilation_status().deferred,
                scene_graphics_failed: renderer.pipeline_compilation_status().failed,
                scene_graphics_completed: renderer.pipeline_compilation_status().completed,
                scene_graphics_create_ns: renderer.pipeline_compilation_status().create_ns,
                mipmap_pipeline_count: snapshot.mipmap_pipeline_count(),
                mipmap_pipeline_builds: snapshot.mipmap_pipeline_builds(),
                mipmap_shader_builds: snapshot.mipmap_shader_builds(),
                mipmap_last_pipeline_format: snapshot
                    .mipmap_last_pipeline_format()
                    .map(|f| format!("{f:?}")),
                mipmap_pipeline_factory_ns: snapshot.mipmap_pipeline_factory_ns(),
                mipmap_static_resource_factory_ns: snapshot.mipmap_static_resource_factory_ns(),
            })
    }
    #[cfg(not(feature = "rdg-profile"))]
    {
        let _ = renderer;
        None
    }
}

// Serialize fixed diagnostic values at Drop, keeping per-render telemetry Copy.
macro_rules! diagnostic_snapshot {
    ($name:ident, $source:path, {$($field:ident: $ty:ty),* $(,)?}) => {
        #[derive(Clone, Copy, Serialize)]
        struct $name { $($field: $ty),* }
        #[cfg(feature = "rdg-profile")]
        impl From<$source> for $name {
            fn from(source: $source) -> Self { Self { $($field: source.$field),* } }
        }
    };
}
diagnostic_snapshot!(GlobalBufferUpload, myth::renderer::graph::core::RdgGlobalBufferUploadSnapshot, {
    observed: bool, cpu_id: u64, version: u64, byte_len: u64,
    gpu_resource_id: u64, previous_uploaded_version: Option<u64>, capacity_before: Option<u64>,
    hint_hit: bool, creates: u32, resizes: u32, uploads: u32, upload_bytes: u64,
    queue_write_calls: u32, queue_write_elapsed_ns: u64,
});
diagnostic_snapshot!(AssetTextureWork, myth::renderer::graph::core::RdgAssetTextureSnapshot, {
    resident_logical_imports: u64, candidate_logical_imports: u64,
    generic_logical_imports: u64, unavailable_logical_imports: u64,
    physical_new_allocations: u64, physical_refreshes: u64,
    create_texture_calls: u64, create_view_calls: u64, write_texture_calls: u64,
    upload_bytes: u64, selection_ns: u64, postflight_ns: u64, materialize_ns: u64,
    publish_ns: u64, layout_ns: u64, data_access_wait_ns: u64,
    create_texture_ns: u64, create_view_ns: u64, write_texture_ns: u64,
});
diagnostic_snapshot!(SlowPassPrepare, myth::renderer::graph::core::RdgSlowPassPrepareSnapshot, {
    pass_index: usize, pass_name: &'static str, elapsed_ns: u64,
});
diagnostic_snapshot!(PickLastQuery, menilla_world::runtime::source_picking::PickEnvelopeDiagnostics, {
    query_serial: u64, decoded_batches: u64, decoded_envelopes: u64, decoded_rejects: u64,
    query_root_count: Option<u64>,
    native_owned_queries: u64,
    native_owned_fallback: u64, roots_changed: u64,
    full_clear_instances: u64, full_clear_published: u64,
    decoded_attach_cold: u64, decoded_attach_rebind: u64,
    published_attach_cold: u64, published_attach_rebind: u64,
    published_batches: u64, published_envelopes: u64, published_rejects: u64,
    setup_ns: u64, entity_casts_ns: u64, unit_choose_ns: u64, object_choose_ns: u64,
    world_occlusion_ns: u64, static_occlusion_ns: u64, published_occlusion_ns: u64,
    occlusion_queries: u64,
});
diagnostic_snapshot!(GxPrewarm, menilla_assets::static_gx::ResidentPrewarmStatus, {
    requested: bool, pending_regions: usize, pending_textures: usize, completed: bool,
});

#[derive(Clone, Copy, Serialize)]
struct CollisionSnapshot {
    collision_revision: u64,
    static_epoch: u64,
    static_body_builds: u64,
    dynamic_builds: u64,
    static_camera_builds: u64,
    go_creates: u64,
    go_moves: u64,
    go_scales: u64,
    go_removes: u64,
    go_camera_piece_builds: u64,
    go_camera_piece_reuses: u64,
    latest_static_body_prepare_ns: u64,
    latest_dynamic_prepare_ns: u64,
    latest_static_camera_prepare_ns: u64,
    latest_dynamic_camera_prepare_ns: u64,
    latest_geometry_clone_ns: u64,
    latest_prepared_overlay_ns: u64,
    latest_ground_publication_ns: u64,
}

fn duration_ns(value: Duration) -> u64 {
    value.as_nanos().min(u64::MAX as u128) as u64
}

/// Actual native window and renderer state sampled after this render call.
/// Configured surface size is not proof that an image was acquired or displayed.
#[derive(Clone, Copy, Default, Serialize)]
struct ResolutionSnapshot {
    window_physical_size: [u32; 2],
    window_scale_factor: f64,
    render_size: [u32; 2],
    surface_configured_size: Option<[u32; 2]>,
}
impl ResolutionSnapshot {
    fn sample(engine: &Engine, window: &dyn Window) -> Self {
        let window = native(window);
        let size = window.inner_size();
        let (width, height) = engine.size();
        Self {
            window_physical_size: [size.width, size.height],
            window_scale_factor: window.scale_factor(),
            render_size: [width, height],
            surface_configured_size: engine.renderer.wgpu_ctx()
                .filter(|context| !context.is_headless())
                .map(|context| { let (width, height) = context.size(); [width, height] }),
        }
    }
}

// Existing Scene::update sections, in SceneUpdateTimings::SECTION_NAMES order.
// This probe adds no clock or callback-sampling cadence.
#[cfg(feature = "scene-profile")]
const SCENE_UPDATE_STAGE_NAMES: [&str; 10] = [
    "scene_update/initial_transforms", "scene_update/begin_behaviors",
    "scene_update/before_animation_behaviors", "scene_update/animations",
    "scene_update/after_animation_behaviors", "scene_update/finish_behaviors",
    "scene_update/final_transforms", "scene_update/skeletons",
    "scene_update/morph_weights", "scene_update/shader_defines",
];

#[cfg(feature = "scene-profile")]
#[derive(Serialize)]
struct SceneBehaviorClassDiagnostic {
    name: &'static str,
    calls: u32,
    elapsed_ns: u64,
}
#[cfg(feature = "scene-profile")]
#[derive(Serialize)]
struct SceneUpdateDiagnostic {
    scene_id: u32,
    engine_frame: u64,
    behavior_instances: usize,
    behavior_classes_sampled: bool,
    callback_classes: Vec<SceneBehaviorClassDiagnostic>,
    skeleton_collect_dedup_ns: u64,
    skeleton_compute_ns: u64,
    skeleton_bindings_scanned: usize,
    skeleton_unique_skeletons: usize,
    skeleton_joints_checked: usize,
    skeleton_palettes_changed: usize,
}

#[cfg(feature = "scene-profile")]
fn scene_update_diagnostic(
    engine: &Engine,
    row: Option<&Row>,
) -> Option<(SceneUpdateDiagnostic, [u64; 10])> {
    // AppRunner runs one Engine::update after this Row's NativeClient update
    // and before this render. Reject held/skipped/repeated render snapshots.
    let row = row?;
    if engine.frame_count() != row.engine_frame_before.wrapping_add(1) {
        return None;
    }
    let scene = engine.scene_manager.active_scene()?;
    let sample = scene.latest_scene_update_timings()?;
    let skeletons = sample.skeletons;
    Some((SceneUpdateDiagnostic {
        scene_id: scene.id(),
        engine_frame: engine.frame_count(),
        behavior_instances: sample.behavior_instances,
        behavior_classes_sampled: sample.behavior_classes_sampled,
        callback_classes: sample.behavior_classes.into_iter()
            .filter(|class| class.calls != 0)
            .map(|class| SceneBehaviorClassDiagnostic {
                name: class.name, calls: class.calls, elapsed_ns: class.elapsed_ns,
            }).collect(),
        skeleton_collect_dedup_ns: skeletons.collect_dedup_ns,
        skeleton_compute_ns: skeletons.compute_ns,
        skeleton_bindings_scanned: skeletons.bindings_scanned,
        skeleton_unique_skeletons: skeletons.unique_skeletons,
        skeleton_joints_checked: skeletons.joints_checked,
        skeleton_palettes_changed: skeletons.palettes_changed,
    }, sample.elapsed_ns))
}

// Diagnostic-only publication of the same pending hierarchy aggregate used
// by MT2. This is not a simulation tick or a previous-transform settlement.
#[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
#[derive(Serialize)]
struct SceneParallelDiagnostic {
    scene_id: u32,
    engine_frame: u64,
    requested_world_transforms: bool,
    requested_animation_sampling: bool,
    parallel_subtree_jobs: usize,
    visited_nodes: usize,
    updated_world_matrices: usize,
    changed_world_matrices: usize,
    settled_previous_matrices: usize,
    full_traversal: bool,
    probe_flush_visited_nodes: usize,
    probe_flush_updated_world_matrices: usize,
    probe_flush_changed_world_matrices: usize,
    probe_flush_settled_previous_matrices: usize,
    probe_flush_full_traversal: bool,
}

#[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
fn scene_parallel_diagnostic(engine: &mut Engine, row: Option<&Row>) -> Option<SceneParallelDiagnostic> {
    let row = row?;
    if engine.frame_count() != row.engine_frame_before.wrapping_add(1) {
        return None;
    }
    let expected_scene_id = row.scene_parallel_scene_id_before?;
    let engine_frame = engine.frame_count();
    let scene = engine.scene_manager.active_scene_mut()?;
    // Do not attach a different scene's pending history to this native update.
    if scene.id() != expected_scene_id {
        return None;
    }
    let probe = scene.flush_dirty_world_matrices();
    let stats = scene.last_transform_update_stats();
    Some(SceneParallelDiagnostic {
        scene_id: scene.id(),
        engine_frame,
        requested_world_transforms: scene.parallel_world_transforms,
        requested_animation_sampling: scene.parallel_animation_sampling,
        parallel_subtree_jobs: stats.parallel_subtree_jobs,
        visited_nodes: stats.visited_nodes,
        updated_world_matrices: stats.updated_world_matrices,
        changed_world_matrices: stats.changed_world_matrices,
        settled_previous_matrices: stats.settled_previous_matrices,
        full_traversal: stats.full_traversal,
        probe_flush_visited_nodes: probe.visited_nodes,
        probe_flush_updated_world_matrices: probe.updated_world_matrices,
        probe_flush_changed_world_matrices: probe.changed_world_matrices,
        probe_flush_settled_previous_matrices: probe.settled_previous_matrices,
        probe_flush_full_traversal: probe.full_traversal,
    })
}

#[derive(Default, Serialize)]
struct Row {
    #[cfg(feature = "scene-profile")]
    scene_update: Option<SceneUpdateDiagnostic>,
    #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
    scene_parallel: Option<SceneParallelDiagnostic>,
    #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
    #[serde(skip)]
    scene_parallel_scene_id_before: Option<u32>,
    resolution: Option<ResolutionSnapshot>,
    index: u64,
    render_serial: u64,
    surface_present_serial: Option<u64>,
    phase: &'static str,
    measured: bool,
    focused: bool,
    lifecycle_generation: u64,
    qpc_update_start: i64,
    qpc_update_end: i64,
    qpc_render_start: i64,
    qpc_render_end: i64,
    thread_cpu_update_start_ns: Option<u64>,
    thread_cpu_update_end_ns: Option<u64>,
    thread_cpu_render_start_ns: Option<u64>,
    thread_cpu_render_end_ns: Option<u64>,
    thread_cpu_update_ns: Option<u64>,
    thread_cpu_engine_gap_ns: Option<u64>,
    thread_cpu_render_ns: Option<u64>,
    pipeline_cache_before: Option<PipelineCacheSnapshot>,
    pipeline_cache_after: Option<PipelineCacheSnapshot>,
    collision_snapshot: Option<CollisionSnapshot>,
    /// Taken once from this update's actual retired-motion handoff; absent if none ran.
    retired_query_handoff: Option<objects::RetiredQueryHandoffDiagnostic>,
    /// Fixed existing counters from this row's new RDG attempt, not resource scans.
    #[cfg(feature = "rdg-profile")]
    rdg_preparation_counters: Option<BTreeMap<&'static str, u64>>,
    /// Same render's diagnostic observations; counts remain counts, never durations.
    source_order_collect:
        Option<menilla_world::runtime::source_order::SourceOrderCollectDiagnostics>,
    global_buffer_uploads: Option<[GlobalBufferUpload; 3]>,
    asset_texture_work: Option<AssetTextureWork>,
    slowest_pass_prepare: Option<SlowPassPrepare>,
    pick_last_query: Option<PickLastQuery>,
    gx_prewarm: Option<GxPrewarm>,
    raw_dt_ns: u64,
    body_camera_dt: f32,
    engine_frame_before: u64,
    engine_frame_after: u64,
    source_virtual_seconds: f64,
    body_position_wow: Option<[f32; 3]>,
    body_yaw: Option<f32>,
    body_move_flags: Option<u32>,
    body_speed: Option<f32>,
    body_vertical_speed: Option<f32>,
    controller_command: u32,
    rendered_actor_position_wow: Option<[f32; 3]>,
    rendered_actor_position_local: Option<[f32; 3]>,
    camera_position_wow: Option<[f32; 3]>,
    camera_position_local: Option<[f32; 3]>,
    camera_rotation_xyzw: Option<[f32; 4]>,
    world_origin_wow: Option<[f32; 3]>,
    requested_mouse_delta: [f32; 2],
    external_mouse_delta: [f32; 2],
    cover_active: bool,
    input_held: bool,
    world_query_ready: bool,
    renderer_attempt_id: Option<u64>,
    renderer_frame: Option<u64>,
    target: Option<String>,
    presented: bool,
    queue_submitted: bool,
    acquire_ns: Option<u64>,
    present_ns: Option<u64>,
    encoder_finish_ns: Option<u64>,
    queue_submit_ns: Option<u64>,
    client_stages_ns: BTreeMap<&'static str, u64>,
    rdg_phases_ns: BTreeMap<String, u64>,
    rdg_details_ns: BTreeMap<String, u64>,
}

/// Every NativeClient render, including login/loading frames before READY.
/// A successful API present is not proof of a displayed frame; join the QPC
/// bracket to external presentation telemetry for actual display timing.
#[derive(Default, Serialize)]
struct SurfaceRender {
    resolution: ResolutionSnapshot,
    render_serial: u64,
    surface_present_serial: Option<u64>,
    row_index: Option<u64>,
    phase: Option<&'static str>,
    measured: bool,
    boot_stage: u8,
    focused: bool,
    lifecycle_generation: u64,
    qpc_render_start: i64,
    qpc_render_end: i64,
    thread_cpu_update_start_ns: Option<u64>,
    thread_cpu_update_end_ns: Option<u64>,
    thread_cpu_render_start_ns: Option<u64>,
    thread_cpu_render_end_ns: Option<u64>,
    thread_cpu_update_ns: Option<u64>,
    thread_cpu_engine_gap_ns: Option<u64>,
    thread_cpu_render_ns: Option<u64>,
    pipeline_cache_before: Option<PipelineCacheSnapshot>,
    pipeline_cache_after: Option<PipelineCacheSnapshot>,
    global_buffer_uploads: Option<[GlobalBufferUpload; 3]>,
    asset_texture_work: Option<AssetTextureWork>,
    slowest_pass_prepare: Option<SlowPassPrepare>,
    gx_prewarm: Option<GxPrewarm>,
    cover_active: bool,
    loading_active: bool,
    engine_frame: u64,
    new_renderer_attempt: bool,
    renderer_attempt_id: Option<u64>,
    renderer_frame: Option<u64>,
    target: Option<String>,
    presented: bool,
    queue_submitted: bool,
}

#[derive(Serialize)]
struct WalkKeyEdge {
    pressed: bool,
    qpc_received: i64,
    previous_engine_tick: u64,
}

struct ProbeClient {
    inner: NativeClient,
    transport: Option<Transport>,
    boot_stage: u8,
    display: u32,
    created: Instant,
    world_ready: Option<Instant>,
    window_walk_start: Option<Instant>,
    walk_key_edges: Vec<WalkKeyEdge>,
    phase: Option<usize>,
    turn_anchor: Option<Instant>,
    turn_poll_tick: u64,
    lifecycle_generation: u64,
    update_thread_cpu_start: Option<u64>,
    update_thread_cpu_end: Option<u64>,
    pending: Option<Row>,
    rows: Vec<Row>,
    surface_renders: Vec<SurfaceRender>,
    surface_present_count: u64,
    drain_renders: u32,
    adapter: serde_json::Value,
    done: bool,
    complete: bool,
}
impl ProbeClient {
    fn scenarios() -> Vec<&'static str> {
        let config = CONFIG.get().unwrap();
        match config.scenario.as_str() {
            "stand" => vec!["stand"],
            "walk" => vec!["walk"],
            "turn" => vec!["turn"],
            "walk-turn" => vec!["walk-turn"],
            _ if config.live => vec!["stand", "turn"],
            _ => vec!["stand", "walk", "turn"],
        }
    }
    fn fail(&mut self, error: anyhow::Error) {
        self.inner.fail(error);
        self.done = true;
    }
    fn bootstrap(&mut self) -> Result<()> {
        let client = self
            .inner
            .client
            .as_mut()
            .context("missing native client")?;
        if CONFIG.get().unwrap().live {
            // Live login/character selection belongs to the existing policy.
            // No synthetic packets or Glue login actions enter this branch.
            self.boot_stage = if client.session.arrived() { 7 } else { 0 };
        } else {
            let io = self
                .transport
                .as_ref()
                .context("missing channel transport")?;
            match self.boot_stage {
                0 if client.frames >= 10 => {
                    let ui = client.session.glue.as_mut().context("missing Glue")?;
                    ui.script.hosted(&mut ui.host, |s| s.run("AccountLoginAccountEdit:SetText('motionprobe') AccountLoginPasswordEdit:SetText('synthetic') AccountLoginLoginButton:Click()"))?;
                    self.boot_stage = 1;
                }
                1 if io.login.try_recv().is_ok() => {
                    io.events.send(SessionEvent::RealmList {
                        realms: vec![realm()],
                        failed: false,
                        emptied: None,
                    })?;
                    self.boot_stage = 2;
                }
                2 => {
                    io.events.send(SessionEvent::WorldAuthenticated {
                        realm: realm(),
                        epoch: 9,
                        generation: 0,
                    })?;
                    self.boot_stage = 3;
                }
                3 if io
                    .park
                    .try_iter()
                    .any(|r| matches!(r, ParkRequest::Char(CharRequest::Enumerate))) =>
                {
                    io.events.send(SessionEvent::CharacterList {
                        characters: vec![character()],
                        realm: Some(realm()),
                        cause: RosterCause::Asked,
                        epoch: 9,
                        generation: 0,
                    })?;
                    self.boot_stage = 4;
                }
                4 if client
                    .session
                    .glue
                    .as_ref()
                    .is_some_and(|ui| ui.script.glue_standing_guid() == Some(SELF_GUID)) =>
                {
                    let ui = client.session.glue.as_mut().unwrap();
                    ui.script.hosted(&mut ui.host, |s| {
                        s.run("CharSelectEnterWorldButton:Click()")
                    })?;
                    self.boot_stage = 5;
                }
                5 if io
                    .park
                    .try_iter()
                    .any(|r| matches!(r, ParkRequest::Char(CharRequest::Enter(SELF_GUID)))) =>
                {
                    io.events.send(SessionEvent::Connected {
                        self_guid: SELF_GUID,
                        name: "Motionprobe".into(),
                        billing: Default::default(),
                        tutorial_flags: None,
                        addon_info: None,
                    })?;
                    self.boot_stage = 6;
                }
                6 => {
                    io.events.send(SessionEvent::Worldport {
                        map_id: 0,
                        position: POSITION,
                        orientation: 0.,
                        needs_ack: false,
                    })?;
                    let fields = ObjectFields::from_pairs(&[
                        (2, 0x19),
                        (4, 1f32.to_bits()),
                        (22, 100),
                        (28, 100),
                        (34, 1),
                        (36, 0x0101),
                        (131, self.display),
                        (132, self.display),
                        (193, 0),
                        (194, 2 << 24),
                    ])
                    .into_created(ObjectType::Player);
                    io.events.send(SessionEvent::ObjectCreate {
                        guid: SELF_GUID,
                        kind: benilla_protocol::EntityKind::Player,
                        display_id: Some(self.display),
                        position: POSITION,
                        orientation: 0.,
                        scale: 1.,
                        speeds: None,
                        mover: None,
                        transport_progress: None,
                        transport: None,
                        spline: None,
                        fields,
                    })?;
                    io.events.send(SessionEvent::ObjectUpdateEnd)?;
                    self.boot_stage = 7;
                }
                _ => {}
            }
            io.commands.try_iter().for_each(drop);
        }
        if self.world_ready.is_none()
            && self.boot_stage == 7
            && client
                .world
                .as_ref()
                .is_some_and(|w| w.client_presentable())
            && client.loading.is_none()
            && !client.cover.active
            && !client.query_input_held()
            && client.session.arrived()
        {
            self.world_ready = Some(Instant::now());
            println!(
                "MENILLA_MOTION_READY pid={} qpc={} qpc_frequency={}",
                std::process::id(),
                qpc(),
                qpc_frequency()?
            );
        }
        anyhow::ensure!(
            self.world_ready.is_some() || self.created.elapsed() < Duration::from_secs(120),
            "motion probe exceeded its bounded duration at bootstrap stage {}",
            self.boot_stage
        );
        Ok(())
    }
    fn drive(&mut self, engine: &mut Engine) -> Result<Option<(&'static str, bool, [f32; 2])>> {
        let Some(ready) = self.world_ready else {
            return Ok(None);
        };
        let config = CONFIG.get().unwrap();
        let duration = WARMUP_SECONDS + config.seconds;
        if config.window_input {
            let Some(start) = self.window_walk_start else {
                anyhow::ensure!(ready.elapsed().as_secs() < 30, "timed out awaiting a focused W press");
                return Ok(Some(("idle", false, [0.; 2])));
            };
            let elapsed = start.elapsed().as_secs_f64();
            let label = if elapsed < duration { "walk" } else { "drain" };
            return Ok(Some((label, (WARMUP_SECONDS..duration).contains(&elapsed), [0.; 2])));
        }
        let elapsed = ready.elapsed().as_secs_f64();
        let scenarios = Self::scenarios();
        let phase = ((elapsed / duration) as usize).min(scenarios.len());
        let label = scenarios.get(phase).copied().unwrap_or("drain");
        if self.phase != Some(phase) {
            let client = self.inner.client.as_mut().unwrap();
            let ui = client
                .session
                .world_ui
                .as_mut()
                .context("world UI missing")?;
            ui.script.hosted(&mut ui.host, |s| {
                s.execute_binding("MOVEFORWARD", false)?;
                s.run("MouselookStop()")?;
                if matches!(label, "walk" | "walk-turn") {
                    s.execute_binding("MOVEFORWARD", true)?;
                }
                if matches!(label, "turn" | "walk-turn") {
                    s.run("MouselookStart()")?;
                }
                Ok::<(), anyhow::Error>(())
            })?;
            self.phase = Some(phase);
            self.turn_anchor = Some(Instant::now());
            self.turn_poll_tick = 0;
        }
        let mut mouse = [0.; 2];
        if matches!(label, "turn" | "walk-turn") {
            // An independent 1000 Hz wall-clock source, not frame.dt. Fractional
            // pixels accumulate exactly like raw device events delivered in a batch.
            let tick = (self.turn_anchor.unwrap().elapsed().as_secs_f64() * 1000.).floor() as u64;
            // Keep the combined-motion test inside the short validated route.
            let pixels_per_tick = if label == "walk-turn" { 0.01 } else { 0.06 };
            mouse[0] = (tick - self.turn_poll_tick) as f32 * pixels_per_tick;
            self.turn_poll_tick = tick;
            engine
                .input
                .inject_relative_mouse_motion(mouse[0], mouse[1]);
        }
        Ok(Some((
            label,
            label != "drain" && elapsed - phase as f64 * duration >= WARMUP_SECONDS,
            mouse,
        )))
    }
    fn fill_pose(&self, engine: &Engine, row: &mut Row) {
        let Some(client) = &self.inner.client else {
            return;
        };
        row.retired_query_handoff = client.retiring_motions.take_query_handoff_diagnostic();
        row.source_virtual_seconds = client.virtual_elapsed.as_secs_f64();
        row.cover_active = client.cover.active;
        row.input_held = client.presentation_input_held();
        row.world_query_ready = client.world.as_ref().is_some_and(|w| w.client_pick_ready());
        row.controller_command = client.session.controller().borrow().command_word();
        let objects = client.session.objects();
        let self_guid = objects.self_guid();
        if let Some(record) = self_guid.and_then(|guid| objects.object(guid)) {
            if let Some(pose) = record.pose() {
                row.body_position_wow = Some(pose.position);
                row.body_yaw = Some(pose.orientation);
            }
            let motion = record.animation_motion();
            row.body_move_flags = Some(motion.flags);
            row.body_speed = Some(motion.speed);
            row.body_vertical_speed = Some(motion.vertical_speed);
        }
        if let Some(world) = &client.world {
            if row.client_stages_ns.contains_key("world_compose_pre_rdg") {
                if let Some(diagnostics) = world.source_order_collect_diagnostics() {
                    for (name, elapsed_ns) in diagnostics.stages_ns() {
                        row.client_stages_ns.insert(name, elapsed_ns);
                    }
                    row.source_order_collect = Some(diagnostics);
                }
            }
            let stats = world.client_collision_stats();
            row.collision_snapshot = Some(CollisionSnapshot {
                collision_revision: world.client_collision_revision(),
                static_epoch: world.client_static_collision_revision(),
                static_body_builds: stats.static_body_builds,
                dynamic_builds: stats.dynamic_builds,
                static_camera_builds: stats.static_camera_builds,
                go_creates: stats.go_creates,
                go_moves: stats.go_moves,
                go_scales: stats.go_scales,
                go_removes: stats.go_removes,
                go_camera_piece_builds: stats.go_camera_piece_builds,
                go_camera_piece_reuses: stats.go_camera_piece_reuses,
                latest_static_body_prepare_ns: duration_ns(stats.static_body_prepare),
                latest_dynamic_prepare_ns: duration_ns(stats.dynamic_prepare),
                latest_static_camera_prepare_ns: duration_ns(stats.static_camera_prepare),
                latest_dynamic_camera_prepare_ns: duration_ns(stats.dynamic_camera_prepare),
                latest_geometry_clone_ns: duration_ns(stats.geometry_clone),
                latest_prepared_overlay_ns: duration_ns(stats.prepared_overlay),
                latest_ground_publication_ns: duration_ns(stats.ground_publication),
            });
            let origin = world.origin_wow();
            row.world_origin_wow = Some(origin);
            row.camera_position_wow = Some(world.camera_wow());
            let (camera_position, camera_rotation) = world.camera_pose();
            row.camera_position_local = Some(camera_position.to_array());
            row.camera_rotation_xyzw = Some(camera_rotation.to_array());
            if let Some(root) = self_guid.and_then(|guid| world.client_actor_root(guid)) {
                if let Some(scene) = engine.scene_manager.active_scene() {
                    if let Some(transform) = scene.world_transform(root) {
                        row.rendered_actor_position_local =
                            Some(Vec3::from(transform.translation).to_array());
                        row.rendered_actor_position_wow = Some(menilla_assets::myth_to_wow(
                            Vec3::from(transform.translation) + menilla_assets::wow_to_myth(origin),
                        ));
                    }
                }
            }
        }
    }
}
impl AppHandler for ProbeClient {
    fn on_window_created(window: &dyn Window) {
        NativeClient::on_window_created(window);
    }
    fn init(engine: &mut Engine, window: &dyn Window) -> Self {
        let now = Instant::now();
        let mut inner = NativeClient {
            client: None,
            started: now,
            last: now,
            clipboard: None,
            cursor: None,
            cursor_stash: None,
            cursor_grabbed: false,
            deferred_input: Default::default(),
            replaying_input: false,
            idle_input: Default::default(),
            pacing: pacing::NativePacing::from_process(),
            display: None,
            exit: false,
        };
        let mut channel = None;
        let mut display = 0;
        let config = CONFIG.get().unwrap();
        let mut session_options = NativeSessionOptions::new(config.data.clone(), engine.size());
        session_options.state_home = config.state.clone();
        session_options.cvars = config.read_config_cvars.clone();
        if config.live {
            session_options.environment = Environment::from_process();
            // This explicitly requested live run must not inherit WOW_CAPTURE.
            session_options.environment.capture = false;
            session_options.realmlist =
                crate::client::realmlist::Realmlist::from_host(std::env::var("WOW_HOST").ok());
            session_options.run = menilla_session::realm::RunModeRealm::from_env();
            session_options.pin = menilla_session::pin::EnvPin::from_env();
        } else {
            session_options.environment.capture = true;
            for notice in GlueNotice::ALL {
                session_options
                    .cvars
                    .insert(notice.cvar().into(), "1".into());
            }
            session_options
                .cvars
                .insert("realmName".into(), realm().name);
        }
        let session = if config.live {
            NativeSession::connect(session_options)
        } else {
            let (io, transport) = transport();
            channel = Some(transport);
            NativeSession::with_io(session_options, io)
        };
        match session.and_then(|session| {
            if !config.live {
                display = session
                    .catalogs
                    .create
                    .body_display(1, 0)
                    .context("missing human display")?;
            }
            Client::with_session(engine, OPTIONS.get().unwrap(), session)
        }) {
            Ok(client) => {
                inner.client = Some(client);
            }
            Err(error) => inner.fail(error),
        }
        let device_features = engine.renderer.device().map(|device| device.features());
        let mut adapter = engine
            .renderer
            .wgpu_ctx()
            .and_then(|ctx| ctx.adapter_info())
            .map(|a| {
                serde_json::json!({"backend":format!("{:?}",a.backend),"name":a.name,
                "device":a.device,"vendor":a.vendor,"driver":a.driver,"driver_info":a.driver_info})
            })
            .unwrap_or_else(|| serde_json::json!({}));
        adapter["device_features"] =
            serde_json::json!(device_features.map(|features| format!("{features:?}")));
        adapter["pipeline_cache_feature_requested"] = serde_json::json!(
            device_features.map(|features| features.contains(wgpu::Features::PIPELINE_CACHE))
        );
        native(window).focus_window();
        Self {
            inner,
            transport: channel,
            boot_stage: 0,
            display,
            created: now,
            world_ready: None,
            window_walk_start: None,
            walk_key_edges: Vec::new(),
            phase: None,
            turn_anchor: None,
            turn_poll_tick: 0,
            lifecycle_generation: 0,
            update_thread_cpu_start: None,
            update_thread_cpu_end: None,
            pending: None,
            rows: Vec::with_capacity(MAX_ROWS),
            surface_renders: Vec::with_capacity(MAX_ROWS),
            surface_present_count: 0,
            drain_renders: 0,
            adapter,
            done: false,
            complete: false,
        }
    }
    fn on_event(&mut self, engine: &mut Engine, window: &dyn Window, event: &dyn Any) -> bool {
        use winit::{
            event::{ElementState, WindowEvent},
            keyboard::{KeyCode, PhysicalKey},
        };
        let walk_edge = match event.downcast_ref::<WindowEvent>() {
            Some(WindowEvent::KeyboardInput { event: key, .. })
                if !key.repeat && key.physical_key == PhysicalKey::Code(KeyCode::KeyW) =>
            {
                Some(key.state == ElementState::Pressed)
            }
            _ => None,
        };
        if let Some(pressed) = walk_edge.filter(|_| {
            CONFIG.get().is_some_and(|config| config.window_input)
                && self.world_ready.is_some()
                && native(window).has_focus()
        }) {
            if self.walk_key_edges.len() == MAX_ROWS {
                self.fail(anyhow::anyhow!("window input ledger reached its bounded capacity"));
                return false;
            }
            let qpc_received = qpc();
            if pressed {
                self.window_walk_start.get_or_insert_with(Instant::now);
            }
            self.walk_key_edges.push(WalkKeyEdge {
                pressed, qpc_received, previous_engine_tick: engine.frame_count(),
            });
        }
        self.inner.on_event(engine, window, event)
    }
    fn on_lifecycle_changed(
        &mut self,
        engine: &mut Engine,
        window: &dyn Window,
        event: myth::app::AppLifecycleEvent,
    ) {
        self.lifecycle_generation += 1;
        self.inner.on_lifecycle_changed(engine, window, event);
    }
    fn update(&mut self, engine: &mut Engine, window: &dyn Window, frame: &FrameState) {
        if self.done || self.inner.should_exit() {
            return;
        }
        let start = qpc();
        let cpu_start = thread_cpu_ns();
        if let Some(client) = self.inner.client.as_mut() {
            client.profile.begin_current_frame();
            // Discard an unconsumed observation from a preceding update without a Row.
            let _ = client.retiring_motions.take_query_handoff_diagnostic();
        }
        if let Err(error) = self.bootstrap() {
            self.fail(error);
            return;
        }
        let external_mouse = engine.input.relative_mouse_delta().to_array();
        let phase = match self.drive(engine) {
            Ok(phase) => phase,
            Err(error) => {
                self.fail(error);
                return;
            }
        };
        if self.done {
            return;
        }
        let before = self.inner.last;
        self.inner.update(engine, window, frame);
        let cpu_end = thread_cpu_ns();
        let end = qpc();
        self.update_thread_cpu_start = cpu_start;
        self.update_thread_cpu_end = cpu_end;
        if let Some((phase, measured, mouse)) = phase {
            self.pending = Some(Row {
                index: self.rows.len() as u64,
                phase,
                measured,
                focused: native(window).has_focus(),
                lifecycle_generation: self.lifecycle_generation,
                qpc_update_start: start,
                qpc_update_end: end,
                thread_cpu_update_start_ns: cpu_start,
                thread_cpu_update_end_ns: cpu_end,
                thread_cpu_update_ns: thread_cpu_elapsed(cpu_start, cpu_end),
                raw_dt_ns: self.inner.last.duration_since(before).as_nanos() as u64,
                body_camera_dt: self
                    .inner
                    .client
                    .as_ref()
                    .map_or(frame.dt, |client| client.virtual_delta),
                engine_frame_before: frame.frame_count,
                #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
                scene_parallel_scene_id_before: self.inner.client.as_ref()
                    .filter(|client| client.world.is_some())
                    .and_then(|_| engine.scene_manager.active_scene())
                    .map(|scene| scene.id()),
                requested_mouse_delta: mouse,
                external_mouse_delta: external_mouse,
                ..Default::default()
            });
        }
    }
    fn render(&mut self, engine: &mut Engine, window: &dyn Window) {
        if self.done {
            return;
        }
        if self.surface_renders.len() == MAX_ROWS {
            self.fail(anyhow::anyhow!(
                "surface render ledger reached its bounded row capacity"
            ));
            return;
        }
        #[cfg(feature = "scene-profile")]
        let scene_update = scene_update_diagnostic(engine, self.pending.as_ref());
        #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
        let scene_parallel = scene_parallel_diagnostic(engine, self.pending.as_ref());
        let previous_attempt = engine
            .renderer
            .latest_rdg_diagnostics()
            .map(|d| d.attempt_id());
        let pipeline_cache_before = pipeline_cache_snapshot(&engine.renderer);
        let start = qpc();
        let cpu_start = thread_cpu_ns();
        self.inner.render(engine, window);
        let cpu_end = thread_cpu_ns();
        let end = qpc();
        let pipeline_cache_after = pipeline_cache_snapshot(&engine.renderer);
        #[allow(unused_mut)]
        let mut client_stages_ns = self
            .inner
            .client
            .as_mut()
            .map(|client| client.profile.take_current_frame())
            .unwrap_or_default();
        #[cfg(feature = "scene-profile")]
        let scene_update = scene_update.map(|(sample, sections)| {
            for (name, ns) in SCENE_UPDATE_STAGE_NAMES.into_iter().zip(sections) {
                client_stages_ns.insert(name, ns);
            }
            sample
        });
        let mut surface = SurfaceRender {
            resolution: ResolutionSnapshot::sample(engine, window),
            render_serial: self.surface_renders.len() as u64,
            row_index: self.pending.as_ref().map(|row| row.index),
            phase: self.pending.as_ref().map(|row| row.phase),
            measured: self.pending.as_ref().is_some_and(|row| row.measured),
            boot_stage: self.boot_stage,
            focused: native(window).has_focus(),
            lifecycle_generation: self.lifecycle_generation,
            qpc_render_start: start,
            qpc_render_end: end,
            thread_cpu_update_start_ns: self.update_thread_cpu_start,
            thread_cpu_update_end_ns: self.update_thread_cpu_end,
            thread_cpu_render_start_ns: cpu_start,
            thread_cpu_render_end_ns: cpu_end,
            thread_cpu_update_ns: thread_cpu_elapsed(
                self.update_thread_cpu_start,
                self.update_thread_cpu_end,
            ),
            thread_cpu_engine_gap_ns: thread_cpu_elapsed(self.update_thread_cpu_end, cpu_start),
            thread_cpu_render_ns: thread_cpu_elapsed(cpu_start, cpu_end),
            pipeline_cache_before: pipeline_cache_before.clone(),
            pipeline_cache_after: pipeline_cache_after.clone(),
            cover_active: self
                .inner
                .client
                .as_ref()
                .is_some_and(|client| client.cover.active),
            loading_active: self
                .inner
                .client
                .as_ref()
                .is_some_and(|client| client.loading.is_some()),
            engine_frame: engine.frame_count(),
            ..Default::default()
        };
        if let Some(d) = engine.renderer.latest_rdg_diagnostics() {
            surface.new_renderer_attempt = previous_attempt != Some(d.attempt_id());
            if surface.new_renderer_attempt {
                surface.renderer_attempt_id = Some(d.attempt_id());
                surface.renderer_frame = d.renderer_frame();
                surface.target = d.target().map(|target| format!("{target:?}"));
                surface.presented = d.presented();
                surface.queue_submitted = d.queue_submitted();
                #[cfg(feature = "rdg-profile")]
                {
                    surface.global_buffer_uploads = Some(d.global_buffer_uploads().map(Into::into));
                    surface.asset_texture_work = Some(d.asset_texture().into());
                    surface.slowest_pass_prepare = d.slowest_pass_prepare().map(Into::into);
                }
                if d.presented() && d.target() == Some(RdgRenderTargetKind::Surface) {
                    self.surface_present_count += 1;
                    surface.surface_present_serial = Some(self.surface_present_count);
                }
            }
        }
        #[cfg(feature = "rdg-profile")]
        {
            surface.gx_prewarm = self
                .inner
                .client
                .as_ref()
                .and_then(|client| client.world.as_ref())
                .map(|world| world.resident_gx_prewarm_status().into());
        }
        if let Some(mut row) = self.pending.take() {
            #[cfg(feature = "scene-profile")]
            { row.scene_update = scene_update; }
            #[cfg(all(feature = "scene-profile", feature = "parallel-scene"))]
            { row.scene_parallel = scene_parallel; }
            row.resolution = Some(surface.resolution);
            row.render_serial = surface.render_serial;
            row.surface_present_serial = surface.surface_present_serial;
            row.qpc_render_start = start;
            row.qpc_render_end = end;
            row.thread_cpu_render_start_ns = cpu_start;
            row.thread_cpu_render_end_ns = cpu_end;
            row.thread_cpu_render_ns = surface.thread_cpu_render_ns;
            row.thread_cpu_engine_gap_ns = surface.thread_cpu_engine_gap_ns;
            row.pipeline_cache_before = pipeline_cache_before;
            row.pipeline_cache_after = pipeline_cache_after;
            row.engine_frame_after = engine.frame_count();
            row.client_stages_ns = client_stages_ns;
            self.fill_pose(engine, &mut row);
            if let Some(d) = engine
                .renderer
                .latest_rdg_diagnostics()
                .filter(|_| surface.new_renderer_attempt)
            {
                row.renderer_attempt_id = Some(d.attempt_id());
                row.renderer_frame = d.renderer_frame();
                row.target = d.target().map(|v| format!("{v:?}"));
                row.presented = d.presented();
                row.queue_submitted = d.queue_submitted();
                #[cfg(feature = "rdg-profile")]
                {
                    use myth::renderer::graph::core::{RdgDetailPhase, RdgFramePhase};
                    row.rdg_preparation_counters = Some(d.preparation_counters().collect());
                    for (stage, elapsed_ns) in d.material_plan_stage_elapsed_ns() {
                        row.rdg_details_ns
                            .insert(format!("MaterialPlan/{stage}"), elapsed_ns);
                    }
                    for phase in RdgFramePhase::ALL {
                        row.rdg_phases_ns
                            .insert(format!("{phase:?}"), d.phase_elapsed_ns(phase));
                    }
                    for phase in RdgDetailPhase::ALL {
                        row.rdg_details_ns
                            .insert(format!("{phase:?}"), d.detail_elapsed_ns(phase));
                    }
                    row.acquire_ns = Some(d.phase_elapsed_ns(RdgFramePhase::AcquireTarget));
                    row.present_ns = Some(d.phase_elapsed_ns(RdgFramePhase::Present));
                    row.encoder_finish_ns =
                        Some(d.detail_elapsed_ns(RdgDetailPhase::EncoderFinish));
                    row.queue_submit_ns = Some(d.detail_elapsed_ns(RdgDetailPhase::QueueSubmit));
                    row.global_buffer_uploads = surface.global_buffer_uploads;
                    row.asset_texture_work = surface.asset_texture_work;
                    row.slowest_pass_prepare = surface.slowest_pass_prepare;
                    row.gx_prewarm = surface.gx_prewarm;
                }
            }
            #[cfg(feature = "rdg-profile")]
            {
                row.pick_last_query = self
                    .inner
                    .client
                    .as_ref()
                    .map(|client| client.picking.envelope_diagnostics().into());
            }
            if self.rows.len() < MAX_ROWS {
                self.rows.push(row);
            } else {
                self.fail(anyhow::anyhow!(
                    "motion ledger reached its bounded row capacity"
                ));
            }
        }
        if surface.phase == Some("drain") {
            self.drain_renders += 1;
            if self.drain_renders >= DRAIN_RENDERS {
                self.complete = true;
                self.done = true;
            }
        }
        self.surface_renders.push(surface);
    }
    fn should_exit(&self) -> bool {
        self.done || self.inner.should_exit()
    }
}
impl Drop for ProbeClient {
    fn drop(&mut self) {
        let Some(config) = CONFIG.get() else {
            return;
        };
        let diagnostic_semantics = serde_json::json!({
            "global_buffer_uploads":"Current attempt, fixed camera/environment/lights slots; queue time covers only Queue::write_buffer API. Create/init is distinct.",
            "asset_texture_work":"Current attempt's live asset materialization CPU/API work, not GPU completion.",
            "slowest_pass_prepare":"Maximum completed pass.prepare CPU/API interval in this attempt; nested inside PreparePasses.",
            "mipmap":"Pipeline/shader build counts and factory durations are cumulative; last format is the last successful factory, not a per-frame event.",
            "pick_last_query":"Most recent actual pick query. query_serial changes only on a query; repeated snapshots during mouselook are not repeated work. Counts include exact and halo batches. Coarse CPU durations are per query; choose durations exclude occlusion. Target-only hover can leave occlusion_queries at zero; full press picks always compute ground distance. Root/attach counts describe this query only; query_root_count is null when coarse/owned execution has not collected global roots; native_owned_queries/fallback are this query 0/1, roots_changed is 0/1, full_clear counts are prior map lengths. Missing fields in older captures are unknown, never zero.",
            "input_held":"Schema 4: actual general raw-input/presentation hold. world_query_ready independently records the world targeting/query guard; unready picks do not hold ordinary camera or movement input."
        });
        let mut output = serde_json::json!({"schema_version":4,"pid":std::process::id(),
            "qpc_frequency":qpc_frequency().ok(),"complete":self.complete,
            "diagnostic_semantics":diagnostic_semantics,
            "input_source":"controlled source Lua bindings and simulated 1000Hz relative mouse; not OS input",
            "clock_source":"real NativeClient update, one AppRunner Engine::update, actual window surface",
            "native_refresh_pacing":self.inner.pacing.diagnostics(),
            "size":OPTIONS.get().and_then(|o|o.size().ok()),"vsync":config.vsync,
            "requested_size":OPTIONS.get().and_then(|o|o.size().ok()),
            "requested_size_units":"physical_pixels",
            "resolution_first_render":self.surface_renders.first().map(|row| row.resolution),
            "resolution_last_render":self.surface_renders.last().map(|row| row.resolution),
            "resolution_semantics":"size/requested_size are requests, not measured extents. resolution samples actual Winit physical client size/scale, Engine::size render dimensions and non-headless WgpuContext::size configured surface dimensions after each NativeClient render. Zero-size/minimized windows may retain the last nonzero surface configuration. Configured size is not acquisition/display proof; presented and external telemetry remain separate.",
            "requested_backend":config.backend,"adapter":self.adapter,"scenario":config.scenario,
            "live":config.live,"scenarios":Self::scenarios(),
            "collision_snapshot_semantics":"build/event counters are cumulative within the current world; latest_* durations describe the most recent matching operation, not per-frame work",
            "pipeline_cache_snapshot_semantics":"before/after NativeClient render counts include all renderer views; creation does not isolate driver CPU cost",
            "device_features_semantics":"actual enabled wgpu Device features; PIPELINE_CACHE requested/enabled is distinct from driver_cache_created",
            "thread_cpu_semantics":"GetThreadTimes cumulative kernel+user CPU time of the current host thread, excluding worker/driver threads, in ns (100ns FILETIME units; accounting precision may be coarser); engine gap includes update-to-render host bookkeeping; failures are null",
            "start_gate_used":config.start_gate.is_some(),"qpc_start_gate_open":START_GATE_OPEN_QPC.get(),
            "read_config_used":config.read_config.is_some(),"read_config_cvars_count":config.read_config_cvars.len(),
            "state_enabled":config.state.is_some(),
            "warmup_seconds":WARMUP_SECONDS,"measured_seconds_per_scenario":config.seconds,
            "drain_renders_required":DRAIN_RENDERS,"drain_renders":self.drain_renders,
            "render_interval_scope":"NativeClient::render including offscreen preparation; only the main surface presents",
            "boot_stage":self.boot_stage,"error":FAILURE.lock().unwrap().as_ref(),
            "local_position_axes":"Myth scene coordinates before adding the floating origin",
            "surface_present_semantics":"successful surface present API calls; external telemetry determines actual display",
            "final_audit":self.inner.client.as_ref().map(Client::audit),"rows":self.rows,
            "surface_renders":self.surface_renders});
        output["scene_profile_enabled"] = cfg!(feature = "scene-profile").into();
        output["scene_parallel_diagnostic_enabled"] = cfg!(all(feature = "scene-profile", feature = "parallel-scene")).into();
        output["scene_parallel_diagnostic_semantics"] = "Diagnostic-only scene-profile + parallel-scene native probe: after exactly one Engine frame advanced, before NativeClient::render, flush_dirty_world_matrices publishes the active world scene pending aggregate without advancing clocks, callbacks, mixer or previous-transform settlement. Scene id must match the active scene sampled after this Row native update while client.world existed; changed/missing scene or frame mismatch is null. parallel_subtree_jobs counts actual independent transform batches, not worker/thread count; zero is an observed zero only in this window, not evidence the whole app never ran parallel. Animation sampling dispatch is not observed. Aggregate covers work since the preceding pending-aggregate consumption boundary, possibly earlier than this Row; initial/world-change samples can include load work. Probe flush fields distinguish new matrix work performed by this diagnostic. This consumes pending hierarchy statistics, so later RDG hierarchy spans/counts exclude consumed work; diagnostic intervals are not ordinary S/T performance samples. Private UI scenes, earlier consumed aggregates and all-scene/all-flush totals are not covered.".into();
        if config.window_input {
            output["input_source"] = "focused winit physical W events forwarded to the ordinary native client".into();
            output["walk_key_edges"] = serde_json::json!(self.walk_key_edges);
        }
        output["scene_update_semantics"] = "Opt-in scene-profile only: existing last-completed active Scene::update sample captured before NativeClient::render, only when exactly one Engine frame advanced since this Row's update. Ten consecutive sections are client_stages_ns scene_update/*; nested skeleton spans/counts and every120-update callback classes are scene_update. Callback samples exclude scheduler matrix refreshes. This is main-scene simulation only, not all private UI scenes or complete Engine::update; no new clock/cadence. Missing sample remains null and no section keys are inserted.".into();
        let write = || -> Result<()> {
            if let Some(parent) = config.output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&config.output, serde_json::to_vec(&output)?)?;
            Ok(())
        };
        if let Err(error) = write() {
            eprintln!("motion ledger write failed: {error:#}");
        }
    }
}
