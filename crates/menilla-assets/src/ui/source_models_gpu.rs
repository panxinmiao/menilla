//! Myth graph backend of source ui_models: source M2 material passes into retained
//! transparent tiles, then a premultiplied quad at the widget's original painter key.
//! No world lights, scene FFX, or gamma decode is applied to these authored-gamma tiles.
use super::super::source_models::{Batch, Frame, Model, Vertex};
use super::GpuTexture;
use myth::renderer::graph::core::PrepareContext;
use std::{collections::HashMap, sync::Arc};

struct Image {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}
struct TileBatch {
    vertices: wgpu::Buffer,
    uniform: wgpu::Buffer,
    group: wgpu::BindGroup,
    count: u32,
    index: usize,
}
struct Tile {
    size: [u32; 2],
    image: GpuTexture,
    view: wgpu::TextureView,
    _depth: wgpu::Texture,
    depth: wgpu::TextureView,
    batches: HashMap<usize, TileBatch>,
    order: Vec<usize>,
}
pub struct ModelGpu {
    model: Arc<Model>,
    layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    images: HashMap<String, Image>,
    samplers: HashMap<(bool, bool), wgpu::Sampler>,
    pipelines: HashMap<usize, wgpu::RenderPipeline>,
    tiles: Vec<Tile>,
}
impl ModelGpu {
    pub fn is_model(&self, model: &Arc<Model>) -> bool {
        Arc::ptr_eq(&self.model, model)
    }
    pub fn new(ctx: &mut PrepareContext<'_>, model: Arc<Model>) -> Self {
        let entries = [
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            texture(1),
            sampler(2),
            texture(3),
            sampler(4),
        ];
        let layout = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("WoW file-pane M2 material"),
                entries: &entries,
            });
        let source = format!(
            "{}\n{}",
            crate::surface_material::SURFACE_LIGHTING_KERNEL,
            include_str!("source_models.wgsl")
        );
        let shader = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("WoW file-pane original M2 surface"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let mut images = HashMap::new();
        let white = super::super::DecodedTexture {
            width: 1,
            height: 1,
            mips: vec![vec![255; 4]],
        };
        let white_key = String::new();
        for (path, image) in model
            .textures
            .iter()
            .chain(std::iter::once((&white_key, &white)))
        {
            let tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("WoW UI M2 authored texture"),
                size: wgpu::Extent3d {
                    width: image.width,
                    height: image.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: image.mips.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (level, bytes) in image.mips.iter().enumerate() {
                let width = (image.width >> level).max(1);
                let height = (image.height >> level).max(1);
                ctx.queue_writes.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytes,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let view = tex.create_view(&Default::default());
            images.insert(
                path.clone(),
                Image {
                    _texture: tex,
                    view,
                },
            );
        }
        let samplers = [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .map(|(x, y)| {
                (
                    (x, y),
                    ctx.device.create_sampler(&wgpu::SamplerDescriptor {
                        label: Some("WoW UI M2 source wrap"),
                        mag_filter: wgpu::FilterMode::Linear,
                        min_filter: wgpu::FilterMode::Linear,
                        mipmap_filter: wgpu::MipmapFilterMode::Linear,
                        address_mode_u: address(x),
                        address_mode_v: address(y),
                        ..Default::default()
                    }),
                )
            })
            .collect();
        Self {
            model,
            layout,
            shader,
            images,
            samplers,
            pipelines: HashMap::new(),
            tiles: vec![],
        }
    }
    pub fn prepare(
        &mut self,
        ctx: &mut PrepareContext<'_>,
        frames: &[Frame],
        quad_layout: &wgpu::BindGroupLayout,
        quad_sampler: &wgpu::Sampler,
    ) {
        self.tiles.truncate(frames.len());
        for (slot, frame) in frames.iter().enumerate() {
            if self.tiles.get(slot).is_some_and(|t| t.size != frame.size) {
                self.tiles[slot] = tile(ctx.device, frame.size, quad_layout, quad_sampler);
            }
            if slot >= self.tiles.len() {
                self.tiles
                    .push(tile(ctx.device, frame.size, quad_layout, quad_sampler));
            }
            self.tiles[slot].order.clear();
            for batch in &frame.batches {
                self.pipelines
                    .entry(batch.index)
                    .or_insert_with(|| pipeline(ctx.device, &self.layout, &self.shader, batch));
                let mesh = &self.model.meshes[batch.index];
                let stage = crate::model_material::accepted_stage1(mesh);
                let tex0 = &self.images[mesh.texture.as_deref().unwrap_or("")].view;
                let tex1 =
                    &self.images[stage.and_then(|s| s.texture.as_deref()).unwrap_or("")].view;
                let s0 = &self.samplers[&(mesh.wrap_x, mesh.wrap_y)];
                let s1 = &self.samplers[&stage.map_or((false, false), |s| (s.wrap_x, s.wrap_y))];
                if !self.tiles[slot].batches.contains_key(&batch.index) {
                    let vertices = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("WoW UI model posed vertices"),
                        size: (batch.vertices.len() * std::mem::size_of::<Vertex>()).max(4) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let uniform = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("WoW UI model material tracks"),
                        size: (13 * 16) as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("WoW UI M2 per-pane frame"),
                        layout: &self.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: uniform.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(tex0),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(s0),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(tex1),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::Sampler(s1),
                            },
                        ],
                    });
                    self.tiles[slot].batches.insert(
                        batch.index,
                        TileBatch {
                            vertices,
                            uniform,
                            group,
                            count: batch.vertices.len() as u32,
                            index: batch.index,
                        },
                    );
                }
                let draw = &self.tiles[slot].batches[&batch.index];
                debug_assert_eq!(draw.count, batch.vertices.len() as u32);
                ctx.queue_writes.write_unmanaged_buffer(
                    &draw.vertices,
                    0,
                    bytemuck::cast_slice(&batch.vertices),
                );
                ctx.queue_writes.write_unmanaged_buffer(
                    &draw.uniform,
                    0,
                    bytemuck::cast_slice(&batch.rows),
                );
                self.tiles[slot].order.push(batch.index);
            }
        }
    }
    pub fn execute(&self, encoder: &mut wgpu::CommandEncoder) {
        for tile in &self.tiles {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Original WoW cooldown model and finish flash"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tile.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &tile.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for index in &tile.order {
                let draw = &tile.batches[index];
                pass.set_pipeline(&self.pipelines[&draw.index]);
                pass.set_bind_group(0, &draw.group, &[]);
                pass.set_vertex_buffer(0, draw.vertices.slice(..));
                pass.draw(0..draw.count, 0..1);
            }
        }
    }
    pub fn group(&self, slot: usize) -> Option<&wgpu::BindGroup> {
        self.tiles.get(slot).map(|t| &t.image.group)
    }
}
fn address(wrap: bool) -> wgpu::AddressMode {
    if wrap {
        wgpu::AddressMode::Repeat
    } else {
        wgpu::AddressMode::ClampToEdge
    }
}
fn texture(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn sampler(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}
fn tile(
    device: &wgpu::Device,
    size: [u32; 2],
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
) -> Tile {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("WoW file-pane gamma tile"),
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
    });
    let view = texture.create_view(&Default::default());
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("WoW file-pane independent cleared depth"),
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        ..wgpu::TextureDescriptor {
            label: None,
            size: texture.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        }
    });
    let depth_view = depth.create_view(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("WoW file-pane premultiplied composite"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    Tile {
        size,
        image: GpuTexture {
            _texture: texture,
            group,
        },
        view,
        _depth: depth,
        depth: depth_view,
        batches: HashMap::new(),
        order: Vec::new(),
    }
}
fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    shader: &wgpu::ShaderModule,
    batch: &Batch,
) -> wgpu::RenderPipeline {
    let c = batch.contract;
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW UI model pipeline"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {label:Some("Source M2 HUD material"),layout:Some(&layout),vertex:wgpu::VertexState {module:shader,entry_point:Some("vs_model"),compilation_options:Default::default(),buffers:&[wgpu::VertexBufferLayout {array_stride:std::mem::size_of::<Vertex>() as u64,step_mode:wgpu::VertexStepMode::Vertex,attributes:&wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Float32x2,3=>Float32x3,4=>Float32x3,5=>Float32x4]}]},fragment:Some(wgpu::FragmentState {module:shader,entry_point:Some("fs_model"),compilation_options:Default::default(),targets:&[Some(wgpu::ColorTargetState {format:wgpu::TextureFormat::Rgba16Float,blend:c.blend.gpu_state(),write_mask:wgpu::ColorWrites::ALL})]}),primitive:wgpu::PrimitiveState {cull_mode:(!c.two_sided).then_some(wgpu::Face::Back),..Default::default()},depth_stencil:Some(wgpu::DepthStencilState {format:wgpu::TextureFormat::Depth32Float,depth_write_enabled:Some(c.depth_write),depth_compare:Some(if c.depth_test {wgpu::CompareFunction::GreaterEqual}else{wgpu::CompareFunction::Always}),stencil:Default::default(),bias:Default::default()}),multisample:Default::default(),multiview_mask:None,cache:None})
}

#[cfg(feature = "test-support")]
impl ModelGpu {
    pub(crate) fn audit_shader(&self) -> wgpu::ShaderModule {
        self.shader.clone()
    }
    pub(crate) fn audit_replace_shader(&mut self, shader: &wgpu::ShaderModule) {
        self.shader = shader.clone();
        self.pipelines.clear();
    }
    pub(crate) fn audit_tile_texture(&self, index: usize) -> Option<wgpu::Texture> {
        Some(self.tiles.get(index)?.image._texture.clone())
    }
    pub(crate) fn audit_tile_count(&self) -> usize {
        self.tiles.len()
    }
}
