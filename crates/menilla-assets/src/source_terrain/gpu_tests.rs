use std::{path::PathBuf, sync::mpsc};

use myth::{
    prelude::*,
    renderer::{
        graph::core::{
            ExecuteContext, GraphBlackboard, HookStage, PassNode, RenderGraph, TextureNodeId,
        },
        GpuDrivenMode, RenderPath, RendererInitConfig, RendererSettings, ViewInstance,
    },
    resources::{AntiAliasingMode, ToneMappingMode},
};

use crate::{
    model_lighting::{pack_model_core_rows, ModelLightHeader, LIGHT_HEADER_ROWS},
    publish_terrain_tile_cached,
    source_light_gpu::SourceLightPublisher,
    wow_to_myth, LayerCache,
};

const SIZE: u32 = 128;
const DEPTH_ROW: u32 = SIZE * 4;
const DEPTH_BYTES: u64 = (DEPTH_ROW * SIZE) as u64;

struct DepthTap<'a> {
    buffer: &'a wgpu::Buffer,
    source: TextureNodeId,
}

impl PassNode<'_> for DepthTap<'_> {
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: ctx.get_texture(self.source),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::DepthOnly,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(DEPTH_ROW),
                    rows_per_image: Some(SIZE),
                },
            },
            wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
        );
    }
}

fn copy_depth<'a>(
    buffer: &'a wgpu::Buffer,
) -> impl FnOnce(&mut RenderGraph<'a>, GraphBlackboard) -> GraphBlackboard + 'a {
    move |graph, bb| {
        graph.add_pass("source terrain depth witness", |builder| {
            let source = builder.read_texture(bb.scene_depth.expect("source terrain scene depth"));
            builder.mark_side_effect();
            (DepthTap { buffer, source }, ())
        });
        bb
    }
}

fn read_frame(engine: &mut Engine, buffer: &wgpu::Buffer) -> (Vec<u8>, Vec<u8>) {
    let color = engine.readback_pixels().unwrap();
    let slice = buffer.slice(..);
    let (sender, receiver) = mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap()
    });
    engine
        .renderer
        .device()
        .unwrap()
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    receiver.recv().unwrap().unwrap();
    let depth = slice.get_mapped_range().to_vec();
    buffer.unmap();
    assert_eq!(color.len(), (SIZE * SIZE * 4) as usize);
    assert_eq!(depth.len(), DEPTH_BYTES as usize);
    (color, depth)
}

fn ordinary_frame(engine: &mut Engine, depth: &wgpu::Buffer) -> (Vec<u8>, Vec<u8>) {
    engine
        .compose_frame()
        .unwrap()
        .add_custom_pass(HookStage::BeforeTransparent, copy_depth(depth))
        .render();
    assert!(
        engine
            .renderer
            .latest_rdg_diagnostics()
            .is_some_and(|frame| frame.queue_submitted()),
        "ordinary terrain scene must submit",
    );
    read_frame(engine, depth)
}

fn extracted_frame(
    engine: &mut Engine,
    depth: &wgpu::Buffer,
    view: &mut ViewInstance,
    after_extract: impl FnOnce(),
) -> (Vec<u8>, Vec<u8>) {
    let time = engine.frame_time();
    let extracted = {
        let frame = engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .publish_frame();
        let scene = frame.scene();
        let camera = scene.active_camera.unwrap();
        let sample = scene
            .camera(camera)
            .unwrap()
            .sample_for_world(&scene.world_transform(camera).unwrap())
            .unwrap();
        engine
            .renderer
            .extract_view(&frame, view, &sample, &engine.assets, time)
            .expect("extract authored terrain arrays and their source lighting generation")
    };
    after_extract();
    extracted
        .add_custom_pass(HookStage::BeforeTransparent, copy_depth(depth))
        .render_with_output()
        .expect("extracted terrain view must submit");
    read_frame(engine, depth)
}

#[test]
#[ignore = "requires read-only installed WoW MPQs and a native GPU"]
fn installed_adt_ordinary_and_extracted_terrain_match_color_depth_and_light_generations() {
    let data = std::env::var_os("MYTH_WOW_DATA")
        .map(PathBuf::from)
        .or_else(benilla_formats::wow_data)
        .expect("installed read-only Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let mut anchor = [-8949.95, -132.49, 0.];
    let (x, y) = benilla_formats::world_to_tile(anchor[0], anchor[1]);
    let tile = benilla_formats::load_tile_mesh(&mut chain, "Azeroth", x, y).unwrap();
    anchor[2] = benilla_formats::terrain_height_at(&tile.chunks, anchor).unwrap();
    let origin = wow_to_myth(anchor);
    let source = format!("World\\Maps\\Azeroth\\Azeroth_{x}_{y}.adt");

    let mut engine = Engine::new(
        RendererInitConfig::default(),
        RendererSettings {
            path: RenderPath::HighFidelity,
            gpu_driven: GpuDrivenMode::Off,
            ..Default::default()
        },
    );
    pollster::block_on(engine.init_headless(SIZE, SIZE, None)).unwrap();
    let mut lights = SourceLightPublisher::new();
    let mut header = ModelLightHeader {
        rows: [[0.; 4]; LIGHT_HEADER_ROWS],
    };
    pack_model_core_rows(&mut header.rows, [0.27; 3], [0.23; 3], -Vec3::Y);
    let eye = Vec3::new(30., 65., 45.);
    lights.publish_frame(&header, eye + origin, &[]).unwrap();

    // Exercise the same packed tile payload and asset publication as the
    // residency worker, with the real layer, alpha and shadow arrays.
    let terrain = publish_terrain_tile_cached(
        &mut chain,
        &tile.chunks,
        &source,
        &engine.assets,
        origin,
        lights.bindings(),
        &mut LayerCache::default(),
    )
    .unwrap();
    let prefab = engine.assets.prefabs.get(terrain.handle).unwrap();
    let depth = engine
        .renderer
        .device()
        .unwrap()
        .create_buffer(&wgpu::BufferDescriptor {
            label: Some("source terrain depth witness"),
            size: DEPTH_BYTES,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
    let scene = engine.scene_manager.create_active();
    scene.instantiate(prefab.as_ref());
    scene.set_background_color(0., 0., 0.);
    scene.tone_mapping.set_mode(ToneMappingMode::Linear);
    scene.tone_mapping.set_film_grain(0.);
    scene.bloom.set_enabled(false);
    scene.ssao.set_enabled(false);
    scene.ssgi.set_enabled(false);
    scene.ssr.set_enabled(false);
    scene.ssss.set_enabled(false);
    let mut camera = Camera::new_perspective(60., 1., 0.1);
    camera.aa_mode = AntiAliasingMode::None;
    let camera = scene.add_camera(camera);
    scene
        .edit_node(camera)
        .set_position_vec(eye)
        .look_at(Vec3::ZERO);
    scene.active_camera = Some(camera);
    engine.update(0.);

    let mut view = ViewInstance::new();
    let ordinary = ordinary_frame(&mut engine, &depth);
    let covered = ordinary
        .1
        .chunks_exact(4)
        .filter(|bytes| f32::from_le_bytes((*bytes).try_into().unwrap()) > 0.)
        .count();
    assert!(
        covered > SIZE as usize,
        "the installed terrain must visibly write depth"
    );

    pack_model_core_rows(&mut header.rows, [0.75, 0.3, 0.08], [0.11; 3], -Vec3::Y);
    let frozen = extracted_frame(&mut engine, &depth, &mut view, || {
        lights.publish_frame(&header, eye + origin, &[]).unwrap();
    });
    assert!(
        frozen == ordinary,
        "extraction must retain exact previous color and Depth32"
    );

    let relit = ordinary_frame(&mut engine, &depth);
    let color_changes = ordinary
        .0
        .chunks_exact(4)
        .zip(relit.0.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        color_changes > SIZE as usize,
        "the new lighting must visibly affect the real tile"
    );
    assert!(relit.1 == ordinary.1, "lighting only must preserve depth");
    let extracted_relit = extracted_frame(&mut engine, &depth, &mut view, || {});
    assert!(
        extracted_relit == relit,
        "the next extraction must use the new source lighting"
    );
    eprintln!(
        "SOURCE_TERRAIN_EXTRACTED_PARITY source={source} cells={} chunks={} covered={covered} relit={color_changes} pixels={}",
        prefab.nodes[0].children_indices.len(), terrain.chunks.len(), SIZE * SIZE,
    );
}
