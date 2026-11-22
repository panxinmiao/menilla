//! A scene's opaque depth must survive every HDR effect producer before a
//! later depth-tested effect consumes it, even when the earlier draws do not
//! write depth themselves (the rain/mist and boundary-beacon case).
use super::*;
use crate::surface_material::WowSurfaceMaterial;
use myth::prelude::*;
use myth::renderer::{graph::core::HookStage, RenderPath};
use myth::resources::{AntiAliasingMode, ToneMappingMode};

fn quad(bounds: [f32; 4], depth: f32, color: [f32; 4], blend: FxBlend) -> FxBatch {
    let [left, bottom, right, top] = bounds;
    FxBatch {
        blend,
        vertices: [
            ([left, bottom, depth], [0., 0.]),
            ([right, bottom, depth], [1., 0.]),
            ([right, top, depth], [1., 1.]),
            ([left, top, depth], [0., 1.]),
        ]
        .into_iter()
        .map(|(position, uv)| FxVertex {
            position,
            uv,
            color,
        })
        .collect(),
        indices: vec![0, 1, 2, 0, 2, 3],
        depth_test: true,
        depth_write: false,
        ..Default::default()
    }
}

fn pass(batches: Vec<FxBatch>) -> WowEffectPass {
    let mut pass = WowEffectPass::new(vec![FxTexture {
        width: 1,
        height: 1,
        rgba: vec![255; 4],
        mipmaps: vec![],
    }]);
    pass.set_frame(FxFrame { batches }, Mat4::IDENTITY.to_cols_array_2d());
    pass
}

fn render_hdr_chain<const N: usize>(
    engine: &mut Engine,
    direct_weather: Option<[&mut WowEffectPass; 2]>,
    passes: [&mut WowEffectPass; N],
) {
    engine.update(0.);
    engine
        .compose_frame()
        .expect("scene camera")
        .add_custom_pass(HookStage::BeforePostProcess, move |graph, bb| {
            let (mut color, mut depth) = (bb.scene_color.unwrap(), bb.scene_depth);
            for weather in direct_weather.into_iter().flatten() {
                let input = (color, depth);
                (color, depth) = weather
                    .wire_weather_gamma_hdr(graph, color, depth)
                    .expect("shared HDR scene/depth");
                assert!(depth.is_some());
                assert_ne!(color, input.0, "weather draws a new color version");
                assert_eq!(depth, input.1, "weather depth attachment is read-only");
            }
            for pass in passes {
                (color, depth) = pass
                    .wire_gamma_hdr_with_depth(graph, color, depth)
                    .expect("same-grid HDR scene/depth");
            }
            GraphBlackboard {
                scene_color: Some(color),
                scene_depth: depth,
                ..bb
            }
        })
        .render();
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn gpu_hdr_chain_preserves_scene_occlusion_for_later_effects() {
    let settings = RendererSettings {
        path: RenderPath::HighFidelity,
        ..Default::default()
    };
    let mut engine = Engine::new(RendererInitConfig::default(), settings);
    pollster::block_on(engine.init_headless(64, 64, None)).expect("headless GPU");
    let geometry = engine
        .assets
        .geometries
        .add(Geometry::new_box(1.1, 2.0, 0.1));
    // The actual source surface shader supplies opaque depth. The left half of
    // the view is covered by a blue wall about two yards from the camera.
    let wall = WowSurfaceMaterial::default();
    wall.set_color(Vec4::new(0., 0., 1., 1.));
    let material = engine.assets.materials.add(Material::new_custom(wall));
    let scene = engine.scene_manager.create_active();
    scene.background.set_mode(BackgroundMode::color(0., 0., 0.));
    scene.tone_mapping.set_mode(ToneMappingMode::Linear);
    scene.tone_mapping.set_exposure(1.);
    scene.tone_mapping.set_gamma(1.);
    scene.bloom.set_enabled(false);
    scene.ssao.set_enabled(false);
    scene.ssgi.set_enabled(false);
    scene.ssr.set_enabled(false);
    scene.ssss.set_enabled(false);
    let wall = scene.add_mesh(Mesh::new(geometry, material));
    scene.edit_node(wall).set_position(-0.6, 0., -2.);
    let mut camera = Camera::new_perspective(60., 1., 0.1);
    camera.set_aa_mode(AntiAliasingMode::fxaa());
    let camera = scene.add_camera(camera);
    scene.active_camera = Some(camera);

    let rain_batch = quad(
        [-0.85, 0.3, 0.85, 0.8],
        0.15,
        [0.5, 0.4, 0.3, 1.],
        FxBlend::Mod2x,
    );
    let mist_batch = quad(
        [0.1, 0.26, 0.9, 0.82],
        0.2,
        [0.2, 0.5, 0.8, 0.5],
        FxBlend::Alpha,
    );
    let mut rain = pass(vec![rain_batch]);
    let mut mist = pass(vec![mist_batch]);
    let mut beacons = pass(vec![
        // Reverse-Z 0.025 is behind the blue wall (~0.05), but in front of the
        // empty background. The adjacent green piece is in front of the wall.
        quad([-1., -1., 1., 1.], 0.025, [1., 0., 0., 1.], FxBlend::Add),
        quad(
            [-0.75, 0.25, -0.25, 0.75],
            0.2,
            [0., 1., 0., 1.],
            FxBlend::Alpha,
        ),
    ]);

    for _ in 0..2 {
        render_hdr_chain(&mut engine, None, [&mut rain, &mut mist, &mut beacons]);
    }
    assert!(rain.frames_submitted >= 2 && mist.frames_submitted >= 2);
    let copied = engine
        .readback_pixels()
        .expect("GPU readback of separate copy passes");

    render_hdr_chain(&mut engine, Some([&mut rain, &mut mist]), [&mut beacons]);
    let pixels = engine
        .readback_pixels()
        .expect("GPU readback of separate direct passes");
    assert!(
        pixels == copied,
        "loading shared attachments must preserve gamma blending and opaque depth"
    );

    render_hdr_chain(&mut engine, None, [&mut mist, &mut rain, &mut beacons]);
    let reversed = engine
        .readback_pixels()
        .expect("GPU readback of reversed weather passes");
    assert!(
        pixels != reversed,
        "the overlapping weather draws must exercise blend order"
    );
    let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let occluded = pixel(16, 32);
    let exposed = pixel(48, 32);
    let foreground = pixel(16, 16);
    assert!(
        occluded[0] < 5 && occluded[2] > 150,
        "wall must hide rear beacon: {occluded:?}"
    );
    assert!(
        exposed[0] > 150 && exposed[1] < 5 && exposed[2] < 5,
        "uncovered rear beacon must remain visible: {exposed:?}"
    );
    assert!(
        foreground[1] > 150 && foreground[0] < 5 && foreground[2] < 5,
        "front beacon must remain visible over wall: {foreground:?}"
    );
}
