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

    let mut rain = pass(vec![quad([-1., -1., 1., 1.], 0.2, [0.; 4], FxBlend::Add)]);
    // Reserve a patch of the open background with a depth-writing effect.
    let mut occluder = quad([0.25, 0.25, 0.75, 0.75], 0.2, [0.; 4], FxBlend::Add);
    occluder.depth_write = true;
    let mut occluders = pass(vec![occluder]);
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
        let published = beacons.capture_paint();
        engine.update(0.);
        engine
            .compose_frame()
            .expect("scene camera")
            .add_custom_pass(HookStage::BeforePostProcess, |graph, bb| {
                let (color, depth) = rain
                    .wire_world_gamma_hdr(graph, bb.scene_color.unwrap(), bb.scene_depth, None)
                    .unwrap();
                assert_eq!(depth, bb.scene_depth);
                let (color, written) = occluders
                    .wire_world_gamma_hdr(graph, color, depth, None)
                    .unwrap();
                assert_ne!(written, depth);
                let (color, depth) = beacons
                    .wire_world_gamma_hdr(graph, color, written, Some(published))
                    .unwrap();
                assert_eq!(depth, written);
                GraphBlackboard {
                    scene_color: Some(color),
                    scene_depth: depth,
                    ..bb
                }
            })
            .render();
    }
    assert!(rain.frames_submitted >= 2 && occluders.frames_submitted >= 2);
    let pixels = engine.readback_pixels().expect("GPU readback");
    let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let occluded = pixel(16, 32);
    let exposed = pixel(48, 32);
    let foreground = pixel(16, 16);
    let behind_effect = pixel(48, 16);
    assert!(
        behind_effect[..3].iter().all(|&c| c < 5),
        "depth written by an effect must hide a later beacon: {behind_effect:?}"
    );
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
