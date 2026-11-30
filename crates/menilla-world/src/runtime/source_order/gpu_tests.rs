//! Small real-GPU fixtures for the source-order consumer. These assert visible
//! blending/depth behavior rather than a second copy of the key comparator.
use super::*;
use menilla_assets::surface_material::WowSurfaceMaterial;
use myth::{
    assets::MaterialHandle,
    renderer::{
        GpuDrivenMode, RenderPath, RendererInitConfig, RendererSettings, TransparentCompanion,
        graph::core::{
            HookStage, RdgAttemptOutcome, RdgRenderWorldRebuildReason, RdgSceneSubmissionBackend,
            RdgSceneSubmissionFamily,
        },
    },
    resources::AntiAliasingMode,
    scene::{BehaviorMetadata, BehaviorOwner},
};

const SIZE: u32 = 32;

#[test]
#[ignore = "requires a native GPU adapter"]
fn published_placement_alpha_matches_material_fade_and_replays_on_two_views() {
    use menilla_assets::{
        model_lighting::{LIGHT_HEADER_ROWS, ModelLightHeader},
        source_light_gpu::SourceLightPublisher,
    };
    use myth::renderer::{OwnedViewExtractor, ViewInstance};

    let mut fixture = Fixture::new(false);
    let engine = &mut fixture.engine;
    let mut light = SourceLightPublisher::new();
    let mut header = ModelLightHeader {
        rows: [[0.; 4]; LIGHT_HEADER_ROWS],
    };
    header.rows[0] = [1.; 4];
    header.rows[2] = [0., -1., 0., 0.];
    let bindings = light.bindings();
    let slot = bindings.placement_alphas.allocate();
    let paint = surface(Vec3::X, false).with_source_lighting(bindings.clone());
    paint.set_instance(Vec4::ONE);
    paint.set_model_flags(Vec4::W); // Fullbright with the world binding.
    let material = engine.assets.materials.add(Material::new_custom(paint));
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    scene.mesh_mut(fixture.red).unwrap().material = material;
    scene.edit_node(fixture.blue).set_visible(false);
    engine.update(0.);
    let time = engine.frame_time();
    let frame = engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .publish_frame();
    let camera = frame
        .scene()
        .camera(frame.scene().active_camera.unwrap())
        .unwrap()
        .sample_for_world(&fixture.camera_world)
        .unwrap();
    let asset = engine.assets.materials.get(material).unwrap();
    let paint = asset.as_custom::<WowSurfaceMaterial>().unwrap();
    let extract = || {
        OwnedViewExtractor::default()
            .extract_world(&frame, &engine.assets, time)
            .unwrap()
    };
    light.publish_prepacked_frame(&header, &[]).unwrap();
    paint.set_instance(Vec3::ONE.extend(0.25));
    let authored_a = extract();
    paint.set_instance(Vec4::ONE);
    let authored_b = extract();
    assert!(
        !paint.bind_placement_alpha(
            &SourceLightPublisher::new()
                .bindings()
                .placement_alphas
                .allocate()
        )
    );
    assert!(paint.bind_placement_alpha(&slot));
    let revision = paint.publication_gate().idle_revision().unwrap();
    let mut primes = crate::runtime::source_zfill::DepthPrimes::default();
    let mut extract_placement = |expected| {
        primes.sync_nodes(frame.scene(), &engine.assets, [fixture.red]);
        assert_eq!(primes.material(fixture.red).is_some(), expected);
        OwnedViewExtractor::default()
            .extract_world_with_transparent_companions(&frame, &engine.assets, time, primes.draws())
            .unwrap()
    };
    slot.set(0.25);
    light.publish_prepacked_frame(&header, &[]).unwrap();
    let table_a = extract_placement(true);
    slot.set(1.);
    light.publish_prepacked_frame(&header, &[]).unwrap();
    let table_b = extract_placement(false);
    assert_eq!(paint.publication_gate().idle_revision(), Some(revision));
    assert_eq!(paint.effective_instance().w, 1.);
    // Hold placement alpha fixed and feed real source-light ambient into
    // WowSurfaceMaterial's outdoor WMO path. Only the shared header changes.
    paint.set_model_flags(Vec4::X);
    slot.set(0.75);
    header.rows[0] = [0.125, 0.125, 0.125, 1.];
    light.publish_prepacked_frame(&header, &[]).unwrap();
    let light_a = extract();
    header.rows[0] = [0.75, 0.75, 0.75, 1.];
    light.publish_prepacked_frame(&header, &[]).unwrap();
    let light_b = extract();
    let light_b_again = extract();

    let mut first = ViewInstance::new();
    let mut second = ViewInstance::new();
    let mut render =
        |world: &myth::renderer::RenderWorldFrame, view: &mut ViewInstance, primed: bool| {
            let mut observed = false;
            engine
                .renderer
                .begin_view(world, view, &camera, &engine.assets, time)
                .unwrap()
                .with_transparent_order_provider(|accepted| {
                    let companions = (0..accepted.draws.len())
                        .filter(|&i| accepted.is_companion(i) == Some(true))
                        .count();
                    assert_eq!(companions, usize::from(primed));
                    assert!(
                        accepted
                            .draws
                            .iter()
                            .all(|draw| draw.draw.node == fixture.red)
                    );
                    observed = true;
                    TransparentOrderCohort::new(accepted.frame.scene_id(), Vec::new()).unwrap()
                })
                .render_with_output()
                .unwrap();
            assert!(observed);
            engine.renderer.readback_pixels().unwrap()
        };
    let a = render(&authored_a, &mut first, false);
    let b = render(&authored_b, &mut first, false);
    assert_ne!(
        a, b,
        "the two authored alpha values must change actual pixels"
    );
    for view in [&mut first, &mut second] {
        let initial = render(&table_a, view, true);
        let advanced = render(&table_b, view, false);
        let replay = render(&table_a, view, true);
        let original = render(&authored_a, view, false);
        let renewed = render(&table_b, view, false);
        let center = ((SIZE / 2 * SIZE + SIZE / 2) * 4) as usize;
        eprintln!(
            "placement reference A/B, table A/B/A, original light replay: {:?}",
            [&a, &b, &initial, &advanced, &replay, &original]
                .map(|pixels| &pixels[center..center + 4])
        );
        assert!(
            initial == a && advanced == b && replay == a && original == a && renewed == b,
            "world placement rows and authored material must produce identical pixels"
        );
        let dim = render(&light_a, view, false);
        let bright = render(&light_b, view, false);
        assert!(bright[center] > dim[center] && dim[center] > 0);
        assert_eq!(dim, render(&light_a, view, false));
        assert_eq!(bright, render(&light_b, view, false));
        assert_eq!(bright, render(&light_b_again, view, false));
        eprintln!(
            "native source light A/B/A/B center red: {}/{}/{}/{}",
            dim[center], bright[center], dim[center], bright[center]
        );
    }
}

struct Fixture {
    engine: Engine,
    camera_world: Affine3A,
    red: NodeHandle,
    blue: NodeHandle,
    red_material: MaterialHandle,
}
fn surface(rgb: Vec3, depth_write: bool) -> WowSurfaceMaterial {
    let material = WowSurfaceMaterial::default();
    material.set_color(rgb.extend(1.));
    material.set_instance(Vec4::new(1., 1., 1., 0.5));
    {
        let mut settings = material.settings_mut();
        settings.alpha_mode = AlphaMode::Blend;
        settings.blend_state = Some(wgpu::BlendState::ALPHA_BLENDING);
        settings.depth_write = depth_write;
        settings.side = Side::Double;
    }
    material
}
impl Fixture {
    fn new(depth_write: bool) -> Self {
        let mut engine = Engine::new(
            RendererInitConfig::default(),
            RendererSettings {
                path: RenderPath::HighFidelity,
                ..Default::default()
            },
        );
        pollster::block_on(engine.init_headless(SIZE, SIZE, None)).expect("headless ordering GPU");
        let red_material = engine
            .assets
            .materials
            .add(Material::new_custom(surface(Vec3::X, depth_write)));
        let blue_material = engine
            .assets
            .materials
            .add(Material::new_custom(surface(Vec3::Z, false)));
        let geometry = engine.assets.geometries.add(Geometry::new_plane(4., 4.));
        let scene = engine.scene_manager.create_active();
        scene.set_background_color(0., 0., 0.);
        crate::atmosphere::Atmosphere::configure_scene(scene);
        let root = scene.create_node_with_name("source model");
        let red = scene.add_mesh_to_parent(Mesh::new(geometry, red_material), root);
        let blue = scene.add_mesh_to_parent(Mesh::new(geometry, blue_material), root);
        let mut camera = Camera::new_perspective(45., 1., 0.1);
        camera.aa_mode = AntiAliasingMode::None;
        let camera = scene.add_camera(camera);
        scene
            .edit_node(camera)
            .set_position(0., 0., 5.)
            .look_at(Vec3::ZERO);
        scene.active_camera = Some(camera);
        let mut metadata = BehaviorMetadata::new("fixture source batches");
        metadata.owner = BehaviorOwner::Node(root);
        scene
            .add_behavior(
                metadata,
                Bindings::new(
                    root,
                    // The red's high plane loses under depth fill; its farther centre
                    // wins in a NoDepthFill model frame. Physical quads are coincident.
                    vec![
                        Batch {
                            node: red,
                            order: BatchOrder {
                                plane: 1,
                                depth_write,
                                center: [1., 0., 0.].map(f32::to_bits),
                                ..Default::default()
                            },
                            pivot: Vec3::ZERO,
                            instance: 1,
                            primes_depth: depth_write,
                        },
                        Batch {
                            node: blue,
                            order: BatchOrder {
                                plane: 0,
                                center: [-1., 0., 0.].map(f32::to_bits),
                                ..Default::default()
                            },
                            pivot: Vec3::ZERO,
                            instance: 1,
                            primes_depth: false,
                        },
                    ],
                ),
            )
            .unwrap();
        engine.update(0.);
        let camera_world = engine
            .scene_manager
            .active_scene()
            .unwrap()
            .world_transform(camera)
            .unwrap();
        Self {
            engine,
            camera_world,
            red,
            blue,
            red_material,
        }
    }
    fn source(&mut self, order: &mut SourceOrder) -> [u8; 4] {
        order.prepare_scene(
            self.engine.scene_manager.active_scene_mut().unwrap(),
            &self.engine.assets,
        );
        let (composer, prepared) = self
            .engine
            .compose_frame_with_companions(order.depth_companions(), |frame| {
                order.freeze(frame, self.camera_world).unwrap()
            })
            .unwrap();
        composer
            .with_transparent_order_provider(move |view| order.resolve_frozen(&prepared, view))
            .render();
        self.center_pixel()
    }
    fn source_eager(&mut self, order: &mut SourceOrder) -> [u8; 4] {
        let cohort = order.prepare(
            self.engine.scene_manager.active_scene_mut().unwrap(),
            &self.engine.assets,
            self.camera_world,
        );
        self.render(cohort, false, order.depth_companions())
    }
    fn render(
        &mut self,
        order: TransparentOrderCohort,
        segmented: bool,
        companions: &[TransparentCompanion],
    ) -> [u8; 4] {
        let composer = self
            .engine
            .compose_frame_with_companions(companions, |_| ())
            .unwrap()
            .0
            .with_transparent_order(order);
        if segmented {
            composer
                .add_custom_pass(HookStage::AfterTransparentDepth(-5), |_, bb| bb)
                .render();
        } else {
            composer.render();
        }
        self.center_pixel()
    }
    fn topology_epoch(&self) -> u64 {
        self.engine
            .scene_manager
            .active_scene()
            .unwrap()
            .render_mutations()
            .topology_epoch
    }
    fn center_pixel(&mut self) -> [u8; 4] {
        let pixels = self
            .engine
            .readback_pixels()
            .expect("ordering pixel readback");
        pixels[(((SIZE / 2) * SIZE + SIZE / 2) * 4) as usize..][..4]
            .try_into()
            .unwrap()
    }
    fn entry(&self, node: NodeHandle, merge_depth: f32) -> TransparentOrderEntry {
        let scene = self.engine.scene_manager.active_scene().unwrap();
        let mesh = scene.mesh(node).unwrap();
        TransparentOrderEntry {
            draw: TransparentDrawIdentity {
                node,
                geometry: mesh.geometry,
                material: mesh.material,
            },
            merge_depth,
        }
    }
    fn cohort(&self, entries: Vec<TransparentOrderEntry>) -> TransparentOrderCohort {
        TransparentOrderCohort::new(
            self.engine.scene_manager.active_scene().unwrap().id(),
            entries,
        )
        .unwrap()
    }
}
fn red_after_blue(pixel: [u8; 4]) {
    assert!(
        pixel[0] > pixel[2] + 15 && pixel[2] > 15,
        "red must blend after a still-visible blue contribution: {pixel:?}"
    );
}
fn blue_after_red(pixel: [u8; 4]) {
    assert!(
        pixel[2] > pixel[0] + 15 && pixel[0] > 15,
        "blue must blend after a still-visible red contribution: {pixel:?}"
    );
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn frozen_source_order_matches_live_transparency_after_world_edit() {
    for use_depth_prime in [false, true] {
        assert_frozen_source_order_pixels(use_depth_prime);
    }
}

fn assert_frozen_source_order_pixels(use_depth_prime: bool) {
    let mut fixture = Fixture::new(use_depth_prime);
    fixture.engine.renderer.set_gpu_driven_mode(GpuDrivenMode::Off);
    if use_depth_prime {
        fixture
            .engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .edit_node(fixture.blue)
            .set_visible(false);
    }
    let mut order = SourceOrder::default();
    let center = fixture.source(&mut order);
    if use_depth_prime {
        assert!(
            center[0] > 30 && center[2] < 5,
            "visible primed surface: {center:?}"
        );
        assert_eq!(order.depth_primes(), 1);
        assert_eq!(order.depth_companions()[0].source, fixture.red);
        assert_eq!(
            order.last_order(),
            &[(fixture.red, true), (fixture.red, false)]
        );
    } else {
        red_after_blue(center);
        assert_eq!(
            order.last_order(),
            &[(fixture.blue, false), (fixture.red, false)]
        );
    }
    let reference = fixture.engine.readback_pixels().unwrap();

    let mut view = myth::renderer::ViewInstance::new();
    let applied_count = std::cell::Cell::new(0);
    let report_count = &applied_count;
    let camera_world = fixture.camera_world;
    let engine = &mut fixture.engine;
    order.prepare_scene(
        engine.scene_manager.active_scene_mut().unwrap(),
        &engine.assets,
    );
    let time = engine.frame_time();
    let extracted = {
        let publication = engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .publish_frame();
        let scene = publication.scene();
        let sample = scene
            .camera(scene.active_camera.unwrap())
            .unwrap()
            .sample_for_world(&camera_world)
            .unwrap();
        let frozen = order.freeze(&publication, camera_world).unwrap();
        engine
            .renderer
            .extract_view_with_transparent_companions(
                &publication,
                &mut view,
                &sample,
                &engine.assets,
                time,
                frozen.depth_companions(),
            )
            .unwrap()
            .with_transparent_order_provider(move |accepted| {
                let cohort = frozen.resolve(accepted).unwrap();
                report_count.set(cohort.len());
                cohort
            })
    };
    engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.red)
        .set_visible(false);
    if use_depth_prime {
        order.prepare_scene(
            engine.scene_manager.active_scene_mut().unwrap(),
            &engine.assets,
        );
        assert_eq!(order.depth_primes(), 0);
    }
    assert!(extracted.render_with_output().is_some());
    assert_eq!(
        applied_count.get(),
        2,
        "both draws originally accepted by the sealed view must survive later edits"
    );
    assert!(
        engine.readback_pixels().unwrap() == reference,
        "the extracted view must preserve the live RGBA blend of its committed source order",
    );
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn source_order_world_and_no_depth_fill_preview_change_actual_pixels() {
    let mut fixture = Fixture::new(false);
    let mut world = SourceOrder::default();
    red_after_blue(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );
    let mut preview = SourceOrder::preview();
    blue_after_red(fixture.source(&mut preview));
    assert_eq!(
        preview.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    assert_eq!(preview.depth_primes(), 0);

    // The independent eager path still orders every scene-visible batch.
    // Only the late provider's order shrinks to the actual accepted view.
    let eager = fixture.source_eager(&mut world);
    let deferred = fixture.source(&mut world);
    for channel in 0..4 {
        assert!(eager[channel].abs_diff(deferred[channel]) <= 2);
    }
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.blue)
        .set_position(100., 0., 0.);
    let eager = fixture.source_eager(&mut world);
    assert!(world.last_order().contains(&(fixture.blue, false)));
    let deferred = fixture.source(&mut world);
    assert_eq!(world.last_order(), &[(fixture.red, false)]);
    assert!(deferred[0] > 30 && deferred[2] < 5);
    for channel in 0..4 {
        assert!(eager[channel].abs_diff(deferred[channel]) <= 2);
    }
    let original_camera = fixture.camera_world;
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        let camera = scene.active_camera.unwrap();
        scene
            .edit_node(camera)
            .set_position(100., 0., 5.)
            .look_at(Vec3::new(100., 0., 0.));
        scene.flush_render_state();
        fixture.camera_world = scene.world_transform(camera).unwrap();
    }
    let eager = fixture.source_eager(&mut world);
    let deferred = fixture.source(&mut world);
    assert_eq!(world.last_order(), &[(fixture.blue, false)]);
    assert!(deferred[2] > 30 && deferred[0] < 5);
    for channel in 0..4 {
        assert!(eager[channel].abs_diff(deferred[channel]) <= 2);
    }
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        let camera = scene.active_camera.unwrap();
        scene
            .edit_node(camera)
            .set_position(0., 0., 5.)
            .look_at(Vec3::ZERO);
        scene.edit_node(fixture.blue).set_position(0., 0., 0.);
        scene.flush_render_state();
    }
    fixture.camera_world = original_camera;
    red_after_blue(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );

    // A publisher can change live pipeline state after physical finalization.
    // The provider must use the accepted draw's sealed Blend lane instead.
    world.prepare_scene(
        fixture.engine.scene_manager.active_scene_mut().unwrap(),
        &fixture.engine.assets,
    );
    let red = fixture
        .engine
        .assets
        .materials
        .get(fixture.red_material)
        .unwrap();
    let camera_world = fixture.camera_world;
    let source_order = &mut world;
    let (composer, frozen) = fixture
        .engine
        .compose_frame_with(|frame| source_order.freeze(frame, camera_world).unwrap())
        .unwrap();
    composer
        .with_transparent_order_provider(move |view| {
            let surface = red.as_custom::<WowSurfaceMaterial>().unwrap();
            let settings = surface.settings();
            surface.settings_mut().alpha_mode = AlphaMode::Opaque;
            let cohort = source_order.resolve_frozen(&frozen, view);
            *surface.settings_mut() = settings;
            cohort
        })
        .render();
    red_after_blue(fixture.center_pixel());
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );

    // Hash-map iteration over accepted draws must not replace the source
    // catalog's stable order when every comparator key ties.
    let (tie_root, before_tie) = {
        let scene = fixture.engine.scene_manager.active_scene().unwrap();
        let source = scene
            .behavior_instances()
            .find_map(|instance| {
                (instance.logic() as &dyn std::any::Any).downcast_ref::<Bindings>()
            })
            .unwrap();
        (source.root(), source.batches().to_vec())
    };
    let mut tied = before_tie.clone();
    let mut same_order = tied[1].order;
    same_order.center = [0.; 3].map(f32::to_bits);
    tied[0].order = same_order;
    tied[1].order = same_order;
    *fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .behavior_mut::<Bindings>("fixture source batches")
        .unwrap() = Bindings::new(tie_root, tied);
    let eager_tie = fixture.source_eager(&mut world);
    blue_after_red(eager_tie);
    assert_eq!(
        world.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    let late_tie = fixture.source(&mut world);
    assert_eq!(
        world.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    for channel in 0..4 {
        assert!(late_tie[channel].abs_diff(eager_tie[channel]) <= 2);
    }
    *fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .behavior_mut::<Bindings>("fixture source batches")
        .unwrap() = Bindings::new(tie_root, before_tie);
    red_after_blue(fixture.source(&mut world));

    // Match the engine's complete transparent classification, including the
    // BlendMask lane even though the source contract normally emits Blend.
    let red = fixture
        .engine
        .assets
        .materials
        .get(fixture.red_material)
        .unwrap();
    red.as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .settings_mut()
        .alpha_mode = AlphaMode::BlendMask;
    red_after_blue(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );

    let (root, original_batches, geometry, blue_material) = {
        let scene = fixture.engine.scene_manager.active_scene().unwrap();
        let binding = scene
            .behavior_instances()
            .find_map(|instance| {
                (instance.logic() as &dyn std::any::Any).downcast_ref::<Bindings>()
            })
            .unwrap();
        (
            binding.root(),
            binding.batches().to_vec(),
            scene.mesh(fixture.red).unwrap().geometry,
            scene.mesh(fixture.blue).unwrap().material,
        )
    };
    // Warm the directory with an empty, hidden parent model. Its metadata must
    // remain available when a child later inherits its NoDepthFill law.
    let anchor = {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        let anchor = scene.create_node_with_name("hidden source parent");
        scene.edit_node(anchor).set_visible(false);
        let mut metadata = BehaviorMetadata::new("fixture parent key");
        metadata.owner = BehaviorOwner::Node(anchor);
        metadata.enabled = false;
        scene
            .add_behavior(metadata, Bindings::new(anchor, Vec::new()))
            .unwrap();
        anchor
    };
    menilla_assets::source_order_metadata::set_no_depth_fill(
        fixture.engine.scene_manager.active_scene().unwrap(),
        anchor,
        true,
    );
    red_after_blue(fixture.source(&mut world));
    menilla_assets::source_order_metadata::set_parent_key(
        fixture.engine.scene_manager.active_scene().unwrap(),
        root,
        anchor,
    );
    blue_after_red(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    menilla_assets::source_order_metadata::set_no_depth_fill(
        fixture.engine.scene_manager.active_scene().unwrap(),
        anchor,
        false,
    );
    red_after_blue(fixture.source(&mut world));

    // Replace the complete metadata object while retaining both physical mesh
    // leaves. The next view must use the replacement's authored priority plane.
    let mut rebound = original_batches.clone();
    rebound[0].order.plane = -1;
    *fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .behavior_mut::<Bindings>("fixture source batches")
        .unwrap() = Bindings::new(root, rebound);
    blue_after_red(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    blue_after_red(fixture.source(&mut preview));

    // Two bindings can share a root while retaining distinct explicit parent
    // keys. Only the red uses the distant anchor; the blue keeps the root key.
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        *scene
            .behavior_mut::<Bindings>("fixture source batches")
            .unwrap() = Bindings::new(root, vec![original_batches[0]]);
        scene.edit_node(anchor).set_position(0., 0., -10.);
        menilla_assets::source_order_metadata::set_parent_key(scene, root, anchor);
        let mut metadata = BehaviorMetadata::new("fixture aliased root batches");
        metadata.owner = BehaviorOwner::Node(root);
        metadata.enabled = false;
        scene
            .add_behavior(metadata, Bindings::new(root, vec![original_batches[1]]))
            .unwrap();
    }
    blue_after_red(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.red, false), (fixture.blue, false)]
    );
    // Root facts belong to one view: moving just the key restores the authored
    // plane tie without changing either physical quad or its material.
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(anchor)
        .set_position(0., 0., 0.);
    red_after_blue(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );

    // Multiple metadata rows can alias one physical leaf. Exercise the real
    // directory's inline-to-spilled transition while that leaf is hidden; a
    // cohort still rejects duplicate visible draw identities by contract.
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        scene.edit_node(fixture.red).set_visible(false);
        let mut metadata = BehaviorMetadata::new("fixture repeated red leaf");
        metadata.owner = BehaviorOwner::Node(root);
        metadata.enabled = false;
        let mut prime = original_batches[0];
        prime.primes_depth = true;
        scene
            .add_behavior(metadata, Bindings::new(root, vec![prime]))
            .unwrap();
    }
    let hidden = fixture.source(&mut world);
    assert!(
        hidden[2] > 30 && hidden[0] < 5,
        "hidden duplicate: {hidden:?}"
    );
    assert_eq!(world.last_order(), &[(fixture.blue, false)]);
    let rows = world.catalog.rows_by_node.get(&fixture.red).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.spilled());
    assert!(rows
        .iter()
        .all(|row| !world.visible_depth_rows.contains(row)));
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.red)
        .set_visible(true);
    // Verify the visibility frontier updates every alias before producing any
    // visible cohort. The existing DuplicateDraw refusal remains unchanged.
    world.prepare_scene(
        fixture.engine.scene_manager.active_scene_mut().unwrap(),
        &fixture.engine.assets,
    );
    let rows = world.catalog.rows_by_node.get(&fixture.red).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| world.visible_depth_rows.contains(row)));
    for &row in rows {
        assert_eq!(
            world.visible_depth_rows.contains(&row),
            world.catalog.batches[row].batch.primes_depth
        );
    }
    assert!(fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .remove_behavior("fixture repeated red leaf"));
    red_after_blue(fixture.source(&mut world));
    assert_eq!(
        world.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );
    let rows = world.catalog.rows_by_node.get(&fixture.red).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows.spilled());

    // Reuse only the no-prime preview consumer across a new Scene. Distinct
    // physical leaves and reversed centres must replace its warmed directory.
    let (red, blue, camera) = {
        let scene = fixture.engine.scene_manager.create_active();
        scene.set_background_color(0., 0., 0.);
        crate::atmosphere::Atmosphere::configure_scene(scene);
        scene.create_node_with_name("replacement directory sentinel");
        let root = scene.create_node_with_name("replacement source model");
        let red = scene.add_mesh_to_parent(Mesh::new(geometry, fixture.red_material), root);
        let blue = scene.add_mesh_to_parent(Mesh::new(geometry, blue_material), root);
        let mut batches = original_batches;
        batches[0].node = red;
        batches[1].node = blue;
        let mut metadata = BehaviorMetadata::new("fixture replacement batches");
        metadata.owner = BehaviorOwner::Node(root);
        metadata.enabled = false;
        scene
            .add_behavior(metadata, Bindings::new(root, batches.clone()))
            .unwrap();
        batches[0].order.center = [-1., 0., 0.].map(f32::to_bits);
        batches[1].order.center = [1., 0., 0.].map(f32::to_bits);
        *scene
            .behavior_mut::<Bindings>("fixture replacement batches")
            .unwrap() = Bindings::new(root, batches);
        let anchor = scene.create_node_with_name("replacement empty parent");
        let mut metadata = BehaviorMetadata::new("fixture replacement parent key");
        metadata.owner = BehaviorOwner::Node(anchor);
        metadata.enabled = false;
        scene
            .add_behavior(metadata, Bindings::new(anchor, Vec::new()))
            .unwrap();
        let mut camera = Camera::new_perspective(45., 1., 0.1);
        camera.aa_mode = AntiAliasingMode::None;
        let camera = scene.add_camera(camera);
        scene
            .edit_node(camera)
            .set_position(0., 0., 5.)
            .look_at(Vec3::ZERO);
        scene.active_camera = Some(camera);
        (red, blue, camera)
    };
    fixture.red = red;
    fixture.blue = blue;
    fixture.engine.update(0.);
    fixture.camera_world = fixture
        .engine
        .scene_manager
        .active_scene()
        .unwrap()
        .world_transform(camera)
        .unwrap();
    red_after_blue(fixture.source(&mut preview));
    assert_eq!(
        preview.last_order(),
        &[(fixture.blue, false), (fixture.red, false)]
    );
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn source_order_segments_nonmonotonic_depths_and_rejects_stale_material_identity() {
    let mut fixture = Fixture::new(false);
    let red = fixture.entry(fixture.red, -3.);
    let blue = fixture.entry(fixture.blue, -7.);
    // The application order is deliberately nonmonotonic in real view depth.
    blue_after_red(fixture.render(fixture.cohort(vec![red, blue]), false, &[]));
    red_after_blue(fixture.render(fixture.cohort(vec![red, blue]), true, &[]));
    let mut stale_red = fixture.entry(fixture.red, -5.);
    stale_red.draw.material = blue.draw.material;
    // A stale material on the correct live leaf must not enter the cohort.
    blue_after_red(fixture.render(
        fixture.cohort(vec![fixture.entry(fixture.blue, -5.), stale_red]),
        false,
        &[],
    ));
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn source_order_depth_prime_masks_colour_preserves_later_colour_and_retires() {
    let mut fixture = Fixture::new(true);
    // Isolate the fading depth-writing surface: its prime must contribute no
    // colour, but must let the later strict reverse-Z colour fragment pass.
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.blue)
        .set_visible(false);
    // Source alpha episodes select different steady/fading handles on this
    // same leaf. The steady opaque draw belongs to Main, while fading colour
    // and its depth companion belong to the source transparent subsequence.
    let steady = surface(Vec3::X, true);
    steady.set_instance(Vec4::ONE);
    steady.settings_mut().alpha_mode = AlphaMode::Opaque;
    let steady = fixture
        .engine
        .assets
        .materials
        .add(Material::new_custom(steady));
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .material = steady;
    let mut preview = SourceOrder::preview();
    let steady_control = fixture.source(&mut preview);
    let mut world = SourceOrder::default();
    let steady_world = fixture.source(&mut world);
    let topology_epoch = fixture.topology_epoch();
    assert_eq!(world.depth_primes(), 0);
    assert!(!world
        .last_order()
        .iter()
        .any(|(node, _)| *node == fixture.red));
    assert!(
        steady_world[0] > 30 && steady_world[2] < 5,
        "opaque Main remains drawable: {steady_world:?}"
    );
    for channel in 0..4 {
        assert!(steady_world[channel].abs_diff(steady_control[channel]) <= 2);
    }
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .material = fixture.red_material;
    let reference = fixture.source(&mut preview);
    assert!(
        reference[0] > 30 && reference[2] < 5,
        "visible control: {reference:?}"
    );
    let primed = fixture.source(&mut world);
    assert_eq!(fixture.topology_epoch(), topology_epoch);
    assert_eq!(world.depth_primes(), 1);
    assert_eq!(
        world.last_order(),
        &[(fixture.red, true), (fixture.red, false)]
    );
    for channel in 0..4 {
        assert!(
            primed[channel].abs_diff(reference[channel]) <= 2,
            "prime changes coverage/depth only: {primed:?} vs {reference:?}"
        );
    }
    let eager = fixture.source_eager(&mut world);
    for channel in 0..4 {
        assert!(eager[channel].abs_diff(primed[channel]) <= 2);
    }
    // The authored comparator places blue before the red colour draw. Put
    // blue farther away and require the leading prime to mask it. Rendering
    // the same colour order alone provides a live, non-occluded control.
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        scene
            .edit_node(fixture.blue)
            .set_visible(true)
            .set_position(0., 0., -0.5);
    }
    let color_only = fixture.cohort(vec![
        fixture.entry(fixture.blue, -5.),
        fixture.entry(fixture.red, -5.),
    ]);
    let unprimed_overlap = fixture.render(color_only, false, &[]);
    assert!(
        unprimed_overlap[2] > 15,
        "visible farther blue: {unprimed_overlap:?}"
    );
    let primed_overlap = fixture.source(&mut world);
    assert_eq!(
        world.last_order(),
        &[
            (fixture.red, true),
            (fixture.blue, false),
            (fixture.red, false)
        ]
    );
    assert!(
        primed_overlap[0] > 30 && primed_overlap[2] < 5,
        "masked depth must occlude farther blue before red colour: {primed_overlap:?}"
    );
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.blue)
        .set_visible(false);

    // Frustum exclusion never owns the alpha episode or its depth-copy lease.
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.red)
        .set_position(100., 0., 0.);
    let offscreen = fixture.source(&mut world);
    assert!(world.last_order().is_empty());
    assert_eq!(world.depth_primes(), 1);
    assert!(offscreen[..3].iter().all(|channel| *channel < 5));
    let red = fixture
        .engine
        .assets
        .materials
        .get(fixture.red_material)
        .unwrap();
    red.as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_instance(Vec4::ONE);
    fixture.source(&mut world);
    assert_eq!(
        world.depth_primes(),
        0,
        "offscreen completion retires the prime"
    );
    red.as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_instance(Vec4::new(1., 1., 1., 0.5));
    fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 1, "offscreen entry arms the prime");
    let offscreen_companion = world.primes.material(fixture.red).unwrap();
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(fixture.red)
        .set_position(0., 0., 0.);
    let first_reentry = fixture.source(&mut world);
    assert_eq!(
        world.primes.material(fixture.red),
        Some(offscreen_companion)
    );
    for channel in 0..4 {
        assert!(first_reentry[channel].abs_diff(primed[channel]) <= 2);
    }
    let root = fixture
        .engine
        .scene_manager
        .active_scene()
        .unwrap()
        .node(fixture.red)
        .unwrap()
        .parent()
        .unwrap();
    menilla_assets::source_order_metadata::set_no_depth_fill(
        fixture.engine.scene_manager.active_scene().unwrap(),
        root,
        true,
    );
    let widget = fixture.source(&mut world);
    assert_eq!(
        world.depth_primes(),
        0,
        "ModelFFX flags 5 suppress this root's fill"
    );
    assert!(
        fixture
            .engine
            .assets
            .materials
            .get(fixture.red_material)
            .unwrap()
            .as_custom::<WowSurfaceMaterial>()
            .unwrap()
            .settings()
            .depth_write,
        "NoDepthFill never changes the colour batch's depth-write state"
    );
    for channel in 0..4 {
        assert!(widget[channel].abs_diff(reference[channel]) <= 2);
    }
    menilla_assets::source_order_metadata::set_no_depth_fill(
        fixture.engine.scene_manager.active_scene().unwrap(),
        root,
        false,
    );
    fixture.source(&mut world);
    assert_eq!(
        world.depth_primes(),
        1,
        "an ordinary model retains its depth fill"
    );
    // With the blue node already hidden, hiding the red mesh leaves no live
    // source batches. The draw must retire and return with the same wrapper
    // when the original red mesh is restored.
    let hidden_material = world.primes.material(fixture.red).unwrap();
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .visible = false;
    let hidden = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    assert!(world.last_order().is_empty());
    assert!(world.depth_companions().is_empty());
    assert_eq!(fixture.topology_epoch(), topology_epoch);
    assert!(
        hidden[..3].iter().all(|channel| *channel < 5),
        "hidden original leaves and their retired prime draw no colour: {hidden:?}"
    );
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .visible = true;
    let restored = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 1);
    assert_eq!(world.primes.material(fixture.red), Some(hidden_material));
    for channel in 0..4 {
        assert!(restored[channel].abs_diff(reference[channel]) <= 2);
    }
    // Raw node storage bypasses the narrow visibility setter. Its physical
    // disappearance must still retire the frame's companion draw.
    let raw_hidden_material = world.primes.material(fixture.red).unwrap();
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .nodes
        .get_mut(fixture.red)
        .unwrap()
        .visible = false;
    let raw_hidden = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    assert!(world.last_order().is_empty());
    assert!(world.depth_companions().is_empty());
    assert!(
        raw_hidden[..3].iter().all(|channel| *channel < 5),
        "raw-hidden source draws no colour: {raw_hidden:?}"
    );
    // A legacy mutable borrow conservatively publishes this still-hidden
    // leaf. Raw recovery must work from that known hidden frontier, too.
    let _ = fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .node_mut(fixture.red)
        .unwrap();
    let still_hidden = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    assert!(still_hidden[..3].iter().all(|channel| *channel < 5));
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .nodes
        .get_mut(fixture.red)
        .unwrap()
        .visible = true;
    let raw_restored = fixture.source(&mut world);
    assert_eq!(
        world.depth_primes(),
        1,
        "raw-visible recovery re-arms the alpha lease"
    );
    assert_eq!(
        world.primes.material(fixture.red),
        Some(raw_hidden_material)
    );
    let raw_control = fixture.source(&mut preview);
    for channel in 0..4 {
        assert!(raw_restored[channel].abs_diff(reference[channel]) <= 2);
        assert!(raw_restored[channel].abs_diff(raw_control[channel]) <= 2);
    }
    let previous_material = world.primes.material(fixture.red).unwrap();
    fixture
        .engine
        .assets
        .materials
        .update(
            fixture.red_material,
            Material::new_custom(surface(Vec3::X, true)),
        )
        .unwrap();
    let replaced = fixture.source(&mut world);
    assert!(replaced[0].abs_diff(primed[0]) <= 2);
    assert_ne!(
        world.primes.material(fixture.red),
        Some(previous_material),
        "replacing a material at the same handle replaces the delegated source"
    );
    assert!(
        fixture
            .engine
            .assets
            .materials
            .get(previous_material)
            .is_none(),
        "the previous prime releases its private material"
    );
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .material = steady;
    let opaque = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    assert!(!world
        .last_order()
        .iter()
        .any(|(node, _)| *node == fixture.red));
    assert!(
        opaque[0] > primed[0] + 15,
        "fade completion reaches full colour: {opaque:?} vs {primed:?}"
    );

    // An authored transparent at alpha one is still transparent. Do not
    // replace the runtime material-lane predicate with an alpha heuristic.
    let material = fixture
        .engine
        .assets
        .materials
        .get(fixture.red_material)
        .unwrap();
    material
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .set_instance(Vec4::ONE);
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .mesh_mut(fixture.red)
        .unwrap()
        .material = fixture.red_material;
    let full_blend = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    assert!(world.last_order().contains(&(fixture.red, false)));
    for channel in 0..4 {
        assert!(full_blend[channel].abs_diff(opaque[channel]) <= 2);
    }

    // A direct generated-uniform edit keeps the handle and Arc but changes the
    // publication revision. Re-enter and leave the alpha episode through it.
    material
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .uniforms_mut()
        .instance
        .w = 0.5;
    let direct_fade = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 1);
    for channel in 0..4 {
        assert!(direct_fade[channel].abs_diff(primed[channel]) <= 2);
    }
    material
        .as_custom::<WowSurfaceMaterial>()
        .unwrap()
        .uniforms_mut()
        .instance
        .w = 1.;
    let direct_full = fixture.source(&mut world);
    assert_eq!(world.depth_primes(), 0);
    for channel in 0..4 {
        assert!(direct_full[channel].abs_diff(full_blend[channel]) <= 2);
    }

    // Repeated material-alpha transitions should add only a view-local draw.
    // Neither the Scene topology nor its persistent item membership may grow.
    let topology_epoch = fixture.topology_epoch();
    let persistent_items = fixture
        .engine
        .renderer
        .latest_rdg_diagnostics()
        .unwrap()
        .render_world()
        .render_item_count();
    let material = material.as_custom::<WowSurfaceMaterial>().unwrap();
    let reusable = {
        material.set_instance(Vec4::new(1., 1., 1., 0.5));
        fixture.source(&mut world);
        world.primes.material(fixture.red).unwrap()
    };
    for (alpha, expected) in [
        (1., full_blend),
        (0.5, primed),
        (1., full_blend),
        (0.5, primed),
    ] {
        material.set_instance(Vec4::new(1., 1., 1., alpha));
        let pixel = fixture.source(&mut world);
        assert_eq!(
            world.primes.material(fixture.red),
            (alpha < 1.).then_some(reusable)
        );
        let render_world = fixture
            .engine
            .renderer
            .latest_rdg_diagnostics()
            .unwrap()
            .render_world();
        assert_eq!(fixture.topology_epoch(), topology_epoch);
        assert_eq!(render_world.render_item_count(), persistent_items);
        assert_ne!(
            render_world.rebuild_reason(),
            Some(RdgRenderWorldRebuildReason::TopologyChanged)
        );
        for channel in 0..4 {
            assert!(pixel[channel].abs_diff(expected[channel]) <= 2);
        }
    }

    // Source Blend/custom companions intentionally stay CPU-direct. Exercise the
    // same generic colour-write policy through a real GPU-Scene-compatible
    // rigid opaque material, with post-DPE backend facts rather than a mode
    // flag standing in for actual GPU submission.
    assert!(
        fixture
            .engine
            .renderer
            .gpu_driven_capabilities()
            .unwrap()
            .supports_indirect_primitives(),
        "GPU Scene mask probe requires indirect primitives"
    );
    let blocker = UnlitMaterial::new(Vec4::new(0., 1., 0., 1.));
    blocker.pipeline_overrides_mut().color_write_mask = Some(wgpu::ColorWrites::empty());
    let blocker = fixture.engine.assets.materials.add(blocker);
    let behind = fixture
        .engine
        .assets
        .materials
        .add(UnlitMaterial::new(Vec4::new(0., 0., 1., 1.)));
    {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        scene.remove_node(fixture.red);
        scene.remove_node(fixture.blue);
        let front = scene.spawn_plane(4., 4., blocker, &fixture.engine.assets);
        scene
            .edit_node(front)
            .set_cast_shadows(false)
            .set_receive_shadows(false);
        let back = scene.spawn_plane(4., 4., behind, &fixture.engine.assets);
        scene
            .edit_node(back)
            .set_position(0., 0., -1.)
            .set_cast_shadows(false)
            .set_receive_shadows(false);
    }
    let direct_masked = fixture.source(&mut world);
    assert!(
        world.depth_companions().is_empty(),
        "a retired source has no draw"
    );
    assert!(world.last_order().is_empty());
    assert_main_backend(&fixture.engine, RdgSceneSubmissionBackend::CpuDirect);
    assert!(
        direct_masked[..3].iter().all(|&channel| channel < 5),
        "masked blocker still occludes the farther blue surface: {direct_masked:?}"
    );
    fixture
        .engine
        .renderer
        .set_gpu_driven_mode(GpuDrivenMode::Required);
    let gpu_masked = fixture.source(&mut world);
    assert_main_backend(&fixture.engine, RdgSceneSubmissionBackend::GpuDriven);
    assert_eq!(
        gpu_masked, direct_masked,
        "the accepted GPU Scene main pipeline must honour the same empty colour mask"
    );
    let blocker = fixture.engine.assets.materials.get(blocker).unwrap();
    blocker
        .as_unlit()
        .unwrap()
        .pipeline_overrides_mut()
        .color_write_mask = None;
    let gpu_visible = fixture.source(&mut world);
    assert_main_backend(&fixture.engine, RdgSceneSubmissionBackend::GpuDriven);
    assert!(
        gpu_visible[1] > 30 && gpu_visible[0] < 5 && gpu_visible[2] < 5,
        "removing the mask exposes the same real GPU Scene blocker: {gpu_visible:?}"
    );
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn source_order_depth_companion_uses_the_current_skin() {
    use myth::{
        resources::geometry::Attribute,
        scene::{BindMode, Skeleton},
    };

    let mut fixture = Fixture::new(true);
    let mut geometry = Geometry::new_plane(2., 2.);
    let vertices = geometry.attributes()["position"].count as usize;
    geometry.set_attribute(
        "joints",
        Attribute::new_planar(&vec![[0_u16; 4]; vertices], wgpu::VertexFormat::Uint16x4),
    );
    geometry.set_attribute(
        "weights",
        Attribute::new_planar(
            &vec![[1_f32, 0., 0., 0.]; vertices],
            wgpu::VertexFormat::Float32x4,
        ),
    );
    let geometry = fixture.engine.assets.geometries.add(geometry);
    let bone = {
        let scene = fixture.engine.scene_manager.active_scene_mut().unwrap();
        scene.mesh_mut(fixture.red).unwrap().geometry = geometry;
        scene.edit_node(fixture.blue).set_position(0., 0., -0.5);
        let bone = scene.add_node(Node::new());
        let skin = scene.add_skeleton(Skeleton::new(
            "depth companion source skin",
            vec![bone],
            vec![Affine3A::IDENTITY],
            0,
        ));
        scene.bind_skeleton(fixture.red, skin, BindMode::Attached);
        bone
    };
    fixture.engine.update(0.);
    let mut order = SourceOrder::default();
    let occluded = fixture.source(&mut order);
    assert!(
        occluded[0] > 30 && occluded[2] < 5,
        "the skinned foreground prime must occlude the farther blue surface: {occluded:?}"
    );
    assert_eq!(order.last_order().first(), Some(&(fixture.red, true)));

    let before = fixture.topology_epoch();
    fixture
        .engine
        .scene_manager
        .active_scene_mut()
        .unwrap()
        .edit_node(bone)
        .set_position(1.5, 0., 0.);
    fixture.engine.update(0.);
    let uncovered = fixture.source(&mut order);
    assert_eq!(fixture.topology_epoch(), before);
    assert_eq!(
        order.last_order().first(),
        Some(&(fixture.red, true)),
        "the skinned prime is still in view after its pose moves"
    );
    assert!(
        uncovered[0] < 5 && uncovered[2] > 30,
        "both the colour and depth must follow the moving skin: {uncovered:?}"
    );
}

fn assert_main_backend(engine: &Engine, expected: RdgSceneSubmissionBackend) {
    let diagnostics = engine
        .renderer
        .latest_rdg_diagnostics()
        .expect("mask submission diagnostics");
    assert_eq!(diagnostics.outcome(), RdgAttemptOutcome::Submitted);
    assert!(diagnostics.queue_submitted());
    let main = diagnostics.scene_submission_family(RdgSceneSubmissionFamily::MainPrepass);
    assert_eq!(main.live_backend(), expected);
    if expected == RdgSceneSubmissionBackend::GpuDriven {
        assert!(main.live_gpu_submissions() > 0);
        assert_eq!(
            main.live_cpu_submissions(),
            0,
            "GPU mask probe may not fall back"
        );
    } else {
        assert!(main.live_cpu_submissions() > 0);
        assert_eq!(main.live_gpu_submissions(), 0);
    }
    eprintln!(
        "SOURCE_ORDER_MASK_OBSERVED backend={:?} cpu={} gpu={} queue_submitted=true",
        main.live_backend(),
        main.live_cpu_submissions(),
        main.live_gpu_submissions()
    );
}
