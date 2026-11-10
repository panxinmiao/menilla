//! Native world rendering profile. Run with --features ui -- --data <Data> --out <json>.
//! No actors, HUD, socket or fixed clock; one post-sample readback. Fine diagnostics are opt-in.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use anyhow::{ensure, Context, Result};
    use menilla_world::{
        runtime::source_environment_config::SourceEnvironmentConfig, ViewOptions, WorldView,
    };
    use myth::{
        app::Window,
        prelude::*,
        renderer::{
            core::{FrameReadback, FrameReadbackPixelFormat, FrameReadbackRequestId},
            RendererInitConfig, RendererSettings,
        },
    };
    use serde_json::{json, Value};
    use std::{
        collections::BTreeMap,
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
        "rooms_sample", "model_lighting", "model_publication", "policies_lights", "atmosphere",
    ];
    static OPTIONS: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    static COMPLETED: AtomicBool = AtomicBool::new(false);

    fn requested(name: &str) -> bool {
        std::env::var(name).as_deref() == Ok("1")
    }

    fn distribution(values: impl Iterator<Item = f64>) -> Value {
        let mut values: Vec<_> = values.collect();
        values.sort_by(f64::total_cmp);
        let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
        json!({"count":values.len(),"mean":values.iter().sum::<f64>()/values.len() as f64,
        "p50":at(0.5),"p95":at(0.95),"p99":at(0.99),"max":at(1.)})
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
        frames: usize,
        timings: BTreeMap<String, Vec<f64>>,
        callback_samples: Vec<Value>,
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
                    self.last_scene = sample;
                }
            }
            if self.world {
                if let Some(profile) = world.model_publication_profile() {
                    for (name, duration) in profile.timings() {
                        self.timings
                            .entry(name.into())
                            .or_default()
                            .push(duration.as_secs_f64() * 1000.);
                    }
                    self.last_model_counts = json!({"bindings":profile.bindings,"parts":profile.parts,
                        "entities":profile.entities,"visible_parts":profile.visible_parts,
                        "constant_publications":profile.constant_publications,"writer_reuses":profile.writer_reuses,
                        "part_writes":profile.part_writes,"scene_visibility_reused":profile.scene_visibility_reused});
                }
                if let Some(timings) = world.source_order_timings() {
                    for (name, duration) in timings {
                        self.timings
                            .entry(name.into())
                            .or_default()
                            .push(duration.as_secs_f64() * 1000.);
                    }
                }
            }
        }
        fn report(&self) -> Value {
            json!({"scene_requested":self.scene,"world_requested":self.world,"sample_frames":self.frames,
                "milliseconds":self.timings.iter().map(|(name, values)|(name,distribution(values.iter().copied()))).collect::<BTreeMap<_,_>>(),
                "last_scene":self.last_scene,"callback_samples":self.callback_samples,"last_model_counts":self.last_model_counts,
                "scope":"Fine diagnostic run only; observer serialization and compiled scene timers perturb wall/CPU results. Scene sections include callbacks; sparse callback classes exclude scheduler matrix refreshes and must not be added to section totals. Exactly one Engine update precedes each sampled render; callback classes sample every120 updates. Do not compare these frame timings with primary builds without scene-profile and MENILLA_PROFILE."})
        }
    }

    struct CompletedFrame {
        phases: [f64; 3],
        world_sections: [f64; 5],
    }
    struct Compare {
        world: WorldView,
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
        settled_at: Option<Instant>,
        capture: Option<FrameReadbackRequestId>,
        diagnostics: Option<Diagnostics>,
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
            ensure!(self.world_samples.len() == self.samples.len(), "world sections lost frame alignment");
            for (sample, sections) in self.samples.iter().zip(&self.world_samples) {
                ensure!(sections.iter().all(|v| v.is_finite() && *v >= 0.)
                    && sections.iter().sum::<f64>() <= sample[1] + 1e-6,
                    "world sections must partition their own completed update");
            }
            let ppm = OPTIONS.get().unwrap().1.with_extension("ppm");
            let mut pixels = format!("P6\n{} {}\n255\n", image.width, image.height).into_bytes();
            pixels.extend_from_slice(&rgb);
            std::fs::write(&ppm, pixels)?;
            let report = json!({"scope":"P22 actual native window, world-only, no body/HUD/socket; no complete-client parity claim",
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
            "scene_section_timers_compiled":cfg!(feature="scene-profile"),
            "diagnostics":self.diagnostics.as_ref().map(Diagnostics::report),
            "world":self.world.audit(engine)});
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
            Self {
                world,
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
                settled_at: None,
                capture: None,
                diagnostics: {
                    let scene = requested("MENILLA_SCENE_PROFILE");
                    let world = requested("MENILLA_PROFILE");
                    (scene || world).then(|| Diagnostics {
                        scene,
                        world,
                        frames: 0,
                        timings: BTreeMap::new(),
                        callback_samples: Vec::new(),
                        last_scene: Value::Null,
                        last_model_counts: Value::Null,
                    })
                },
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
                self.samples
                    .push([interval, previous.phases[0], previous.phases[1], previous.phases[2]]);
                self.world_samples.push(previous.world_sections);
                if self.samples.len() == 600 {
                    self.cpu_end = process_cpu();
                    self.capture = Some(engine.request_frame_readback().expect("final capture"));
                }
            }
            if self.warmup == 60 && self.cpu_start.is_none() {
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
            let started = Instant::now();
            self.world
                .prepare_render(engine)
                .expect("prepare source world");
            self.world
                .compose(engine)
                .expect("source composer")
                .0
                .render();
            let render_ms = started.elapsed().as_secs_f64() * 1000.;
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
                });
                if let Some(diagnostics) = &mut self.diagnostics {
                    diagnostics.sample(&self.world, engine);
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
        ensure!(!requested("MENILLA_SCENE_PROFILE") || cfg!(feature="scene-profile"),
            "MENILLA_SCENE_PROFILE=1 requires --features ui,scene-profile; primary runs omit scene-profile");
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
