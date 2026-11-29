//! Compare the ordinary and independently extracted views of six streamed ADTs.
//! With test-support, --mixed adds admitted WMO GX and rigid source transparency.

#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]
#[path = "snapshot_support/mixed.rs"]
mod mixed;
#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]
#[path = "snapshot_support/pipeline.rs"]
mod pipeline;
#[cfg(all(feature = "test-support", not(target_arch = "wasm32")))]
#[path = "snapshot_support/timing.rs"]
mod timing;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    #[cfg(feature = "test-support")]
    use super::pipeline::{HarnessMode, OwnedFrame, ParityConsumer, TimingFixture};
    use anyhow::{Context, Result, ensure};
    use menilla_assets::source_terrain::SourceTerrainMaterial;
    use menilla_world::{ViewOptions, WorldView};
    use myth::{
        prelude::*,
        renderer::{
            ExtractedView, GpuDrivenMode, RenderPath, Renderer, RendererInitConfig,
            RendererSettings, ViewInstance,
            graph::core::{
                ExecuteContext, GraphBlackboard, HookStage, PassNode, RenderGraph, TextureNodeId,
            },
        },
        resources::{AntiAliasingMode, ToneMappingMode},
    };
    use serde_json::json;
    use std::{
        fs::File,
        path::PathBuf,
        sync::mpsc,
        time::{Duration, Instant},
    };

    const EYE: [f32; 3] = [-8980., -160., 110.];
    const LOOK: [f32; 3] = [-8949.95, -132.49, 84.];
    pub(super) const WIDTH: u32 = 960;
    pub(super) const HEIGHT: u32 = 640;
    const ROW_BYTES: u32 = WIDTH * 4;
    const IMAGE_BYTES: usize = (ROW_BYTES * HEIGHT) as usize;
    const FRAMES: u32 = 8;
    const DT: f32 = 1. / 60.;
    const INITIAL_LOAD_TIMEOUT: Duration = Duration::from_secs(180);
    const TERRAIN_CELLS: usize = 96;

    enum CapturedView<'a> {
        Borrowed(ExtractedView<'a>),
        #[cfg(feature = "test-support")]
        Owned(myth::renderer::OwnedViewSnapshot),
    }

    struct CopyDepth<'a> {
        target: &'a wgpu::Buffer,
        source: TextureNodeId,
    }

    impl PassNode<'_> for CopyDepth<'_> {
        fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
            let texture = ctx.get_texture(self.source);
            assert_eq!(texture.format(), wgpu::TextureFormat::Depth32Float);
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::DepthOnly,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: self.target,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(ROW_BYTES),
                        rows_per_image: Some(HEIGHT),
                    },
                },
                wgpu::Extent3d {
                    width: WIDTH,
                    height: HEIGHT,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    pub(super) fn depth_witness<'a>(
        target: &'a wgpu::Buffer,
    ) -> impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a {
        move |graph, bb| {
            graph.add_pass("six streamed ADT depth witness", |builder| {
                let source = builder.read_texture(bb.scene_depth.expect("projected scene depth"));
                builder.mark_side_effect();
                (CopyDepth { source, target }, ())
            });
            bb
        }
    }

    pub(super) fn depth_buffer(renderer: &Renderer) -> Result<wgpu::Buffer> {
        Ok(renderer
            .device()
            .context("missing Vulkan device")?
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("six streamed ADT depth readback"),
                size: IMAGE_BYTES as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }))
    }

    pub(super) fn read_attachments(
        renderer: &mut Renderer,
        depth: &wgpu::Buffer,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let rgba = renderer.readback_pixels()?;
        let slice = depth.slice(..);
        let (sender, receiver) = mpsc::sync_channel(1);
        slice.map_async(wgpu::MapMode::Read, move |status| {
            let _ = sender.send(status);
        });
        renderer
            .device()
            .context("missing Vulkan device")?
            .poll(wgpu::PollType::wait_indefinitely())?;
        receiver.recv()??;
        let bytes = slice.get_mapped_range().to_vec();
        depth.unmap();
        ensure!(
            rgba.len() == IMAGE_BYTES && bytes.len() == IMAGE_BYTES,
            "attachment extent drifted"
        );
        Ok((rgba, bytes))
    }

    fn terrain_handles(engine: &Engine) -> Result<Vec<NodeHandle>> {
        let scene = engine
            .scene_manager
            .active_scene()
            .context("no streamed world")?;
        let handles = scene
            .nodes()
            .keys()
            .filter(|&handle| {
                scene
                    .mesh(handle)
                    .and_then(|mesh| engine.assets.materials.get(mesh.material))
                    .is_some_and(|material| material.as_custom::<SourceTerrainMaterial>().is_some())
            })
            .collect::<Vec<_>>();
        ensure!(
            handles.len() == TERRAIN_CELLS,
            "expected {TERRAIN_CELLS} streamed terrain cells, found {}",
            handles.len()
        );
        Ok(handles)
    }

    pub(super) fn sync_cells(
        source: &Scene,
        terrain: &mut Scene,
        pairs: &[(NodeHandle, NodeHandle)],
    ) -> Result<()> {
        for &(src, dst) in pairs {
            let source_mesh = source.mesh(src).context("terrain mesh retired")?;
            let projected = terrain
                .mesh(dst)
                .context("terrain projection lost its mesh")?;
            ensure!(
                source_mesh.geometry == projected.geometry
                    && source_mesh.material == projected.material,
                "streamed terrain changed assets within the fixed cohort"
            );
            if source_mesh.visible != projected.visible {
                terrain
                    .mesh_mut(dst)
                    .context("terrain projection lost its mesh")?
                    .visible = source_mesh.visible;
            }
            terrain
                .edit_node(dst)
                .set_visible(source.node(src).context("terrain node retired")?.visible);
            let world = source
                .world_transform(src)
                .context("terrain world transform missing")?;
            ensure!(world.is_finite(), "invalid terrain world transform");
            terrain.set_node_local_affine_override(dst, Some(world));
        }
        Ok(())
    }

    pub(super) fn advance(world: &mut WorldView, engine: &mut Engine, tick: u32) -> Result<()> {
        let delta = if tick == 0 { 0. } else { DT };
        world.set_client_clock(f64::from(tick) / 60.)?;
        world.update(engine, delta)?;
        engine.update(delta);
        if world
            .stream_load_progress()
            .is_none_or(|progress| progress.complete)
            && !world.client_presentable()
        {
            world.client_collision_geometry(engine)?;
        }
        world.prepare_render(engine)?;
        Ok(())
    }

    fn differing_pixels(a: &[u8], b: &[u8]) -> usize {
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(x, y)| x != y)
            .count()
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args_os().skip(1);
        let usage = "usage: serial_terrain_snapshot <Data directory> <new report.json> \
            [--mixed [--snapshot serial|threaded | --timing live|serial|threaded [warmup samples]]]";
        let data = PathBuf::from(args.next().context(usage)?).canonicalize()?;
        let output = PathBuf::from(args.next().context(usage)?);
        let mixed_requested = match args.next() {
            None => false,
            Some(flag) if flag == "--mixed" => true,
            _ => anyhow::bail!("{usage}"),
        };
        ensure!(
            !mixed_requested || cfg!(feature = "test-support"),
            "--mixed requires test-support"
        );
        ensure!(data.is_dir(), "{usage}");
        #[cfg(feature = "test-support")]
        let harness_mode = HarnessMode::parse(args, usage)?;
        #[cfg(not(feature = "test-support"))]
        ensure!(args.next().is_none(), "{usage}");
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| ".".as_ref());
        let output = parent
            .canonicalize()?
            .join(output.file_name().context(usage)?);
        ensure!(
            !output.starts_with(data.parent().unwrap_or(&data)),
            "report must be outside the game installation"
        );

        let init = || RendererInitConfig {
            backends: Some(wgpu::Backends::VULKAN),
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        };
        let settings = || RendererSettings {
            path: RenderPath::HighFidelity,
            gpu_driven: GpuDrivenMode::Off,
            ..Default::default()
        };
        let mut engine = Engine::new(init(), settings());
        pollster::block_on(engine.init_headless(WIDTH, HEIGHT, None))?;

        let (mut world, mut load) = WorldView::begin_client_load_at_with_farclip(
            &mut engine,
            ViewOptions {
                data,
                anchor_wow: EYE,
                minute: 720,
                ..Default::default()
            },
            0.,
            350.,
        )?;
        let deadline = Instant::now() + INITIAL_LOAD_TIMEOUT;
        while !load.tick(&mut engine, &mut world)? {
            ensure!(
                Instant::now() < deadline,
                "initial terrain stream timed out"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(load);

        let aspect = WIDTH as f32 / HEIGHT as f32;
        let fovy = std::f32::consts::FRAC_PI_2 / (aspect * aspect + 1.).sqrt();
        let mut lens = Camera::new_perspective(fovy.to_degrees(), aspect, 0.1);
        lens.set_far(3000.);
        lens.set_aa_mode(AntiAliasingMode::None);
        world.set_client_camera_lens(&mut engine, lens)?;
        let mut camera = Transform::default();
        camera.position = menilla_assets::wow_to_myth(EYE);
        camera.look_at(menilla_assets::wow_to_myth(LOOK), Vec3::Y);
        world.set_client_focus(EYE)?;
        world.set_client_camera(&mut engine, EYE, camera.rotation)?;

        let deadline = Instant::now() + INITIAL_LOAD_TIMEOUT;
        loop {
            advance(&mut world, &mut engine, 0)?;
            if world.client_presentable()
                && world
                    .stream_load_progress()
                    .is_none_or(|progress| progress.complete)
            {
                break;
            }
            ensure!(Instant::now() < deadline, "six-tile world did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
        let resident = world.residency_diagnostics()["resident"].clone();
        ensure!(
            resident.as_array().is_some_and(|tiles| tiles.len() == 6)
                && world.stats().tiles == 6
                && world.stats().terrain_chunks == 1536,
            "expected six resident ADTs and 1536 source chunks, found {resident}"
        );
        let census = json!({
            "tiles": world.stats().tiles,
            "terrain_chunks": world.stats().terrain_chunks,
            "wmos": world.stats().wmos,
            "doodads": world.stats().doodads,
            "models": world.stats().models,
        });
        let handles = terrain_handles(&engine)?;
        let mut terrain = Scene::new();
        terrain.set_background_color(0., 0., 0.);
        terrain.tone_mapping.set_mode(ToneMappingMode::Linear);
        terrain.tone_mapping.set_film_grain(0.);
        terrain.bloom.set_enabled(false);
        terrain.ssao.set_enabled(false);
        terrain.ssgi.set_enabled(false);
        terrain.ssr.set_enabled(false);
        terrain.ssss.set_enabled(false);
        let source = engine
            .scene_manager
            .active_scene()
            .context("no streamed world")?;
        let cells = handles
            .iter()
            .map(|&handle| {
                let node = terrain.add_node(Node::new());
                terrain.set_mesh(
                    node,
                    source.mesh(handle).context("terrain mesh retired")?.clone(),
                );
                Ok((handle, node))
            })
            .collect::<Result<Vec<_>>>()?;
        #[cfg(feature = "test-support")]
        let mut mixed = mixed_requested
            .then(|| super::mixed::Mixed::install(&world, source, &engine.assets, &mut terrain))
            .transpose()?;

        let adapter = engine
            .renderer
            .wgpu_ctx()
            .and_then(|ctx| ctx.adapter_info())
            .cloned()
            .context("no reference adapter")?;
        ensure!(
            adapter.backend == wgpu::Backend::Vulkan,
            "Vulkan adapter required"
        );
        #[cfg(feature = "test-support")]
        if let HarnessMode::Timing(mode, config) = harness_mode {
            let mix = mixed.as_mut().context("timing requires --mixed")?;
            let measurement = TimingFixture {
                world: &mut world,
                engine: &mut engine,
                scene: &mut terrain,
                cells: &cells,
                mixed: mix,
            }
            .measure(mode, config, init(), settings(), &adapter)?;
            ensure!(
                world.residency_diagnostics()["resident"] == resident
                    && world.stats().load_errors.is_empty(),
                "the timing workload changed resident tiles or reported load errors"
            );
            let report = json!({
                "scope": "Six-tile projection with retained WMO and rigid source transparency",
                "backend": "Vulkan",
                "adapter": adapter.name,
                "adapter_driver": adapter.driver_info,
                "size": [WIDTH, HEIGHT],
                "camera_eye_wow": EYE,
                "camera_look_wow": LOOK,
                "resident": resident,
                "full_source_world_census": census,
                "projected_terrain_cells": cells.len(),
                "measurement": measurement,
            });
            serde_json::to_writer_pretty(File::create_new(&output)?, &report)?;
            println!(
                "Measured {} {} frames. {}",
                config.samples,
                mode.as_str(),
                output.display()
            );
            return Ok(());
        }

        #[cfg(feature = "test-support")]
        let (mut owned_consumer, mut extractor) = (
            ParityConsumer::start(harness_mode, init(), settings(), &adapter)?,
            myth::renderer::OwnedViewExtractor::default(),
        );
        let mut extracted_renderer = Renderer::new(init(), settings());
        pollster::block_on(extracted_renderer.init_headless(WIDTH, HEIGHT, None))?;
        let extracted_adapter = extracted_renderer
            .wgpu_ctx()
            .and_then(|ctx| ctx.adapter_info())
            .cloned()
            .context("no extracted adapter")?;
        ensure!(
            adapter == extracted_adapter,
            "the two consumers must use the same native Vulkan adapter"
        );
        let reference_depth = depth_buffer(&engine.renderer)?;
        let extracted_depth = depth_buffer(&extracted_renderer)?;
        let (mut reference_view, mut extracted_view) = (ViewInstance::new(), ViewInstance::new());
        let mut rows = Vec::with_capacity(FRAMES as usize);
        #[cfg(feature = "test-support")]
        let mut translucent_visible_pixels = None;
        advance(&mut world, &mut engine, 1)?;

        for tick in 1..=FRAMES {
            ensure!(
                terrain_handles(&engine)? == handles,
                "six-tile terrain cohort changed"
            );
            let source = engine
                .scene_manager
                .active_scene()
                .context("no streamed world")?;
            sync_cells(source, &mut terrain, &cells)?;
            #[cfg(feature = "test-support")]
            let gx = mixed
                .as_mut()
                .map(|mix| mix.prepare(&world, source, &engine.assets, &mut terrain))
                .transpose()?;
            let camera = source.active_camera.context("no streamed camera")?;
            let camera_world = source
                .world_transform(camera)
                .context("invalid streamed camera pose")?;
            let sample = source
                .camera(camera)
                .and_then(|camera_component| camera_component.sample_for_world(&camera_world))
                .context("invalid streamed camera sample")?;
            let time = engine.frame_time();
            #[cfg(feature = "test-support")]
            let ordered = std::cell::Cell::new(0);
            #[cfg(feature = "test-support")]
            let ablation_gx = (tick == FRAMES).then(|| gx.clone()).flatten();

            let (publication, reference, extracted_serial, owned_pixels, _gx_evidence) = {
                #[cfg(feature = "test-support")]
                let frozen_order;
                let (publication, snapshot) = {
                    let frame = terrain.publish_frame();
                    #[cfg(feature = "test-support")]
                    {
                        frozen_order = mixed
                            .as_ref()
                            .map(|mix| mix.freeze_order(&frame, camera_world))
                            .transpose()?;
                    }
                    #[cfg(feature = "test-support")]
                    let companions = frozen_order
                        .as_ref()
                        .map_or(&[][..], |order| order.depth_companions());
                    #[cfg(not(feature = "test-support"))]
                    let companions = &[];
                    let ordinary = engine
                        .renderer
                        .begin_view(
                            myth::renderer::ViewWorld::with_transparent_companions(
                                &frame, companions,
                            ),
                            &mut reference_view,
                            &sample,
                            &engine.assets,
                            time,
                        )
                        .context("ordinary projected view unavailable")?;
                    #[cfg(feature = "test-support")]
                    let ordinary = match (mixed.as_mut(), gx.as_ref(), frozen_order.as_ref()) {
                        (Some(mix), Some(gx), Some(order)) => mix.wire_live(
                            ordinary,
                            gx.clone(),
                            frame.id().scene_id(),
                            &engine.assets,
                            order,
                        )?,
                        _ => ordinary,
                    };
                    ordinary
                        .add_custom_pass(
                            HookStage::BeforePostProcess,
                            depth_witness(&reference_depth),
                        )
                        .render();
                    ensure!(
                        engine
                            .renderer
                            .latest_rdg_diagnostics()
                            .is_some_and(|outcome| outcome.queue_submitted()),
                        "ordinary ADT submission failed"
                    );
                    #[cfg(feature = "test-support")]
                    let snapshot = if owned_consumer.is_some() {
                        CapturedView::Owned(extractor.capture_with_transparent_companions(
                            &frame,
                            &sample,
                            &engine.assets,
                            time,
                            companions,
                        )?)
                    } else {
                        CapturedView::Borrowed(
                            extracted_renderer.extract_view_with_transparent_companions(
                                &frame,
                                &mut extracted_view,
                                &sample,
                                &engine.assets,
                                time,
                                companions,
                            )?,
                        )
                    };
                    #[cfg(not(feature = "test-support"))]
                    let snapshot = CapturedView::Borrowed(extracted_renderer.extract_view(
                        &frame,
                        &mut extracted_view,
                        &sample,
                        &engine.assets,
                        time,
                    )?);
                    (frame.id(), snapshot)
                };
                let reference = read_attachments(&mut engine.renderer, &reference_depth)?;
                // The detached consumer still draws N after the ordinary source
                // world and its assets have advanced to N+1.
                if tick < FRAMES {
                    advance(&mut world, &mut engine, tick + 1)?;
                }
                let (serial, owned_pixels, evidence) = match snapshot {
                    CapturedView::Borrowed(snapshot) => {
                        #[cfg(feature = "test-support")]
                        let snapshot = match (mixed.as_mut(), gx, frozen_order) {
                            (Some(mix), Some(gx), Some(order)) => mix.wire_extracted(
                                snapshot,
                                gx,
                                publication.scene_id(),
                                order,
                                &ordered,
                            )?,
                            _ => snapshot,
                        };
                        let output = snapshot
                            .add_custom_pass(
                                HookStage::BeforePostProcess,
                                depth_witness(&extracted_depth),
                            )
                            .render_with_output()
                            .context("extracted projected view did not submit")?;
                        (output.submission_serial, None, None::<serde_json::Value>)
                    }
                    #[cfg(feature = "test-support")]
                    CapturedView::Owned(view) => {
                        let rendered = owned_consumer
                            .as_mut()
                            .context("missing owner for the captured view")?
                            .consume(OwnedFrame {
                                view,
                                gx_and_order: gx.zip(frozen_order),
                                report_gx: true,
                            })?;
                        ordered.set(rendered.ordered);
                        let pixels = rendered
                            .attachments
                            .context("owned view needs parity attachments")?;
                        (
                            rendered.times.submission_serial,
                            Some(pixels),
                            rendered.gx_evidence,
                        )
                    }
                };
                (publication, reference, serial, owned_pixels, evidence)
            };
            let extracted = match owned_pixels {
                Some(pixels) => pixels,
                None => read_attachments(&mut extracted_renderer, &extracted_depth)?,
            };

            let rgba_diff = differing_pixels(&reference.0, &extracted.0);
            let depth_diff = differing_pixels(&reference.1, &extracted.1);
            ensure!(
                rgba_diff == 0 && depth_diff == 0,
                "tick {tick}: {rgba_diff} RGBA8 and {depth_diff} Depth32Float pixels differed"
            );
            let coverage = reference
                .1
                .chunks_exact(4)
                .filter(|bytes| {
                    f32::from_le_bytes((*bytes).try_into().expect("four depth bytes")) > 0.
                })
                .count();
            let colored = reference
                .0
                .chunks_exact(4)
                .filter(|rgba| rgba[..3] != [0, 0, 0])
                .count();
            ensure!(
                coverage > 0 && colored > 0,
                "tick {tick}: terrain did not contribute color and depth"
            );
            ensure!(
                reference_view.submission_serial() == u64::from(tick)
                    && extracted_serial == u64::from(tick),
                "tick {tick}: lost the ordered ADT view submission"
            );
            let row = json!({
                "source_tick": time.frame_count,
                "source_seconds": f64::from(tick) / 60.,
                "scene": publication.scene_id(),
                "publication": publication.publication(),
                "submission": extracted_serial,
                "producer_advanced_before_extracted_submission": tick < FRAMES,
                "rgba8_diff_pixels": rgba_diff,
                "depth32float_diff_pixels": depth_diff,
                "nonblack_rgb_pixels": colored,
                "positive_reverse_z_pixels": coverage,
            });
            #[cfg(feature = "test-support")]
            let row = if let Some(mix) = &mixed {
                let mut row = row;
                row["mixed"] = match &_gx_evidence {
                    Some(evidence) => mix.evidence_with_extracted(tick, ordered.get(), evidence)?,
                    None => mix.evidence(tick, ordered.get())?,
                };
                row
            } else {
                row
            };
            rows.push(row);
            #[cfg(feature = "test-support")]
            if let (Some(mix), Some(gx)) = (mixed.as_mut(), ablation_gx) {
                mix.hide_translucent(&mut terrain, &engine.assets);
                let mut ablation = ViewInstance::new();
                let frame = terrain.publish_frame();
                let order = mix.freeze_order(&frame, camera_world)?;
                let view = engine
                    .renderer
                    .begin_view(
                        myth::renderer::ViewWorld::with_transparent_companions(
                            &frame,
                            order.depth_companions(),
                        ),
                        &mut ablation,
                        &sample,
                        &engine.assets,
                        time,
                    )
                    .context("transparency ablation view unavailable")?;
                mix.wire_live(view, gx, frame.id().scene_id(), &engine.assets, &order)?
                    .render();
                ensure!(
                    ablation.submission_serial() == 1,
                    "transparency ablation did not submit"
                );
                let pixels = engine.renderer.readback_pixels()?;
                let changed = differing_pixels(&reference.0, &pixels);
                ensure!(
                    changed > 0,
                    "source transparency did not contribute visible pixels"
                );
                translucent_visible_pixels = Some(changed);
            }
        }
        #[cfg(feature = "test-support")]
        if let Some(consumer) = owned_consumer {
            consumer.finish()?;
        }
        ensure!(
            world.residency_diagnostics()["resident"] == resident,
            "resident ADT set changed"
        );
        ensure!(
            world.stats().load_errors.is_empty(),
            "source load reported errors"
        );

        #[cfg(feature = "test-support")]
        let snapshot_mode = match harness_mode {
            HarnessMode::Borrowed => "borrowed",
            HarnessMode::Serial => "serial",
            HarnessMode::Threaded => "threaded",
            HarnessMode::Timing(..) => unreachable!("timing owns a separate report"),
        };
        #[cfg(not(feature = "test-support"))]
        let snapshot_mode = "borrowed";
        let report = json!({
            "scope": if mixed_requested {
                "Streamed rigid terrain, admitted retained WMO and independent rigid M2 source-order batches; neutral globals"
            } else {
                "Rigid wow/terrain_source cells only, with isolated neutral scene globals"
            },
            "backend": "Vulkan",
            "snapshot_mode": snapshot_mode,
            "adapter": adapter.name,
            "adapter_driver": adapter.driver_info,
            "size": [WIDTH, HEIGHT],
            "camera_eye_wow": EYE,
            "camera_look_wow": LOOK,
            "resident": resident,
            "full_source_world_census": census,
            "projected_terrain_cells": cells.len(),
            "frames": rows,
        });
        #[cfg(feature = "test-support")]
        let report = {
            let mut report = report;
            if let Some(changed) = translucent_visible_pixels {
                report["rgba8_pixels_changed_when_transparency_hidden"] = json!(changed);
            }
            report
        };
        let file = File::create_new(&output)?;
        serde_json::to_writer_pretty(file, &report)?;
        println!(
            "Verified {FRAMES} streamed ADT frames at {} × {}. {}",
            WIDTH,
            HEIGHT,
            output.display()
        );
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> anyhow::Result<()> {
    native::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
