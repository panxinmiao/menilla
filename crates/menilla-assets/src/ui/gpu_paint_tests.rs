use super::*;
use crate::ui::{source_text::SHEET_SIZE, FONT_ATLAS_TEXTURE, FULL_UV};
use myth::prelude::*;
use myth::renderer::{graph::core::HookStage, RenderPath};
use myth::resources::AntiAliasingMode;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn quad(texture: usize, bounds: [f32; 4], uv: [[f32; 2]; 4]) -> Draw {
    let [left, top, right, bottom] = bounds;
    Draw {
        corners: [[left, top], [right, top], [right, bottom], [left, bottom]],
        uv,
        colors: [[1.; 4]; 4],
        texture,
        blend: BlendMode::Blend,
        circular: false,
        desaturated: false,
        clip: [0., 0., 64., 64.],
        circle_rect: None,
    }
}

struct AbortBeforeSubmit;

impl<'a> PassNode<'a> for AbortBeforeSubmit {
    fn execute(&self, _: &ExecuteContext, _: &mut wgpu::CommandEncoder) {
        panic!("abort after UI preparation");
    }
}

#[test]
#[ignore = "requires a native headless GPU"]
fn stock_paint_retries_pixels_and_font_cells_after_an_aborted_graph() {
    fn assert_send<T: Send>() {}
    assert_send::<UiPaintFrame>();
    assert_send::<InstalledUiPaint>();

    let settings = RendererSettings {
        path: RenderPath::HighFidelity,
        ..Default::default()
    };
    let mut engine = Engine::new(RendererInitConfig::default(), settings);
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    let mut camera = Camera::new_perspective(45., 1., 0.1);
    camera.set_aa_mode(AntiAliasingMode::None);
    scene.active_camera = Some(scene.add_camera(camera));
    engine.update(0.);

    let green = TexturePixels {
        wrap: false,
        width: 1,
        height: 1,
        rgba: vec![0, 255, 0, 255],
    };
    let textures = [green];
    let a = 0.5 / SHEET_SIZE as f32;
    let b = 1.5 / SHEET_SIZE as f32;
    let draws = [
        quad(0, [0., 0., 32., 64.], FULL_UV),
        quad(FONT_ATLAS_TEXTURE, [32., 0., 64., 32.], [[a, a]; 4]),
        quad(FONT_ATLAS_TEXTURE, [32., 32., 64., 64.], [[b, a]; 4]),
    ];
    let cell = |x, rgba: [u8; 4]| CellUpload {
        image: FONT_ATLAS_TEXTURE,
        x,
        y: 0,
        w: 1,
        h: 1,
        rgba: rgba.to_vec(),
    };
    let mut source = UiPaintPublisher::default();
    let discarded = source.capture(
        &draws,
        &[],
        &textures,
        None,
        vec![cell(0, [255, 0, 0, 255]), cell(1, [255, 0, 255, 255])],
    );
    let original_glyphs = Arc::downgrade(&discarded.glyphs[0].cells);
    drop(discarded);
    let first = source.capture(
        &draws,
        &[],
        &textures,
        None,
        vec![cell(1, [0, 0, 255, 255])],
    );
    let retry = source.capture(&draws, &[], &textures, None, vec![]);
    assert!(Arc::ptr_eq(&first.textures, &retry.textures));
    assert!(Arc::ptr_eq(&first.glyphs, &retry.glyphs));
    assert!(Arc::ptr_eq(
        &first.glyphs[0].cells,
        &original_glyphs.upgrade().unwrap()
    ));

    let mut render = RenderData::default();
    source.acknowledge(render.install_paint(first));
    assert!(source.glyphs.is_empty());
    assert_eq!(render.font_uploads.len(), 2);
    let aborted = catch_unwind(AssertUnwindSafe(|| {
        engine
            .compose_frame()
            .unwrap()
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                let paint = render.wire_background(graph, bb);
                let surface = graph.add_pass("Abort after the UI", |builder| {
                    builder.read_texture(paint.surface_out);
                    (
                        AbortBeforeSubmit,
                        builder.replace_texture(bb.surface_out, "Aborted UI output"),
                    )
                });
                GraphBlackboard {
                    surface_out: surface,
                    ..paint
                }
            })
            .render();
    }))
    .unwrap_err();
    assert_eq!(
        aborted.downcast_ref::<&str>(),
        Some(&"abort after UI preparation")
    );
    let gpu = render.gpu.as_ref().unwrap();
    assert_eq!(gpu.textures.len(), 1);
    assert_eq!(gpu.uploaded_textures, 0);
    assert_eq!(render.font_uploads.len(), 2);
    assert_eq!(render.submitted_frames(), 0);

    source.acknowledge(render.install_paint(retry));
    assert_eq!(render.font_uploads.len(), 2, "resending accepted batches");
    engine
        .compose_frame()
        .unwrap()
        .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
            render.wire(graph, bb, None)
        })
        .render();

    assert_eq!(render.submitted_frames(), 1);
    assert_eq!(render.gpu.as_ref().unwrap().uploaded_textures, 1);
    assert!(render.font_uploads.is_empty());
    let pixels = engine.readback_pixels().unwrap();
    let tex = &pixels[(32 * 64 + 16) * 4..][..4];
    let original = &pixels[(16 * 64 + 48) * 4..][..4];
    let overwritten = &pixels[(48 * 64 + 48) * 4..][..4];
    assert!(tex[1] > 240 && tex[0] < 5 && tex[2] < 5, "{tex:?}");
    assert!(
        original[0] > 240 && original[1] < 5 && original[2] < 5,
        "{original:?}"
    );
    assert!(
        overwritten[2] > 240 && overwritten[0] < 5 && overwritten[1] < 5,
        "{overwritten:?}"
    );
}
