//! Requested file panes that own emitters retain a separate source scene.
//! UI widgets drive the clock and sequence; no world clock or gameplay state is read.
use super::source_models::Request;
use crate::effects::{EffectsRuntime, OwnerKind, SourceEffectFrame};
use anyhow::{Context, Result};
use benilla_ui::script::ModelPaneFrame;
use menilla_assets::{
    material_animation::ModelAnimationKind, model_lighting::ModelLightHeader,
    source_light_gpu::SourceLightPublisher, surface_material::WowSurfaceMaterial,
    ui::RetainedTextureView, PublishedModel, SharedSceneClock,
};
use myth::{
    prelude::*,
    renderer::{
        graph::core::{
            ExecuteContext, GraphBlackboard, HookStage, PassNode, PrepareContext, RenderGraph,
            TextureDesc, TextureNodeId,
        },
        renderer::FrameTime,
        view::ViewInstance,
        Renderer,
    },
    resources::{AntiAliasingMode, Input},
};
use std::cell::Cell;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "pane_scene_tests.rs"]
mod tests;

pub(super) struct PaneScene {
    renderer: Renderer,
    scene: Scene,
    view: ViewInstance,
    camera: Camera,
    camera_node: NodeHandle,
    root: NodeHandle,
    model: PublishedModel,
    clock: SharedSceneClock,
    last_clock: Option<u64>,
    effects: EffectsRuntime,
    _lights: SourceLightPublisher,
    header: ModelLightHeader,
    size: [u32; 2],
    output: PaneOutput,
    to_present: Blit,
    frame: u64,
    #[cfg(feature = "scene-profile")]
    scene_update_serial: u64,
}
impl PaneScene {
    pub fn load(
        engine: &Engine,
        chain: &benilla_formats::Chain,
        path: &str,
        size: [u32; 2],
    ) -> Result<Self> {
        let mut renderer = engine
            .renderer
            .create_offscreen_view(size[0], size[1])
            .map_err(|e| anyhow::anyhow!("source file pane target: {e}"))?;
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        let mut scene = Scene::new();
        scene
            .background
            .set_mode(BackgroundMode::color_with_alpha(0., 0., 0., 0.));
        let mut camera = Camera::new_orthographic(
            size[1] as f32 * 0.5,
            size[0] as f32 / size[1] as f32,
            0.1,
            2000.,
        );
        camera.set_aa_mode(AntiAliasingMode::fxaa());
        let camera_node = scene.add_camera(camera.clone());
        scene.active_camera = Some(camera_node);
        let mut rows = [[0.; 4]; 21];
        rows[2] = [0., 0., -1., 0.];
        rows[5] = [0., 0., 0., 10000.];
        let header = ModelLightHeader { rows };
        let mut lights = SourceLightPublisher::new();
        lights.publish_frame(&header, Vec3::ZERO, &[])?;
        let model = menilla_assets::load_model_with_lighting(
            chain,
            path,
            &engine.assets,
            &[],
            Some(lights.bindings()),
        )?;
        let prefab = engine
            .assets
            .prefabs
            .get(model.handle)
            .context("source file pane prefab not resident")?;
        let root = scene.instantiate(prefab.as_ref());
        let clock = SharedSceneClock::default();
        model.attach_runtime_with_lighting(
            &mut scene,
            &engine.assets,
            root,
            camera_node,
            clock.clone(),
            ModelAnimationKind::Unit,
            lights.bindings(),
        )?;
        let mut effects = EffectsRuntime::default();
        effects.register_model(chain, &model)?;
        effects.attach(
            &mut scene,
            root,
            camera_node,
            &model,
            clock.clone(),
            OwnerKind::Model,
        )?;
        Ok(Self {
            renderer,
            scene,
            view: ViewInstance::new(),
            camera,
            camera_node,
            root,
            model,
            clock,
            last_clock: None,
            effects,
            _lights: lights,
            header,
            size,
            output: PaneOutput::default(),
            to_present: Default::default(),
            frame: 0,
            #[cfg(feature = "scene-profile")]
            scene_update_serial: 0,
        })
    }
    #[cfg(feature = "scene-profile")]
    pub fn scene_profile(&self) -> serde_json::Value {
        let mut sample = crate::presentation::preview::scene_profile_snapshot(
            &self.scene,
            self.scene_update_serial,
        );
        sample["owner_kind"] = serde_json::json!("ui_emitter_pane");
        sample["rendered_frames"] = serde_json::json!(self.frame);
        sample
    }
    pub fn matches(&self, path: &str) -> bool {
        benilla_ui::widget::model_key(&self.model.path) == benilla_ui::widget::model_key(path)
    }
    pub fn render(
        &mut self,
        engine: &Engine,
        request: &Request,
        pane: &ModelPaneFrame,
    ) -> Result<Option<RetainedTextureView>> {
        if self.size != request.size {
            self.size = request.size;
            self.renderer.resize(self.size[0], self.size[1]);
            self.output = PaneOutput::default();
            self.camera
                .set_aspect(self.size[0] as f32 / self.size[1] as f32);
            self.camera.set_ortho_size(self.size[1] as f32 * 0.5);
        }
        let width = self.size[0] as f32;
        let height = self.size[1] as f32;
        let eye = menilla_assets::wow_to_myth([width * 0.5, height * 0.5, 1000.]);
        let target = menilla_assets::wow_to_myth([width * 0.5, height * 0.5, 0.]);
        let camera_world =
            Affine3A::from_mat4(Mat4::look_at_rh(eye, target, Vec3::NEG_X).inverse());
        let (_, rotation, translation) = camera_world.to_scale_rotation_translation();
        self.scene.edit_node_transform(self.camera_node, |t| {
            t.position = translation;
            t.rotation = rotation;
        });
        self.camera.update_view_projection(&camera_world);
        self.scene.edit_node_transform(self.root, |t| {
            t.scale = Vec3::splat(request.px_per_unit);
            t.rotation = Quat::from_rotation_y(request.facing);
            t.position =
                menilla_assets::wow_to_myth(request.position.to_array()) * request.pos_px_per_unit;
        });
        let dt = self.last_clock.map_or(0., |last| {
            pane.clock_ms.saturating_sub(last).min(100) as f32 * 0.001
        });
        self.last_clock = Some(pane.clock_ms);
        self.clock.set(pane.clock_ms as f64 * 0.001);
        if let Some(mixer) = self.scene.animation_mixers.get_mut(self.root) {
            if let Some(play) = pane.play {
                if let Some(clip) = self.model.clips.iter().find(|c| c.anim_id == play.anim_id) {
                    mixer.play(&clip.name);
                    if let Some(action) = mixer.action(&clip.name) {
                        action.set_time(play.cursor_ms as f32 * 0.001).pause();
                    }
                }
            } else {
                mixer.stop_all();
            }
        }
        self.scene.update(&Input::default(), dt);
        #[cfg(feature = "scene-profile")]
        {
            self.scene_update_serial = self.scene_update_serial.wrapping_add(1);
        }
        let mut nodes = vec![self.root];
        while let Some(node) = nodes.pop() {
            if let Some(n) = self.scene.node(node) {
                nodes.extend_from_slice(n.children());
            }
            if let Some(material) = self
                .scene
                .mesh(node)
                .and_then(|m| engine.assets.materials.get(m.material))
            {
                if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                    surface.set_source_origin(Vec4::ZERO);
                    surface.set_source_anchor(Vec4::ZERO);
                    surface.set_source_tag(63);
                    let mut sun = surface.sun_scale();
                    sun.x = 2.;
                    surface.set_sun_scale(sun);
                    let mut c = surface.clutter_fade();
                    c.z = ((c.z as u16 & !(7 << 4))
                        | ((benilla_formats::FogPolicy::Off as u16) << 4))
                        as f32;
                    surface.set_clutter_fade(c);
                    let mut modes = surface.modes();
                    modes.x = c.z;
                    surface.set_modes(modes);
                }
            }
        }
        self.effects.set_eye_size_scale(request.pos_px_per_unit);
        self.effects.prepare_frame_with_axes(
            self.camera.unjittered_view_projection_matrix(),
            eye,
            target,
            Vec3::NEG_Z,
            Vec3::NEG_X,
            Some(SourceEffectFrame::new(
                self.header.clone(),
                vec![],
                Vec3::ZERO,
            )),
        );
        let Some(slot) = self.output.acquire(
            self.renderer.device().context("preview device missing")?,
            self.size,
        ) else {
            return Ok(self.output.latest());
        };
        let publication = self.scene.publish_frame();
        let previous_attempt = self
            .renderer
            .latest_rdg_diagnostics()
            .map(|d| d.attempt_id());
        let Some(composer) = self.renderer.begin_view(
            &publication,
            &mut self.view,
            &self.camera.sample(),
            &engine.assets,
            FrameTime {
                frame_count: self.frame,
                ..Default::default()
            },
        ) else {
            return Ok(self.output.latest());
        };
        let source = Cell::new(None);
        let source = &source;
        let depth = Cell::new(None);
        let depth = &depth;
        let effects = self.effects.pass();
        let to_present = &mut self.to_present;
        let output_view = self.output.slots[slot].tracked_view();
        let size = self.size;
        composer
            .add_custom_pass(HookStage::BeforePostProcess, move |_, bb| {
                source.set(bb.scene_color);
                depth.set(bb.scene_depth);
                bb
            })
            .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                // Source portrait::new_target_image_sized is unencoded
                // Rgba16Float. Keep that exact model tile domain until UI.
                let gamma = effects
                    .wire_gamma_hdr(graph, source.take().expect("source pane HDR"), depth.take())
                    .expect("source float UI emitter target");
                let destination = graph.import_external_texture(
                    "Source retained UI model tile",
                    output_desc(size),
                    output_view,
                );
                let surface_out = to_present.wire(graph, gamma, Some(destination), false);
                GraphBlackboard { surface_out, ..bb }
            })
            .render();
        self.frame += 1;
        if self
            .renderer
            .latest_rdg_diagnostics()
            .is_some_and(|d| Some(d.attempt_id()) != previous_attempt && d.queue_submitted())
        {
            self.output.latest = Some(slot);
        }
        Ok(self.output.latest())
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"model":self.model.path,"frames":self.frame,"effects":self.effects.stats(),"target":"source gamma Rgba16Float model tile","clock_ms":self.last_clock})
    }
}

/// One pending and one rendering main frame can each hold an older image,
/// while a new pane submission needs a writable target of its own.
const MAX_PANE_TARGETS: usize = 3;

#[derive(Default)]
struct PaneOutput {
    slots: Vec<RetainedTextureView>,
    latest: Option<usize>,
}

impl PaneOutput {
    fn acquire(&mut self, device: &wgpu::Device, size: [u32; 2]) -> Option<usize> {
        self.slots
            .iter()
            .enumerate()
            .position(|(index, slot)| self.latest != Some(index) && slot.can_overwrite())
            .or_else(|| {
                if self.slots.len() == MAX_PANE_TARGETS {
                    return None;
                }
                let index = self.slots.len();
                self.slots
                    .push(RetainedTextureView::new(target(device, size)));
                Some(index)
            })
    }

    fn latest(&self) -> Option<RetainedTextureView> {
        self.latest.map(|index| self.slots[index].clone())
    }
}

fn output_desc(size: [u32; 2]) -> TextureDesc {
    TextureDesc::new_2d(
        size[0],
        size[1],
        wgpu::TextureFormat::Rgba16Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
    )
}

fn target(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Source UI float model tile"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    })
}

#[derive(Default)]
struct Blit {
    gpu: Option<BlitGpu>,
}
struct BlitGpu {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    group: Option<wgpu::BindGroup>,
}
struct BlitNode<'a> {
    feature: &'a mut Blit,
    source: TextureNodeId,
    target: TextureNodeId,
    format: wgpu::TextureFormat,
    decode: bool,
}
impl Blit {
    fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        destination: Option<TextureNodeId>,
        decode: bool,
    ) -> TextureNodeId {
        let input = graph.texture_desc(source);
        let format = destination.map_or(wgpu::TextureFormat::Rgba8Unorm, |t| {
            graph.texture_desc(t).format
        });
        graph.add_pass("Source UI pane gamma bridge", |b| {
            b.read_texture(source);
            let target = if let Some(t) = destination {
                b.replace_texture(t, "Source UI file pane presentation")
            } else {
                b.create_texture(
                    "Source UI byte target",
                    TextureDesc::new_2d(
                        input.size.width,
                        input.size.height,
                        format,
                        wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                    ),
                )
            };
            (
                BlitNode {
                    feature: self,
                    source,
                    target,
                    format,
                    decode,
                },
                target,
            )
        })
    }
}
impl<'a> PassNode<'a> for BlitNode<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        if self.feature.gpu.is_none() {
            let layout = ctx
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("Source pane gamma image"),
                    entries: &[wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    }],
                });
            let source = format!(
                "{}\n@group(0) @binding(0) var image:texture_2d<f32>;@fragment fn fs_image(i:FullscreenOut)->@location(0) vec4<f32>{{let c=textureLoad(image,vec2<i32>(i.position.xy),0);return vec4<f32>({},c.a);}}",
                menilla_assets::ui::GAMMA_SHADER,
                if self.decode {
                    "srgb_to_linear(c.rgb)"
                } else {
                    "c.rgb"
                }
            );
            let shader = ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Source pane gamma bridge"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
            let pipeline_layout =
                ctx.device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("Source pane gamma bridge layout"),
                        bind_group_layouts: &[Some(&layout)],
                        immediate_size: 0,
                    });
            let pipeline = ctx
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Source pane gamma bridge"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_fullscreen"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_image"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.format,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
            self.feature.gpu = Some(BlitGpu {
                layout,
                pipeline,
                group: None,
            });
        }
        let gpu = self.feature.gpu.as_mut().unwrap();
        gpu.group = Some(ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Source pane gamma source"),
            layout: &gpu.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    ctx.views.get_texture_view(self.source),
                ),
            }],
        }));
    }
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        let gpu = self.feature.gpu.as_ref().unwrap();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Source pane gamma bridge"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.get_texture_view(self.target),
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, gpu.group.as_ref().unwrap(), &[]);
        pass.draw(0..3, 0..1);
    }
}
