//! Standalone composition: the same WorldView can be embedded by a game, without a game here.
use std::{
    any::Any,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

use anyhow::{bail, Context, Result};
use benilla_formats::Chain;
use clap::Parser;
use menilla_world::{FlyInput, ViewOptions, WorldView};
use myth::resources::input::{Key, MouseButton};
use myth::{
    egui::{egui, UiPass, UiPassNode},
    prelude::*,
    renderer::graph::core::{GraphBlackboard, HookStage},
};

use super::profiling::FrameProfile;
use super::ui::preview::{ActorPreview, PreviewContext, PreviewKind};
use super::{
    sound::ViewerAudio,
    ui::{ViewerUi, ViewerWorld},
    AppExit, BuildId,
};

#[derive(Clone, Parser)]
#[command(
    name = "menilla-worldview",
    about = "WoW MPQ world viewer using Myth Engine; no game or server required"
)]
struct Options {
    /// User-owned WoW Data directory or a single MPQ; always opened read-only.
    #[arg(long)]
    data: Option<PathBuf>,
    #[arg(long, default_value = "Azeroth")]
    map: String,
    /// Raw WoW coordinates x,y,z in yards.
    #[arg(long, allow_hyphen_values = true)]
    at: Option<String>,
    /// Optional exact camera eye in WoW x,y,z (independent of the actor anchor).
    #[arg(long, allow_hyphen_values = true)]
    eye: Option<String>,
    /// Render-camera yaw,pitch in degrees, used with --eye.
    #[arg(long, default_value = "0,-28.64789", allow_hyphen_values = true)]
    look: String,
    #[arg(long, default_value_t = 720)]
    minute: u32,
    /// Original weather wire kind,grade[,smooth]; semicolon timeline with @seconds.
    #[arg(long)]
    weather: Option<String>,
    #[arg(long)]
    hide_ui: bool,
    /// Borderless fullscreen on the current monitor.
    #[arg(long)]
    fullscreen: bool,
    /// Disable presentation synchronization for an uncapped performance measurement.
    #[arg(long)]
    no_vsync: bool,
    /// Explicitly inject a short forward/back camera path into the ordinary fly controller.
    #[arg(long)]
    profile_motion: bool,
    /// Explicitly exercise existing stock character/autocast/cooldown widgets via injected Lua.
    #[arg(long)]
    ui_probe: bool,
    /// UI-only preview identity from ChrClasses.dbc, independent of model appearance/gameplay.
    #[arg(long, default_value_t = 1)]
    preview_class: u32,
    #[arg(long, default_value_t = 0)]
    radius: u32,
    /// Optional raw M2 path; overrides the display ID.
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    display: Option<u32>,
    #[arg(long, default_value_t = 0)]
    animation: usize,
    #[arg(long, default_value = "1440x900")]
    size: String,
    /// Render the unified world and stock WoW UI without a window, plus JSON audit.
    #[arg(long)]
    capture: Option<PathBuf>,
    #[arg(long, default_value_t = 1.0)]
    seconds: f32,
    /// Quit the native viewer after this many seconds; zero leaves it interactive.
    #[arg(long, default_value_t = 0.0)]
    check: f32,
    /// Read/decode/publish actual MPQ assets without opening a window or GPU.
    #[arg(long)]
    verify_assets: Option<PathBuf>,
    /// MPQ sound path for explicit preview; no sound plays automatically.
    #[arg(long)]
    sound: Option<String>,
    /// Use the offline mixer for unattended verification.
    #[arg(long)]
    silent: bool,
}

impl Options {
    fn dimensions(&self) -> Result<(u32, u32)> {
        let (w, h) = self
            .size
            .split_once('x')
            .context("--size must be WIDTHxHEIGHT")?;
        let dimensions = (w.parse::<u32>()?, h.parse::<u32>()?);
        if dimensions.0 < 64 || dimensions.1 < 64 || dimensions.0 > 8192 || dimensions.1 > 8192 {
            bail!("--size must be between 64x64 and 8192x8192");
        }
        Ok(dimensions)
    }

    fn view_options(&self) -> Result<ViewOptions> {
        let mut options = ViewOptions {
            data: self
                .data
                .clone()
                .or_else(benilla_formats::wow_data)
                .context("No WoW data. Pass --data YOUR_WOW_DATA_DIRECTORY or set WOW_DATA.")?,
            map: self.map.clone(),
            tile_radius: self.radius,
            minute: self.minute,
            ..Default::default()
        };
        if self.minute >= 1440 {
            bail!("--minute must be 0..1439");
        }
        if self.radius > 2 {
            bail!("--radius is limited to 0..2 tiles for an interactive viewer");
        }
        if let Some(at) = &self.at {
            let values = at
                .split(',')
                .map(str::trim)
                .map(str::parse::<f32>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if values.len() != 3 || values.iter().any(|v| !v.is_finite()) {
                bail!("--at must contain three finite coordinates x,y,z");
            }
            options.anchor_wow = [values[0], values[1], values[2]];
        }
        if let Some(model) = &self.model {
            options.model = Some(model.clone());
            options.display_id = None;
        }
        if let Some(display) = self.display {
            options.display_id = Some(display);
            options.model = None;
        }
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
        Ok(options) => options,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return if code == 0 {
                AppExit::SUCCESS
            } else {
                AppExit::FAILURE
            };
        }
    };
    match execute(options, build) {
        Ok(()) => AppExit::SUCCESS,
        Err(error) => {
            eprintln!("menilla-worldview: {error:#}");
            AppExit::FAILURE
        }
    }
}

fn execute(options: Options, build: BuildId) -> Result<()> {
    if !options.seconds.is_finite()
        || !(0.0..=60.0).contains(&options.seconds)
        || !options.check.is_finite()
        || !(0.0..=600.0).contains(&options.check)
    {
        bail!("--seconds must be 0..60, and --check must be 0..600");
    }
    if let Some(weather) = &options.weather {
        std::env::set_var("WOW_WEATHER", weather);
    }
    let view_options = options.view_options()?;
    for output in options.capture.iter().chain(options.verify_assets.iter()) {
        guard_output_path(output, &view_options.data)?;
    }
    let (width, height) = options.dimensions()?;
    if options.silent
        || options.capture.is_some()
        || options.verify_assets.is_some()
        || options.check > 0.0
    {
        std::env::set_var("WOW_NOSOUND", "1");
    }
    println!(
        "menilla {} {} · Myth backend · shared benilla source {} (kernel revisions per provenance)",
        build.version,
        build.short,
        &menilla_assets::upstream_revision()[..8]
    );
    println!(
        "read-only data: {} · map: {} · no gameplay",
        view_options.data.display(),
        view_options.map
    );
    if options.capture.is_some() || options.verify_assets.is_some() {
        let mut engine = Engine::default();
        if options.capture.is_some() {
            pollster::block_on(engine.init_headless(width, height, None))?;
        }
        let mut world = WorldView::load(&mut engine, view_options)?;
        configure_camera(&options, &mut world, &mut engine)?;
        if options.animation != 0 {
            world.set_animation(&mut engine, options.animation)?;
        }
        let mut audio = ViewerAudio::open(&options.view_options()?.data)?;
        let initial = world.audit(&engine);
        let steps = (options.seconds * 60.0).ceil() as usize;
        for _ in 0..steps {
            world.update(&mut engine, 1.0 / 60.0)?;
            engine.update(1.0 / 60.0);
            let (eye, rotation) = world.camera_pose();
            audio.set_listener(eye.to_array(), rotation.to_array());
            audio.model_events(
                world.take_model_events(),
                &world.model_effect_owners(),
                1. / 60.,
            )?;
            audio.update(1. / 60.);
        }
        let preview_unit = preview_unit(&mut world, &options)?;
        let chain = Arc::new(Chain::open(&options.view_options()?.data)?);
        let mut wow_ui = ViewerUi::new_with_world(
            chain.clone(),
            width as f32,
            height as f32,
            viewer_world(&world, &preview_unit),
        )?;
        wow_ui.set_minimap_environment(world.environment_source(), world.origin_wow())?;
        if let Some(ground) = world.ground_at_camera() {
            wow_ui.set_minimap_feet(world.camera_pose().0, ground);
        }
        if options.ui_probe {
            wow_ui.probe_models()?;
        }
        wow_ui.set_visible(!options.hide_ui);
        wow_ui.tick(options.seconds);
        audio.sync_source_cvars(&wow_ui.script, true);

        if let Some(path) = &options.sound {
            audio.play_file(path)?;
        }
        audio.update(0.1);
        let mut previews = if options.capture.is_some() {
            Some(ViewerPreviews::load(&engine, &world, &chain, &mut wow_ui)?)
        } else {
            None
        };
        let mut audit = serde_json::json!({
            "baseline": "03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3",
            "baseline_scope": "initial adapted Myth kernels; individual mechanism updates retain their own provenance",
            "shared_source_revision": menilla_assets::upstream_revision(),
            "backend": "Myth", "game_attached": false,"preview_identity_fixture":{"class_id":options.preview_class,"class":preview_unit.class,"race":preview_unit.race,"level":preview_unit.level,"source":"standalone UI preview; no account/combat rules"},
            "initial": initial, "world": world.audit(&engine),
            "simulated_seconds": steps as f64 / 60.0,
            "ui_quads": wow_ui.extract().len(),
            "audio": format!("{:?}", audio.stats()),
            "audio_output": format!("{:?}", audio.status()),
            "ui_errors": wow_ui.errors(),
            "capture_includes_ui": true,
            "ui":wow_ui.diagnostics()
        });
        if let Some(path) = &options.capture {
            if let Some(scene) = engine.scene_manager.active_scene_mut() {
                scene.edit_main_camera_bundle(|_, camera| {
                    camera.set_aspect(width as f32 / height as f32)
                });
            }
            for _ in 0..if options.ui_probe { 45 } else { 5 } {
                engine.update(0.0);
                world.prepare_render(&mut engine)?;
                if let Some(previews) = &mut previews {
                    previews.render(&engine, &world, &mut wow_ui, 1. / 60.)?;
                }
                wow_ui.tick(1. / 60.);
                wow_ui.prepare_render(&engine);
                let (composer, gamma) = world
                    .compose(&mut engine)
                    .context("Myth did not compose the unified world")?;
                let wow_ui = &mut wow_ui;
                composer
                    .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                        wow_ui.wire(graph, bb, gamma.get())
                    })
                    .render();
            }
            ensure_parent(path)?;
            image::save_buffer(
                path,
                &engine.readback_pixels()?,
                width,
                height,
                image::ColorType::Rgba8,
            )?;
            audit["world"] = world.audit(&engine);
            audit["ui"] = wow_ui.diagnostics();
            audit["ui_errors"] = serde_json::to_value(wow_ui.errors())?;
            audit["previews"] = previews.as_ref().map(|p| p.audit()).unwrap_or_default();
            write_json(&path.with_extension("json"), &audit)?;
            println!("WORLDVIEW_CAPTURE {}", path.display());
        }
        if let Some(path) = &options.verify_assets {
            write_json(path, &audit)?;
        }
        println!("WORLDVIEW_CHECK {}", audit);
        if !world.stats().load_errors.is_empty() || !wow_ui.errors().is_empty() {
            bail!("worldview asset check encountered errors; see the written audit");
        }
        return Ok(());
    }
    let settings = myth::renderer::RendererSettings {
        vsync: !options.no_vsync,
        ..Default::default()
    };
    OPTIONS
        .set(options)
        .map_err(|_| anyhow::anyhow!("Viewer is already running"))?;
    App::new()
        .with_settings(settings)
        .with_title("menilla · Myth WoW world viewer")
        .with_inner_size(width, height)
        .run::<Viewer>()?;
    if let Some(error) = FAILURE.lock().unwrap().take() {
        bail!(error);
    }
    Ok(())
}

fn ensure_parent(path: &std::path::Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Resolve the existing parent before creating output, so a junction cannot send
/// a report or screenshot back into the read-only installation.
pub(crate) fn guard_output_path(path: &std::path::Path, data: &std::path::Path) -> Result<()> {
    let source = std::fs::canonicalize(if data.is_dir() {
        data
    } else {
        data.parent().context("MPQ has no parent")?
    })?;
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut parent = absolute.as_path();
    let mut suffix = Vec::new();
    while !parent.exists() {
        suffix.push(
            parent
                .file_name()
                .context("output has no filename")?
                .to_owned(),
        );
        parent = parent.parent().context("output has no existing parent")?;
    }
    let mut resolved = std::fs::canonicalize(parent)?;
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    let source = source.to_string_lossy().to_ascii_lowercase();
    let output = resolved.to_string_lossy().to_ascii_lowercase();
    if output == source || output.starts_with(&(source + std::path::MAIN_SEPARATOR_STR)) {
        bail!(
            "Output {} is inside the read-only WoW source; select an output path outside it",
            path.display()
        );
    }
    Ok(())
}
fn write_json(path: &std::path::Path, value: &serde_json::Value) -> Result<()> {
    ensure_parent(path)?;
    std::fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

fn native(window: &dyn Window) -> &winit::window::Window {
    window.as_any().downcast_ref().expect("winit window")
}

struct Viewer {
    world: Option<WorldView>,
    wow_ui: Option<ViewerUi>,
    audio: Option<ViewerAudio>,
    previews: Option<ViewerPreviews>,
    render_dt: f32,
    last_real: f64,
    rendered_frames: u64,
    profile: FrameProfile,
    engine_update_started: Option<Instant>,
    last_frame_started: Option<Instant>,
    clipboard: Option<arboard::Clipboard>,
    minimap_residency: Option<(u32, u32)>,
    preview_unit: benilla_ui::script::UnitState,
    ui: UiPass,
    exit: bool,
    shortcuts: u8,
    started: Instant,
    paused: bool,
    show_ui: bool,
    error: Option<String>,
}

impl AppHandler for Viewer {
    fn on_window_created(window: &dyn Window) {
        if OPTIONS.get().is_some_and(|options| options.fullscreen) {
            let window = native(window);
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(
                window.current_monitor(),
            )));
        }
    }
    fn init(engine: &mut Engine, window: &dyn Window) -> Self {
        let gpu = engine.renderer.wgpu_ctx().expect("Myth GPU");
        let mut ui = UiPass::new(&gpu.device, gpu.surface_view_format, native(window));
        let (w, h) = engine.size();
        ui.resize(w, h, window.scale_factor());
        let loaded = (|| -> Result<_> {
            let options = OPTIONS.get().unwrap();
            let view_options = options.view_options()?;
            let chain = Arc::new(Chain::open(&view_options.data)?);
            let mut world = WorldView::load(engine, view_options)?;
            configure_camera(options, &mut world, engine)?;
            if options.animation != 0 {
                world.set_animation(engine, options.animation)?;
            }
            let preview_unit = preview_unit(&mut world, options)?;
            let mut wow_ui = ViewerUi::new_with_world(
                chain.clone(),
                w as f32,
                h as f32,
                viewer_world(&world, &preview_unit),
            )?;
            wow_ui.set_minimap_environment(world.environment_source(), world.origin_wow())?;
            if options.ui_probe {
                wow_ui.probe_models()?;
            }
            let mut audio = ViewerAudio::open(&options.view_options()?.data)?;
            audio.sync_source_cvars(&wow_ui.script, native(window).has_focus());
            if let Some(path) = &options.sound {
                audio.play_file(path)?;
            }
            let previews = ViewerPreviews::load(engine, &world, &chain, &mut wow_ui)?;
            Ok((world, wow_ui, audio, previews, preview_unit))
        })();
        let profile = FrameProfile::default();
        match loaded {
            Ok((world, wow_ui, audio, previews, preview_unit)) => Self {
                world: Some(world),
                wow_ui: Some(wow_ui),
                audio: Some(audio),
                previews: Some(previews),
                render_dt: 0.,
                last_real: 0.,
                rendered_frames: 0,
                profile,
                engine_update_started: None,
                last_frame_started: None,
                clipboard: arboard::Clipboard::new().ok(),
                minimap_residency: None,
                preview_unit,
                ui,
                exit: false,
                shortcuts: 0,
                started: Instant::now(),
                paused: false,
                show_ui: !OPTIONS.get().unwrap().hide_ui,
                error: None,
            },
            Err(error) => {
                let error = format!("{error:#}");
                eprintln!("menilla-worldview: {error}");
                *FAILURE.lock().unwrap() = Some(error.clone());
                Self {
                    world: None,
                    wow_ui: None,
                    audio: None,
                    previews: None,
                    render_dt: 0.,
                    last_real: 0.,
                    rendered_frames: 0,
                    profile,
                    engine_update_started: None,
                    last_frame_started: None,
                    clipboard: None,
                    minimap_residency: None,
                    preview_unit: Default::default(),
                    ui,
                    exit: true,
                    shortcuts: 0,
                    started: Instant::now(),
                    paused: false,
                    show_ui: !OPTIONS.get().unwrap().hide_ui,
                    error: Some(error),
                }
            }
        }
    }

    fn on_event(&mut self, engine: &mut Engine, window: &dyn Window, event: &dyn Any) -> bool {
        let Some(event) = event.downcast_ref::<winit::event::WindowEvent>() else {
            return false;
        };
        // Free-view controls reserve their keys except while a stock EditBox
        // owns focus; ordinary stock panel bindings still use the source VM.
        if !self
            .wow_ui
            .as_ref()
            .is_some_and(|ui| ui.focused_editbox().is_some())
        {
            if let winit::event::WindowEvent::KeyboardInput { event, .. } = event {
                use winit::keyboard::{KeyCode, PhysicalKey};
                if let PhysicalKey::Code(code) = event.physical_key {
                    let pressed =
                        event.state == winit::event::ElementState::Pressed && !event.repeat;
                    match code {
                        KeyCode::F1 => {
                            if pressed {
                                self.show_ui = !self.show_ui;
                            }
                            return true;
                        }
                        KeyCode::Home | KeyCode::Tab | KeyCode::Space => {
                            if pressed {
                                self.shortcuts |= match code {
                                    KeyCode::Home => 1,
                                    KeyCode::Tab => 2,
                                    _ => 4,
                                };
                            }
                            return true;
                        }
                        KeyCode::KeyW
                        | KeyCode::KeyS
                        | KeyCode::KeyA
                        | KeyCode::KeyD
                        | KeyCode::KeyQ
                        | KeyCode::KeyE
                        | KeyCode::ShiftLeft
                        | KeyCode::ShiftRight => return false,
                        _ => {}
                    }
                }
            }
        }
        if let Some(ui) = &mut self.wow_ui {
            ui.set_visible(self.show_ui);
            if ui.on_event(event, f64::from(window.scale_factor())) {
                return true;
            }
        }
        if let winit::event::WindowEvent::KeyboardInput { event, .. } = event {
            use winit::keyboard::{KeyCode, PhysicalKey};
            if let PhysicalKey::Code(code) = event.physical_key {
                let pressed = event.state == winit::event::ElementState::Pressed && !event.repeat;
                match code {
                    KeyCode::Escape => {
                        if pressed {
                            self.exit = true;
                        }
                        return true;
                    }
                    KeyCode::F1 => {
                        if pressed {
                            self.show_ui = !self.show_ui;
                        }
                        return true;
                    }
                    KeyCode::Home | KeyCode::Tab | KeyCode::Space => {
                        if pressed {
                            self.shortcuts |= match code {
                                KeyCode::Home => 1,
                                KeyCode::Tab => 2,
                                _ => 4,
                            };
                        }
                        return true;
                    }
                    // This viewer has no text editor. Camera bindings remain active
                    // when an action button has egui's keyboard-navigation focus.
                    KeyCode::KeyW
                    | KeyCode::KeyS
                    | KeyCode::KeyA
                    | KeyCode::KeyD
                    | KeyCode::KeyQ
                    | KeyCode::KeyE
                    | KeyCode::ShiftLeft
                    | KeyCode::ShiftRight => return false,
                    _ => {}
                }
            }
        }
        if let winit::event::WindowEvent::Resized(size) = event {
            let (w, h) = (size.width.max(1), size.height.max(1));
            self.ui.resize(w, h, window.scale_factor());
            if let Some(wow_ui) = &mut self.wow_ui {
                wow_ui.resize(w, h);
            }
            if let Some(scene) = engine.scene_manager.active_scene_mut() {
                scene.edit_main_camera_bundle(|_, camera| {
                    camera.set_aspect(w as f32 / h.max(1) as f32)
                });
            }
        }
        self.ui.handle_input(native(window), event)
    }

    fn update(&mut self, engine: &mut Engine, window: &dyn Window, frame: &FrameState) {
        if self.exit {
            return;
        }
        let update_started = Instant::now();
        if let Some(previous) = self.last_frame_started.replace(update_started) {
            self.profile
                .record("frame_interval", update_started.duration_since(previous));
        }
        let real_now = self.started.elapsed().as_secs_f64();
        let real_dt = (real_now - self.last_real).max(0.) as f32;
        self.last_real = real_now;
        self.render_dt = real_dt;
        let options = OPTIONS.get().unwrap();
        if engine.input.get_key_down(Key::Escape) {
            self.exit = true;
        }
        if engine.input.get_key_down(Key::F1) {
            self.show_ui = !self.show_ui;
        }
        let world = self.world.as_mut().unwrap();
        if options.profile_motion {
            world.fly(
                engine,
                FlyInput {
                    forward: if (real_now % 2.) < 1. { 1. } else { -1. },
                    ..Default::default()
                },
                frame.dt * 0.05,
            );
        }
        let shortcuts = std::mem::take(&mut self.shortcuts);
        let mut reset = shortcuts & 1 != 0;
        let mut next = shortcuts & 2 != 0;
        let mut sound = false;
        let mut stop = false;
        let mut pause = shortcuts & 4 != 0;
        let wants_pointer = self.ui.context().egui_wants_pointer_input()
            || (self.show_ui
                && self
                    .wow_ui
                    .as_ref()
                    .is_some_and(|ui| ui.hit_test(engine.input.mouse_position().to_array())));
        let source_wheel = self.wow_ui.as_mut().map_or(0, ViewerUi::take_world_wheel);
        if !self
            .wow_ui
            .as_ref()
            .is_some_and(|ui| ui.focused_editbox().is_some())
        {
            let axis = |positive, negative| {
                (engine.input.get_key(positive) as i32 - engine.input.get_key(negative) as i32)
                    as f32
            };
            let fly_input = FlyInput {
                look_delta: engine.input.mouse_delta(),
                looking: !wants_pointer && engine.input.get_mouse_button(MouseButton::Right),
                forward: axis(Key::W, Key::S),
                right: axis(Key::D, Key::A),
                vertical: axis(Key::E, Key::Q),
                boost: engine.input.get_key(Key::ShiftLeft),
                wheel: if wants_pointer {
                    0.0
                } else {
                    source_wheel as f32
                },
            };
            world.fly(engine, fly_input, frame.dt);
        }
        let input = self.ui.begin_frame(native(window));
        let (commands, output) = input.run(|root| {
            let mut intents = (false, false, false, false, false);
            if self.show_ui {
                egui::Window::new("menilla world viewer")
                    .default_pos(egui::pos2(1080.0, 36.0))
                    .default_open(false)
                    .default_width(300.0)
                    .show(root.ctx(), |ui| {
                        ui.label(format!("{} · Myth", options.map));
                        ui.label(format!("Camera WoW: {:.2?}", world.camera_wow()));
                        ui.label(format!(
                            "Frame: {:.1} ms ({:.1} FPS)",
                            real_dt * 1000.,
                            if real_dt > 0. { 1. / real_dt } else { 0. }
                        ));
                        ui.label(world.model_path());
                        ui.label(format!("Animation: {}", world.animation_name()));
                        let stats = world.stats();
                        ui.label(format!(
                            "{} terrain chunks · {} props · {} WMOs",
                            stats.terrain_chunks, stats.doodads, stats.wmos
                        ));
                        ui.label(format!(
                            "{} animations · {} character batches",
                            stats.actor_clips, stats.actor_drawable_batches
                        ));
                        ui.separator();
                        intents.0 = ui.button("Reset camera (Home)").clicked();
                        intents.1 = ui.button("Next animation (Tab)").clicked();
                        intents.2 = ui
                            .button(if self.paused {
                                "Resume animation (Space)"
                            } else {
                                "Pause animation (Space)"
                            })
                            .clicked();
                        intents.3 = ui.button("Preview MPQ sound").clicked();
                        intents.4 = ui.button("Stop audio").clicked();
                        ui.separator();
                        ui.label("WASD move · Q/E descend/ascend · Shift faster");
                        ui.label("Hold right mouse to look · wheel adjusts speed");
                        ui.label("F1 hide UI · close window to exit");
                        if let Some(error) = &self.error {
                            ui.colored_label(egui::Color32::LIGHT_RED, error);
                        }
                    });
            }
            intents
        });
        self.ui.end_frame(native(window), output);
        reset |= commands.0;
        next |= commands.1;
        pause |= commands.2;
        sound |= commands.3;
        stop |= commands.4;
        if reset {
            world.reset_camera(engine);
        }
        if next {
            world.next_animation(engine);
        }
        if let Some(wow_ui) = &mut self.wow_ui {
            pause |= wow_ui.take_toggle_pause();
        }
        if pause {
            self.paused = !self.paused;
            world.set_paused(engine, self.paused);
            if let Some(ui) = &mut self.wow_ui {
                let _ = ui.set_status(if self.paused {
                    "Animation paused"
                } else {
                    "Animation running"
                });
            }
        }
        let stage = Instant::now();
        if let Some(ui) = &self.wow_ui {
            world.set_source_environment_config(ui.source_environment_config());
        }
        if let Err(error) = world.update_at(engine, frame.dt, real_now) {
            self.error = Some(format!("{error:#}"));
        }
        self.profile.record("world_update", stage.elapsed());
        for (name, elapsed) in world.update_timings() {
            self.profile.record(name, elapsed);
        }
        if let Some(wow_ui) = &mut self.wow_ui {
            wow_ui.set_visible(self.show_ui);
            if self.minimap_residency != Some(world.residency_key()) {
                if let Err(e) =
                    wow_ui.set_minimap_environment(world.environment_source(), world.origin_wow())
                {
                    self.error = Some(format!("{e:#}"));
                }
                self.minimap_residency = Some(world.residency_key());
            }
            wow_ui.set_viewer_world(viewer_world(world, &self.preview_unit));
            let feet = world.camera_pose().0;
            let stage = Instant::now();
            let ground = world.ground_at_camera();
            self.profile.record("camera_ground", stage.elapsed());
            let stage = Instant::now();
            if let Some(ground) = ground {
                wow_ui.set_minimap_feet(feet, ground);
            }
            self.profile.record("minimap_room", stage.elapsed());
            let stage = Instant::now();
            wow_ui.tick(real_dt);
            self.profile.record("ui_tick", stage.elapsed());
            for request in wow_ui.take_clipboard() {
                use super::ui::ClipboardRequest;
                let Some(clipboard) = &mut self.clipboard else {
                    continue;
                };
                match request {
                    ClipboardRequest::Write(text) => {
                        if let Err(e) = clipboard.set_text(text) {
                            self.error = Some(format!("clipboard: {e}"));
                        }
                    }
                    ClipboardRequest::Read => {
                        if let Ok(text) = clipboard.get_text() {
                            wow_ui.paste(&text);
                        }
                    }
                }
            }
        }
        if let Some(audio) = &mut self.audio {
            if let Some(wow_ui) = &mut self.wow_ui {
                audio.sync_source_cvars(&wow_ui.script, native(window).has_focus());
                for request in wow_ui.take_sounds() {
                    if let Err(error) = audio.play_request(request) {
                        self.error = Some(format!("{error:#}"));
                    }
                }
                for request in wow_ui.take_music() {
                    if let Err(error) = audio.music_request(request) {
                        self.error = Some(format!("{error:#}"));
                    }
                }
            }
            if sound {
                let path = options
                    .sound
                    .as_deref()
                    .unwrap_or("Sound\\Interface\\iAbilitiesOpenA.wav");
                if let Err(error) = audio.play_file(path) {
                    self.error = Some(format!("{error:#}"));
                }
            }
            if stop {
                audio.stop_all();
            }
            audio.update(real_dt);
        }
        if options.check > 0.0 && self.started.elapsed().as_secs_f32() >= options.check {
            let ui_errors = self.wow_ui.as_ref().map_or(&[][..], |ui| ui.errors());
            let report = serde_json::json!({
                "world": world.audit(engine),
                "runtime_error": self.error,
                "real_seconds":self.started.elapsed().as_secs_f64(),"rendered_frames":self.rendered_frames,
                "ui_errors": ui_errors,
                "ui":self.wow_ui.as_ref().map(ViewerUi::diagnostics),
                "presentation": {
                    "actual_size": engine.size(),
                    "fullscreen": native(window).fullscreen().is_some(),
                    "monitor_refresh_millihertz": native(window).current_monitor().and_then(|m|m.refresh_rate_millihertz()),
                    "vsync":engine.renderer.settings().vsync,
                    "present_mode":engine.renderer.wgpu_ctx().and_then(|g|g.config.as_ref()).map(|c|format!("{:?}",c.present_mode)),
                    "adapter":engine.renderer.wgpu_ctx().and_then(|g|g.adapter_info()).map(|a|serde_json::json!({"name":a.name,"device_type":format!("{:?}",a.device_type),"backend":format!("{:?}",a.backend)})),
                    "camera_input": if options.profile_motion { "injected ordinary fly-controller forward/back path" } else { "native controls" },
                },
                "performance":self.profile.report(),
                "audio_output": self.audio.as_ref().map(|audio| format!("{:?}", audio.status()))
                ,"audio_stats": self.audio.as_ref().map(|audio| format!("{:?}", audio.stats()))
            });
            println!("WORLDVIEW_CHECK {}", report);
            if self.error.is_some()
                || !ui_errors.is_empty()
                || !world.stats().load_errors.is_empty()
            {
                *FAILURE.lock().unwrap() = Some(
                    "worldview check encountered runtime errors; see WORLDVIEW_CHECK report".into(),
                );
            }
            self.exit = true;
        }
        self.profile
            .record("viewer_update", update_started.elapsed());
        self.engine_update_started = Some(Instant::now());
    }

    fn should_exit(&self) -> bool {
        self.exit
    }

    fn render(&mut self, engine: &mut Engine, _window: &dyn Window) {
        if let Some(started) = self.engine_update_started.take() {
            self.profile.record("engine_update", started.elapsed());
        }
        self.rendered_frames += 1;
        let Some(world) = &mut self.world else {
            return;
        };
        let stage = Instant::now();
        if let Err(e) = world.prepare_render(engine) {
            self.error = Some(format!("{e:#}"));
            return;
        }
        self.profile.record("world_prepare", stage.elapsed());
        let stage = Instant::now();
        if let Some(audio) = &mut self.audio {
            let (eye, rotation) = world.camera_pose();
            audio.set_listener(eye.to_array(), rotation.to_array());
            if let Err(e) = audio.model_events(
                world.take_model_events(),
                &world.model_effect_owners(),
                self.render_dt,
            ) {
                self.error = Some(format!("{e:#}"));
            }
        }
        self.profile.record("audio_events", stage.elapsed());
        if let Some(ui) = &mut self.wow_ui {
            let stage = Instant::now();
            if let Some(previews) = &mut self.previews {
                if let Err(e) = previews.render(engine, world, ui, self.render_dt) {
                    self.error = Some(format!("{e:#}"));
                }
            }
            self.profile.record("previews", stage.elapsed());
            let stage = Instant::now();
            ui.prepare_render(engine);
            self.profile.record("ui_prepare", stage.elapsed());
        }
        let stage = Instant::now();
        let Some((composer, gamma)) = world.compose(engine) else {
            return;
        };
        let wow_ui = self.wow_ui.as_mut();
        self.ui
            .resolve_textures(composer.device(), composer.resource_manager());
        let ui = &mut self.ui;
        composer
            .add_custom_pass(HookStage::AfterPostProcess, move |graph, blackboard| {
                let blackboard = if let Some(wow_ui) = wow_ui {
                    wow_ui.wire(graph, blackboard, gamma.get())
                } else {
                    blackboard
                };
                let surface_out = graph.add_pass("Menilla_FrameXML_UI", |builder| {
                    let target = builder.mutate_texture(blackboard.surface_out, "Menilla_With_UI");
                    (
                        UiPassNode {
                            pass: ui,
                            target_tex: target,
                        },
                        target,
                    )
                });
                GraphBlackboard {
                    surface_out,
                    ..blackboard
                }
            })
            .render();
        self.profile.record("compose_render", stage.elapsed());
        self.profile.observe_renderer(&engine.renderer);
    }
}

fn preview_unit(world: &mut WorldView, options: &Options) -> Result<benilla_ui::script::UnitState> {
    let path = world.model_path().to_owned();
    let classes = benilla_formats::load_chr_classes(world.chain_mut())?;
    let class = classes
        .name(options.preview_class)
        .context("preview class is absent from ChrClasses.dbc")?
        .to_owned();
    let file = classes
        .file(options.preview_class)
        .context("preview class has no file token")?
        .to_owned();
    Ok(benilla_ui::script::UnitState {
        exists: true,
        has_object: true,
        name: Some(path.rsplit('\\').next().unwrap_or(&path).to_owned()),
        is_player: path.starts_with("Character"),
        race: path.starts_with("Character\\Human").then(|| "Human".into()),
        race_file: path.starts_with("Character\\Human").then(|| "Human".into()),
        sex: 2,
        level: 1,
        class: Some(class),
        class_file: Some(file),
        ..Default::default()
    })
}
fn viewer_world(world: &WorldView, player: &benilla_ui::script::UnitState) -> ViewerWorld {
    ViewerWorld {
        map_directory: world.map_directory().to_owned(),
        wow_position: world.camera_wow(),
        facing: 0.,
        player: Some(player.clone()),
        ..Default::default()
    }
}

fn configure_camera(options: &Options, world: &mut WorldView, engine: &mut Engine) -> Result<()> {
    if let Some(eye) = &options.eye {
        fn numbers<const N: usize>(text: &str) -> Result<[f32; N]> {
            let values: Vec<f32> = text
                .split(',')
                .map(|v| v.trim().parse())
                .collect::<std::result::Result<_, _>>()?;
            values
                .try_into()
                .map_err(|_| anyhow::anyhow!("camera pose has incorrect dimension"))
        }
        world.set_camera(engine, numbers(eye)?, numbers(&options.look)?)?;
    }
    Ok(())
}

struct ViewerPreviews {
    portrait: ActorPreview,
    character: ActorPreview,
}
impl ViewerPreviews {
    fn load(engine: &Engine, world: &WorldView, chain: &Chain, ui: &mut ViewerUi) -> Result<Self> {
        let path = benilla_formats::m2_file_name(world.model_path())
            .unwrap_or_else(|| world.model_path().to_owned());
        let camera = benilla_formats::parse_m2_portrait_camera(&chain.read(&path)?);
        let portrait = ActorPreview::load(
            engine,
            world.actor_model(),
            camera,
            PreviewKind::UnitPortrait,
        )?;
        let character = ActorPreview::load(
            engine,
            world.actor_model(),
            None,
            PreviewKind::CharacterPane,
        )?;
        ui.set_player_portrait(portrait.texture_view());
        ui.set_character_preview(character.texture_view());
        Ok(Self {
            portrait,
            character,
        })
    }
    fn render(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        ui: &mut ViewerUi,
        dt: f32,
    ) -> Result<()> {
        let context = PreviewContext {
            world_live: true,
            zone_glow: world.zone_glow(),
            ..Default::default()
        }
        .with_cvars(|name| ui.script.cvar(name));
        self.portrait.set_context(context);
        self.character.set_context(context);
        self.portrait.render(engine, 0., dt)?;
        ui.set_player_portrait_ready(self.portrait.ready());
        if ui.character_preview_rect().is_some() {
            self.character
                .render(engine, ui.character_preview_facing(), dt)?;
        }
        Ok(())
    }
    fn audit(&self) -> serde_json::Value {
        serde_json::json!({"portrait":self.portrait.diagnostics(),"character":self.character.diagnostics()})
    }
}
