//! Headless MT1 producer/consumer measurements on actual streamed ADT terrain cells.
//! The optional route is a JSON array of recorded body positions, camera poses and deltas.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use anyhow::{ensure, Context, Result};
    use menilla_world::{ViewOptions, WorldView};
    use myth::prelude::*;
    use myth::renderer::frozen_opaque::{FrozenOpaqueProducer, FrozenOpaqueWorld};
    use myth::renderer::{RendererInitConfig, RendererSettings, ViewInstance};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::{
        fs,
        path::PathBuf,
        time::{Duration, Instant},
    };

    const EYE: [f32; 3] = [-8980., -160., 110.];
    const LOOK: [f32; 3] = [-8949.95, -132.49, 84.];

    #[derive(Deserialize)]
    struct Pose {
        body: [f32; 3],
        eye: [f32; 3],
        rotation: [f32; 4],
        dt: f32,
        seconds: f64,
    }

    #[derive(Serialize)]
    struct Sample {
        phase: &'static str,
        tick: u64,
        meshes: usize,
        selected: usize,
        changed: usize,
        removed: usize,
        copied_bytes: usize,
        held_bytes: usize,
        asset_copied_bytes: usize,
        asset_held_bytes: usize,
        material_recaptures: usize,
        full: bool,
        reason: String,
        journal_full: bool,
        journal_entries: usize,
        select_us: f64,
        publish_us: f64,
        capture_us: f64,
        capture_cpu_100ns: Option<u64>,
        apply_us: f64,
        render_items: u32,
        render_items_rebuilt: u32,
        render_rebuild_reason: Option<String>,
    }

    // Windows charges this cumulative OS counter in coarse quanta. Aggregate over
    // a phase; the per-call wall clock is more useful for individual transitions.
    #[cfg(windows)]
    fn thread_cpu() -> Option<u64> {
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn GetThreadTimes(
                thread: *mut std::ffi::c_void,
                created: *mut FileTime,
                exited: *mut FileTime,
                kernel: *mut FileTime,
                user: *mut FileTime,
            ) -> i32;
        }
        let [mut created, mut exited, mut kernel, mut user] = [FileTime::default(); 4];
        // All four output pointers refer to separate live FILETIME values.
        let ok = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        let ticks = |t: FileTime| (u64::from(t.high) << 32) | u64::from(t.low);
        (ok != 0).then(|| ticks(kernel) + ticks(user))
    }
    #[cfg(not(windows))]
    fn thread_cpu() -> Option<u64> {
        None
    }

    fn micros(t: Duration) -> f64 {
        t.as_secs_f64() * 1_000_000.
    }

    #[derive(Default)]
    struct Probe {
        producer: FrozenOpaqueProducer,
        world: FrozenOpaqueWorld,
        nodes: Vec<NodeHandle>,
        samples: Vec<Sample>,
        view: ViewInstance,
    }

    impl Probe {
        /// Both views use neutral globals and the same ADT cohort. The reference
        /// uses the live game assets, including the original custom terrain material.
        /// Run outside all of the CPU sampling intervals.
        fn live_reference(&self, engine: &Engine) -> Result<(Scene, myth::scene::CameraSample)> {
            let source = engine
                .scene_manager
                .active_scene()
                .context("missing source")?;
            let camera = source.active_camera.context("missing camera")?;
            let sample = source
                .cameras
                .get(camera)
                .and_then(|c| c.sample_for_world(&source.world_transform(camera)?))
                .context("invalid camera")?;
            let mut reference = Scene::new();
            let mut reference_nodes = Vec::new();
            for (node, _) in source.nodes().iter() {
                let Some(mesh) = source.mesh(node) else {
                    continue;
                };
                if engine
                    .assets
                    .materials
                    .get(mesh.material)
                    .is_some_and(|m| m.shader_name() == "wow/terrain_source")
                {
                    reference_nodes.push(node);
                }
            }
            let mut membership = reference_nodes.clone();
            membership.sort_unstable();
            ensure!(
                membership == self.nodes,
                "resident ADT handles differ from the live terrain cohort"
            );
            for node in reference_nodes {
                let copy = reference.add_node(Node::new());
                reference.set_mesh(
                    copy,
                    source.mesh(node).context("missing source mesh")?.clone(),
                );
                reference.set_node_local_affine_override(copy, source.world_transform(node));
                reference
                    .edit_node(copy)
                    .set_visible(source.node(node).context("missing source node")?.visible);
            }
            Ok((reference, sample))
        }

        fn verify_pixels(
            &self,
            engine: &mut Engine,
            renderer: &mut myth::renderer::Renderer,
        ) -> Result<serde_json::Value> {
            let (mut reference, sample) = self.live_reference(engine)?;
            let time = engine.frame_time();
            let mut view = ViewInstance::new();
            let mut empty = Scene::new();
            engine
                .renderer
                .begin_view_frame(&mut empty, &mut view, &sample, &engine.assets, time)
                .context("empty reference")?
                .render();
            let background = engine.renderer.readback_pixels()?;
            let mut view = ViewInstance::new();
            engine
                .renderer
                .begin_view_frame(&mut reference, &mut view, &sample, &engine.assets, time)
                .context("live terrain reference")?
                .render();
            let live = engine.renderer.readback_pixels()?;
            let captured = renderer.readback_pixels()?;
            ensure!(
                captured.len() == live.len()
                    && live.len() == background.len()
                    && live.len() == 960 * 640 * 4
            );
            let diff = |a: &[u8], b: &[u8]| {
                a.chunks_exact(4)
                    .zip(b.chunks_exact(4))
                    .filter(|(left, right)| left != right)
                    .count()
            };
            let live_coverage = diff(&live, &background);
            let differing = diff(&live, &captured);
            ensure!(
                live_coverage > 0 && differing == 0,
                "terrain reference coverage {live_coverage} pixels, frozen difference {differing}"
            );
            Ok(
                json!({"source_terrain_nodes":self.nodes.len(),"pixels":960*640,"live_pixels_different_from_empty":live_coverage,"frozen_pixels_different_from_live":differing}),
            )
        }
        fn measure(
            &mut self,
            engine: &mut Engine,
            world: &WorldView,
            renderer: &mut myth::renderer::Renderer,
            phase: &'static str,
        ) -> Result<()> {
            let time = engine.frame_time();
            let scene = engine
                .scene_manager
                .active_scene_mut()
                .context("no active source scene")?;
            let publish_start = Instant::now();
            let publication = scene.publish_frame();
            let publish_us = micros(publish_start.elapsed());
            let scene = publication.scene();
            let camera = scene.active_camera.context("missing camera")?;
            let transform = scene
                .world_transform(camera)
                .context("missing camera transform")?;
            let sample = scene
                .cameras
                .get(camera)
                .and_then(|c| c.sample_for_world(&transform))
                .context("invalid camera")?;
            let select = Instant::now();
            self.nodes.clear();
            self.nodes.extend(
                world
                    .terrain_cell_nodes()
                    .filter(|&node| scene.mesh(node).is_some()),
            );
            self.nodes.sort_unstable();
            let select_us = micros(select.elapsed());
            let meshes = scene.meshes.len();
            ensure!(!self.nodes.is_empty(), "world has no ADT terrain cells");
            let mutations = publication.mutations();
            let (journal_full, journal_entries) =
                (mutations.requires_full_rebuild, mutations.entries.len());
            let cpu_start = thread_cpu();
            let started = Instant::now();
            let packet = self
                .producer
                .capture_isolated(&publication, &engine.assets, &self.nodes, &[sample], time)
                .map_err(anyhow::Error::msg)?;
            let capture_us = micros(started.elapsed());
            let capture_cpu_100ns = thread_cpu().zip(cpu_start).map(|(end, start)| end - start);
            drop(publication);
            let stats = packet.stats();
            let started = Instant::now();
            self.world.apply(&packet).map_err(anyhow::Error::msg)?;
            let apply_us = micros(started.elapsed());
            self.world
                .begin_view(renderer, &mut self.view, 0)
                .context("frozen terrain view")?
                .render();
            let outcome = renderer
                .latest_rdg_diagnostics()
                .context("missing submission")?;
            ensure!(outcome.queue_submitted(), "terrain submission failed");
            let sync = outcome.render_world();
            ensure!(stats.selected_nodes == self.nodes.len(), "cohort mismatch");
            self.samples.push(Sample {
                phase,
                tick: time.frame_count,
                meshes,
                selected: stats.selected_nodes,
                changed: stats.changed_nodes,
                removed: stats.removed_nodes,
                full: stats.full,
                reason: format!("{:?}", stats.full_reason),
                copied_bytes: stats.copied_bytes,
                held_bytes: stats.held_bytes,
                asset_copied_bytes: stats.asset_copied_bytes,
                asset_held_bytes: stats.asset_held_bytes,
                material_recaptures: stats.material_recaptures,
                select_us,
                publish_us,
                capture_us,
                capture_cpu_100ns,
                apply_us,
                journal_full,
                journal_entries,
                render_items: sync.render_item_count(),
                render_items_rebuilt: sync.render_items_rebuilt(),
                render_rebuild_reason: sync.rebuild_reason().map(|r| format!("{r:?}")),
            });
            Ok(())
        }
    }

    fn ready(world: &WorldView) -> bool {
        world.client_presentable() && world.stream_load_progress().is_none_or(|p| p.complete)
    }

    fn advance(world: &mut WorldView, engine: &mut Engine, pose: &Pose) -> Result<()> {
        world.set_client_focus(pose.body)?;
        world.set_client_camera(engine, pose.eye, Quat::from_array(pose.rotation))?;
        world.set_client_clock(pose.seconds)?;
        world.update(engine, pose.dt)?;
        engine.update(pose.dt);
        if world.stream_load_progress().is_none_or(|p| p.complete) && !world.client_presentable() {
            world.client_collision_geometry(engine)?;
        }
        world.prepare_render(engine)?;
        Ok(())
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args_os().skip(1);
        let data = PathBuf::from(
            args.next()
                .context("usage: frozen_opaque_cost DATA OUTPUT_JSON [ROUTE_JSON]")?,
        );
        let output = PathBuf::from(args.next().context("missing output path")?);
        let route: Vec<Pose> = match args.next() {
            Some(path) => serde_json::from_slice(&fs::read(path)?)?,
            None => Vec::new(),
        };
        ensure!(args.next().is_none());
        let mut transform = Transform::default();
        transform.position = menilla_assets::wow_to_myth(EYE);
        transform.look_at(menilla_assets::wow_to_myth(LOOK), Vec3::Y);
        let fixed = Pose {
            body: EYE,
            eye: EYE,
            rotation: transform.rotation.to_array(),
            dt: 0.,
            seconds: 0.,
        };
        let first = route.first().unwrap_or(&fixed);
        let mut engine = Engine::default();
        pollster::block_on(engine.init_headless(960, 640, None))?;
        let (mut world, mut load) = WorldView::begin_client_load_at_with_farclip(
            &mut engine,
            ViewOptions {
                data,
                anchor_wow: first.body,
                minute: 720,
                ..Default::default()
            },
            first.seconds,
            350.,
        )?;
        let deadline = Instant::now() + Duration::from_secs(180);
        while !load.tick(&mut engine, &mut world)? {
            ensure!(Instant::now() < deadline, "initial load did not complete");
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(load);
        let aspect: f32 = 960. / 640.;
        let mut lens = Camera::new_perspective(
            (std::f32::consts::FRAC_PI_2 / (aspect * aspect + 1.).sqrt()).to_degrees(),
            aspect,
            0.1,
        );
        lens.set_far(3000.);
        world.set_client_camera_lens(&mut engine, lens)?;
        let still = |p: &Pose| Pose {
            body: p.body,
            eye: p.eye,
            rotation: p.rotation,
            dt: 0.,
            seconds: p.seconds,
        };
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            advance(&mut world, &mut engine, &still(first))?;
            if ready(&world) {
                break;
            }
            ensure!(Instant::now() < deadline, "world did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = world.residency_diagnostics();
        let stats = world.stats();
        let census = json!({"tiles":stats.tiles,"terrain_chunks":stats.terrain_chunks,"wmos":stats.wmos,"doodads":stats.doodads,"models":stats.models});
        let mut probe = Probe::default();
        let mut renderer = myth::renderer::Renderer::new(
            RendererInitConfig::default(),
            RendererSettings::default(),
        );
        pollster::block_on(renderer.init_headless(960, 640, None))?;
        probe.measure(&mut engine, &world, &mut renderer, "cold")?;
        let start_image = probe.verify_pixels(&mut engine, &mut renderer)?;
        let mut source_control = Vec::new();
        if route.is_empty() {
            ensure!(
                before["resident"]
                    .as_array()
                    .context("resident tiles")?
                    .len()
                    == 6,
                "fixed location must reproduce six tiles: {before}"
            );
            for frame in 1..=360 {
                let pose = Pose {
                    dt: 1. / 60.,
                    seconds: f64::from(frame) / 60.,
                    ..fixed
                };
                advance(&mut world, &mut engine, &pose)?;
                probe.measure(&mut engine, &world, &mut renderer, "fixed")?;
            }
            // Re-publish the identical world and assets without advancing simulation.
            // This separates material publication from per-submission invalidation.
            for _ in 0..32 {
                probe.measure(&mut engine, &world, &mut renderer, "unchanged")?;
            }
            // Apply the same changing game assets to a persistent live reference.
            // Only fixed terrain nodes qualify for this paired diagnostic.
            let (mut reference, camera) = probe.live_reference(&engine)?;
            let mut live_view = ViewInstance::new();
            for frame in 361..=393 {
                advance(
                    &mut world,
                    &mut engine,
                    &Pose {
                        dt: 1. / 60.,
                        seconds: f64::from(frame) / 60.,
                        ..fixed
                    },
                )?;
                probe.measure(&mut engine, &world, &mut renderer, "live_control")?;
                let row = probe.samples.last().unwrap();
                ensure!(
                    row.changed == 0 && row.removed == 0,
                    "fixed control terrain moved"
                );
                let time = engine.frame_time();
                engine
                    .renderer
                    .begin_view_frame(
                        &mut reference,
                        &mut live_view,
                        &camera,
                        &engine.assets,
                        time,
                    )
                    .context("live asset control")?
                    .render();
                let outcome = engine
                    .renderer
                    .latest_rdg_diagnostics()
                    .context("missing live submission")?;
                ensure!(outcome.queue_submitted());
                let sync = outcome.render_world();
                source_control.push(json!({"tick":row.tick,"items":sync.render_item_count(),"rebuilt":sync.render_items_rebuilt(),"reason":sync.rebuild_reason().map(|r|format!("{r:?}")),"frozen_rebuilt":row.render_items_rebuilt}));
            }
        } else {
            let mut pending = false;
            for pose in &route {
                advance(&mut world, &mut engine, pose)?;
                let active_stream = !ready(&world);
                pending |= active_stream;
                probe.measure(
                    &mut engine,
                    &world,
                    &mut renderer,
                    if active_stream { "stream" } else { "walk" },
                )?;
            }
            let endpoint = still(route.last().unwrap());
            let deadline = Instant::now() + Duration::from_secs(180);
            while !ready(&world) {
                advance(&mut world, &mut engine, &endpoint)?;
                probe.measure(&mut engine, &world, &mut renderer, "drain")?;
                ensure!(Instant::now() < deadline, "stream did not complete");
                std::thread::sleep(Duration::from_millis(1));
            }
            ensure!(
                pending && before["resident"] != world.residency_diagnostics()["resident"],
                "route did not exercise a tile transition"
            );
        }
        ensure!(
            world.stats().load_errors.is_empty(),
            "source loading failed"
        );
        let last_image = probe.verify_pixels(&mut engine, &mut renderer)?;
        let report = json!({
            "scope":"real wow/terrain_source rigid ADT cells; isolated projection with neutral globals; ordinary RDG submission every sample; capture/apply timings exclude GPU submission",
            "initial_census":census, "initial_residency":before, "final_residency":world.residency_diagnostics(),
            "stream_generation":world.stream_load_generation(), "route_poses":route.len(), "samples":probe.samples,
            "live_asset_control":source_control,
            "live_terrain_color_at_start":start_image,"live_terrain_color_at_end":last_image
        });
        fs::write(output, serde_json::to_vec(&report)?)?;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    native::run()
}
#[cfg(target_arch = "wasm32")]
fn main() {}
