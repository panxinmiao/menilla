//! Actual submitted copies/allocations; no fake scene visibility or draw claim.
use super::*;
use crate::{source_light_gpu::SourceLightPublisher, static_gx::*};
use benilla_formats::RenderSubmesh;
use glam::{DVec3, Quat};
use myth::{
    prelude::*,
    renderer::graph::core::HookStage,
    resources::{image::Image, texture::Texture},
};

fn item(id: u64, texture: TextureHandle, cutout: bool, x: f32) -> Item {
    Item {
        id,
        geometry: Arc::new(RenderSubmesh {
            positions: vec![[x, 0., 0.], [x + 1., 0., 0.], [x, 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
            indices: vec![0, 1, 2],
            ..Default::default()
        }),
        transform: PlacementTransform {
            translation: DVec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        },
        texture: Some(texture),
        shade: Shade::Matte,
        wmo: None,
        probe_slot: None,
        selection: None,
        cutout,
        two_sided: true,
    }
}

fn region(texture: TextureHandle, cutout: bool, x: f32) -> Arc<Region> {
    Arc::new(bake_region(&[item(0, texture, cutout, x)]).unwrap())
}

fn hidden(key: u64, region: &Arc<Region>) -> FrameRegion {
    FrameRegion {
        key,
        region: region.clone(),
        states: vec![ItemState::default(); region.draws.len()],
    }
}

fn set(pass: &mut StaticGxPass, regions: Vec<FrameRegion>, lights: &SourceLightPublisher) {
    pass.set_frame(
        GxView {
            clip_from_view: Mat4::IDENTITY,
            view_from_world: Mat4::IDENTITY,
            eye_absolute: Vec3::ZERO,
            mip_bias: 0.,
        },
        regions,
        lights.bindings(),
    )
    .unwrap();
}

#[test]
fn static_frame_requires_only_drawn_textures_and_prewarms_hidden_members_once() {
    let assets = AssetServer::new();
    let texture = || {
        assets
            .textures
            .add(Texture::new_2d(None, Default::default()))
    };
    let visible = texture();
    let concealed = texture();
    let mixed = Arc::new(
        bake_region(&[
            item(0, visible, false, 0.),
            item(1, concealed, false, 2.),
            item(2, visible, false, 4.),
        ])
        .unwrap(),
    );
    let mut input = hidden(1, &mixed);
    for (draw, state) in mixed.draws.iter().zip(&mut input.states) {
        state.drawn = draw.id != 1;
    }
    let outside = hidden(2, &region(concealed, true, 6.));
    let mut pass = StaticGxPass::default();
    let lights = SourceLightPublisher::new();
    set(&mut pass, vec![input, outside], &lights);
    let frame = pass.frame.as_ref().unwrap();
    assert_eq!(frame.active_indices, [0]);
    assert_eq!(frame.drawn_items, 2);
    assert_eq!(
        frame.texture_demands(true, &[]).collect::<Vec<_>>(),
        [(visible, true)]
    );
    assert_eq!(
        frame.texture_demands(true, &[0, 1]).collect::<Vec<_>>(),
        [(visible, true), (concealed, false)],
    );
    assert_eq!(
        frame.texture_demands(false, &[1]).collect::<Vec<_>>(),
        [(concealed, false)]
    );

    let mut invalid_view = frame.view;
    invalid_view.mip_bias = f32::NAN;
    pass.request_resident_prewarm(1);
    assert!(pass.prewarm_requested_for_scene(7));
    pass.prewarm_submitted = true;
    assert!(pass.set_frame(invalid_view, vec![], lights.bindings()).is_err());
    assert!(pass.take_frame().is_none());
    assert!(!pass.resident_prewarm_status().completed);
    assert!(pass.prewarm_requested_for_scene(7));
    assert!(!pass.prewarm_requested_for_scene(8));
    pass.request_resident_prewarm(1);
    assert!(pass.prewarm_requested_for_scene(8));
}

struct AbortAfterPrepare;
impl<'a> PassNode<'a> for AbortAfterPrepare {
    fn prepare(&mut self, _: &mut PrepareContext<'a>) {
        panic!("intentional abandoned prewarm fixture");
    }
    fn execute(&self, _: &ExecuteContext, _: &mut wgpu::CommandEncoder) {}
}

fn render(engine: &mut Engine, pass: &mut StaticGxPass, abort: bool) {
    let assets = engine.assets.clone();
    let composer = engine
        .compose_frame()
        .unwrap()
        .add_custom_pass(HookStage::BeforeOpaque, move |graph, bb| {
            pass.wire_prewarm(graph, bb, &assets)
        });
    if abort {
        composer
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                graph.add_pass("Abandon after retained prepare", |builder| {
                    builder.mark_side_effect();
                    (AbortAfterPrepare, ())
                });
                bb
            })
            .render();
    } else {
        composer.render();
    }
}

#[test]
#[ignore = "requires a native headless GPU; actual hidden-region uploads and aborted submission"]
fn resident_prewarm_submits_hidden_resources_with_budget_and_keeps_real_owners() {
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(16, 16, None)).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0.03, 0.06, 0.09);
    let mut camera = Camera::new_perspective(45., 1., 0.1);
    camera.aa_mode = myth::resources::AntiAliasingMode::None;
    let camera = scene.add_camera(camera);
    scene.active_camera = Some(camera);
    engine.update(0.);
    let lights = SourceLightPublisher::new();
    let image = engine
        .assets
        .images
        .add(Image::solid_color([255, 0, 0, 255]));
    let mut texture = Texture::new_2d(Some("prewarm generated texel"), image);
    texture.copy_source = true;
    texture.generate_mipmaps = false;
    let texture = engine.assets.textures.add(texture);
    let a = region(texture, false, 0.);
    let b = region(texture, true, 2.);
    let mut dormant = StaticGxPass::default();
    set(&mut dormant, vec![hidden(1, &a)], &lights);
    render(&mut engine, &mut dormant, false);
    assert!(
        dormant.gpu.is_none(),
        "resident inputs alone do not request GPU work"
    );
    let mut pass = StaticGxPass::default();

    // A request before the first world frame cannot complete against default
    // empty state, even if another ordinary frame is successfully submitted.
    pass.request_resident_prewarm(1);
    render(&mut engine, &mut pass, false);
    assert!(!pass.resident_prewarm_status().completed);
    assert!(pass.gpu.is_none());
    let background = engine.readback_pixels().unwrap();
    set(&mut pass, vec![hidden(1, &a), hidden(2, &b)], &lights);
    assert_eq!(pass.resident_prewarm_status().pending_regions, 2);
    assert!(!pass.resident_prewarm_status().completed);

    let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        render(&mut engine, &mut pass, true);
    }));
    assert!(aborted.is_err());
    let gpu = pass
        .gpu
        .as_ref()
        .expect("the real warm prepare ran before the abandoning pass");
    assert!(gpu.regions.values().any(|region| !region.uploaded));
    assert!(!pass.resident_prewarm_status().completed);
    assert_eq!(pass.geometry_uploads, 0);
    assert_eq!(pass.texture_copies, 0);

    render(&mut engine, &mut pass, false);
    assert_eq!(pass.resident_prewarm_status().pending_regions, 1);
    assert!(!pass.resident_prewarm_status().completed);
    assert_eq!(pass.geometry_uploads, 1);
    render(&mut engine, &mut pass, false);
    assert!(pass.resident_prewarm_status().completed);
    assert_eq!(pass.geometry_uploads, 2);
    assert_eq!(
        pass.texture_copies, 1,
        "shared exact texture has one submitted layer copy"
    );
    let gpu = pass.gpu.as_ref().unwrap();
    assert_eq!(
        gpu.pipelines.len(),
        2,
        "hidden opaque/cutout variants were actually created"
    );
    assert!(gpu.regions.values().all(|region| !region.groups.is_empty()));
    assert!(pass
        .frame
        .as_ref()
        .unwrap()
        .regions
        .iter()
        .all(|r| r.states.iter().all(|s| !s.drawn)));
    assert_eq!(pass.replacement_frames, 0);
    assert_eq!(
        engine.readback_pixels().unwrap(),
        background,
        "warming hidden owners does not draw them"
    );

    // Same key, new immutable bake: retain the old Arc while preparing the
    // new actual owner, rather than accepting a stale completion mark.
    let replacement = region(texture, false, 8.);
    set(
        &mut pass,
        vec![hidden(1, &replacement), hidden(2, &b)],
        &lights,
    );
    assert_eq!(pass.resident_prewarm_status().pending_regions, 1);
    render(&mut engine, &mut pass, false);
    assert!(pass.resident_prewarm_status().completed);
    assert_eq!(pass.geometry_uploads, 3);
    assert!(Arc::ptr_eq(
        &pass.gpu.as_ref().unwrap().regions[&1].source,
        &replacement
    ));
    assert!(!Arc::ptr_eq(&a, &replacement));

    // A changed image gets a new exact copied layer on a fresh explicit
    // request; keeping the same handle never licenses old contents.
    assert!(engine
        .assets
        .images
        .update(image, Image::solid_color([0, 255, 0, 255]))
        .is_some());
    pass.request_resident_prewarm(1);
    render(&mut engine, &mut pass, false);
    render(&mut engine, &mut pass, false);
    assert!(pass.resident_prewarm_status().completed);
    assert_eq!(pass.texture_copies, 2);
    assert_eq!(pass.geometry_uploads, 3);

    pass.cancel_resident_prewarm();
    let fresh = region(texture, false, 12.);
    set(&mut pass, vec![hidden(3, &fresh)], &lights);
    render(&mut engine, &mut pass, false);
    assert_eq!(
        pass.resident_prewarm_status(),
        ResidentPrewarmStatus::default()
    );
    assert!(
        !pass.gpu.as_ref().unwrap().regions.contains_key(&3),
        "playing stream does not implicitly prewarm"
    );
    assert_eq!(pass.geometry_uploads, 3);

    pass.request_resident_prewarm(1);
    set(&mut pass, vec![], &lights);
    assert!(!pass.resident_prewarm_status().completed);
    render(&mut engine, &mut pass, false);
    assert!(
        pass.resident_prewarm_status().completed,
        "a real submitted empty publication can complete"
    );
    assert!(pass.gpu.as_ref().unwrap().regions.is_empty());
    assert_eq!(pass.gpu.as_ref().unwrap().pool.layer_count(), 0);

    // A transport/sampler the GX lane cannot represent remains ordinary;
    // unlike a still-loading image, that fallback must not hold the cover.
    let fallback_image = engine
        .assets
        .images
        .add(Image::solid_color([0, 0, 255, 255]));
    let mut fallback_texture =
        Texture::new_2d(Some("ordinary-only prewarm fixture"), fallback_image);
    fallback_texture.generate_mipmaps = false;
    fallback_texture.copy_source = false;
    fallback_texture.sampler.address_mode_u = wgpu::AddressMode::MirrorRepeat;
    let fallback_texture = engine.assets.textures.add(fallback_texture);
    let fallback = region(fallback_texture, false, 16.);
    pass.request_resident_prewarm(1);
    set(&mut pass, vec![hidden(4, &fallback)], &lights);
    render(&mut engine, &mut pass, false);
    assert!(pass.resident_prewarm_status().completed);
    assert_eq!(pass.gpu.as_ref().unwrap().pool.layer_count(), 0);
    assert_eq!(
        pass.texture_copies, 2,
        "unsupported source is not copied into an array"
    );
    engine
        .assets
        .images
        .mark_failed(fallback_image, "intentional failed fixture owner".into());
    pass.request_resident_prewarm(1);
    render(&mut engine, &mut pass, false);
    assert!(
        pass.resident_prewarm_status().completed,
        "known failed input retains ordinary fallback without a loading deadlock"
    );
    assert_eq!(pass.resident_prewarm_status().pending_textures, 0);
    assert_eq!(pass.replacement_frames, 0);
    assert_eq!(engine.readback_pixels().unwrap(), background);
}


#[test]
fn m2_shade_record_bits_preserve_probe_fog_and_kill() {
    for shade_byte in [0u8, 1, 64, 128, 255] {
        for probe_slot in [0u16, 1, 17, 8191] {
            let state=ItemState { drawn:false,interior_fog:true,probe_slot,shade_byte };
            let flags=state.record_flags();
            assert_eq!(flags&1,1);
            assert_eq!((flags>>1)&0x1fff,u32::from(probe_slot));
            assert_ne!(flags&super::super::RECORD_FOG_BIT,0);
            assert_eq!((flags>>super::super::RECORD_SHADE_SHIFT)&255,u32::from(shade_byte));
            assert_eq!(flags>>23,0);
        }
    }
}

#[test]
#[ignore = "requires a native GPU; actual ordinary M2 versus retained M2 color and dynamic records"]
fn retained_m2_shade_bytes_match_ordinary_pixels_and_keep_probe_slot() {
    use crate::model_lighting::{ModelLightHeader,LIGHT_HEADER_ROWS,pack_model_core_rows,prop_probe_coeffs};
    use crate::model_material::ShadeSelector;
    use crate::surface_material::WowSurfaceMaterial;
    use myth::renderer::{OpaqueDrawIdentity,OpaqueDrawReplacementCohort};
    use myth::renderer::graph::core::HookDepthRequirement;
    use myth::resources::{ToneMappingMode, image::ColorSpace};

    let mut engine=Engine::new(RendererInitConfig::default(),RendererSettings {
        path:RenderPath::HighFidelity,gpu_driven:GpuDrivenMode::Off,..Default::default()
    });
    pollster::block_on(engine.init_headless(32,32,None)).unwrap();
    let mut lights=SourceLightPublisher::new();
    let mut header=ModelLightHeader { rows:[[0.;4];LIGHT_HEADER_ROWS] };
    pack_model_core_rows(&mut header.rows,[0.08,0.10,0.12],[0.08,0.06,0.04],-Vec3::Z);
    // Keep the source probe slot nonzero so byte packing cannot accidentally
    // turn an interior row into an exterior shade byte or alias slot zero.
    let _guard=lights.replace_static_probe("guard",prop_probe_coeffs([0.11,0.12,0.13],&[])).unwrap();
    let probe=lights.replace_static_probe("actual",prop_probe_coeffs([0.24,0.18,0.12],&[])).unwrap();
    assert!(probe>0);
    lights.publish_frame(&header,Vec3::ZERO,&[]).unwrap();
    let bindings=lights.bindings();
    let source=RenderSubmesh {
        positions:vec![[2.,1.,-1.],[2.,-1.,-1.],[2.,-1.,1.],[2.,1.,1.]],
        normals:vec![[-1.,0.,0.];4],uvs:vec![[0.,0.],[1.,0.],[1.,1.],[0.,1.]],
        indices:vec![0,1,2,0,2,3],two_sided:true,..Default::default()
    };
    let mut decoded=crate::DecodedModel::static_mesh("retained-M2-parity",
        source.positions.iter().map(|p|crate::wow_to_myth(*p).to_array()).collect(),
        source.normals.iter().map(|p|crate::wow_to_myth(*p).to_array()).collect(),
        source.uvs.clone(),source.indices.clone(),vec![255;4],[1,1]).unwrap();
    // Keep every source material/geometry flag identical, changing coordinates
    // once at the documented DecodedModel boundary used by ordinary publication.
    decoded.meshes[0]=source.clone();
    for p in &mut decoded.meshes[0].positions {*p=crate::wow_to_myth(*p).to_array();}
    for n in &mut decoded.meshes[0].normals {*n=crate::wow_to_myth(*n).to_array();}
    let published=crate::publish_decoded_model(&engine.assets,&decoded,Some(bindings.clone())).unwrap();
    let ordinary_mesh=engine.assets.prefabs.get(published.handle).unwrap().nodes[1].mesh.clone().unwrap();
    let original_texel = [255, 240, 220, 255];
    let image = engine.assets.images.add(Image::solid_color(original_texel));
    let mut albedo = Texture::new_2d(Some("retained GX snapshot albedo"), image);
    albedo.copy_source = true;
    albedo.generate_mipmaps = false;
    albedo.color_space = ColorSpace::Linear;
    let texture = engine.assets.textures.add(albedo);
    engine.assets.materials.get(ordinary_mesh.material).unwrap()
        .as_custom::<WowSurfaceMaterial>().unwrap().set_map(Some(texture));
    let (scene_id,node,camera)={
        let scene=engine.scene_manager.create_active();
        scene.set_background_color(0.,0.,0.);
        scene.tone_mapping.set_mode(ToneMappingMode::Linear);
        scene.tone_mapping.set_exposure(1.);scene.tone_mapping.set_gamma(1.);
        scene.tone_mapping.set_contrast(1.);scene.tone_mapping.set_saturation(1.);
        scene.tone_mapping.set_film_grain(0.);scene.tone_mapping.set_chromatic_aberration(0.);
        scene.tone_mapping.set_vignette_intensity(0.);scene.tone_mapping.set_lut_texture(None);
        scene.bloom.set_enabled(false);scene.ssao.set_enabled(false);scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);scene.ssss.set_enabled(false);
        let mut camera=Camera::new_perspective(60.,1.,0.1);camera.aa_mode=AntiAliasingMode::None;
        let camera=scene.add_camera(camera);scene.active_camera=Some(camera);
        let node=scene.add_mesh(ordinary_mesh.clone());
        (scene.id(),node,camera)
    };
    let identity=OpaqueDrawIdentity { node,geometry:ordinary_mesh.geometry,material:ordinary_mesh.material };
    let raw_frame=|engine:&mut Engine| {
        engine.update(0.);engine.compose_frame().unwrap().render();
        assert!(engine.renderer.latest_rdg_diagnostics().is_some_and(|d|d.queue_submitted()));
        engine.readback_pixels().unwrap()
    };
    let retained_frame=|engine:&mut Engine,pass:&mut StaticGxPass| {
        engine.update(0.);
        let cohort=OpaqueDrawReplacementCohort::new(scene_id,vec![identity]).unwrap().with_depth_only_ownership();
        let ticket=cohort.id();let assets=engine.assets.clone();
        engine.compose_frame().unwrap().with_opaque_draw_replacement(cohort)
            .add_custom_pass_with_depth(HookStage::BeforeOpaque,HookDepthRequirement::OpaqueDepthAttachment,
                move |graph,bb|pass.wire(graph,bb,&assets,ticket)).render();
        assert!(engine.renderer.latest_rdg_diagnostics().is_some_and(|d|d.queue_submitted()));
        engine.readback_pixels().unwrap()
    };
    let mut pass=StaticGxPass::default();
    let mut extracted_view = myth::renderer::ViewInstance::new();
    let depth = std::sync::Mutex::new(engine.renderer.device().unwrap().create_buffer(
        &wgpu::BufferDescriptor {
            label: Some("retained GX parity depth"),
            size: u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * 32,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        },
    ));
    let mut lit_centers=Vec::new();let mut interior_centers=Vec::new();
    for (shade,selector,interior) in [
        (Shade::Lit,ShadeSelector::Lit,false),
        (Shade::Matte,ShadeSelector::Matte,false),
        (Shade::Shaded,ShadeSelector::Shaded,false),
        (Shade::Lit,ShadeSelector::Lit,true),
    ] {
        let region=Arc::new(bake_region(&[Item { id:0,geometry:Arc::new(source.clone()),
            transform:PlacementTransform { translation:DVec3::ZERO,rotation:Quat::IDENTITY,scale:Vec3::ONE },
            texture:Some(texture),shade,wmo:None,probe_slot:interior.then_some(probe),selection:None,
            cutout:false,two_sided:true }]).unwrap());
        let mut first_uploads=None;
        for byte in [0u8,64,128,255] {
            let record_byte={
                let material=engine.assets.materials.get(ordinary_mesh.material).unwrap();
                let surface=material.as_custom::<WowSurfaceMaterial>().unwrap();
                let mut u=surface.uniforms_mut();u.sun_scale.x=selector.value();
                u.model_flags.z=f32::from(interior);
                u.source_tag=if interior {u32::from(probe)<<6} else {u32::from(byte)<<6};
                // An exterior producer extracts the actual tag byte; the
                // interior tag is a probe slot, so its unused byte may vary.
                if interior {byte} else {((u.source_tag>>6)&255) as u8}
            };
            let mut raw=Vec::new();for _ in 0..3 {raw=raw_frame(&mut engine);}
            let center=(16*32+16)*4;
            assert!(raw[center..center+3].iter().any(|&v|v>20),"ordinary M2 must draw nonblack pixels");
            if shade==Shade::Lit && !interior {lit_centers.push(raw[center]);}
            if interior {interior_centers.push(raw[center..center+4].to_vec());}
            let clip={let scene=engine.scene_manager.active_scene_mut().unwrap();
                scene.camera(camera).unwrap().unjittered_view_projection_for_world(&glam::Affine3A::IDENTITY).unwrap()};
            let view = GxView {
                clip_from_view: clip,
                view_from_world: Mat4::IDENTITY,
                eye_absolute: Vec3::ZERO,
                mip_bias: 0.,
            };
            let frame_regions = || {
                vec![FrameRegion {
                    key: 1,
                    region: region.clone(),
                    states: vec![ItemState {
                        drawn: true,
                        interior_fog: false,
                        probe_slot: if interior { probe } else { 0 },
                        shade_byte: record_byte,
                    }],
                }]
            };
            pass.set_frame(view, frame_regions(), bindings.clone()).unwrap();
            if shade == Shade::Lit && !interior && byte == 64 {
                let builds = pass.gpu.as_ref().unwrap().regions[&1].run_rebuilds;
                // Prepare the changed shade, then abandon its queued record upload.
                pass.request_resident_prewarm(1);
                let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render(&mut engine, &mut pass, true);
                }));
                assert!(aborted.is_err());
                let prepared = &pass.gpu.as_ref().unwrap().regions[&1];
                assert_eq!(prepared.records[0][3], frame_regions()[0].states[0].record_flags());
                assert!(prepared.records_dirty);
                assert_eq!(prepared.run_rebuilds, builds, "shade does not change a draw range");
                pass.cancel_resident_prewarm();
            }
            let before=pass.replacement_frames;
            let mut retained = retained_frame(&mut engine, &mut pass);
            let builds = pass.gpu.as_ref().unwrap().regions[&1].run_rebuilds;
            for _ in 0..2 {
                let repeated = retained_frame(&mut engine, &mut pass);
                assert_eq!(retained, repeated);
                retained = repeated;
            }
            let submitted = &pass.gpu.as_ref().unwrap().regions[&1];
            assert!(!submitted.records_dirty);
            assert_eq!(submitted.run_rebuilds, builds);
            assert!(pass.replacement_frames>before,"raw fallback alone is not retained parity");
            assert_eq!(pass.last_items,1);
            assert_eq!(raw.len(),retained.len());
            let max=raw.iter().zip(&retained).map(|(&a,&b)|a.abs_diff(b)).max().unwrap();
            assert!(max<=1,"shade={shade:?} byte={byte} interior={interior} maxRGBAerror={max}");
            if shade == Shade::Lit && !interior && byte == 128 {
                let cohort = || {
                    OpaqueDrawReplacementCohort::new(scene_id, vec![identity])
                        .unwrap()
                        .with_depth_only_ownership()
                };
                let assets = engine.assets.clone();
                let old_gx = StaticGxFrame::new(view, frame_regions(), &bindings).unwrap();
                pass.install_frame(old_gx.clone());
                let live_cohort = cohort();
                let ticket = live_cohort.id();
                let before = pass.replacement_frames;
                engine
                    .compose_frame()
                    .unwrap()
                    .with_opaque_draw_replacement(live_cohort)
                    .add_custom_pass_with_depth(
                        HookStage::BeforeOpaque,
                        HookDepthRequirement::OpaqueDepthAttachment,
                        |graph, bb| pass.wire(graph, bb, &assets, ticket),
                    )
                    .add_custom_pass(HookStage::BeforeTransparent, |graph, bb| {
                        capture_fixture_depth(graph, bb, &depth, 32)
                    })
                    .render();
                assert_eq!(pass.replacement_frames, before + 1);
                let live = (
                    engine.readback_pixels().unwrap(),
                    native_cell_depth_pixels(&engine, &depth, 32),
                );
                assert!(live.1.iter().any(|&z| z > 0.0), "GX parity must cover visible depth");

                let time = engine.frame_time();
                let extracted = {
                    let publication = engine
                        .scene_manager
                        .active_scene_mut()
                        .unwrap()
                        .publish_frame();
                    let sample = fixture_camera_sample(publication.scene());
                    engine
                        .renderer
                        .extract_view(&publication, &mut extracted_view, &sample, &assets, time)
                        .expect("extract the retained GX fallback mesh")
                };
                let frozen_cohort = cohort();
                let ticket = frozen_cohort.id();
                let mut new_header = header;
                pack_model_core_rows(
                    &mut new_header.rows,
                    [0.32, 0.26, 0.20],
                    [0.08, 0.06, 0.04],
                    -Vec3::Z,
                );
                lights.publish_frame(&new_header, Vec3::ZERO, &[]).unwrap();
                let relit_gx = StaticGxFrame::new(view, frame_regions(), &bindings).unwrap();
                assets.images.update(image, Image::solid_color([64, 128, 255, 255])).unwrap();

                // Move the old CPU packet through an OS thread before a fresh
                // pass receives it. It must not read the newer light or albedo.
                let transferred = std::thread::spawn(move || old_gx).join().unwrap();
                let mut snapshot_pass = StaticGxPass::default();
                snapshot_pass.install_frame(transferred);
                let submitted = extracted
                    .with_opaque_draw_replacement(frozen_cohort)
                    .add_custom_pass_with_depth(
                        HookStage::BeforeOpaque,
                        HookDepthRequirement::OpaqueDepthAttachment,
                        |graph, bb| snapshot_pass.wire_extracted(graph, bb, ticket),
                    )
                    .add_custom_pass(HookStage::BeforeTransparent, |graph, bb| {
                        capture_fixture_depth(graph, bb, &depth, 32)
                    })
                    .render_with_output();
                assert!(submitted.is_some(), "detached GX view did not submit");
                assert_eq!(snapshot_pass.replacement_frames, 1, "detached GX must claim the real draw");
                let frozen = (
                    engine.readback_pixels().unwrap(),
                    native_cell_depth_pixels(&engine, &depth, 32),
                );
                assert_extracted_opaque_pixels(&frozen, &live, "retained GX hook on an extracted view");

                assets.images.update(image, Image::solid_color(original_texel)).unwrap();
                snapshot_pass.install_frame(relit_gx);
                let relit = retained_frame(&mut engine, &mut snapshot_pass);
                assert_eq!(snapshot_pass.replacement_frames, 2);
                assert_ne!(relit, live.0, "the new light must reach the next GX frame");

                lights.publish_frame(&header, Vec3::ZERO, &[]).unwrap();
                assets.images.update(image, Image::solid_color([64, 128, 255, 255])).unwrap();
                pass.set_frame(view, frame_regions(), bindings.clone()).unwrap();
                let retextured = retained_frame(&mut engine, &mut pass);
                assert_eq!(pass.replacement_frames, before + 2);
                assert_ne!(retextured, live.0, "the new texture must reach the next GX frame");
                assets.images.update(image, Image::solid_color(original_texel)).unwrap();
            }
            let uploaded=*first_uploads.get_or_insert(pass.geometry_uploads);
            assert_eq!(pass.geometry_uploads,uploaded,"shade byte changes records without rebaking the same Region Arc");
            let scene=engine.scene_manager.active_scene_mut().unwrap();
            assert!(scene.mesh(node).unwrap().visible && scene.node(node).unwrap().visible);
            assert_eq!(scene.mesh(node).unwrap().geometry,identity.geometry);
            assert_eq!(scene.mesh(node).unwrap().material,identity.material);
        }
    }
    assert!(lit_centers.windows(2).all(|v|v[0]>v[1]),"actual Lit pixels must exercise distinct shade bytes: {lit_centers:?}");
    assert!(interior_centers.windows(2).all(|v|v[0]==v[1]),"interior uses the probe slot and ignores the exterior shade byte");
}


// Read the installed ADT, not a generated lookalike. This fixture isolates the
// native material/geometry ABI; the source factory's whole-model admission and
// residency contracts are tested by the separate WorldRooms fixture.
struct NativeCellDepthRead<'a> {
    buffer: &'a std::sync::Mutex<wgpu::Buffer>,
    depth: TextureNodeId,
    size: u32,
}
impl<'a> PassNode<'a> for NativeCellDepthRead<'a> {
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        let buffer = self.buffer.lock().unwrap();
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: ctx.get_texture(self.depth), mip_level: 0,
                origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::DepthOnly,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((self.size * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)),
                    rows_per_image: Some(self.size),
                },
            },
            wgpu::Extent3d { width: self.size, height: self.size, depth_or_array_layers: 1 },
        );
    }
}

fn capture_fixture_depth<'a>(
    graph: &mut RenderGraph<'a>,
    bb: GraphBlackboard,
    buffer: &'a std::sync::Mutex<wgpu::Buffer>,
    size: u32,
) -> GraphBlackboard {
    graph.add_pass("read fixture depth", |builder| {
        let depth = builder.read_texture(bb.scene_depth.expect("fixture scene depth"));
        builder.mark_side_effect();
        (NativeCellDepthRead { buffer, depth, size }, ())
    });
    bb
}

fn native_cell_depth_pixels(
    engine: &Engine,
    buffer: &std::sync::Mutex<wgpu::Buffer>,
    size: u32,
) -> Vec<f32> {
    let buffer = buffer.lock().unwrap();
    let slice = buffer.slice(..);
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    slice.map_async(wgpu::MapMode::Read, move |result| send.send(result).unwrap());
    engine.renderer.device().unwrap().poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range();
    let pitch = (size * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) as usize;
    let size = size as usize;
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let start = y * pitch + x * 4;
            pixels.push(f32::from_le_bytes(mapped[start..start + 4].try_into().unwrap()));
        }
    }
    drop(mapped); buffer.unmap(); pixels
}

fn fixture_camera_sample(scene: &Scene) -> myth::scene::CameraSample {
    let camera = scene.active_camera.unwrap();
    scene
        .camera(camera)
        .unwrap()
        .sample_for_world(&scene.world_transform(camera).unwrap())
        .unwrap()
}

fn extracted_opaque_frame(
    engine: &mut Engine,
    view: &mut myth::renderer::ViewInstance,
    depth: &std::sync::Mutex<wgpu::Buffer>,
    after_extract: impl FnOnce(),
) -> (Vec<u8>, Vec<f32>) {
    let time = engine.frame_time();
    let extracted = {
        let frame = engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .publish_frame();
        let sample = fixture_camera_sample(frame.scene());
        engine
            .renderer
            .extract_view(&frame, view, &sample, &engine.assets, time)
            .expect("extract the actual opaque WowSurface material and its published assets")
    };
    after_extract();
    let output = extracted
        .add_custom_pass(HookStage::BeforeTransparent, move |graph, bb| {
            capture_fixture_depth(graph, bb, depth, 256)
        })
        .render_with_output();
    assert!(output.is_some(), "the extracted view must submit its own frame");
    (
        engine.readback_pixels().unwrap(),
        native_cell_depth_pixels(engine, depth, 256),
    )
}

fn assert_extracted_opaque_pixels(
    actual: &(Vec<u8>, Vec<f32>),
    expected: &(Vec<u8>, Vec<f32>),
    label: &str,
) {
    assert_eq!(actual.0.len(), expected.0.len());
    assert_eq!(actual.1.len(), expected.1.len());
    let rgba_diff = actual.0.iter().zip(&expected.0).filter(|(a, b)| a != b).count();
    let depth_diff = actual
        .1
        .iter()
        .zip(&expected.1)
        .filter(|(a, b)| a.to_bits() != b.to_bits())
        .count();
    assert_eq!(
        (rgba_diff, depth_diff),
        (0, 0),
        "{label} must match ordinary rendering"
    );
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a native GPU; actual two MDDF geometry, native depth/color and warm shared records"]
fn installed_native_cell_two_mddf_matches_native_color_depth_and_warm_masks() {
    use crate::model_lighting::{ModelLightHeader, LIGHT_HEADER_ROWS, pack_model_core_rows};
    use crate::model_material::ShadeSelector;
    use crate::surface_material::WowSurfaceMaterial;
    use myth::resources::{Material, RenderableMaterialTrait, ToneMappingMode};
    use std::collections::{BTreeMap, BTreeSet};

    let mut engine = Engine::new(RendererInitConfig::default(), RendererSettings {
        path: RenderPath::HighFidelity, gpu_driven: GpuDrivenMode::Off, ..Default::default()
    });
    pollster::block_on(engine.init_headless(256, 256, None)).unwrap();
    let data = std::env::var_os("MYTH_WOW_DATA").map(std::path::PathBuf::from)
        .or_else(benilla_formats::wow_data).expect("installed read-only Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let (tx, ty) = benilla_formats::world_to_tile(-8949.95, -132.49);
    let tile = benilla_formats::load_tile_mesh(&mut chain, "Azeroth", tx, ty).unwrap();
    let mut paths = BTreeMap::<String, Vec<benilla_formats::Doodad>>::new();
    let mut seen = BTreeSet::new();
    for doodad in tile.doodads {
        if seen.insert(doodad.unique_id) { paths.entry(doodad.model.clone()).or_default().push(doodad); }
    }
    let mut lights = SourceLightPublisher::new();
    let mut header = ModelLightHeader { rows: [[0.; 4]; LIGHT_HEADER_ROWS] };
    pack_model_core_rows(&mut header.rows, [0.24, 0.23, 0.22], [0.15, 0.13, 0.11], -Vec3::Z);
    lights.publish_frame(&header, Vec3::ZERO, &[]).unwrap();
    let bindings = lights.bindings();
    let mut chosen = None;
    let temporary = engine.scene_manager.create_scene();
    engine.scene_manager.set_active(temporary);
    // This is a material ABI fixture, never a production eligibility shortcut.
    // Keep authored MDDF SRTs, decoded texture, original batch and normal basis.
    'paths: for (path, doodads) in paths {
        if doodads.len() < 2 { continue; }
        let decoded = crate::decode_model(&chain, &path, &[], true).unwrap();
        let model = crate::publish_decoded_model(&engine.assets, &decoded, Some(bindings.clone())).unwrap();
        let (root, parts) = model.instantiate_with_parts(engine.scene_manager.get_scene_mut(temporary).unwrap(), &engine.assets).unwrap();
        for &(batch, node) in parts.batches() {
            let mesh = engine.scene_manager.active_scene().unwrap().mesh(node).unwrap().clone();
            let source = model.source_batch_shared(batch).unwrap();
            let Some(form) = model.source_form_admission(batch) else { continue; };
            let material = engine.assets.materials.get(mesh.material).unwrap();
            let surface = material.as_custom::<WowSurfaceMaterial>().unwrap().clone();
            if surface.map().is_none() || surface.uniforms().model_flags.w > 0.5 {
                continue;
            }
            let selector = surface.uniforms().sun_scale.x;
            let shade = if selector == ShadeSelector::Lit.value() { Shade::Lit }
                else if selector == ShadeSelector::Matte.value() { Shade::Matte }
                else if selector == ShadeSelector::Shaded.value() { Shade::Shaded } else { continue; };
            if native_cell_material_key(&source, form, surface.map(), shade, &surface).is_none() { continue; }
            let mut pairs = Vec::new();
            for a in 0..doodads.len() { for b in a + 1..doodads.len() {
                let distance = Vec3::from(doodads[a].position).distance_squared(Vec3::from(doodads[b].position));
                if distance.is_finite() && distance > 0.01 { pairs.push((distance, a, b)); }
            }}
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let Some(&(_, a, b)) = pairs.first() else { continue; };
            chosen = Some((path, [doodads[a].clone(), doodads[b].clone()], model.clone(), mesh,
                source, surface, shade, batch));
            engine.scene_manager.active_scene_mut().unwrap().remove_node(root);
            break 'paths;
        }
        engine.scene_manager.active_scene_mut().unwrap().remove_node(root);
    }
    let (path, doodads, model, source_mesh, geometry, source, shade, batch) = chosen
        .expect("the actual ADT must contain two distinct MDDFs with one supported material batch");
    engine.scene_manager.remove_scene(temporary);
    assert_ne!(doodads[0].unique_id, doodads[1].unique_id);
    let transforms = doodads.each_ref().map(|d| PlacementTransform {
        translation: crate::wow_to_myth(d.position).as_dvec3(),
        rotation: crate::coords::placement_rotation(d.rotation), scale: Vec3::splat(d.scale),
    });
    let settings = source.settings();
    let items = transforms.iter().enumerate().map(|(index, &transform)| Item {
        id: index as u64, geometry: geometry.clone(), transform, texture: source.map(), shade,
        wmo: None, probe_slot: None, selection: None,
        cutout: settings.alpha_mode == myth::resources::AlphaMode::Mask,
        two_sided: settings.side == myth::resources::Side::Double,
    }).collect::<Vec<_>>();
    let region = Arc::new(bake_region(&items).unwrap());
    let origin = region.origin;
    let radius = region.min.abs().max(region.max.abs()).length().max(1.);
    // View across the authored pair separation, rather than along it. The
    // original MDDF positions/rotations/scales are never rearranged for a match.
    let separation = (transforms[1].translation-transforms[0].translation).as_vec3();
    let across = Vec3::new(separation.x,0.,separation.z).cross(Vec3::Y).normalize_or_zero();
    let direction = if across.length_squared()>0.5 {across} else {Vec3::Z};
    let eye = direction*(radius*2.8)+Vec3::Y*(radius*0.2);
    lights.publish_frame(&header, eye + origin, &[]).unwrap();
    {
        let mut u = source.uniforms_mut();
        u.source_origin = origin.extend(0.); u.source_anchor = Vec4::ZERO;
        u.source_tag = 64 << 6; u.model_flags.z = 0.;
        u.instance = Vec4::ONE; u.highlight = Vec4::ZERO;
    }
    let mut ordinary = Vec::new();
    for transform in transforms {
        let surface = source.clone();
        surface.uniforms_mut().source_anchor = transform.translation.as_vec3().extend(1.);
        let material = engine.assets.materials.add(Material::new_custom(surface));
        let mut mesh = source_mesh.clone(); mesh.material = material;
        ordinary.push((mesh, transform));
    }
    let states = [ItemState { drawn: true, shade_byte: 64, ..Default::default() }; 2];
    let cell = Arc::new(PublishedNativeCell::publish(&engine.assets, region, source,
        vec![model], &states).unwrap());
    let scene_handle = {
        let scene = engine.scene_manager.create_active();
        scene.set_background_color(0., 0., 0.);
        scene.tone_mapping.set_mode(ToneMappingMode::Linear);
        scene.tone_mapping.set_exposure(1.); scene.tone_mapping.set_gamma(1.);
        scene.tone_mapping.set_contrast(1.); scene.tone_mapping.set_saturation(1.);
        scene.tone_mapping.set_film_grain(0.); scene.tone_mapping.set_chromatic_aberration(0.);
        scene.tone_mapping.set_vignette_intensity(0.); scene.tone_mapping.set_lut_texture(None);
        scene.bloom.set_enabled(false); scene.ssao.set_enabled(false); scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false); scene.ssss.set_enabled(false);
        let mut camera = Camera::new_perspective(60., 1., 0.1);
        camera.aa_mode = AntiAliasingMode::None;
        let camera = scene.add_camera(camera); scene.active_camera = Some(camera);
        scene.edit_node(camera).set_position_vec(eye).look_at(Vec3::ZERO);
        engine.scene_manager.active_handle().unwrap()
    };
    let depth = std::sync::Mutex::new(engine.renderer.device().unwrap().create_buffer(&wgpu::BufferDescriptor {
        label: Some("native-cell actual scene depth"), size: 256 * 1024,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
    }));
    let frame = |engine: &mut Engine| {
        let mut pixels = Vec::new();
        for _ in 0..3 {
            engine.update(0.);
            engine.compose_frame().unwrap().add_custom_pass(HookStage::BeforeTransparent, |graph, bb| {
                graph.add_pass("native-cell observe actual native depth", |builder| {
                    let input = builder.read_texture(bb.scene_depth.expect("native HF prepass depth"));
                    builder.mark_side_effect(); (NativeCellDepthRead { buffer: &depth, depth: input, size: 256 }, ())
                }); bb
            }).render();
            assert!(engine.renderer.latest_rdg_diagnostics().is_some_and(|d| d.queue_submitted()));
            pixels = engine.readback_pixels().unwrap();
            assert_eq!(pixels.len(),256*256*4,"actual fixed headless extent");
        }
        (pixels, native_cell_depth_pixels(engine, &depth, 256))
    };
    let material_version = engine.assets.materials.get(cell.mesh().material).unwrap().data.version();
    let geometry_handle = cell.mesh().geometry;
    let mut observed = Vec::<(Vec<u8>, Vec<f32>)>::new();
    let mut mask_facts = Vec::new();
    let mut observed_rgba_max = 0u8;
    let mut observed_depth_max = 0f32;
    eprintln!("NATIVE_CELL_TWO_MDDF_SOURCE {}", serde_json::json!({
        "path":path,"batch":batch,"mddf_ids":doodads.each_ref().map(|d|d.unique_id),
        "source_positions":doodads.each_ref().map(|d|d.position),
        "source_rotations":doodads.each_ref().map(|d|d.rotation),
        "source_scales":doodads.each_ref().map(|d|d.scale),
        "origin":origin.to_array(),"eye_scene":eye.to_array(),"radius":radius,"gpu_size":[256,256],
    }));
    // Independently isolate each actual member as well as hide the whole cell.
    // A second member can be legitimately occluded in the both-visible image.
    let masks = [[true,true],[true,false],[false,true],[false,false],[true,true]];
    for (iteration, mask) in masks.into_iter().enumerate() {
        let mut nodes = Vec::new();
        {
            let scene = engine.scene_manager.get_scene_mut(scene_handle).unwrap();
            for (index, (mesh, transform)) in ordinary.iter().enumerate() {
                let node = scene.add_mesh(mesh.clone());
                scene.edit_node(node).set_position_vec(transform.translation.as_vec3() - origin)
                    .set_rotation(transform.rotation).set_scale(transform.scale.x)
                    .set_visible(mask[index]);
                nodes.push(node);
            }
            assert_eq!(scene.meshes.len(), 2, "ordinary control owns both original Mesh components");
        }
        let raw = frame(&mut engine);
        if iteration == 0 {
            // Two actual M2 placements still use their ordinary material and
            // shader. Only the frame's shared lighting generation changes.
            let mut detached = myth::renderer::ViewInstance::new();
            let mut bright = header;
            pack_model_core_rows(
                &mut bright.rows,
                [0.72, 0.55, 0.41],
                [0.08, 0.04, 0.02],
                -Vec3::Z,
            );
            let frozen = extracted_opaque_frame(&mut engine, &mut detached, &depth, || {
                lights.publish_frame(&bright, eye + origin, &[]).unwrap();
            });
            assert_extracted_opaque_pixels(&frozen, &raw, "retained old lighting generation");

            let relit = frame(&mut engine);
            let relit_count = raw
                .0
                .chunks_exact(4)
                .zip(relit.0.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            assert!(relit_count > 4, "the real M2 must visibly use the new light rows");
            let extracted_relit = extracted_opaque_frame(&mut engine, &mut detached, &depth, || {});
            assert_extracted_opaque_pixels(&extracted_relit, &relit, "observed new lighting generation");
            eprintln!(
                "WOW_SURFACE_EXTRACTED_OPAQUE_MATCH relit_pixels={relit_count} rgba_pixels={} depth_pixels={}",
                raw.0.len() / 4,
                raw.1.len(),
            );

            // A batch must reject two generations of the same source buffer:
            // its views can submit in any order and share one GPU binding.
            let mut sibling = myth::renderer::ViewInstance::new();
            let serial = detached.submission_serial();
            let time = engine.frame_time();
            let publication = engine
                .scene_manager
                .active_scene_mut()
                .unwrap()
                .publish_frame();
            let sample = fixture_camera_sample(publication.scene());
            let mixed = std::iter::once((&mut detached, &sample)).chain(std::iter::once_with(|| {
                lights.publish_frame(&header, eye + origin, &[]).unwrap();
                (&mut sibling, &sample)
            }));
            let err = engine
                .renderer
                .extract_views(&publication, mixed, &engine.assets, time)
                .err()
                .expect("views selecting mixed light generations must be rejected");
            assert!(
                err.to_string()
                    .contains("conflicting shared storage generations")
            );
            assert_eq!(
                (detached.submission_serial(), sibling.submission_serial()),
                (serial, 0)
            );
            engine
                .renderer
                .extract_views(
                    &publication,
                    [(&mut detached, &sample), (&mut sibling, &sample)],
                    &engine.assets,
                    time,
                )
                .expect("same-generation retry after abandoned batch")
                .render();
            assert_eq!(
                (detached.submission_serial(), sibling.submission_serial()),
                (serial + 1, 1)
            );
            eprintln!("WOW_SURFACE_EXTRACTED_MIXED_LIGHT_GENERATIONS rejected_and_retried");
        }
        {
            let scene = engine.scene_manager.get_scene_mut(scene_handle).unwrap();
            for node in nodes { scene.remove_node(node); }
            let node = scene.add_mesh(cell.mesh());
            scene.edit_node(node).set_position_vec(cell.origin() - origin);
            nodes = vec![node];
            assert_eq!(scene.meshes.len(), 1, "one real native Mesh replaces two source draws");
        }
        let mut next = states;
        for (index, draw) in cell.region().draws.iter().enumerate() {
            next[index].drawn = mask[usize::try_from(draw.id).unwrap()];
        }
        let changed = cell.update_states(&next).unwrap();
        assert_eq!(changed, iteration != 0);
        let merged = frame(&mut engine);
        assert_eq!(engine.assets.materials.get(cell.mesh().material).unwrap().data.version(), material_version,
            "record publication must not need a second material version/dirty flag");
        assert_eq!(cell.mesh().geometry, geometry_handle, "warm visibility never rebakes geometry");
        let rgba_max = raw.0.iter().zip(&merged.0).map(|(&a, &b)| a.abs_diff(b)).max().unwrap();
        let depth_max = raw.1.iter().zip(&merged.1).map(|(&a, &b)| (a - b).abs()).fold(0., f32::max);
        observed_rgba_max = observed_rgba_max.max(rgba_max);
        observed_depth_max = observed_depth_max.max(depth_max);
        let raw_nonblack = raw.0.chunks_exact(4).filter(|p|p[..3].iter().any(|&v|v>0)).count();
        let native_nonblack = merged.0.chunks_exact(4).filter(|p|p[..3].iter().any(|&v|v>0)).count();
        let raw_depth_pixels = raw.1.iter().filter(|&&d|d>0.).count();
        let native_depth_pixels = merged.1.iter().filter(|&&d|d>0.).count();
        let raw_from_both = observed.first().map(|first|first.0.chunks_exact(4).zip(raw.0.chunks_exact(4))
            .filter(|(a,b)|a!=b).count());
        let cell_from_both = observed.first().map(|first|first.0.chunks_exact(4).zip(merged.0.chunks_exact(4))
            .filter(|(a,b)|a!=b).count());
        let fact = serde_json::json!({"mask":mask,"raw_nonblack":raw_nonblack,
            "cell_nonblack":native_nonblack,"raw_depth_pixels":raw_depth_pixels,
            "cell_depth_pixels":native_depth_pixels,"raw_rgba_changed_from_both":raw_from_both,
            "cell_rgba_changed_from_both":cell_from_both,"rgba_max":rgba_max,"depth_max":depth_max});
        eprintln!("NATIVE_CELL_MASK_WITNESS {fact}");
        mask_facts.push(fact);
        assert!(rgba_max <= 1, "actual MDDF native/cell RGBA differs: {rgba_max}");
        assert!(depth_max <= 1e-6, "actual native depth differs: {depth_max}");
        if mask.iter().any(|&visible|visible) {
            assert!(raw_depth_pixels>4 && native_depth_pixels>4,
                "each isolated actual member must contribute observed native depth");
        } else {
            assert_eq!(raw_depth_pixels,0,"ordinary hide-all is the real empty-depth oracle");
            assert_eq!(native_depth_pixels,0,"both shared records must suppress native depth");
        }
        observed.push(merged);
        let scene = engine.scene_manager.get_scene_mut(scene_handle).unwrap();
        for node in nodes { scene.remove_node(node); }
    }
    let background = &observed[3];
    let mut per_member_changed_pixels = Vec::new();
    for index in [1usize,2] {
        let changed = observed[index].0.chunks_exact(4).zip(background.0.chunks_exact(4))
            .filter(|(a,b)|a!=b).count();
        let depth_changed = observed[index].1.iter().zip(&background.1)
            .filter(|(a,b)|a!=b).count();
        per_member_changed_pixels.push(changed);
        assert!(changed>4 && depth_changed>4,
            "each isolated actual member needs a nonempty GPU color/depth witness: member={index} rgba={changed} depth={depth_changed}");
    }
    assert_eq!(observed[0],observed[4],"both-visible recovery restores exact actual color and depth");
    eprintln!("NATIVE_CELL_TWO_MDDF_GPU {}", serde_json::json!({
        "path": path, "batch": batch, "mddf_ids": doodads.each_ref().map(|d| d.unique_id),
        "source_positions": doodads.each_ref().map(|d| d.position),
        "source_rotations": doodads.each_ref().map(|d| d.rotation),
        "source_scales": doodads.each_ref().map(|d| d.scale), "source_meshes": 2, "cell_meshes": 1,
        "native_color_max_error": observed_rgba_max, "native_depth_max_error": observed_depth_max,
        "native_color_max_error_limit": 1, "native_depth_max_error_limit": 1e-6,
        "per_member_changed_pixels":per_member_changed_pixels,"mask_facts":mask_facts,
        "material_version_unchanged": true,"geometry_unchanged": true,
        "warm_mask_recovered": true, "queue_submitted": true,
        "scope": "actual material/geometry ABI only; whole-model admission and residency are separate"
    }));
}
