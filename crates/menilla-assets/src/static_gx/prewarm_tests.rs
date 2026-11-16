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

fn region(texture: TextureHandle, cutout: bool, x: f32) -> Arc<Region> {
    Arc::new(
        bake_region(&[Item {
            id: 0,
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
        }])
        .unwrap(),
    )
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
    use myth::resources::ToneMappingMode;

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
    let mut lit_centers=Vec::new();let mut interior_centers=Vec::new();
    for (shade,selector,interior) in [
        (Shade::Lit,ShadeSelector::Lit,false),
        (Shade::Matte,ShadeSelector::Matte,false),
        (Shade::Shaded,ShadeSelector::Shaded,false),
        (Shade::Lit,ShadeSelector::Lit,true),
    ] {
        let region=Arc::new(bake_region(&[Item { id:0,geometry:Arc::new(source.clone()),
            transform:PlacementTransform { translation:DVec3::ZERO,rotation:Quat::IDENTITY,scale:Vec3::ONE },
            texture:None,shade,wmo:None,probe_slot:interior.then_some(probe),selection:None,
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
            pass.set_frame(GxView {clip_from_view:clip,view_from_world:Mat4::IDENTITY,
                eye_absolute:Vec3::ZERO,mip_bias:0.},
                vec![FrameRegion {key:1,region:region.clone(),states:vec![ItemState {
                    drawn:true,interior_fog:false,probe_slot:if interior {probe}else{0},shade_byte:record_byte,
                }]}],bindings.clone()).unwrap();
            let before=pass.replacement_frames;
            let mut retained=Vec::new();for _ in 0..3 {retained=retained_frame(&mut engine,&mut pass);}
            assert!(pass.replacement_frames>before,"raw fallback alone is not retained parity");
            assert_eq!(pass.last_items,1);
            assert_eq!(raw.len(),retained.len());
            let max=raw.iter().zip(&retained).map(|(&a,&b)|a.abs_diff(b)).max().unwrap();
            assert!(max<=1,"shade={shade:?} byte={byte} interior={interior} maxRGBAerror={max}");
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
