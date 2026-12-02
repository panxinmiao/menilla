//! Native Myth window and the same session/presentation loop used by captures.
mod camera;
mod cinematic;
mod combat_fx;
mod combat_text;
mod cover;
mod creature_audio;
mod cursor_audio;
mod death_loot;
mod display;
mod frame;
mod frame_worker;
mod greeting;
mod hard_landing;
mod hold;
#[cfg(target_os = "macos")]
mod macos_bundle;
mod melee_audio;
mod model_events;
mod money;
mod movie;
#[cfg(feature = "test-support")]
mod motion_probe;
#[cfg(feature = "test-support")]
pub use motion_probe::run as run_motion_probe;
mod objects;
mod pacing;
mod packet_audio;
mod pointer;
mod portraits;
mod nameplates;
mod quest_markers;
mod sheath;
mod spell_fx;
mod spell_fx_consequences;
mod transport;
mod transport_state;
mod unit_fx;
mod water_feedback;
mod weather;
mod zone_audio;

use crate::{
    AppExit, BuildId,
    client::{
        ClientState, Environment, NativeSession, NativeSessionOptions, PolicyExit,
        glue_scene::GlueSceneRenderer,
    },
    sound::ViewerAudio,
};
use anyhow::{Context, Result, bail};
use benilla_formats::{
    Chain, ItemGesture, ItemGroupSoundsCatalog, LoadingScreenCatalog, MapCatalog,
};
use benilla_protocol::SessionEvent;
use clap::Parser;
use menilla_world::{WorldView, presentation::SourceGammaPresentation, ui::ClipboardRequest};
use myth::{
    assets::SceneHandle,
    prelude::*,
    renderer::{pipeline::PipelineCompilationMode, view::ViewInstance},
};
#[cfg(test)]
use myth::renderer::graph::core::HookStage;
use std::{
    any::Any,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Parser)]
#[command(
    name = "menilla",
    about = "World of Warcraft 1.12.1 client using Myth Engine"
)]
struct Options {
    /// Read-only WoW Data directory.
    #[arg(long)]
    data: Option<PathBuf>,
    /// Client-owned state directory, outside the installation.
    #[arg(long)]
    state: Option<PathBuf>,
    /// Override this session's login server address.
    #[arg(long)]
    host: Option<String>,
    /// Override the client area's physical pixel size for this session.
    #[arg(long)]
    size: Option<String>,
    #[arg(long)]
    fullscreen: bool,
    #[arg(long)]
    silent: bool,
    /// Render the login UI through the real presentation loop, with IO disabled.
    #[arg(long)]
    capture: Option<PathBuf>,
    #[arg(long, default_value_t = 1.)]
    seconds: f32,
    /// Bounded native startup check; credentials and persistent state are disabled.
    #[arg(long, default_value_t = 0.)]
    check: f32,
}
impl Options {
    fn size(&self) -> Result<(u32, u32)> {
        let (w, h) = self
            .size
            .as_deref()
            .unwrap_or("1440x900")
            .split_once('x')
            .context("--size must be WIDTHxHEIGHT")?;
        let size = (w.parse()?, h.parse()?);
        anyhow::ensure!(
            (64..=8192).contains(&size.0) && (64..=8192).contains(&size.1),
            "invalid window dimensions"
        );
        Ok(size)
    }
    fn data(&self) -> Result<PathBuf> {
        self.data
            .clone()
            .or_else(benilla_formats::wow_data)
            .context("No WoW installation found; specify --data <Data directory>")
    }
    fn session(&self) -> Result<NativeSessionOptions> {
        let size = self.size()?;
        let mut options = NativeSessionOptions::new(self.data()?, size);
        let fixed_size = self.pins_size();
        options.video_overrides = crate::client::video::Overrides {
            size: fixed_size.then(|| crate::client::video::resolution(size)),
            windowed: if self.fullscreen {
                Some(false)
            } else {
                fixed_size.then_some(true)
            },
            no_vsync: std::env::var("WOW_NOVSYNC").as_deref() == Ok("1"),
        };
        options.initial_screen = crate::client::GlueScreen::Startup;
        if self.capture.is_some() || self.check > 0. {
            options.environment = Environment {
                capture: true,
                ..Default::default()
            };
        } else {
            options.environment = Environment::from_process();
            options.state_home = Some(self.state.clone().unwrap_or_else(|| {
                benilla_formats::project_folder()
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(PathBuf::from))
                    })
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("menilla-config")
            }));
            options.run = menilla_session::realm::RunModeRealm::from_env();
            options.pin = menilla_session::pin::EnvPin::from_env();
        }
        options.realmlist = crate::client::realmlist::Realmlist::from_host(
            self.host.clone().or_else(|| std::env::var("WOW_HOST").ok()),
        );
        Ok(options)
    }

    fn pins_size(&self) -> bool {
        self.size.is_some() || self.capture.is_some() || self.check > 0.
    }
}
static OPTIONS: OnceLock<Options> = OnceLock::new();
static BOOT_VIDEO: OnceLock<crate::client::video::Settings> = OnceLock::new();
static FAILURE: Mutex<Option<String>> = Mutex::new(None);

pub fn run(build: BuildId) -> AppExit {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .try_init();
    benilla_formats::set_project_folder(build.project_dir);
    let options = match Options::try_parse() {
        Ok(o) => o,
        Err(e) => {
            let code = e.exit_code();
            let _ = e.print();
            return if code == 0 {
                AppExit::SUCCESS
            } else {
                AppExit::FAILURE
            };
        }
    };
    match execute(options, build) {
        Ok(()) => AppExit::SUCCESS,
        Err(e) => {
            eprintln!("menilla: {e:#}");
            AppExit::FAILURE
        }
    }
}
fn execute(options: Options, build: BuildId) -> Result<()> {
    #[cfg(target_os = "macos")]
    let options = macos_bundle::resolve(options)?;
    anyhow::ensure!(
        options.seconds.is_finite() && (0.0..=60.).contains(&options.seconds),
        "--seconds must be 0..60"
    );
    anyhow::ensure!(
        options.check.is_finite() && (0.0..=600.).contains(&options.check),
        "--check must be 0..600"
    );
    if options.silent || options.capture.is_some() || options.check > 0. {
        std::env::set_var("WOW_NOSOUND", "1");
    }
    println!(
        "menilla {} {} · native Myth client · shared source {}",
        build.version,
        build.short,
        &menilla_assets::upstream_revision()[..8]
    );
    let size = options.size()?;
    if let Some(path) = &options.capture {
        super::worldview::guard_output_path(path, &options.data()?)?;
        super::worldview::guard_output_path(&path.with_extension("json"), &options.data()?)?;
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(size.0, size.1, None))?;
        let mut client = Client::new(&mut engine, &options)?;
        let ui_origin = Instant::now();
        for frame in 0..(options.seconds * 60.).ceil().max(3.) as u32 {
            let elapsed = Duration::from_secs_f64(f64::from(frame + 1) / 60.);
            client.update(
                &mut engine,
                crate::client::clock::UiFrame::unpaced(
                    ui_origin + elapsed,
                    elapsed,
                    Duration::from_secs_f64(1. / 60.),
                ),
                1. / 60.,
                Duration::from_secs_f64(1. / 60.),
                true,
            )?;
            engine.update(1. / 60.);
            client.render(&mut engine)?;
        }
        let pixels = engine.renderer.readback_pixels()?;
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        image::save_buffer(path, &pixels, size.0, size.1, image::ColorType::Rgba8)?;
        std::fs::write(
            path.with_extension("json"),
            serde_json::to_vec_pretty(&client.audit())?,
        )?;
        anyhow::ensure!(client.frames > 0, "client submitted no rendered frames");
        anyhow::ensure!(
            client.errors.is_empty(),
            "client capture errors: {:?}",
            client.errors
        );
        println!("MENILLA_CLIENT_CAPTURE {}", path.display());
        return Ok(());
    }
    let video = crate::client::video::boot_settings(&options.session()?)?;
    let physical = options.pins_size();
    BOOT_VIDEO
        .set(video)
        .map_err(|_| anyhow::anyhow!("client video already initialized"))?;
    OPTIONS
        .set(options)
        .map_err(|_| anyhow::anyhow!("client already running"))?;
    let app = App::new()
        .with_title("menilla · Myth WoW client")
        .with_settings(myth::renderer::RendererSettings {
            vsync: video.vsync,
            ..Default::default()
        })
        .with_max_frame_delta(Duration::from_millis(250));
    let app = if physical {
        app.with_physical_size(size.0, size.1)
    } else {
        app.with_inner_size(video.size.width, video.size.height)
    };
    app.run::<NativeClient>()?;
    if let Some(error) = FAILURE.lock().unwrap().take() {
        bail!(error);
    }
    Ok(())
}

struct Client {
    session: NativeSession,
    window_dispatch: Option<frame_worker::Dispatch>,
    glue: GlueSceneRenderer,
    audio: ViewerAudio,
    item_group_sounds: Option<ItemGroupSoundsCatalog>,
    movie_audio: movie::Tracks,
    cover: cover::Cover,
    cinematic: cinematic::Cinematic,
    maps: MapCatalog,
    screens: LoadingScreenCatalog,
    empty_scene: SceneHandle,
    cover_view: ViewInstance,
    gamma: SourceGammaPresentation,
    world: Option<WorldView>,
    /// Actual completed initial-cover submission, never a residency prediction.
    resident_gx_prewarm_completed_scene: Option<SceneHandle>,
    loading: Option<menilla_world::loading::ClientWorldLoad>,
    last_load: Option<menilla_world::loading::LoadProgress>,
    retiring_motions: objects::RetiringMotions,
    portraits: portraits::Portraits,
    tabard_visuals: Option<(SceneHandle, u64, Option<[i32; 5]>)>,
    pointer: pointer::PointerHost,
    death_loot: death_loot::DeathLoot,
    hard_landings: hard_landing::HardLandings,
    greetings: greeting::Greetings,
    model_events: model_events::ModelEvents,
    melee_audio: melee_audio::MeleeAudioBindings,
    sheath_audio: sheath::SheathAudio,
    packet_audio: packet_audio::PacketAudio,
    cursor_audio: cursor_audio::CursorAudio,
    previous_coinage: Option<u32>,
    zone_audio: zone_audio::ZoneAudioFacts,
    liquid_loops: crate::sound::liquid_loop::LiquidLoops,
    zone_frame: Option<crate::sound::zone::ZoneFrame>,
    weather: weather::WeatherVisual,
    transports: transport_state::Transports,
    motion: Option<crate::client::BodyMotionWorld>,
    minimap_environment: Option<(SceneHandle, u64)>,
    camera: camera::FollowCamera,
    picking: menilla_world::presentation::actors::picking::ClientPicking,
    quest_markers: menilla_world::presentation::actors::quest_markers::QuestMarkerRenderer,
    nameplates: nameplates::Nameplates,
    spell_fx: spell_fx::SpellFxBindings,
    spell_consequences: spell_fx_consequences::SpellConsequences,
    combat_fx: combat_fx::CombatFxBindings,
    combat_text: combat_text::CombatTextBindings,
    /// Set by the actual world-load cut, cleared only when its scene exists.
    fx_waiting_for_world: bool,
    cursor: Option<[f32; 2]>,
    deferred_mouse_motion: Vec2,
    item_asks: std::collections::HashSet<u32>,
    data: PathBuf,
    exit: bool,
    frames: u64,
    errors: Vec<String>,
    unbound_events: usize,
    unbound_arrivals: usize,
    unbound_motion: usize,
    unbound_names: usize,
    unbound_reputations: usize,
    unbound_group: usize,
    unbound_actions: usize,
    unbound_melee_floating: u64,
    unbound_departures: usize,
    was_focused: bool,
    virtual_elapsed: Duration,
    virtual_delta: f32,
    profile: crate::profiling::FrameProfile,
    engine_update_started: Option<Instant>,
}
impl Client {
    fn play_item_gesture(&mut self, display_id: u32, gesture: ItemGesture) {
        let (Some(displays), Some(sounds)) = (
            &self.session.catalogs.item_displays,
            &self.item_group_sounds,
        ) else {
            return;
        };
        let group = displays.get(display_id).map_or(0, |row| row.group_sounds);
        let Some(kit) = sounds.kit(group, gesture) else {
            return;
        };
        if let Err(error) = self.audio.source_play_kit(
            kit,
            None,
            menilla_audio::Bus::Sfx,
            Default::default(),
        ) {
            log::debug!("item {gesture:?} sound {kit}: {error:#}");
        }
    }
    /// Called only after the query/UI callback returned and released its read
    /// borrows. An unchanged lease is just an extra Arc and is dropped locally.
    fn finish_pick_world_retirement(
        world: Option<&mut WorldView>,
        picking: &menilla_world::presentation::actors::ClientPicking,
        retained: Option<std::sync::Arc<menilla_world::runtime::camera::collision::CollisionWorld>>,
        _profile: &mut crate::profiling::FrameProfile,
    ) {
        let Some(retained) = retained else { return };
        if picking.world_query_lease_is_current(&retained) {
            return;
        }
        let Some(world) = world else {
            drop(retained);
            return;
        };
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let retire_started = Instant::now();
        let _disposition = world.retire_camera_query_lease(retained);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            use menilla_world::loading::QueryRetirementDisposition as Disposition;
            let stage = match _disposition {
                Disposition::Queued => "pointer_world_retire/Queued",
                Disposition::QueuedUrgent => "pointer_world_retire/QueuedUrgent",
                Disposition::InlineUrgentFull => "pointer_world_retire/InlineUrgentFull",
                Disposition::InlinePending => "pointer_world_retire/InlinePending",
                Disposition::InlineFull => "pointer_world_retire/InlineFull",
                Disposition::InlineDisconnected => "pointer_world_retire/InlineDisconnected",
                Disposition::NoWorker => "pointer_world_retire/NoWorker",
                Disposition::NoStream => "pointer_world_retire/NoStream",
                Disposition::Empty => "pointer_world_retire/Empty",
            };
            _profile.record(stage, retire_started.elapsed());
        }
    }
    fn new(engine: &mut Engine, options: &Options) -> Result<Self> {
        let session = NativeSession::connect(options.session()?)?;
        Self::with_session(engine, options, session)
    }
    fn resize(&mut self, size: (u32, u32)) {
        self.session.resize(size);
        self.glue.resize(size);
    }
    fn with_session(
        engine: &mut Engine,
        options: &Options,
        session: NativeSession,
    ) -> Result<Self> {
        engine
            .renderer
            .set_pipeline_compilation_mode(PipelineCompilationMode::Background);
        session
            .controller()
            .borrow_mut()
            .set_post_stream_settle(true);
        let mut chain = Chain::open(&options.data()?)?;
        let maps = benilla_formats::load_map_catalog(&mut chain)?;
        let screens = benilla_formats::load_loading_screens(&mut chain)?;
        let size = engine.size();
        let scene = engine.scene_manager.create_active();
        let camera = scene.add_camera(Camera::new_perspective(
            45.,
            size.0 as f32 / size.1 as f32,
            0.1,
        ));
        scene.active_camera = Some(camera);
        scene.background.set_mode(BackgroundMode::color(0., 0., 0.));
        let empty_scene = engine.scene_manager.active_handle().unwrap();
        let glue = GlueSceneRenderer::new(engine, Chain::open(&options.data()?)?, size)?;
        let mut cover = cover::Cover::new(&session.chain());
        cover.load_transport_routes(&mut chain);
        cover.load_game_tips(&mut chain);
        let profile = crate::profiling::FrameProfile::default();
        profile.configure_renderer(&mut engine.renderer);
        let pointer = pointer::PointerHost::new(session.cursor_files());
        let hard_landings = hard_landing::HardLandings::new(&mut chain);
        let greetings = greeting::Greetings::new(&mut chain);
        let model_events = model_events::ModelEvents::new(&mut chain, options.capture.is_some());
        let melee_audio = melee_audio::MeleeAudioBindings::new(&mut chain);
        let sheath_audio = sheath::SheathAudio::new(&mut chain);
        let zone_audio = zone_audio::ZoneAudioFacts::new(&mut chain);
        let liquid_loops = crate::sound::liquid_loop::LiquidLoops::new(&mut chain);
        let cinematic = cinematic::Cinematic::new(&mut chain);
        let transports = transport_state::Transports::load(&mut chain);
        let camera = camera::FollowCamera::new(session.camera_rig());
        let item_group_sounds = benilla_formats::load_item_group_sounds(&mut chain)
            .map_err(|error| log::warn!("ItemGroupSounds unavailable: {error:#}"))
            .ok();
        let audio = ViewerAudio::from_chain_at_with_sound_buffer(
            chain,
            &options.data()?,
            session.cvar("SoundBufferSize").as_deref(),
            session.addon_files(),
        )?;
        session.park_camera_controls(options.capture.is_some());
        let weather = weather::WeatherVisual::new(session.cvar("weatherDensity").as_deref());
        Ok(Self {
            session,
            glue,
            audio,
            item_group_sounds,
            movie_audio: Default::default(),
            cover,
            cinematic,
            maps,
            screens,
            empty_scene,
            cover_view: ViewInstance::new(),
            gamma: Default::default(),
            world: None,
            resident_gx_prewarm_completed_scene: None,
            loading: None,
            last_load: None,
            retiring_motions: Default::default(),
            portraits: Default::default(),
            tabard_visuals: None,
            pointer,
            death_loot: Default::default(),
            hard_landings,
            greetings,
            model_events,
            melee_audio,
            sheath_audio,
            packet_audio: Default::default(),
            cursor_audio: Default::default(),
            previous_coinage: None,
            zone_audio,
            liquid_loops,
            zone_frame: None,
            weather,
            transports,
            motion: None,
            minimap_environment: None,
            camera,
            picking: Default::default(),
            quest_markers: Default::default(),
            nameplates: Default::default(),
            spell_fx: Default::default(),
            spell_consequences: Default::default(),
            combat_fx: Default::default(),
            combat_text: Default::default(),
            fx_waiting_for_world: false,
            cursor: None,
            deferred_mouse_motion: Vec2::ZERO,
            item_asks: Default::default(),
            data: options.data()?,
            exit: false,
            frames: 0,
            window_dispatch: None,
            errors: vec![],
            unbound_events: 0,
            unbound_arrivals: 0,
            unbound_motion: 0,
            unbound_names: 0,
            unbound_reputations: 0,
            unbound_group: 0,
            unbound_actions: 0,
            unbound_melee_floating: 0,
            unbound_departures: 0,
            was_focused: false,
            virtual_elapsed: Duration::ZERO,
            virtual_delta: 0.,
            profile,
            engine_update_started: None,
        })
    }
    fn combat_action(
        &mut self,
        debt: &crate::client::spell_fx_input::PresentationDebt,
        late: bool,
    ) -> bool {
        use crate::client::spell_fx_input::PresentationDebt as D;
        if let D::Sheath { unit, state } = debt {
            self.session.request_sheath(*unit, *state);
            return true;
        }
        if let D::RetiringCombat {
            unit,
            allocation,
            hold_spell,
            ..
        } = debt
        {
            // The same receipt owns the profession hold after GUID unindexing.
            if let Some(owner) = self.spell_fx.bound(menilla_world::effects::client::Owner {
                guid: *unit,
                allocation: *allocation,
            }) {
                self.model_events.retain_creature_hold(owner, *hold_spell);
            }
        }
        if self.melee_audio.action(debt) {
            return true;
        }
        match debt {
            D::WorldFxCut { at } => {
                // This is the original object-manager cut in the same FIFO as
                // starts and text receipts, not the later blocking scene load.
                self.spell_fx.clear();
                self.greetings.clear();
                self.model_events.clear();
                self.melee_audio.clear();
                // PacketAudio is already cut synchronously by world_loaded;
                // destination packets may follow the same header in this FIFO.
                self.liquid_loops.clear(&mut self.audio);
                self.audio.source_clear_units();
                // Landing receipts were cut synchronously in world_loaded.
                // This delayed FIFO may already have destination-world edges.
                self.spell_consequences.world_cut(&mut self.audio);
                self.session.clear_spell_body();
                self.combat_fx.clear();
                self.combat_text.clear_scene();
                self.fx_waiting_for_world = true;
                self.profile.counter("world_fx_cut_stamp", *at);
                return true;
            }
            D::CombatText(receipt) => {
                self.combat_text.queue(receipt.clone());
                return true;
            }
            D::CombatTextFont { font } => {
                self.combat_text.bind_source_font(font.clone());
                return true;
            }
            D::MeetingStoneJoinFx { owner, at } => {
                unit_fx::meeting_stone_join(
                    *owner,
                    *at,
                    self.session.catalogs.spell_visuals.as_ref(),
                    &mut self.spell_fx,
                );
                return true;
            }
            D::LevelUpFx(receipt) => {
                unit_fx::level_up(
                    receipt,
                    self.session.catalogs.spell_visuals.as_ref(),
                    &mut self.spell_fx,
                );
                return true;
            }
            _ => {}
        }
        let melee = if late {
            self.combat_fx.render_action(debt)
        } else {
            self.combat_fx.action(debt)
        };
        melee || self.spell_fx.action(debt, &self.session)
    }
    fn publish_cinematic_ui(&mut self, playing: bool) {
        if let Some(ui) = self.session.world_ui.as_mut() {
            ui.script.hosted(&mut ui.host, |script| {
                script.set_in_cinematic(playing);
                script.fire_event(if playing { "CINEMATIC_START" } else { "CINEMATIC_STOP" }, vec![]);
            });
        }
    }

    fn advance_cinematic(&mut self, dt: f32) {
        if !self.cinematic.has_frame_work() { return; }
        let world = self.world.as_ref();
        let now = self.virtual_elapsed.as_secs_f32();
        let feet = {
            let objects = self.session.objects();
            objects.mover().or(objects.active_player())
                .and_then(|guid| objects.object(guid)?.pose())
                .map(|pose| pose.position)
        };
        let edges = self.cinematic.frame(&self.session.chain(), cinematic::Frame {
            now,
            dt: Duration::from_secs_f32(dt),
            can_start: self.session.state == ClientState::InWorld
                && self.session.world_ui.is_some() && !self.cover.active
                && world.is_some_and(WorldView::client_presentable),
            eye: world.map(WorldView::camera_wow),
            feet,
            load: world.filter(|_| self.cinematic.waits_for_residency()).map(WorldView::client_load_facts),
        });
        if edges.started || edges.ended {
            let controller = self.session.controller();
            controller.borrow_mut().hold_cinematic_world(now, edges.reload_body);
            self.publish_cinematic_ui(edges.started);
        }
        if edges.ended {
            self.camera.invalidate_follow_history();
            self.session.walk_zone_channels_afoot();
        }
        for command in edges.commands { self.session.cinematic_command(command); }
        self.cinematic.sync_narration(&mut self.audio);
    }

    fn world_host<'a>(
        &'a mut self,
        engine: &'a mut Engine,
        catalogs: &'a std::rc::Rc<crate::client::ClientCatalogs>,
        mouse: crate::client::control::MouseHandoff,
    ) -> (&'a mut NativeSession, objects::Presentation<'a>) {
        let loading = self.loading.is_some() || self.transports.arrival_pending();
        let bindings = objects::Presentation {
            item_asks: &mut self.item_asks,
            engine,
            world: &mut self.world,
            world_load: &mut self.loading,
            data: &self.data,
            maps: &self.maps,
            virtual_seconds: self.virtual_elapsed.as_secs_f64(),
            retiring: &mut self.retiring_motions,
            portraits: &mut self.portraits,
            death_loot: &mut self.death_loot,
            camera: &mut self.camera,
            minimap_environment: &mut self.minimap_environment,
            spell_consequences: &mut self.spell_consequences,
            packet_audio: &mut self.packet_audio,
            zone_audio: &mut self.zone_audio,
            weather: &mut self.weather,
            audio: &mut self.audio,
            cinematic: &mut self.cinematic,
            hard_landings: &mut self.hard_landings,
            transports: &mut self.transports,
            catalogs,
            motion: &mut self.motion,
            errors: &mut self.errors,
            controller: self.session.controller(),
            clock: crate::client::control::ControlClock {
                now_secs: self.virtual_elapsed.as_secs_f32(),
                delta: Duration::from_secs_f32(self.virtual_delta),
            },
            mouse,
            control_frame_time: None,
            transport_profile: None,
            empty_scene: self.empty_scene,
            loading,
        };
        (&mut self.session, bindings)
    }

    fn update(
        &mut self,
        engine: &mut Engine,
        ui_frame: crate::client::clock::UiFrame,
        dt: f32,
        real_delta: Duration,
        focused: bool,
    ) -> Result<()> {
        anyhow::ensure!(dt.is_finite() && dt >= 0., "invalid source virtual delta");
        self.combat_fx.begin_frame();
        self.combat_text.begin_frame(dt);
        let update_started = Instant::now();
        self.audio.source_world_hold(self.cover.active);
        self.profile.record("frame_interval", real_delta);
        self.virtual_elapsed += Duration::from_secs_f32(dt);
        self.virtual_delta = dt;
        self.movie_audio.feed(self.session.glue.as_mut().map(|ui| &mut ui.script), &mut self.audio, focused);
        self.portraits.deliver_pending(&mut self.session);
        if let Some(world) = &mut self.world {
            world.begin_client_actor_frame();
            // Packet-place creation/redress captures this same process clock.
            world.set_client_clock(self.virtual_elapsed.as_secs_f64())?;
        }
        // Two completed cover submissions precede this third source frame's
        // blocking entry load (EntryCover::COVER_PRESENT_FRAMES = 3).
        if self.cover.active && self.cover.presented >= 2 {
            self.session.entry_cover_presented();
        }
        self.session.set_interface_covered(self.cover.active);
        let input_held = self.presentation_input_held();
        let raw_motion = engine.input.relative_mouse_delta();
        let mouse_motion = if input_held {
            // Winit DeviceEvent enters Engine directly, so retain its relative
            // motion alongside the source window-record FIFO until release.
            self.deferred_mouse_motion += raw_motion;
            Vec2::ZERO
        } else {
            raw_motion + std::mem::replace(&mut self.deferred_mouse_motion, Vec2::ZERO)
        };
        let controller = self.session.controller();
        let click_pointer_continuous = self.was_focused;
        let mouse = {
            let mut control = controller.borrow_mut();
            let (right, _) = control.primary_buttons();
            let both_rise = control.take_both_button_handoff();
            let enabled = focused && !self.cover.active && !input_held && self.world.is_some()
                && !self.cinematic.playing();
            self.camera.sync_look(&control);
            let delta = if enabled
                && self.was_focused
                && control.is_looking()
                && control.camera_word_held()
            {
                mouse_motion
            } else {
                Vec2::ZERO
            };
            let wheel = self
                .session
                .active_ui_mut()
                .map_or(0, |ui| ui.take_world_wheel());
            self.camera.rig_mut().sync_cvars(&|key| self.session.cvar(key));
            if let Some(ui) = &mut self.session.world_ui {
                // Source releases inside UI run before the look session has
                // charged this frame; they read its raw requested travel.
                let travel = if focused && !input_held {
                    self.camera.rig().click_travel(mouse_motion.to_array())
                } else {
                    [0.; 2]
                };
                ui.host
                    .seat_click_context(crate::client::world_input::ClickContext {
                        now: self.virtual_elapsed.as_secs_f32(),
                        covering: self.cover.active,
                        inspect: false,
                        frame_travel: Some(travel),
                    });
            }
            if enabled {
                self.camera
                    .rig_mut()
                    .apply_input(menilla_world::runtime::camera::CameraInput {
                        drag_pixels: delta.to_array(),
                        zoom_steps: wheel as f32,
                        reset: false,
                    });
            }
            let handoff = enabled && ((right && delta != Vec2::ZERO) || both_rise);
            let rig = self.camera.rig();
            crate::client::control::MouseHandoff {
                camera: Some(rig.swim_pitch()),
                facing: handoff.then(|| rig.facing_yaw()),
                pitch: handoff.then(|| rig.movement_pitch()),
            }
        };
        self.was_focused = focused;
        let session_started = Instant::now();
        let mut glue_entry = self.session.state != ClientState::InWorld;
        let catalogs = self.session.catalogs.clone();
        let profiling_session = self.profile.enabled();
        let mut control_frame_time = (profiling_session
            || cfg!(any(feature = "test-support", feature = "rdg-profile")))
        .then_some(Duration::ZERO);
        let mut session_profile =
            profiling_session.then(crate::client::pump_profile::PumpProfile::default);
        let mut transport_profile = profiling_session.then(objects::TransportFrameProfile::default);
        let (session, mut bindings) = self.world_host(engine, &catalogs, mouse);
        bindings.control_frame_time = control_frame_time.as_mut();
        bindings.transport_profile = transport_profile.as_mut();
        let frame = session.pump_with_ui_frame_profiled(
            ui_frame.elapsed,
            dt,
            real_delta,
            ui_frame,
            &mut bindings,
            menilla_world::ui::StockUi::tick_before_render,
            session_profile.as_mut(),
        )?;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let mut frame = frame;
        self.profile
            .record("session_pump", session_started.elapsed());
        if let Some(profile) = transport_profile {
            profile.report(&mut self.profile);
        }
        if let Some(profile) = session_profile {
            self.profile.counter("session/admitted_events", profile.admitted_events as u64);
            self.profile.counter("session/object_notices", profile.object_notices as u64);
            self.profile.counter("session/packet_ends", profile.packet_ends as u64);
            for (name, elapsed) in profile.timings() {
                self.profile.record(name, elapsed);
            }
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        for (name, duration) in frame
            .take_pump_timings()
            .into_iter()
            .chain(self.retiring_motions.take_frame_timings())
        {
            self.profile.record(name, duration);
        }
        if let Some(elapsed) = control_frame_time {
            self.profile.record("controller_body_update", elapsed);
        }
        #[cfg(feature = "test-support")]
        {
            self.profile.record(
                "cache_maintenance",
                Duration::from_nanos(frame.cache_maintenance_ns),
            );
            self.profile
                .record("state_save", Duration::from_nanos(frame.state_save_ns));
            self.profile.record(
                "account_files",
                Duration::from_nanos(frame.account_files_ns),
            );
        }
        if let Some(world) = self.world.as_mut() {
            world.set_world_time(self.session.world_time_snapshot());
        }
        // The source look phase follows the UI records. Charge only a click
        // still armed after those calls, including one newly armed by OnUpdate.
        let pointer_held = {
            let controller = self.session.controller();
            let controller = controller.borrow();
            controller.is_looking() && controller.camera_word_held()
        };
        let click_motion = if focused
            && click_pointer_continuous
            && !self.cover.active
            && self.world.is_some()
            && pointer_held
        {
            engine.input.relative_mouse_delta()
        } else {
            Vec2::ZERO
        };
        if let Some(ui) = &mut self.session.world_ui {
            ui.host
                .charge_click_travel(self.camera.rig().click_travel(click_motion.to_array()));
            ui.host
                .seat_click_context(crate::client::world_input::ClickContext {
                    now: self.virtual_elapsed.as_secs_f32(),
                    covering: self.cover.active,
                    inspect: false,
                    frame_travel: Some([0.; 2]),
                });
        }
        self.unbound_events += frame.unbound_events.len();
        self.unbound_arrivals += frame.unbound_arrivals.len();
        self.unbound_motion += frame.unbound_motion.len();
        self.unbound_names += frame.unbound_names.len();
        self.unbound_reputations += frame.unbound_reputations.len();
        self.unbound_group += frame.unbound_group.len();
        self.unbound_departures += frame.unbound_departures;
        // Drain Glue requests after observing the scripts' settled CVars,
        // including Credits' EnableMusic startup gate.
        if let Some(ui) = self.session.active_ui_mut() {
            self.audio.sync_source_cvars(&ui.script, focused);
        }
        self.audio.source_world_hold(
            self.cover.active || self.loading.is_some() || !frame.world_loads.is_empty(),
        );
        for action in frame.actions {
            use crate::client::{HostAction, control::ControlEffect};
            match action {
                HostAction::Cvar(change) if change.is("farclip") => {
                    if let Some(world) = self.world.as_mut() {
                        world.set_client_farclip(
                            benilla_ui::script::record_float(&change.new).clamp(177., 777.),
                        )?;
                    }
                }
                HostAction::Cvar(change) if change.is("gamma") => {}
                HostAction::Cvar(change) if change.is("weatherDensity") => {
                    self.weather.set_density(&change.new);
                }
                HostAction::Cvar(change) if self.combat_fx.cvar(&change, &self.session) => {}
                HostAction::Glue(request) if self.audio.glue_request(&request) => {}
                HostAction::SoundCue(cue) => {
                    self.audio
                        .play_ui_sound(benilla_ui::script::SoundRequest::KitName(cue.into()));
                }
                HostAction::SoundKit(kit) => {
                    if let Err(error) = self.audio.play_kit(kit) {
                        log::debug!("UI sound kit {kit}: {error:#}");
                    }
                }
                HostAction::Loot(crate::client::LootEffect::CoinSound) => {
                    self.audio.play_coin_sound();
                }
                HostAction::Loot(crate::client::LootEffect::PickupSound { display_id }) => {
                    self.play_item_gesture(display_id, ItemGesture::Pickup);
                }
                HostAction::Inventory(cue) => {
                    let display_id = cue.auto_equip_display_id();
                    // The synthetic SetCursorItem then ClearCursor plays both gestures.
                    for gesture in [ItemGesture::Pickup, ItemGesture::PutDown] {
                        self.play_item_gesture(display_id, gesture);
                    }
                }
                HostAction::MessageSound(row) => {
                    if usize::from(row.type_tag) == benilla_formats::VOCAL_UI_LINES {
                        if let Some(cue) = row.sound {
                            self.audio
                                .play_ui_sound(benilla_ui::script::SoundRequest::KitName(cue.into()));
                        }
                    } else {
                        let enabled = self.session.cvar("EnableErrorSpeech")
                            .is_none_or(|value| benilla_ui::script::record_float(&value) != 0.);
                        let objects = self.session.objects();
                        let speaker = objects.active_player().and_then(|guid| {
                            let unit = objects.object(guid)?;
                            Some(((guid, unit.allocation, unit.fields.unit_race()?), unit.fields.unit_gender()?))
                        });
                        if let Some((owner, sex)) = speaker {
                            self.audio.source_error_speech(owner, sex, row.type_tag, enabled);
                        }
                    }
                }
                HostAction::Control(ControlEffect::MountFlourish { guid }) => {
                    if let Some(world) = self.world.as_mut() {
                        world.queue_client_mount_flourish(guid);
                    }
                }
                HostAction::SelectGreeting(npc) => self.greetings.select(npc),
                HostAction::NpcVocal(line) => self.greetings.window(line),
                HostAction::Control(ControlEffect::CameraTurn { delta }) => {
                    self.camera.rig_mut().turn_yaw(delta)
                }
                HostAction::Control(ControlEffect::CameraSeat { facing, pitch }) => {
                    self.camera.seat_source_angles(facing, pitch)
                }
                HostAction::Control(ControlEffect::WorldFocus { position, .. }) => {
                    if let Some(world) = &mut self.world {
                        world.set_client_focus(position)?;
                    }
                }
                HostAction::StopCinematic => self.cinematic.stop(),
                HostAction::Combat(debt) => {
                    if !self.combat_action(&debt, false) {
                        self.unbound_actions += 1;
                    }
                }
                HostAction::Attack(crate::client::AttackDebt::SheathMelee { unit }) => {
                    self.session.request_sheath(unit, 1);
                }
                _ => self.unbound_actions += 1,
            }
        }
        for error in frame.errors {
            if !self.errors.contains(&error) {
                log::error!("client UI: {error}");
                self.errors.push(error);
            }
        }
        if let Some(exit) = frame.exit {
            self.exit = true;
            if exit == PolicyExit::Failure {
                bail!("session policy stopped the client");
            }
        }
        for event in &frame.world_events {
            match event {
                SessionEvent::Connected { self_guid, .. } => {
                    let character = self.session.entry_character(*self_guid);
                    let new_character = character.is_some_and(|c| c.new_character);
                    let map = character
                        .map(|c| c.map)
                        .or_else(|| self.session.selected_character().map(|c| c.map));
                    let chain = self.session.chain();
                    self.cover.raise(&chain, &self.maps, &self.screens, map);
                    if std::mem::take(&mut glue_entry) {
                        let enabled = self.session.cvar("showGameTips").is_none_or(|value| {
                            benilla_ui::script::s_str_to_int(&value) != 0
                        });
                        let stored = self.session.cvar("gameTip").map_or(0, |value| {
                            benilla_ui::script::record_float(&value) as i64
                        });
                        if let Some(next) = self.cover.show_entry_tip(chain, enabled, new_character, stored) {
                            self.session.advance_game_tip(next);
                        }
                    }
                    if let Some(ui) = self.session.active_ui_mut() {
                        ui.suspend_input();
                    }
                }
                SessionEvent::TransferPending { map_id, transport_entry, from_map } => {
                    self.cover.raise(
                        &self.session.chain(),
                        &self.maps,
                        &self.screens,
                        Some(*map_id),
                    );
                    if let (Some(entry), Some(from_map)) = (*transport_entry, *from_map) {
                        let ridden = self.session.controller().borrow().ridden_transport();
                        if let Some(path) = self.transports.ridden_route(
                            &self.session.objects(), ridden, entry,
                        ) {
                            self.cover.show_transport_route(&self.session.chain(), path, from_map);
                        }
                    }
                    if let Some(ui) = self.session.active_ui_mut() {
                        ui.suspend_input();
                    }
                }
                SessionEvent::TransferAborted { .. } => {
                    // The old resident world may release the cover again; no
                    // objects or FrameXML VM were torn down by the announcement.
                    self.cover.snapped = true;
                }
                SessionEvent::CinematicTriggered { cinematic_id } => {
                    if self.cinematic.trigger(*cinematic_id) {
                        self.session.cinematic_command(menilla_session::ClientCommand::CompleteCinematic);
                    }
                }
                SessionEvent::Teleport { guid, .. }
                    if self.session.objects().mover() == Some(*guid) =>
                {
                    self.cover.snapped = true;
                    if self.session.controller().borrow().world_reload() {
                        self.cover.begin_near_reload(ui_frame.elapsed);
                    }
                }
                SessionEvent::Disconnected { .. }
                | SessionEvent::LoggedOut
                | SessionEvent::CharacterLoginFailed { .. } => {
                    self.cinematic.abandon(&mut self.audio);
                    self.loading = None;
                    self.transports.enter_map(None);
                    self.retiring_motions.clear();
                    if let Some(world) = self.world.as_mut() {
                        world.retire_body_query_data(
                            self.retiring_motions.take_retired_query_data(),
                        );
                    } else {
                        drop(self.retiring_motions.take_retired_query_data());
                    }
                    self.portraits.clear();
                    self.death_loot.clear();
                    self.hard_landings.clear();
                    self.greetings.clear();
                    self.model_events.clear();
                    self.melee_audio.clear();
                    self.packet_audio.clear();
                    self.previous_coinage = None;
                    self.liquid_loops.clear(&mut self.audio);
                    self.audio.source_clear_units();
                    self.audio.source_zone_leave();
                    self.zone_audio.leave_world();
                    if let Some(previous) = self.motion.take() {
                        let data = vec![previous.into_retired_query_data()];
                        if let Some(world) = self.world.as_mut() {
                            world.retire_body_query_data(data);
                        }
                    }
                    if let Some(previous) = self.camera.world_loaded() {
                        if let Some(world) = self.world.as_mut() {
                            world.retire_camera_query_data(previous);
                        }
                    }
                    self.camera = camera::FollowCamera::new(self.session.reset_camera_rig());
                    self.item_asks.clear();
                    self.cover.dismiss();
                    self.resident_gx_prewarm_completed_scene = None;
                    self.clear_quest_markers(engine);
                    self.spell_fx.clear();
                    self.spell_consequences.clear(&mut self.audio);
                    self.session.clear_spell_body();
                    self.combat_fx.clear();
                    self.combat_text.clear();
                    self.fx_waiting_for_world = false;
                    if let Some(world) = self.world.take() {
                        world.unload(engine);
                    }
                    engine.scene_manager.set_active(self.empty_scene);
                }
                _ => {}
            }
        }
        if let Some(departure) = self.transports.take_departure() {
            let chain = self.session.chain();
            self.cover.show_transport_leg(
                &chain,
                &self.maps,
                &self.screens,
                departure.path,
                departure.leg,
            );
            if let Some(ui) = self.session.active_ui_mut() {
                ui.suspend_input();
            }
        }
        for (index, destination) in frame.world_loads.into_iter().enumerate() {
            if self.cinematic.playing() {
                self.cinematic.abandon(&mut self.audio);
                self.publish_cinematic_ui(false);
            }
            if !self.cover.active {
                self.cover.raise(
                    &self.session.chain(),
                    &self.maps,
                    &self.screens,
                    Some(destination.map_id),
                );
                if let Some(ui) = self.session.active_ui_mut() {
                    ui.suspend_input();
                }
            }
            // The precise WorldHost cut already created the actual scene, so
            // subsequent packet-place creates/binds did not wait for a snapshot.
            anyhow::ensure!(
                self.world.is_some(),
                "world source start failed: {}",
                self.errors
                    .last()
                    .map(String::as_str)
                    .unwrap_or("no actual world")
            );
            if frame.pick_world_load != Some(index) && destination.transport_entry.is_none() {
                self.camera.seat_source_angles(destination.orientation, None);
            }
            self.cover.snapped = true;
            self.spell_fx.rebind_bank();
            self.fx_waiting_for_world = false;
            self.profile = Default::default();
            self.last_load = None;
            if let Some(previous) = self.motion.take() {
                let data = vec![previous.into_retired_query_data()];
                if let Some(world) = self.world.as_mut() {
                    world.retire_body_query_data(data);
                }
            }
            if let Some(previous) = self.camera.world_loaded() {
                if let Some(world) = self.world.as_mut() {
                    world.retire_camera_query_data(previous);
                }
            }
        }
        // A callback later in this pump may have changed the accepted CVar.
        // Observe its live registry now, before either loading or world update.
        if let Some(world) = self.world.as_mut() {
            world.set_client_farclip(self.session.world_farclip())?;
            let (ghost, ffx) = self.session.player_lighting_state();
            world.set_player_lighting_state(ghost, ffx);
        }
        if let (Some(loading), Some(world)) = (&mut self.loading, &mut self.world) {
            let started = Instant::now();
            let complete = loading.tick(engine, world)?;
            self.last_load = Some(loading.progress());
            self.profile
                .record("world_load_publication", started.elapsed());
            if complete {
                self.loading = None;
            }
        }
        let real_now = ui_frame.elapsed.as_secs_f64();
        self.weather.tick(real_now);
        self.advance_cinematic(dt);
        let landings = self
            .hard_landings
            .prepare(&self.session, &mut self.spell_fx);
        self.model_events.queue_landings(landings);
        self.death_loot
            .prepare(self.world.as_ref(), &self.session, &mut self.spell_fx);
        let actors_started = Instant::now();
        let mut body_frames = Vec::new();
        if let Some(world) = &mut self.world {
            self.combat_fx
                .prepare_driver(engine, world, &self.session, &mut self.spell_fx);
            if !self.fx_waiting_for_world {
                let _body_effects = self.spell_fx.prepare_bound(
                    world,
                    &self.session,
                    self.virtual_elapsed.as_secs_f32(),
                );
            }
            body_frames = self.spell_fx.body_frames_bound(
                world,
                &self.session,
                self.virtual_elapsed.as_secs_f32(),
            );
            for (entity, body) in &body_frames {
                world.apply_client_spell_entity_body_frame(*entity, body);
            }
            if let Some(body) = self.session
                .camera_focus_pose()
                .filter(|_| !self.transports.arrival_pending() && !self.cinematic.playing())
            {
                world.set_client_focus(body.position)?;
            }
            let actor_guids: Vec<_> = self
                .session
                .objects()
                .objects()
                .map(|(guid, _)| guid)
                .collect();
            self.profile
                .counter("canonical_objects", actor_guids.len() as u64);
            let mut combat_frames: std::collections::HashMap<_, _> = actor_guids
                .into_iter()
                .filter_map(|g| self.session.actor_combat_frame(g).map(|frame| (g, frame)))
                .collect();
            for (entity, body) in &body_frames {
                if world.client_actor_entity_for_owner(body.owner) == Some(*entity) {
                    let combat = combat_frames.entry(body.owner.guid).or_default();
                    body.apply_combat(combat);
                } else {
                    world.set_client_actor_entity_aura(
                        *entity,
                        body.animation_pin,
                        body.animation_rate,
                        body.recompute,
                    );
                }
            }
            let objects = self.session.objects();
            let self_guid = objects.active_player();
            for &guid in objects.listed_guids().iter() {
                let object = objects.object(guid).expect("listed actor is live");
                if let Some(input) = objects::input(guid, object) {
                    let moving = object.animation_motion();
                    let combat = combat_frames.remove(&guid).unwrap_or_default();
                    let traced_requests = (Some(guid) == self_guid
                        && !combat.requests.is_empty()
                        && menilla_assets::trace::enabled_for("combat"))
                    .then(|| format!("{:?}", combat.requests));
                    let report = world.update_and_animate_client_actor_combat(
                        engine,
                        input,
                        menilla_world::presentation::actors::ActorMotionFrame {
                            movement: menilla_assets::source_creature_animation::MovementState {
                                speed: moving.speed,
                                vertical_speed: moving.vertical_speed,
                                flags: moving.flags,
                                stand_state: moving.stand_state,
                                stealthed: moving.stealthed,
                                flying: moving.flying,
                            },
                            walk_speed: moving.walk_speed,
                            dt,
                            facing: self.session.actor_facing_frame(guid),
                        },
                        combat,
                    )?;
                    if let Some(requests) = traced_requests.as_deref() {
                        objects::combat_trace::animation(requests, report.as_ref());
                    }
                }
            }
            drop(objects);
            world.animate_retired_client_actors(engine, dt, self.retiring_motions.frames())?;
            // These readers all observe the same live and retiring entities before display replacement.
            let actors = world.client_actor_entities();
            self.death_loot.after_drivers(world, &actors);
            for actor in &actors {
                world.scan_client_actor_entity_events(engine, actor.entity)?;
            }
            for actor in &actors {
                if let Some(owner) = actor.owner {
                    for event in world.drain_client_actor_entity_melee_markers(actor.entity) {
                        self.session.actor_combat_entity_marker(
                            world,
                            owner.at_entity(actor.entity),
                            &event,
                        );
                    }
                }
            }
            self.session.finish_actor_combat_markers(world);
            self.model_events.capture(engine, world, &actors);
            for actor in actors {
                for event in world.drain_client_actor_entity_model_markers(actor.entity) {
                    if let Some(owner) = actor.owner {
                        self.melee_audio
                            .animation(owner.at_entity(actor.entity), &event);
                        self.death_loot
                            .marker(owner.at_entity(actor.entity), &event);
                    }
                }
            }
            let guids: Vec<_> = self.session.objects().objects().map(|(g, _)| g).collect();
            for guid in guids {
                for event in world.drain_client_actor_combat_events(guid) {
                    self.portraits.source_marker(guid, event.ident);
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("native_actor_drivers", actors_started.elapsed());
        }
        self.sheath_audio.update(
            engine,
            self.world.as_ref(),
            &self.session,
            &mut self.audio,
            &mut self.portraits,
        );
        self.session.collect_combat_presentation();
        for debt in self.session.take_render_combat_actions() {
            if !self.combat_action(&debt, true) {
                self.unbound_actions += 1;
            }
        }
        if let Some(world) = &mut self.world {
            if let Some(ui) = &self.session.world_ui {
                objects::refresh_worn_display(world, engine, &ui.host, &mut self.portraits)?;
                let design = ui.script.tabard_design();
                let current = (world.client_actor_scene_handle(), ui.host.guild_emblem_revision(), design);
                if self.tabard_visuals != Some(current) {
                    self.tabard_visuals = Some(current);
                    let objects = ui.host.objects();
                    for (guid, object) in objects.objects() {
                        let Some(input) = objects::input(guid, object).filter(|input| {
                            matches!(input.kind, benilla_protocol::EntityKind::Player | benilla_protocol::EntityKind::Corpse)
                        }) else { continue };
                        if world.set_client_actor_tabard(guid, ui.host.tabard_for(guid, design)) {
                            world.observe_client_actor(engine, input, menilla_world::presentation::actors::ActorChange::Refresh)?;
                        }
                    }
                }
            }
            // Source fire_weapon_trails reads the old driver's actual start
            // before EntityVisualsSet closes that body's WTOBJECTs.
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let actor_poll_started = Instant::now();
            world.poll_client_actor_preparation()?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile.record(
                "native_actor_preparation_poll",
                actor_poll_started.elapsed(),
            );
            let rebuilds = world.client_actor_display_rebuilds();
            let attachments = world.client_actor_pending_attachments();
            self.spell_fx
                .before_display_rebuild(&rebuilds, &self.session);
            let objects = self.session.objects();
            let visual_guids: std::collections::BTreeSet<_> = rebuilds
                .iter()
                .map(|&(guid, _)| guid)
                .chain(attachments.iter().copied())
                .collect();
            let inputs: Vec<_> = visual_guids
                .iter()
                .filter_map(|&guid| {
                    objects
                        .object(guid)
                        .and_then(|object| objects::input(guid, object))
                })
                .collect();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let actor_install_started = Instant::now();
            world.finish_client_actor_frame(engine, &inputs)?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("native_actor_install", actor_install_started.elapsed());
            for guid in &attachments {
                if let Some(object) = objects.object(*guid) {
                    self.portraits.body_ready(*guid, object, world);
                }
            }
            if !visual_guids.is_empty() {
                // Rebind the same elected body alpha/tint onto newborn roots;
                // this metadata projection advances no pose, clock or node book.
                for (entity, body) in &body_frames {
                    world.apply_client_spell_entity_body_frame(*entity, body);
                }
            }
            drop(objects);
            self.session.commit_actor_displays(world);
            self.session.present_gameobject_animations(world, &visual_guids);
            self.profile.record("actor_poses", actors_started.elapsed());
            let revision = world.client_collision_revision();
            let collision_ready = self.loading.is_none()
                && !self.transports.arrival_pending()
                && world
                    .stream_load_progress()
                    .is_none_or(|load| load.complete);
            if collision_ready
                && self
                    .motion
                    .as_ref()
                    .is_none_or(|motion| motion.revision() != revision)
            {
                let collision_started = Instant::now();
                objects::refresh_motion_world(engine, world, &mut self.motion, &catalogs)?;
                self.profile
                    .record("walking_collision_rebuild", collision_started.elapsed());
            }
            // GO hulls change the dynamic query overlay, not the authored WMO
            // minimap environment. A replacement UI needs its own publication.
            let minimap_environment = (
                world.client_actor_scene_handle(),
                world.client_static_collision_revision(),
            );
            if collision_ready
                && self.motion.is_some()
                && self.minimap_environment != Some(minimap_environment)
            {
                self.session.seat_minimap_ground(world.client_ground_query());
                if let Some(ui) = &mut self.session.world_ui {
                    let minimap_started = Instant::now();
                    let origin = world.origin_wow();
                    ui.minimap_directory = world.map_directory().to_owned();
                    ui.map_origin = [origin[0], origin[1]];
                    ui.minimap_tiles.clear();
                    if let Some(interior) = world.client_minimap_interior() {
                        ui.minimap_interior = interior;
                    } else {
                        ui.set_minimap_environment(world.environment_source(), origin)?;
                    }
                    self.minimap_environment = Some(minimap_environment);
                    self.profile
                        .record("minimap_environment", minimap_started.elapsed());
                }
            }
            if let Some(motion) = self.motion.as_ref().filter(|_| !self.cinematic.playing()) {
                let camera_started = Instant::now();
                self.camera.update(
                    engine,
                    world,
                    &self.session,
                    motion,
                    dt,
                    focused && !self.cover.active,
                )?;
                self.profile
                    .record("camera_update", camera_started.elapsed());
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                for (name, duration) in self.camera.take_frame_timings() {
                    self.profile.record(name, duration);
                }
            }
            // All room/light/liquid/FFX decisions read this frame's source eye.
            // Streaming may advance the geometry revision here; it is consumed
            // at the next frame's camera seat, without advancing clocks twice.
            let world_started = Instant::now();
            self.cinematic.apply_camera(engine, world)?;
            let stream_was_pending = world
                .stream_load_progress()
                .is_some_and(|progress| !progress.complete);
            world.update_at_with_weather(engine, dt, real_now, Some(self.weather.state()))?;
            // The GO drivers just retired or replaced their one-shots. Complete
            // pending releases before this frame's picking and presentation.
            let finished = self.session.finished_gameobject_plays();
            if !finished.is_empty() {
                let (session, mut bindings) = self.world_host(engine, &catalogs, mouse);
                session.release_finished_gameobjects(finished, &mut bindings);
            }
            let world = self.world.as_mut().expect("object release keeps the map");
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let water_started = Instant::now();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let mut water_inputs = Duration::ZERO;
            water_feedback::frame(
                world, engine, &self.session, self.virtual_elapsed.as_secs_f32(), dt,
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                || water_inputs = water_started.elapsed(),
            );
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let water_total = water_started.elapsed();
            self.profile.record("world_update", world_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.profile.record("water_feedback", water_total);
                self.profile.record("water_feedback_units", water_inputs);
                self.profile.record("water_feedback_playback", water_total - water_inputs);
            }
            for (name, duration) in world.update_timings() {
                self.profile.record(name, duration);
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            for (name, duration) in world.diagnostic_update_timings() {
                self.profile.record(name, duration);
            }
            let publication = world.model_publication_profile();
            if self.profile.model_publication_observer_enabled() {
                self.profile.observe_model_publication(
                    engine.frame_count().saturating_add(1),
                    world.update_timings()[2].1,
                    publication,
                );
            }
            if let Some(profile) = publication {
                if profile.legacy_timings_available() {
                    for (name, duration) in profile.timings() {
                        self.profile.record(name, duration);
                    }
                }
                self.profile.counter("model_bindings", profile.bindings);
                self.profile.counter("model_parts", profile.parts);
                self.profile.counter("model_entities", profile.entities);
                self.profile
                    .counter("model_constant_publications", profile.constant_publications);
                self.profile
                    .counter("model_visible_parts", profile.visible_parts);
                self.profile
                    .counter("model_part_writes", profile.part_writes);
                self.profile
                    .counter("model_writer_reuses", profile.writer_reuses);
                self.profile.counter(
                    "model_scene_visibility_reused",
                    u64::from(profile.scene_visibility_reused),
                );
            }
            // Separate the host work after WorldView::update_at from that
            // world's own nested phases. Ground/minimap below is nested here.
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let world_dispatch_started = Instant::now();
            let query_admitted =
                world.client_pick_ready() && !self.session.controller().borrow().world_reload();
            if let Some(ui) = self.session.world_ui.as_mut().filter(|_| query_admitted && !self.cinematic.playing()) {
                world.prepare_native_cell_queries(engine)?;
                let retained_pick_world = self.picking.retain_world_query_lease();
                let _handled = crate::client::world_input::dispatch(
                    &mut ui.script,
                    &mut ui.host,
                    &mut |_| false,
                    engine,
                    world,
                    &mut self.picking,
                    self.cursor,
                    engine.size(),
                    crate::client::world_input::ClickContext {
                        now: self.virtual_elapsed.as_secs_f32(),
                        covering: self.cover.active,
                        inspect: false,
                        frame_travel: Some([0.; 2]),
                    },
                    None,
                );
                Self::finish_pick_world_retirement(
                    Some(&mut *world), &self.picking, retained_pick_world, &mut self.profile,
                );
            }
            if stream_was_pending
                && world
                    .stream_load_progress()
                    .is_some_and(|progress| progress.complete)
                && self
                    .motion
                    .as_ref()
                    .is_none_or(|motion| motion.revision() != world.client_collision_revision())
            {
                // Install the completed stream's collision before the next input step.
                let collision_started = Instant::now();
                objects::refresh_motion_world(engine, world, &mut self.motion, &catalogs)?;
                self.profile
                    .record("walking_collision_rebuild", collision_started.elapsed());
            }
            self.session.controller().borrow_mut().settle_after_stream(
                &self.session.objects(),
                self.virtual_elapsed.as_secs_f32(),
                objects::load_facts(world),
                &self.session.io.commands,
            );
            if self.cover.active {
                let facts = world.client_load_facts();
                let [ready, total, ..] = facts.counters;
                if total > 0 {
                    self.cover.displayed = self
                        .cover
                        .displayed
                        .max((ready as f32 / total as f32).clamp(0., 1.));
                }
            }
            let (eye, rotation) = world.camera_pose();
            let character = {
                let objects = self.session.objects();
                objects
                    .mover()
                    .or(objects.active_player())
                    .and_then(|guid| {
                        let record = objects.object(guid)?;
                        let pose = record.pose()?;
                        let facing = self.session.actor_facing_frame(guid)?;
                        Some(menilla_world::sound::host::CharacterListener {
                            feet: menilla_assets::wow_to_myth(pose.position)
                                - menilla_assets::wow_to_myth(world.origin_wow()),
                            facing: pose.orientation,
                            height: Some(world.client_audio_head_height(guid)),
                            active: objects.active_player().is_some(),
                            detached: !facing.embodied,
                        })
                    })
            };
            self.audio.source_listener(
                character,
                menilla_world::sound::host::ListenerPose {
                    position: eye,
                    rotation,
                },
                self.cinematic.playing(),
            );
            let player_pose = {
                let objects = self.session.objects();
                objects
                    .active_player()
                    .and_then(|guid| objects.object(guid))
                    .and_then(|record| record.pose())
            };
            if let Some(pose) = player_pose {
                let local = menilla_assets::wow_to_myth(pose.position)
                    - menilla_assets::wow_to_myth(world.origin_wow());
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let ground_started = Instant::now();
                let ground = world.client_ground_height(pose.position);
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                self.profile
                    .record("native_minimap_ground", ground_started.elapsed());
                if let Some(ui) = &mut self.session.world_ui {
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    let minimap_view_started = Instant::now();
                    ui.player = Vec2::new(local.x, local.z);
                    if let Some(ground) = ground {
                        ui.set_minimap_feet(local, ground);
                    }
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    self.profile
                        .record("native_minimap_view", minimap_view_started.elapsed());
                }
                self.session.update_minimap_blips(pose.position, world.origin_wow());
            }
            for entry in world.pending_client_items() {
                if self.item_asks.insert(entry) {
                    self.session
                        .io
                        .commands
                        .send(menilla_session::ClientCommand::ItemQuery { entry, guid: 0 })
                        .context("world item-query owner closed")?;
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile.record(
                "native_world_dispatch_tail",
                world_dispatch_started.elapsed(),
            );
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let update_tail_started = Instant::now();
        self.update_quest_markers(engine)?;
        let script = self.session.glue.as_ref().map(|u| &u.script);
        let standing = script
            .and_then(|s| s.glue_standing_guid())
            .and_then(|guid| self.session.manager.get().roster_character(guid).cloned());
        let glue_update_started = Instant::now();
        self.glue.update(engine, script, standing.as_ref(), dt)?;
        self.profile
            .record("glue_scene_update", glue_update_started.elapsed());
        // The area poll counts logical ticks, after their packets and terrain updates.
        // An extra render must neither advance the poll nor repeat the spatial query.
        let zone_poll = self.session.zone_text.poll_due();
        self.zone_frame = self.world.as_ref().filter(|_| !self.fx_waiting_for_world).map(
            |world| {
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let started = Instant::now();
                let (frame, interior) = self.zone_audio.frame(
                    world, &self.session, &self.maps, self.virtual_elapsed.as_secs_f64(),
                    self.cover.active, self.cinematic.playing(),
                );
                self.session.set_service_area(frame.location.area);
                if zone_poll {
                    self.session.commit_zone_text(
                        frame.location.area, interior, self.zone_audio.wmo_areas(),
                        !self.cinematic.blocks_zone_channels(),
                    );
                }
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                self.profile.record("spell_fx/zone_resolve", started.elapsed());
                frame
            },
        );
        self.audio.source_world_hold(self.cover.active);
        if let Some(ui) = self.session.active_ui_mut() {
            self.audio.sync_source_cvars(&ui.script, focused);
            for request in ui.take_sounds() {
                self.audio.play_ui_sound(request);
            }
            for request in ui.take_music() {
                self.audio
                    .source_zone_lua(request, self.virtual_elapsed.as_secs_f64());
            }
        }
        self.play_cursor_gestures();
        self.play_coinage_change();
        self.audio
            .source_zone_lua_tick(self.virtual_elapsed.as_secs_f64());
        self.audio.glue_frame(
            self.session.state == ClientState::InWorld,
            self.cover.active,
        );
        self.audio.update(dt);
        self.movie_audio.trace_playback(&self.audio, focused);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.profile
            .record("native_update_tail", update_tail_started.elapsed());
        self.profile
            .record("client_update", update_started.elapsed());
        self.engine_update_started = Some(Instant::now());
        crate::client::transfer_trace::sample(&self.session, self.world.as_ref());
        Ok(())
    }
    fn shadow_bias(&self) -> f32 {
        self.session.cvar("shadowBias").map_or(0.1, |value| {
            benilla_ui::script::scanf_f_prefix(&value).map_or(0., |(bias, _)| bias)
        })
    }

    fn render(&mut self, engine: &mut Engine) -> Result<()> {
        let mut dispatch = self.window_dispatch.take();
        let result = self.render_frame(engine, dispatch.as_mut());
        self.window_dispatch = dispatch;
        result
    }

    fn render_frame(
        &mut self,
        engine: &mut Engine,
        mut dispatch: Option<&mut frame_worker::Dispatch>,
    ) -> Result<()> {
        if let Some(dispatch) = dispatch.as_deref_mut() {
            if dispatch.owns_surface() && !dispatch.eligible(self, engine) {
                dispatch.receive(self, engine)?;
                dispatch.release_surface(engine, true)?;
            }
        }
        self.audio.source_world_hold(self.cover.active);
        if self.cover.active {
            self.model_events.discard_held_events();
            self.melee_audio.discard_held_events();
            self.packet_audio.clear();
        }
        if let Some(started) = self.engine_update_started.take() {
            self.profile.record("engine_update", started.elapsed());
        }
        let render_started = Instant::now();
        let glue_render_started = Instant::now();
        if self.session.state != ClientState::InWorld {
            if let Some(dispatch) = dispatch.as_deref_mut() {
                dispatch.receive(self, engine)?;
            }
        }
        if let Some(frame) = self.glue.prepare_render(engine) {
            frame.render();
        }
        self.profile
            .record("glue_scene_render", glue_render_started.elapsed());
        if let Some(ui) = &mut self.session.glue {
            ui.set_glue_scene_view(self.glue.retained_view());
        }
        let widescreen = self
            .session
            .cvar("widescreen")
            .is_none_or(|v| benilla_ui::script::record_float(&v) != 0.);
        let display_gamma = self.session.display_gamma();
        if self.cover.active {
            self.cover.prepare(engine.size(), widescreen);
            self.cover.render.set_display_gamma(display_gamma);
        }
        let fx_resident = !self.fx_waiting_for_world;
        let shadows = !self.cover.active
            && self.session.cvar("shadowLOD").is_none_or(|value| {
                benilla_ui::script::scanf_d(&value) == Some(1)
            });
        let shadow_bias = self.shadow_bias();
        let own_camera_fade = self
            .session
            .objects()
            .self_guid()
            .map(|guid| (guid, self.camera.rig().self_fade_alpha()));
        if let Some(world) = self.world.as_mut().filter(|_| fx_resident) {
            let prepare_started = Instant::now();
            world.begin_client_spell_frame();
            world.prepare_render(engine)?;
            self.greetings.frame(engine, world, &self.session, &mut self.audio);
            world.present_client_blob_shadows(engine, shadows, shadow_bias, own_camera_fade);
            self.profile
                .record("world_prepare", prepare_started.elapsed());
            for boundary in self
                .combat_fx
                .prepare(engine, world, &self.session, &mut self.spell_fx)
            {
                match boundary {
                    combat_fx::CombatFxBoundary::FloatingText(receipt) => {
                        self.combat_text.melee(world, &self.session, &receipt);
                    }
                    combat_fx::CombatFxBoundary::MeleeSound(receipt) => {
                        self.melee_audio.impact(receipt);
                    }
                }
            }
            let fx_started = Instant::now();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let visual_started = Instant::now();
            self.spell_fx.frame(
                engine,
                world,
                &self.session,
                self.virtual_delta,
                self.virtual_elapsed.as_secs_f64(),
            )?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/visual_runtime", visual_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            for (name, elapsed) in self.spell_fx.diagnostic_frame_timings() {
                self.profile.record(name, elapsed);
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let packet_audio_started = Instant::now();
            self.packet_audio.frame(engine, world, &mut self.audio)?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/packet_audio", packet_audio_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let zone_output_started = Instant::now();
            if let Some(frame) = self.zone_frame.take() {
                self.liquid_loops.frame(&mut self.audio, world, frame, self.virtual_delta);
                self.audio.source_zone_frame(frame);
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/zone_output", zone_output_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let creature_queue_started = Instant::now();
            for event in self.packet_audio.take_creature() {
                self.model_events.queue_creature(event);
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/creature_queue", creature_queue_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let melee_audio_started = Instant::now();
            self.melee_audio.frame(
                engine,
                world,
                &self.session,
                self.model_events.voices(),
                &mut self.audio,
            )?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/melee_audio", melee_audio_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let model_events_started = Instant::now();
            self.model_events.frame(
                engine,
                world,
                &self.session,
                &mut self.audio,
                &mut self.spell_consequences,
                self.virtual_elapsed.as_secs_f64(),
            )?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/model_events", model_events_started.elapsed());
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let consequences_started = Instant::now();
            self.spell_consequences.frame(
                engine,
                world,
                &mut self.session,
                &mut self.audio,
                &mut self.combat_text,
                self.spell_fx.take_consequences(),
                self.virtual_elapsed.as_secs_f64(),
                self.virtual_delta,
            )?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            self.profile
                .record("spell_fx/consequences", consequences_started.elapsed());
            self.profile.record("spell_fx", fx_started.elapsed());
            #[cfg(test)]
            let combat_text_started = Instant::now();
            self.combat_text.frame(engine, world, &self.session)?;
            #[cfg(test)]
            self.profile.record("combat_text_frame", combat_text_started.elapsed());
            world.finish_client_spell_frame();
        } else {
            self.greetings.clear();
            if self.cover.active {
                self.audio.source_zone_hold();
            }
            // The source ambient pool continues its orphan fades while the
            // map is covered. Exactly one pump uses the ordinary frame delta.
            self.audio
                .source_model_events(std::iter::empty(), &[], self.virtual_delta)?;
        }
        if self.present_held() {
            if let Some(dispatch) = dispatch.as_deref_mut() {
                dispatch.receive(self, engine)?;
                dispatch.release_surface(engine, true)?;
            }
            // Keep the old frame on short reloads. On slow reloads present an
            // opaque progress layer without extracting a partly loaded world.
            let previous = engine.renderer.latest_rdg_diagnostics().map(|d| d.attempt_id());
            let attempted = self
                .publish_near_reload(engine, widescreen, display_gamma)
                .is_some_and(|frame| frame.render().attempted);
            if attempted && frame::submitted_since(engine, previous) {
                self.frames += 1;
            }
            self.profile
                .record("client_render", render_started.elapsed());
            return Ok(());
        }
        self.cover.end_near_reload();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let _ = self.picking.take_world_preparation_timings();
        let pointer_started = Instant::now();
        let looking = self.session.controller().borrow().is_looking();
        if let Some(world)=self.world.as_mut().filter(|world|world.client_pick_ready()) {
            world.prepare_native_cell_queries(engine)?;
        }
        let retained_pick_world = self.picking.retain_world_query_lease();
        let pointer_result = self.pointer.frame(
            engine,
            self.world.as_ref(),
            self.session.active_ui_mut(),
            &mut self.picking,
            self.cursor,
            looking,
            self.cover.active,
            self.was_focused,
        );
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        for (stage, elapsed) in self.pointer.take_frame_timings() {
            if let Some(elapsed) = elapsed {
                self.profile.record(stage, elapsed);
            }
        }
        // Finish even on query/UI errors, before propagating the saved Result.
        Self::finish_pick_world_retirement(
            self.world.as_mut(), &self.picking, retained_pick_world, &mut self.profile,
        );
        pointer_result?;
        if let Some(world) = &mut self.world {
            let preview = (self.was_focused && !self.cover.active && world.client_pick_ready())
                .then_some(self.pointer.facts.reticle)
                .flatten();
            world.present_ground_reticle(engine, &self.picking, preview);
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        if let Some([acquire, discard, reset]) = self.picking.take_world_preparation_timings() {
            self.profile.record("pointer_world_acquire", acquire);
            self.profile.record("pointer_world_discard", discard);
            self.profile.record("pointer_world_reset", reset);
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let death_after_pick_started = Instant::now();
        self.session.death_after_pick();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.profile.record("pointer_death_after_pick", death_after_pick_started.elapsed());
        self.profile
            .record("pointer_picking", pointer_started.elapsed());
        if self.cover.active {
            self.pointer.append_cover(&mut self.cover, engine.size());
        }
        if let Some(dispatch) = dispatch.as_deref_mut() {
            dispatch.receive(self, engine)?;
        }
        let portraits_started = Instant::now();
        if let Some(world) = &mut self.world {
            let context = menilla_world::presentation::preview::PreviewContext {
                world_live: true,
                zone_glow: world.zone_glow(),
                ..Default::default()
            }
            .with_cvars(|key| self.session.cvar(key));
            self.portraits
                .sync(engine, world, &mut self.session, context, self.virtual_delta)?;
        }
        self.profile
            .record("portraits", portraits_started.elapsed());
        let text_projection = self.world.as_ref().and_then(|world| {
            world
                .client_camera_projection(engine, engine.size())
                .map(|camera| (camera.view_projection, world.origin_wow()))
        });
        self.nameplates.sync(
            engine,
            self.world.as_ref(),
            &mut self.session,
            self.cover.active || self.cinematic.playing(),
        )?;
        let self_faded = self.camera.rig().self_fade_alpha() <= 0.;
        let flash = self
            .nameplates
            .sample_melee_flash(&self.session, self.virtual_elapsed);
        self.nameplates.prepare_floating_names(
            engine,
            self.world.as_ref(),
            &mut self.session,
            self.cover.active || self.cinematic.playing(),
            self_faded,
            self.virtual_elapsed.as_secs_f64(),
            flash,
        )?;
        let covered = self.cover.active || self.cinematic.playing();
        let selected = if covered {
            None
        } else {
            self.session.target_ring_facts(flash)
        };
        let ring_bias = menilla_world::environment::blob_shadow::decal_depth_bias(self.shadow_bias());
        if let Some(world) = &mut self.world {
            world.present_client_target_ring(engine, selected, ring_bias)?;
        }
        if !self.cover.active {
            if let Some(ui) = self.session.active_ui_mut() {
                if let Some((projection, origin)) = text_projection {
                    #[cfg(test)]
                    let started = Instant::now();
                    self.combat_text.prepare(ui, &projection, origin);
                    #[cfg(test)]
                    self.profile.record("combat_text_prepare", started.elapsed());
                }
                let started = Instant::now();
                ui.prepare_render(engine);
                self.pointer.append_ui(ui);
                self.profile.record("ui_prepare", started.elapsed());
                for (name, duration) in ui.frame_timings() {
                    self.profile.record(name, duration);
                }
                let work = ui.frame_work();
                self.profile.counter("ui_rebuild_calls", work.rebuild_calls);
                self.profile.counter("ui_extract_calls", work.extract_calls);
                self.profile
                    .counter("ui_extracted_entries", work.extracted_entries);
                self.profile.counter("ui_convert_calls", work.convert_calls);
            }
        }
        let cine_overlay = self.cinematic.overlay(engine.size());
        let previous_attempt = engine.renderer.latest_rdg_diagnostics().map(|d| d.attempt_id());
        let sync_world = self.window_world_active();
        let turn = dispatch.as_deref().filter(|_| sync_world)
            .and_then(|dispatch| dispatch.sample_turn(self, engine));
        let started = Instant::now();
        let sent = if let Some(dispatch) = dispatch.as_deref_mut().filter(|d| d.eligible(self, engine)) {
            dispatch.submit(self, engine, display_gamma, &cine_overlay, turn)?
        } else {
            false
        };
        let frame = if sent {
            frame::WindowFrameResult {
                attempted: false,
                world_compose_time: sync_world.then(|| started.elapsed()),
                #[cfg(test)]
                world_draw_time: None,
            }
        } else {
            if let Some(dispatch) = dispatch.as_deref_mut() {
                dispatch.release_surface(engine, true)?;
            }
            self.publish_window_frame(engine, display_gamma, &cine_overlay).render()
        };
        if let Some(elapsed) = frame.world_compose_time {
            self.profile.record("world_compose_pre_rdg", elapsed);
            if let Some(timings) = self.world.as_ref().and_then(WorldView::source_order_timings) {
                for (name, duration) in timings {
                    self.profile.record(name, duration);
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            if let Some(timings) = self.world.as_ref().and_then(WorldView::render_preparation_timings) {
                for (name, duration) in timings {
                    self.profile.record(name, duration);
                }
            }
        }
        #[cfg(test)]
        if let Some(elapsed) = frame.world_draw_time {
            self.profile.record("world_draw", elapsed);
        }
        let pipeline_status = engine.renderer.pipeline_compilation_status();
        if pipeline_status.failed > 0 {
            bail!(
                "Background scene graphics pipeline compilation failed for {} request(s)",
                pipeline_status.failed
            );
        }
        if frame.attempted && frame::submitted_since(engine, previous_attempt) {
            self.frames += 1;
            if sync_world
                && engine.renderer.latest_rdg_diagnostics().is_some_and(|frame| frame.presented())
            {
                if let Some(dispatch) = dispatch {
                    dispatch.record_sync_world();
                    if let Some(turn) = turn {
                        dispatch.record_turn(turn, Instant::now());
                    }
                }
            }
            self.nameplates.capture(
                engine,
                self.world.as_ref().filter(|world| {
                    !self.fx_waiting_for_world && world.initial_load_progress().is_none()
                }),
                &self.session,
                self.cover.active || !pipeline_status.all_ready(),
            );
            if self.cover.active {
                self.cover.presented += 1;
                // A submitted graph may still omit draws whose pipelines are building.
                let ready = self.cover.snapped
                    && self.session.arrived()
                    && !self.session.controller().borrow().settling()
                    && pipeline_status.all_ready()
                    && self.world.as_ref().is_some_and(|w| {
                        let status = w.resident_gx_prewarm_status();
                        w.client_presentable()
                            && !w.initial_terrain_textures_pending()
                            && if status.requested {
                                status.completed
                            } else {
                                self.resident_gx_prewarm_completed_scene
                                    == Some(w.client_actor_scene_handle())
                            }
                    });
                self.cover.ready_frames = if ready {
                    self.cover.ready_frames + 1
                } else {
                    0
                };
                if ready {
                    self.cover.displayed = 1.;
                }
                if self.cover.ready_frames >= 3 {
                    if let Some(world) = self.world.as_mut() {
                        self.resident_gx_prewarm_completed_scene =
                            Some(world.client_actor_scene_handle());
                        world.cancel_resident_gx_prewarm();
                        world.prewarm_client_static_picks(engine, &mut self.picking);
                    }
                    self.cover.dismiss();
                }
            }
        }
        if self.session.state == ClientState::InWorld {
            self.session.record_world_frame();
        }
        if let Some(world) = &self.world {
            self.portraits.finish_frame(&self.session, world);
        }
        self.profile
            .record("client_render", render_started.elapsed());
        let positions = self
            .world
            .as_ref()
            .map(|world| {
                world
                    .client_actor_entities()
                    .into_iter()
                    .flat_map(|actor| {
                        let source = |entity, position| {
                            (
                                crate::sound::source_channels::SourceSoundOwner {
                                    scene: world.client_actor_scene_handle(),
                                    entity,
                                },
                                position,
                            )
                        };
                        let body = world.client_actor_entity_world(engine, actor.entity)
                            .map(|transform| source(actor.entity, transform.translation.to_array()));
                        let mount = world.client_mount_model_frame(engine, actor.entity)
                            .map(|frame| source(frame.model.entity, frame.model.origin.to_array()));
                        body.into_iter().chain(mount)
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.audio.source_pump(&positions);
        self.profile
            .counter("framebuffer_width", u64::from(engine.size().0));
        self.profile
            .counter("framebuffer_height", u64::from(engine.size().1));
        self.profile.observe_renderer(&engine.renderer);
        Ok(())
    }
    fn audit(&self) -> serde_json::Value {
        let collision = self.world.as_ref().map(|world| {
                let stats=world.client_collision_stats();
                serde_json::json!({"revision":world.client_collision_revision(),
                    "static_epoch":world.client_static_collision_revision(),
                    "static_body_builds":stats.static_body_builds,"dynamic_builds":stats.dynamic_builds,
                    "static_camera_builds":stats.static_camera_builds,"go_creates":stats.go_creates,
                    "go_moves":stats.go_moves,"go_removes":stats.go_removes,
                    "go_scales":stats.go_scales,
                    "static_body_prepare_ms":stats.static_body_prepare.as_secs_f64()*1000.,
                    "dynamic_prepare_ms":stats.dynamic_prepare.as_secs_f64()*1000.,
                    "static_camera_prepare_ms":stats.static_camera_prepare.as_secs_f64()*1000.,
                    "dynamic_camera_prepare_ms":stats.dynamic_camera_prepare.as_secs_f64()*1000.,
                    "geometry_clone_ms":stats.geometry_clone.as_secs_f64()*1000.,
                    "prepared_overlay_ms":stats.prepared_overlay.as_secs_f64()*1000.,
                    "ground_publication_ms":stats.ground_publication.as_secs_f64()*1000.,
                    "changes":world.client_collision_changes()})
            });
        serde_json::json!({"frames":self.frames,"state":format!("{:?}",self.session.state),"cover":self.cover.active,
            "cover_progress":self.cover.displayed,"world_load":self.loading.as_ref().map(|l|l.progress()).or(self.last_load),
            "resident_gx_prewarm":self.world.as_ref().map(|world| {
                let status = world.resident_gx_prewarm_status();
                serde_json::json!({"requested":status.requested,"pending_regions":status.pending_regions,
                    "pending_textures":status.pending_textures,"completed":status.completed,
                    "initial_cover_submission_completed":self.resident_gx_prewarm_completed_scene == Some(world.client_actor_scene_handle())})
            }),
            "glue_music":self.audio.glue_diagnostics(),
            "pointer":self.pointer.diagnostics(),
            "death_loot":self.death_loot.diagnostics(),
            "hard_landings":self.hard_landings.diagnostics(),
            "model_events":self.model_events.diagnostics(),
            "melee_audio":self.melee_audio.diagnostics(),
            "packet_audio":self.packet_audio.diagnostics(),
            "zone_audio":self.audio.source_zone_diagnostics(),
            "zone_audio_facts":self.zone_audio.diagnostics(),
            "source_channels":self.audio.source_channels_diagnostics(),
            "glue":self.glue.diagnostics(),"ui":self.session.glue.as_ref().or(self.session.world_ui.as_ref()).map(|u|u.diagnostics()),
            "world":self.world.as_ref().map(|w|w.client_progress()),"camera":self.world.as_ref().map(|_|self.camera.rig().stats()),
            "spell_fx":self.spell_fx.diagnostics(),
            "spell_fx_waiting_for_world":self.fx_waiting_for_world,
            "spell_consequences":self.spell_consequences.diagnostics(),
            "combat_fx":self.combat_fx.diagnostics(),"unbound_melee_floating":self.unbound_melee_floating,
            "combat_text":self.combat_text.diagnostics(),
            "collision":collision,
            "errors":self.errors,"unbound_events":self.unbound_events,"unbound_arrivals":self.unbound_arrivals,
            "unbound_motion":self.unbound_motion,"unbound_names":self.unbound_names,"unbound_reputations":self.unbound_reputations,"unbound_group":self.unbound_group,"unbound_actions":self.unbound_actions,"unbound_departures":self.unbound_departures,
            "mover_settling":self.session.controller().borrow().settling(),"virtual_seconds":self.virtual_elapsed.as_secs_f64()})
    }
}

struct NativeClient {
    client: Option<Client>,
    started: Instant,
    last: Instant,
    clipboard: Option<arboard::Clipboard>,
    cursor: Option<winit::dpi::PhysicalPosition<f64>>,
    cursor_stash: Option<winit::dpi::PhysicalPosition<f64>>,
    cursor_grabbed: bool,
    deferred_input: hold::DeferredInput,
    replaying_input: bool,
    idle_input: crate::client::chat_idle::RawInput,
    pacing: pacing::NativePacing,
    display: Option<display::NativeDisplay>,
    exit: bool,
}
impl NativeClient {
    fn fail(&mut self, error: anyhow::Error) {
        let context = self.client.as_ref().map(|client| {
            crate::client::transfer_trace::context(&client.session, client.world.as_ref())
        });
        let message = format!("{error:#}; world state: {context:?}");
        eprintln!("menilla: {message}");
        *FAILURE.lock().unwrap() = Some(message);
        self.exit = true;
    }
}
fn native(window: &dyn Window) -> &winit::window::Window {
    window.as_any().downcast_ref().expect("winit window")
}
impl AppHandler for NativeClient {
    fn on_window_created(window: &dyn Window) {
        if BOOT_VIDEO.get().is_some_and(|video| video.borderless()) {
            display::set_fullscreen(native(window), true);
        }
    }
    fn init(engine: &mut Engine, window: &dyn Window) -> Self {
        let mut app = Self {
            client: None,
            started: Instant::now(),
            last: Instant::now(),
            clipboard: arboard::Clipboard::new().ok(),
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
        let options = OPTIONS.get().unwrap();
        let window = native(window);
        let display =
            display::NativeDisplay::new(*BOOT_VIDEO.get().unwrap(), window, options.pins_size());
        let result = options.session().and_then(|mut session| {
            session.size = engine.size();
            session.display_facts = Some(display.facts(window, engine));
            Client::with_session(engine, options, NativeSession::connect(session)?)
        });
        app.display = Some(display);
        match result {
            Ok(mut c) => {
                c.window_dispatch = Some(frame_worker::Dispatch::from_process());
                app.client = Some(c);
            }
            Err(e) => app.fail(e),
        };
        let size = window.inner_size();
        if app.client.is_some()
            && size.width != 0
            && size.height != 0
            && engine
                .renderer
                .wgpu_ctx()
                .is_some_and(|ctx| ctx.surface.is_some())
        {
            app.pacing.configure(&mut engine.renderer, window);
        }
        app
    }
    fn on_lifecycle_changed(
        &mut self,
        engine: &mut Engine,
        _window: &dyn Window,
        event: myth::app::AppLifecycleEvent,
    ) {
        self.pacing.invalidate();
        if event.current == myth::app::AppLifecycleState::Suspended {
            if let Some(client) = &mut self.client {
                if let Err(error) = client.release_window_worker(engine, false, false) {
                    self.fail(error);
                }
            }
        }
    }
    fn on_event(&mut self, engine: &mut Engine, window: &dyn Window, event: &dyn Any) -> bool {
        let Some(event) = event.downcast_ref::<winit::event::WindowEvent>() else {
            return false;
        };
        if matches!(
            event,
            winit::event::WindowEvent::Resized(_)
                | winit::event::WindowEvent::Moved(_)
                | winit::event::WindowEvent::ScaleFactorChanged { .. }
                | winit::event::WindowEvent::Focused(_)
                | winit::event::WindowEvent::Occluded(_)
        ) {
            // Run before UI/deferred-input consumption can return early.
            self.pacing.invalidate();
        }
        let Some(client) = &mut self.client else {
            return false;
        };
        if let Err(error) = client.poll_window_worker(engine) {
            self.fail(error);
            return true;
        }
        // Stamp original raw records before a cover, edit box or pick hold can consume them.
        if !self.replaying_input {
            client.probe_window_turn(engine, event);
        }
        if !self.replaying_input && self.idle_input.observe(event, self.cursor_grabbed) {
            client.session.note_idle_input(self.started.elapsed());
        }
        if let winit::event::WindowEvent::Resized(size) = event {
            if size.width > 0 && size.height > 0 {
                client.resize((size.width, size.height));
            } else {
                if let Err(error) = client.release_window_worker(engine, true, false) {
                    self.fail(error);
                    return true;
                }
            }
        }
        if let Some(display) = &mut self.display {
            let refresh_monitors = matches!(
                event,
                winit::event::WindowEvent::ScaleFactorChanged { .. }
                    | winit::event::WindowEvent::Focused(true)
            );
            if refresh_monitors {
                display.refresh_monitors(native(window));
            }
            if refresh_monitors || matches!(event, winit::event::WindowEvent::Resized(_)) {
                client.session.update_display_facts(display.facts(native(window), engine));
            }
        }
        if !client.cover.active
            && !self.replaying_input
            && !client.cinematic.playing()
            && self
                .deferred_input
                .push_if_held(client.presentation_input_held(), event)
        {
            return true;
        }
        if matches!(event, winit::event::WindowEvent::CursorLeft { .. }) {
            self.cursor = None;
            client.cursor = None;
        }
        if let winit::event::WindowEvent::CursorMoved { position, .. } = event {
            if !self.cursor_grabbed {
                self.cursor = Some(*position);
                client.cursor = Some([position.x as f32, position.y as f32]);
            }
        }
        if matches!(event, winit::event::WindowEvent::CloseRequested) {
            let receipt = client.release_window_worker(engine, false, true);
            let result = client.session.shutdown().and(receipt);
            client.audio.stop_all();
            self.exit = true;
            if let Err(error) = result {
                self.fail(error);
            }
            return true;
        }
        if client.cinematic.playing() {
            if let Some(ui) = client.session.world_ui.as_mut() {
                ui.on_event_with(event, f64::from(window.scale_factor()), |_, _, _| false);
            }
            return true;
        }
        if client.cover.active || client.presentation_input_held() {
            return true;
        }
        if let Some(world)=client.world.as_mut().filter(|world|world.client_pick_ready()) {
            if let Err(error)=world.prepare_native_cell_queries(engine) {
                self.fail(error);
                return true;
            }
        }
        if let (Some(world), Some(ui)) = (&client.world, &mut client.session.world_ui) {
            let size = engine.size();
            let cursor = self.cursor.map(|p| [p.x as f32, p.y as f32]);
            let travel = if native(window).has_focus() {
                client
                    .camera
                    .rig()
                    .click_travel(engine.input.relative_mouse_delta().to_array())
            } else {
                [0.; 2]
            };
            let context = crate::client::world_input::ClickContext {
                now: client.virtual_elapsed.as_secs_f32(),
                covering: client.cover.active,
                // No inspector toggle is admitted by this native client.
                inspect: false,
                frame_travel: Some(travel),
            };
            let retained_pick_world = client.picking.retain_world_query_lease();
            let handled = ui.on_event_with(
                event,
                f64::from(window.scale_factor()),
                |script, host, input| {
                    crate::client::world_input::dispatch(
                        script,
                        host,
                        input,
                        engine,
                        world,
                        &mut client.picking,
                        cursor,
                        size,
                        context,
                        Some(event),
                    )
                },
            );
            Client::finish_pick_world_retirement(
                client.world.as_mut(), &client.picking, retained_pick_world, &mut client.profile,
            );
            return handled;
        }
        client
            .session
            .on_event(event, f64::from(window.scale_factor()))
    }
    fn update(&mut self, engine: &mut Engine, window: &dyn Window, frame: &FrameState) {
        let now = Instant::now();
        let real_delta = now.duration_since(self.last);
        self.last = now;
        if self
            .client
            .as_ref()
            .is_some_and(|client| !client.presentation_input_held())
        {
            self.replaying_input = true;
            for event in self.deferred_input.drain() {
                self.on_event(engine, window, &event);
            }
            self.replaying_input = false;
        }
        let Some(client) = &mut self.client else {
            return;
        };
        let focused = native(window).has_focus();
        // DeviceEvent::MouseMotion goes directly to Myth's input adapter.
        if focused && engine.input.relative_mouse_delta() != Vec2::ZERO {
            client.session.note_idle_input(now.duration_since(self.started));
        }
        let grab = focused
            && !client.cover.active
            && client.world.is_some()
            && client.session.controller().borrow().is_looking();
        if grab != self.cursor_grabbed {
            use winit::window::CursorGrabMode;
            if grab {
                self.cursor_stash = self.cursor;
                let result = native(window)
                    .set_cursor_grab(CursorGrabMode::Locked)
                    .or_else(|_| native(window).set_cursor_grab(CursorGrabMode::Confined));
                if let Err(error) = result {
                    self.fail(anyhow::anyhow!("capture source look cursor: {error}"));
                    return;
                }
            } else {
                let _ = native(window).set_cursor_grab(CursorGrabMode::None);
                if focused {
                    if let Some(position) = self.cursor_stash.take() {
                        let _ = native(window).set_cursor_position(position);
                    }
                } else {
                    self.cursor_stash = None;
                }
            }
            self.cursor_grabbed = grab;
        }
        if let Some(ui) = client.session.active_ui_mut() {
            for request in ui.take_clipboard() {
                match request {
                    ClipboardRequest::Write(text) => {
                        if let Some(c) = &mut self.clipboard {
                            let _ = c.set_text(text);
                        }
                    }
                    ClipboardRequest::Read => {
                        if let Some(text) = self.clipboard.as_mut().and_then(|c| c.get_text().ok())
                        {
                            ui.paste(&text);
                        }
                    }
                }
            }
        }
        match client.update(
            engine,
            crate::client::clock::UiFrame::unpaced(
                now,
                now.duration_since(self.started),
                real_delta,
            ),
            frame.dt,
            real_delta,
            native(window).has_focus(),
        ) {
            Ok(()) => {}
            Err(e) => {
                self.fail(e);
                return;
            }
        }
        if let Some(display) = &mut self.display {
            if display.apply(native(window), engine, client) {
                self.pacing.invalidate();
            }
        }
        if let Some(options) = OPTIONS.get().filter(|o| o.check > 0.) {
            if self.started.elapsed().as_secs_f32() >= options.check {
                if client.frames >= 3 {
                    if !client.errors.is_empty() {
                        let error = anyhow::anyhow!("native startup errors: {:?}", client.errors);
                        self.fail(error);
                    } else {
                        println!(
                            "MENILLA_NATIVE_CHECK frames={} state={:?} errors=0",
                            client.frames, client.session.state
                        );
                        self.exit = true;
                    }
                } else if self.started.elapsed().as_secs_f32() > options.check + 10. {
                    self.fail(anyhow::anyhow!(
                        "native startup did not submit three frames"
                    ));
                }
            }
        }
    }
    fn render(&mut self, engine: &mut Engine, window: &dyn Window) {
        let (width, height) = engine.size();
        if width == 0 || height == 0 {
            self.pacing.invalidate();
            return;
        }
        let surface_window = window
            .as_any()
            .downcast_ref::<winit::window::Window>()
            .filter(|window| {
                let size = window.inner_size();
                size.width != 0
                    && size.height != 0
                    && engine.lifecycle_state() == myth::app::AppLifecycleState::Active
                    && (engine.renderer.wgpu_ctx().is_some_and(|ctx| ctx.surface.is_some())
                        || self.client.as_ref().and_then(|c| c.window_dispatch.as_ref())
                            .is_some_and(frame_worker::Dispatch::owns_surface))
            });
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let present_policy_started = Instant::now();
        if let Some(window) = surface_window {
            self.pacing.configure(&mut engine.renderer, window);
        } else {
            self.pacing.invalidate();
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let present_policy_elapsed = present_policy_started.elapsed();
        if let Some(c) = &mut self.client {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            c.profile
                .record("native_present_policy", present_policy_elapsed);
            c.pointer.window(window);
            if let Err(e) = c.render(engine) {
                self.fail(e);
                return;
            }
            c.pointer.window(window);
            // One outer native surface callback only: Client::render also owns
            // portrait/headless work and must never perform this wait itself.
            if surface_window.is_some() {
                let _sample = self.pacing.pace(engine.frame_count());
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    c.profile.record("native_pace_requested", _sample.requested);
                    c.profile.record("native_pace_wait", _sample.waited);
                    c.profile.record("native_pace_overshoot", _sample.overshoot);
                }
            }
        }
    }
    fn should_exit(&self) -> bool {
        self.exit || self.client.as_ref().is_some_and(|c| c.exit)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.profile.enabled() || self.profile.model_publication_observer_enabled() {
            let mut report = self.profile.report();
            // Keep actual runtime admission/load results beside the timings.
            // These contain counters and asset errors, never login form values.
            report["spell_fx"] = self.spell_fx.diagnostics();
            if let Some(path) = std::env::var_os("MENILLA_NATIVE_PROFILE_OUT").map(PathBuf::from) {
                if let Err(error) = (|| -> Result<()> {
                    super::worldview::guard_output_path(&path, &self.data)?;
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&path, serde_json::to_vec_pretty(&report)?)?;
                    Ok(())
                })() {
                    log::error!("write native frame profile: {error:#}");
                }
            }
            eprintln!("MENILLA_NATIVE_PROFILE {report}");
        }
        self.audio.stop_all();
        if let Err(error) = self.session.shutdown() {
            log::error!("{error:#}");
        }
    }
}

#[cfg(test)]
mod locomotion_tests;
#[cfg(test)]
mod tests;
