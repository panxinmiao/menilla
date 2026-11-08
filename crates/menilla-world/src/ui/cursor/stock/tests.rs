use super::*;
use menilla_assets::{
    SharedSceneClock,
    appearance::client::{self, ClientAppearanceRequest},
    material_animation::ModelAnimationKind,
    model_lighting::{LIGHT_HEADER_ROWS, ModelLightHeader},
    source_light_gpu::SourceLightPublisher,
    surface_material::WowSurfaceMaterial,
};
use myth::{
    prelude::*,
    resources::{AntiAliasingMode, MaterialHandle},
};

fn handles(scene: &Scene, root: NodeHandle) -> Vec<MaterialHandle> {
    let mut pending = vec![root];
    let mut out = vec![];
    while let Some(node) = pending.pop() {
        if let Some(view) = scene.node(node) {
            pending.extend_from_slice(view.children());
        }
        if let Some(mesh) = scene.mesh(node) {
            out.push(mesh.material);
        }
    }
    out
}
#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_identical_model_instances_highlight_only_the_selected_half_and_reset_exactly() {
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut chain = Chain::open(&data).unwrap();
    let decoded = client::prepare(
        &mut chain,
        r"Character\Human\Male\HumanMale.mdx",
        &ClientAppearanceRequest {
            race: 1,
            sex: 0,
            ..Default::default()
        },
    )
    .unwrap()
    .decoded;
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(256, 192, None)).unwrap();
    let mut lights = SourceLightPublisher::new();
    let mut header = ModelLightHeader {
        rows: [[0.; 4]; LIGHT_HEADER_ROWS],
    };
    header.rows[0] = [0.12, 0.1, 0.08, 0.];
    header.rows[1] = [0.05, 0.05, 0.05, 0.];
    header.rows[2] = [0., 0., 1., 0.];
    lights
        .publish_frame(&header, Vec3::new(0., 1., 5.), &[])
        .unwrap();
    let model = menilla_assets::publish_decoded_appearance(
        &engine.assets,
        "actual twin human highlight",
        &decoded,
    )
    .unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    let mut camera = Camera::new_perspective(40., 256. / 192., 0.1);
    camera.set_aa_mode(AntiAliasingMode::None);
    let camera = scene.add_camera(camera);
    scene
        .edit_node(camera)
        .set_position(0., 1.1, 6.)
        .look_at(Vec3::new(0., 1.1, 0.));
    scene.active_camera = Some(camera);
    let prefab = engine.assets.prefabs.get(model.handle).unwrap();
    let shared_materials: Vec<_> = prefab
        .nodes
        .iter()
        .filter_map(|node| node.mesh.as_ref().map(|mesh| mesh.material))
        .collect();
    let roots = [
        scene.instantiate(prefab.as_ref()),
        scene.instantiate(prefab.as_ref()),
    ];
    for (i, root) in roots.into_iter().enumerate() {
        scene
            .edit_node(root)
            .set_position(if i == 0 { -1.1 } else { 1.1 }, 0., 0.);
        model
            .attach_runtime_with_lighting(
                scene,
                &engine.assets,
                root,
                camera,
                SharedSceneClock::default(),
                ModelAnimationKind::Unit,
                lights.bindings(),
            )
            .unwrap();
    }
    let owned = [handles(scene, roots[0]), handles(scene, roots[1])];
    assert!(!owned[0].is_empty());
    assert!(
        owned[0].iter().all(|h| !owned[1].contains(h)),
        "actual Mesh handles are per-instance, despite one prefab"
    );
    assert!(
        owned
            .iter()
            .flatten()
            .all(|h| !shared_materials.contains(h)),
        "neither instance writes the shared prefab lease"
    );
    let mut gamma = crate::presentation::SourceGammaPresentation::default();
    engine.update(0.);
    let compose = |engine: &mut Engine,
                   gamma: &mut crate::presentation::SourceGammaPresentation| {
        gamma.compose(engine).unwrap().render();
        engine.renderer.readback_pixels().unwrap()
    };
    for _ in 0..3 {
        let _ = compose(&mut engine, &mut gamma);
    }
    let base = compose(&mut engine, &mut gamma);
    assert_eq!(
        base,
        compose(&mut engine, &mut gamma),
        "same-clock full/full GPU control must settle before highlight comparison"
    );
    let publish = |engine: &Engine, updates: &[(NodeHandle, bool)]| {
        assert!(
            crate::runtime::wow_material_animation::set_source_highlights(
                engine.scene_manager.active_scene().unwrap(),
                updates
            )
        );
    };
    publish(&engine, &[(roots[0], true)]);
    let selected = compose(&mut engine, &mut gamma);
    let changes = |a: &[u8], b: &[u8]| {
        let mut halves = [0usize; 2];
        for (i, (a, b)) in a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate() {
            if a != b {
                halves[usize::from(i % 256 >= 128)] += 1;
            }
        }
        halves
    };
    let changed = changes(&base, &selected);
    assert!(
        changed[0] > 0,
        "selected actual human must brighten in GPU pixels"
    );
    assert_eq!(
        changed[1], 0,
        "identical unselected human is pixel-identical"
    );
    let scene = engine.scene_manager.active_scene().unwrap();
    for h in &owned[0] {
        assert_ne!(
            engine
                .assets
                .materials
                .get(*h)
                .unwrap()
                .as_custom::<WowSurfaceMaterial>()
                .unwrap()
                .source_tag()
                & 0x8000_0000,
            0
        );
    }
    for h in &owned[1] {
        assert_eq!(
            engine
                .assets
                .materials
                .get(*h)
                .unwrap()
                .as_custom::<WowSurfaceMaterial>()
                .unwrap()
                .source_tag()
                & 0x8000_0000,
            0
        );
    }
    // A clear for one reason plus a retained reason on the same actual root
    // still brightens. This also exercises the batched descendant traversal.
    assert!(
        crate::runtime::wow_material_animation::set_source_highlights(
            scene,
            &[(roots[0], false), (roots[0], true)]
        )
    );
    assert_eq!(selected, compose(&mut engine, &mut gamma));
    publish(&engine, &[(roots[0], false), (roots[1], true)]);
    let switched = compose(&mut engine, &mut gamma);
    let changed = changes(&base, &switched);
    assert_eq!(changed[0], 0);
    assert!(changed[1] > 0);
    publish(&engine, &[(roots[1], false)]);
    assert_eq!(
        base,
        compose(&mut engine, &mut gamma),
        "clearing the last reason restores the exact same-clock GPU output"
    );
}
