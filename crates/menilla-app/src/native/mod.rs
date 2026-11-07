//! Native Myth window and the same session/presentation loop used by captures.
mod camera;
mod cover;
mod objects;
mod quest_markers;

use crate::{
    client::{
        glue_scene::GlueSceneRenderer, ClientState, Environment, NativeSession,
        NativeSessionOptions, PolicyExit,
    },
    sound::ViewerAudio,
    AppExit, BuildId,
};
use anyhow::{bail, Context, Result};
use benilla_formats::{Chain, LoadingScreenCatalog, MapCatalog};
use benilla_protocol::SessionEvent;
use clap::Parser;
use menilla_world::{
    presentation::SourceGammaPresentation, ui::ClipboardRequest, ViewOptions, WorldView,
};
use myth::{assets::SceneHandle, prelude::*, renderer::graph::core::HookStage};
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
    #[arg(long, default_value = "1440x900")]
    size: String,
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
        let mut options = NativeSessionOptions::new(self.data()?, self.size()?);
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
}
static OPTIONS: OnceLock<Options> = OnceLock::new();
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
    OPTIONS
        .set(options)
        .map_err(|_| anyhow::anyhow!("client already running"))?;
    App::new()
        .with_title("menilla · Myth WoW client")
        .with_inner_size(size.0, size.1)
        .with_max_frame_delta(Duration::from_millis(250))
        .run::<NativeClient>()?;
    if let Some(error) = FAILURE.lock().unwrap().take() {
        bail!(error);
    }
    Ok(())
}

struct Client {
    session: NativeSession,
    glue: GlueSceneRenderer,
    audio: ViewerAudio,
    cover: cover::Cover,
    maps: MapCatalog,
    screens: LoadingScreenCatalog,
    empty_scene: SceneHandle,
    gamma: SourceGammaPresentation,
    world: Option<WorldView>,
    motion: Option<crate::client::BodyMotionWorld>,
    camera: camera::FollowCamera,
    picking: menilla_world::presentation::actors::picking::ClientPicking,
    quest_markers: menilla_world::presentation::actors::quest_markers::QuestMarkerRenderer,
    cursor: Option<[f32; 2]>,
    item_asks: std::collections::HashSet<u32>,
    destination: Option<(u32, [f32; 3], f32)>,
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
    unbound_departures: usize,
    was_focused: bool,
    virtual_elapsed: Duration,
}
impl Client {
    fn new(engine: &mut Engine, options: &Options) -> Result<Self> {
        let session = NativeSession::connect(options.session()?)?;
        Self::with_session(engine, options, session)
    }
    fn with_session(
        engine: &mut Engine,
        options: &Options,
        session: NativeSession,
    ) -> Result<Self> {
        session
            .controller()
            .borrow_mut()
            .set_post_stream_settle(true);
        let mut chain = Chain::open(&options.data()?)?;
        let maps = benilla_formats::load_map_catalog(&mut chain)?;
        let screens = benilla_formats::load_loading_screens(&mut chain)?;
        let scene = engine.scene_manager.create_active();
        let camera = scene.add_camera(Camera::new_perspective(
            45.,
            options.size()?.0 as f32 / options.size()?.1 as f32,
            0.1,
        ));
        scene.active_camera = Some(camera);
        scene.background.set_mode(BackgroundMode::color(0., 0., 0.));
        let empty_scene = engine.scene_manager.active_handle().unwrap();
        let glue = GlueSceneRenderer::new(engine, Chain::open(&options.data()?)?, options.size()?)?;
        let cover = cover::Cover::new(&session.chain());
        Ok(Self {
            session,
            glue,
            audio: ViewerAudio::from_chain(chain)?,
            cover,
            maps,
            screens,
            empty_scene,
            gamma: Default::default(),
            world: None,
            motion: None,
            camera: Default::default(),
            picking: Default::default(),
            quest_markers: Default::default(),
            cursor: None,
            item_asks: Default::default(),
            destination: None,
            data: options.data()?,
            exit: false,
            frames: 0,
            errors: vec![],
            unbound_events: 0,
            unbound_arrivals: 0,
            unbound_motion: 0,
            unbound_names: 0,
            unbound_reputations: 0,
            unbound_group: 0,
            unbound_actions: 0,
            unbound_departures: 0,
            was_focused: false,
            virtual_elapsed: Duration::ZERO,
        })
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
        self.virtual_elapsed += Duration::from_secs_f32(dt);
        if let Some(world) = &mut self.world {
            // Packet-place creation/redress captures this same process clock.
            world.set_client_clock(self.virtual_elapsed.as_secs_f64())?;
        }
        // Two completed cover submissions precede this third source frame's
        // blocking entry load (EntryCover::COVER_PRESENT_FRAMES = 3).
        if self.cover.active && self.cover.presented >= 2 {
            self.session.entry_cover_presented();
        }
        self.session.set_interface_covered(self.cover.active);
        let controller = self.session.controller();
        let click_pointer_continuous = self.was_focused;
        let mouse = {
            let mut control = controller.borrow_mut();
            let (right, _) = control.primary_buttons();
            let both_rise = control.take_both_button_handoff();
            let enabled = focused && !self.cover.active && self.world.is_some();
            self.camera.sync_look(&control);
            let delta = if enabled
                && self.was_focused
                && control.is_looking()
                && control.camera_word_held()
            {
                engine.input.relative_mouse_delta()
            } else {
                Vec2::ZERO
            };
            let wheel = self
                .session
                .active_ui_mut()
                .map_or(0, |ui| ui.take_world_wheel());
            self.camera.rig.sync_cvars(&|key| self.session.cvar(key));
            if let Some(ui) = &mut self.session.world_ui {
                // Source releases inside UI run before the look session has
                // charged this frame; they read its raw requested travel.
                let travel = if focused {
                    self.camera
                        .rig
                        .click_travel(engine.input.relative_mouse_delta().to_array())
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
                    .rig
                    .apply_input(menilla_world::runtime::camera::CameraInput {
                        drag_pixels: delta.to_array(),
                        zoom_steps: wheel as f32,
                        reset: false,
                    });
            }
            if enabled && ((right && delta != Vec2::ZERO) || both_rise) {
                crate::client::control::MouseHandoff {
                    facing: Some(self.camera.rig.facing_yaw()),
                    pitch: Some(self.camera.rig.movement_pitch()),
                }
            } else {
                Default::default()
            }
        };
        self.was_focused = focused;
        let frame = self.session.pump_with_ui_frame(
            ui_frame.elapsed,
            dt,
            real_delta,
            ui_frame,
            &mut objects::Presentation {
                engine,
                world: &mut self.world,
                motion: self.motion.as_ref(),
                errors: &mut self.errors,
                controller,
                clock: crate::client::control::ControlClock {
                    now_secs: self.virtual_elapsed.as_secs_f32(),
                    delta: Duration::from_secs_f32(dt),
                },
                mouse,
                empty_scene: self.empty_scene,
                loading: false,
            },
        )?;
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
                .charge_click_travel(self.camera.rig.click_travel(click_motion.to_array()));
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
        for action in frame.actions {
            use crate::client::{control::ControlEffect, HostAction};
            match action {
                HostAction::SoundCue(cue) => {
                    self.audio
                        .play_request(benilla_ui::script::SoundRequest::KitName(cue.into()))?;
                }
                HostAction::MessageSound(row) if row.type_tag == 0x44 => {
                    if let Some(cue) = row.sound {
                        self.audio
                            .play_request(benilla_ui::script::SoundRequest::KitName(cue.into()))?;
                    }
                }
                HostAction::Control(ControlEffect::CameraTurn { delta }) => {
                    self.camera.rig.turn_yaw(delta)
                }
                HostAction::Control(ControlEffect::CameraSeat { facing, pitch }) => {
                    self.camera.rig.seat_source_angles(facing, pitch)
                }
                HostAction::Control(ControlEffect::WorldFocus { position, .. }) => {
                    if let Some(world) = &mut self.world {
                        world.set_client_focus(position)?;
                    }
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
                SessionEvent::Connected { .. } => {
                    let map = self.session.selected_character().map(|c| c.map);
                    self.cover
                        .raise(&self.session.chain(), &self.maps, &self.screens, map);
                    if let Some(ui) = self.session.active_ui_mut() {
                        ui.suspend_input();
                    }
                }
                SessionEvent::TransferPending { map_id, .. } => {
                    self.cover.raise(
                        &self.session.chain(),
                        &self.maps,
                        &self.screens,
                        Some(*map_id),
                    );
                    if let Some(ui) = self.session.active_ui_mut() {
                        ui.suspend_input();
                    }
                }
                SessionEvent::TransferAborted { .. } => {
                    // The old resident world may release the cover again; no
                    // objects or FrameXML VM were torn down by the announcement.
                    self.cover.snapped = true;
                }
                SessionEvent::Teleport { guid, .. }
                    if self.session.objects().mover() == Some(*guid) =>
                {
                    self.cover.snapped = true;
                }
                SessionEvent::Disconnected { .. }
                | SessionEvent::LoggedOut
                | SessionEvent::CharacterLoginFailed { .. } => {
                    self.destination = None;
                    self.motion = None;
                    self.camera = Default::default();
                    self.item_asks.clear();
                    self.cover.dismiss();
                    self.clear_quest_markers(engine);
                    if let Some(world) = self.world.take() {
                        world.unload(engine);
                    }
                    engine.scene_manager.set_active(self.empty_scene);
                }
                _ => {}
            }
        }
        for destination in frame.world_loads {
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
            if destination.transport_entry.is_some() {
                bail!("cross-map transport needs its retained source timetable/deck owner");
            }
            self.camera
                .rig
                .seat_source_angles(destination.orientation, None);
            self.destination = Some((
                destination.map_id,
                destination.position,
                destination.orientation,
            ));
            self.cover.snapped = true;
        }
        if self.session.state == ClientState::InWorld && self.cover.presented >= 2 {
            if let Some((map, position, _orientation)) = self.destination.take() {
                self.clear_quest_markers(engine);
                if let Some(world) = self.world.take() {
                    world.unload(engine);
                }
                let directory = self
                    .maps
                    .directory(map)
                    .context("server map absent from Map.dbc")?;
                let mut world = WorldView::load_client_at(
                    engine,
                    ViewOptions {
                        data: self.data.clone(),
                        map: directory.into(),
                        anchor_wow: position,
                        ..Default::default()
                    },
                    self.virtual_elapsed.as_secs_f64(),
                )?;
                {
                    let objects = self.session.objects();
                    let mut listed: Vec<_> = objects.objects().collect();
                    listed.sort_by_key(|(_, object)| object.listed);
                    for (guid, object) in listed {
                        objects::publish(
                            &mut world,
                            engine,
                            guid,
                            object,
                            menilla_world::presentation::actors::ActorChange::Create,
                        )?;
                    }
                }
                self.world = Some(world);
                self.motion = None;
                self.camera.world_loaded();
            }
        }
        if let Some(world) = &mut self.world {
            let objects = self.session.objects();
            if let Some(body) = objects
                .mover()
                .or(objects.active_player())
                .and_then(|guid| objects.object(guid))
                .and_then(|r| r.pose())
            {
                world.set_client_focus(body.position)?;
            }
            drop(objects);
            let actor_guids: Vec<_> = self
                .session
                .objects()
                .objects()
                .map(|(guid, _)| guid)
                .collect();
            let mut combat_frames: std::collections::HashMap<_, _> = actor_guids
                .into_iter()
                .filter_map(|g| self.session.actor_combat_frame(g).map(|frame| (g, frame)))
                .collect();
            let objects = self.session.objects();
            let mut actors: Vec<_> = objects.objects().collect();
            actors.sort_by_key(|(_, object)| object.listed);
            for (guid, object) in actors {
                if let Some(input) = objects::input(guid, object) {
                    world.update_client_actor_pose(engine, input)?;
                    let moving = object.animation_motion();
                    world.animate_client_actor_combat(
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
                        },
                        combat_frames.remove(&guid).unwrap_or_default(),
                    )?;
                }
            }
            drop(objects);
            let revision = world.client_collision_revision();
            if self
                .motion
                .as_ref()
                .is_none_or(|motion| motion.revision() != revision)
            {
                let geometry = std::sync::Arc::new(world.client_collision_geometry(engine)?);
                let ground = world
                    .client_ground_query()
                    .context("resident world has no source ground query")?;
                self.motion = Some(crate::client::BodyMotionWorld::new(
                    geometry,
                    ground,
                    self.session.catalogs.clone(),
                    revision,
                )?);
                if let Some(ui) = &mut self.session.world_ui {
                    let origin = world.origin_wow();
                    ui.minimap_directory = world.map_directory().to_owned();
                    ui.map_origin = [origin[0], origin[1]];
                    ui.minimap_tiles.clear();
                    ui.set_minimap_environment(world.environment_source(), origin)?;
                }
            }
            if let Some(motion) = &self.motion {
                self.camera.update(
                    engine,
                    world,
                    &self.session,
                    motion,
                    dt,
                    focused && !self.cover.active,
                )?;
            }
            // All room/light/liquid/FFX decisions read this frame's source eye.
            // Streaming may advance the geometry revision here; it is consumed
            // at the next frame's camera seat, without advancing clocks twice.
            world.update_at(engine, dt, ui_frame.elapsed.as_secs_f64())?;
            if let Some(ui) = &mut self.session.world_ui {
                crate::client::world_input::dispatch(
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
                );
            }
            self.session.controller().borrow_mut().settle_after_stream(
                &self.session.objects(),
                self.virtual_elapsed.as_secs_f32(),
                objects::load_facts(world),
                &self.session.io.commands,
            );
            let (eye, rotation) = world.camera_pose();
            self.audio.set_listener(eye.to_array(), rotation.to_array());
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
                if let (Some(ui), Some(ground)) = (
                    &mut self.session.world_ui,
                    world.client_ground_height(pose.position),
                ) {
                    ui.set_minimap_view([local.x, local.z], pose.orientation, local, ground);
                }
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
        }
        self.update_quest_markers(engine)?;
        let script = self.session.glue.as_ref().map(|u| &u.script);
        let standing = script
            .and_then(|s| s.glue_standing_guid())
            .and_then(|guid| self.session.manager.get().roster_character(guid).cloned());
        self.glue.update(engine, script, standing.as_ref(), dt)?;
        if let Some(ui) = self.session.active_ui_mut() {
            self.audio.sync_source_cvars(&ui.script, focused);
            for request in ui.take_sounds() {
                self.audio.play_request(request)?;
            }
            for request in ui.take_music() {
                self.audio.music_request(request)?;
            }
        }
        self.audio.update(dt);
        Ok(())
    }
    fn render(&mut self, engine: &mut Engine) -> Result<()> {
        if let Some(world) = &mut self.world {
            let guids: Vec<_> = self.session.objects().objects().map(|(g, _)| g).collect();
            for guid in guids {
                for event in world.drain_client_actor_combat_events(guid) {
                    self.session.actor_combat_marker(guid, &event);
                }
            }
        }
        self.session.collect_combat_presentation();
        self.glue.render(engine)?;
        if let Some(ui) = &mut self.session.glue {
            ui.set_glue_scene_view(self.glue.texture_view());
        }
        let widescreen = self
            .session
            .cvar("widescreen")
            .is_none_or(|v| benilla_ui::script::record_float(&v) != 0.);
        if self.cover.active {
            self.cover.prepare(engine.size(), widescreen);
        }
        if !self.cover.active {
            if let Some(ui) = self.session.active_ui_mut() {
                ui.prepare_render(engine);
            }
        }
        let mut composed = false;
        let cover = &mut self.cover;
        let ui = self.session.active_ui_mut();
        if let Some(world) = &mut self.world {
            world.prepare_render(engine)?;
            if let Some((composer, gamma)) = world.compose(engine) {
                composed = true;
                composer
                    .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                        if cover.active {
                            cover.render.wire(graph, bb, gamma.get())
                        } else if let Some(ui) = ui {
                            ui.wire(graph, bb, gamma.get())
                        } else {
                            bb
                        }
                    })
                    .render();
            }
        } else if let Some(composer) = self.gamma.compose(engine) {
            composed = true;
            composer
                .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                    if cover.active {
                        cover.render.wire(graph, bb, None)
                    } else if let Some(ui) = ui {
                        ui.wire(graph, bb, None)
                    } else {
                        bb
                    }
                })
                .render();
        }
        if composed
            && engine
                .renderer
                .latest_rdg_diagnostics()
                .is_some_and(|d| d.queue_submitted())
        {
            self.frames += 1;
            if self.cover.active {
                self.cover.presented += 1;
                let ready = self.cover.snapped
                    && self.session.arrived()
                    && !self.session.controller().borrow().settling()
                    && self.world.as_ref().is_some_and(|w| w.client_presentable());
                self.cover.ready_frames = if ready {
                    self.cover.ready_frames + 1
                } else {
                    0
                };
                if ready {
                    self.cover.displayed = 1.;
                }
                if self.cover.ready_frames >= 3 {
                    self.cover.dismiss();
                }
            }
        }
        if self.session.state == ClientState::InWorld {
            self.session.record_world_frame();
        }
        Ok(())
    }
    fn audit(&self) -> serde_json::Value {
        serde_json::json!({"frames":self.frames,"state":format!("{:?}",self.session.state),"cover":self.cover.active,
            "glue":self.glue.diagnostics(),"ui":self.session.glue.as_ref().or(self.session.world_ui.as_ref()).map(|u|u.diagnostics()),
            "world":self.world.as_ref().map(|w|w.client_progress()),"camera":self.world.as_ref().map(|_|self.camera.rig.stats()),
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
    exit: bool,
}
impl NativeClient {
    fn fail(&mut self, error: anyhow::Error) {
        let message = format!("{error:#}");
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
        if OPTIONS.get().is_some_and(|o| o.fullscreen) {
            native(window).set_fullscreen(Some(winit::window::Fullscreen::Borderless(
                native(window).current_monitor(),
            )));
        }
    }
    fn init(engine: &mut Engine, _window: &dyn Window) -> Self {
        let mut app = Self {
            client: None,
            started: Instant::now(),
            last: Instant::now(),
            clipboard: arboard::Clipboard::new().ok(),
            cursor: None,
            cursor_stash: None,
            cursor_grabbed: false,
            exit: false,
        };
        match Client::new(engine, OPTIONS.get().unwrap()) {
            Ok(c) => app.client = Some(c),
            Err(e) => app.fail(e),
        };
        app
    }
    fn on_event(&mut self, engine: &mut Engine, window: &dyn Window, event: &dyn Any) -> bool {
        let Some(event) = event.downcast_ref::<winit::event::WindowEvent>() else {
            return false;
        };
        let Some(client) = &mut self.client else {
            return false;
        };
        if let winit::event::WindowEvent::CursorMoved { position, .. } = event {
            if !self.cursor_grabbed {
                self.cursor = Some(*position);
                client.cursor = Some([position.x as f32, position.y as f32]);
            }
        }
        if let winit::event::WindowEvent::Resized(size) = event {
            if size.width > 0 && size.height > 0 {
                client.session.resize((size.width, size.height));
                client.glue.resize((size.width, size.height));
            }
        }
        if matches!(event, winit::event::WindowEvent::CloseRequested) {
            let result = client.session.shutdown();
            client.audio.stop_all();
            self.exit = true;
            if let Err(error) = result {
                self.fail(error);
            }
            return true;
        }
        if client.cover.active {
            return true;
        }
        if let (Some(world), Some(ui)) = (&client.world, &mut client.session.world_ui) {
            let size = engine.size();
            let cursor = self.cursor.map(|p| [p.x as f32, p.y as f32]);
            let travel = if native(window).has_focus() {
                client
                    .camera
                    .rig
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
            return ui.on_event_with(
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
                    )
                },
            );
        }
        client
            .session
            .on_event(event, f64::from(window.scale_factor()))
    }
    fn update(&mut self, engine: &mut Engine, window: &dyn Window, frame: &FrameState) {
        let now = Instant::now();
        let real_delta = now.duration_since(self.last);
        self.last = now;
        let Some(client) = &mut self.client else {
            return;
        };
        let focused = native(window).has_focus();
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
                native(window).set_cursor_visible(false);
            } else {
                let _ = native(window).set_cursor_grab(CursorGrabMode::None);
                native(window).set_cursor_visible(true);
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
    fn render(&mut self, engine: &mut Engine, _window: &dyn Window) {
        if let Some(c) = &mut self.client {
            if let Err(e) = c.render(engine) {
                self.fail(e);
            }
        }
    }
    fn should_exit(&self) -> bool {
        self.exit || self.client.as_ref().is_some_and(|c| c.exit)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.audio.stop_all();
        if let Err(error) = self.session.shutdown() {
            log::error!("{error:#}");
        }
    }
}

#[cfg(test)]
mod tests;
