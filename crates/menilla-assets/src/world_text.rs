//! Source gamma, depth-tested glyph billboards over the same atlas as FrameXML.
use myth::renderer::graph::core::{
    ExecuteContext, GraphBlackboard, PassNode, PrepareContext, RenderGraph, TextureNodeId,
};
use std::sync::Arc;
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GlyphVertex {
    pub clip: [f32; 4],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

#[derive(Default)]
pub struct WorldTextVertices(Arc<Vec<GlyphVertex>>);

impl WorldTextVertices {
    pub fn begin_frame(&mut self) -> &mut Vec<GlyphVertex> {
        // Reuse the scratch allocation when the last paint has been consumed.
        // If it is still in flight, reserve new space without copying its data.
        if Arc::get_mut(&mut self.0).is_none() {
            self.0 = Arc::new(Vec::with_capacity(self.0.len()));
        }
        let vertices = Arc::get_mut(&mut self.0).expect("exclusive world text scratch");
        vertices.clear();
        vertices
    }

    pub fn as_slice(&self) -> &[GlyphVertex] {
        &self.0
    }

    pub fn stock_paint(&self) -> Option<WorldTextPaint> {
        (!self.0.is_empty()).then(|| WorldTextPaint {
            vertices: Arc::clone(&self.0),
            atlas: Atlas::StockFont,
        })
    }

    pub fn raid_paint(&self, atlas: &Arc<RaidMarkAtlas>) -> Option<WorldTextPaint> {
        (!self.0.is_empty()).then(|| WorldTextPaint {
            vertices: Arc::clone(&self.0),
            atlas: Atlas::RaidMarks(Arc::clone(atlas)),
        })
    }
}

/// CPU-only world label vertices and the source atlas they sample.
pub struct WorldTextPaint {
    vertices: Arc<Vec<GlyphVertex>>,
    atlas: Atlas,
}

enum Atlas {
    StockFont,
    RaidMarks(Arc<RaidMarkAtlas>),
}

pub struct RaidMarkAtlas {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub rgba: Vec<u8>,
}

impl RaidMarkAtlas {
    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Texture {
        device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("Source raid-target atlas"),
                size: wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: self.levels,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // Blend these authored gamma bytes in the same pre-FFX pass as names.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &self.rgba,
        )
    }
}

#[derive(Default)]
pub struct WorldText {
    gpu: Option<Gpu>,
    raid_atlas: Option<(Arc<RaidMarkAtlas>, wgpu::Texture)>,
    bound: Option<(Arc<Vec<GlyphVertex>>, wgpu::Texture)>,
}

impl WorldText {
    /// Release the frame data after the graph has finished using its borrows.
    pub fn release_paint(&mut self) {
        self.bound = None;
    }

    /// Bind an owned paint on the renderer using this frame's stock UI atlas.
    pub fn bind<'a>(
        &'a mut self,
        paint: WorldTextPaint,
        renderer: &myth::renderer::Renderer,
        stock_font: Option<wgpu::Texture>,
    ) -> Option<WorldTextDraw<'a>> {
        let atlas = match paint.atlas {
            Atlas::StockFont => stock_font?,
            Atlas::RaidMarks(source) => {
                if self
                    .raid_atlas
                    .as_ref()
                    .is_none_or(|(last, _)| !Arc::ptr_eq(last, &source))
                {
                    let atlas = source.upload(renderer.device()?, renderer.queue()?);
                    self.raid_atlas = Some((source, atlas));
                }
                self.raid_atlas.as_ref()?.1.clone()
            }
        };
        let (vertices, atlas) = self.bound.insert((paint.vertices, atlas));
        Some(WorldTextDraw {
            gpu: &mut self.gpu,
            atlas,
            vertices,
        })
    }
}

pub struct WorldTextDraw<'a> {
    gpu: &'a mut Option<Gpu>,
    atlas: &'a wgpu::Texture,
    vertices: &'a [GlyphVertex],
}

impl<'a> WorldTextDraw<'a> {
    pub fn wire(self, graph: &mut RenderGraph<'a>, bb: GraphBlackboard) -> GraphBlackboard {
        let (Some(color), Some(depth)) = (bb.scene_color, bb.scene_depth) else {
            return bb;
        };
        let (color_desc, depth_desc) = (graph.texture_desc(color), graph.texture_desc(depth));
        if color_desc.format != wgpu::TextureFormat::Rgba16Float
            || !depth_desc.format.is_depth_stencil_format()
            || color_desc.sample_count != 1
            || depth_desc.sample_count != 1
            || color_desc.size != depth_desc.size
            || !depth_desc
                .usage
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return bb;
        }
        let color = graph.add_pass("Source world names", |builder| {
            let color = builder.mutate_texture(color, "Source color with world names");
            builder.read_texture(depth);
            (
                Node {
                    text: self,
                    color,
                    depth,
                    depth_format: depth_desc.format,
                },
                color,
            )
        });
        GraphBlackboard {
            scene_color: Some(color),
            ..bb
        }
    }
}

struct Gpu {
    pipeline: wgpu::RenderPipeline,
    depth_format: wgpu::TextureFormat,
    atlas: wgpu::Texture,
    group: wgpu::BindGroup,
    vertices: wgpu::Buffer,
}

impl Gpu {
    fn new(
        device: &wgpu::Device,
        depth_format: wgpu::TextureFormat,
        atlas: &wgpu::Texture,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Source world name shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("world_text.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Source world names"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GlyphVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x2, 2 => Float32x4],
                }],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Source world name glyph sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Source world name glyph sheet"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &atlas.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            pipeline,
            depth_format,
            atlas: atlas.clone(),
            group,
            vertices: vertex_buffer(device, 4096),
        }
    }
}

fn vertex_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("Source world name vertices"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct Node<'a> {
    text: WorldTextDraw<'a>,
    color: TextureNodeId,
    depth: TextureNodeId,
    depth_format: wgpu::TextureFormat,
}

impl<'a> PassNode<'a> for Node<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        let atlas = self.text.atlas;
        if self
            .text
            .gpu
            .as_ref()
            .is_none_or(|gpu| gpu.depth_format != self.depth_format || &gpu.atlas != atlas)
        {
            *self.text.gpu = Some(Gpu::new(ctx.device, self.depth_format, atlas));
        }
        let gpu = self.text.gpu.as_mut().expect("prepared world names");
        let bytes: &[u8] = bytemuck::cast_slice(self.text.vertices);
        let size = bytes.len() as u64;
        if gpu.vertices.size() < size {
            gpu.vertices = vertex_buffer(ctx.device, size.next_power_of_two());
        }
        ctx.queue_writes
            .write_unmanaged_buffer(&gpu.vertices, 0, bytes);
    }

    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        let gpu = self.text.gpu.as_ref().expect("prepared world names");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Source world names"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: ctx.get_texture_view(self.color),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: ctx.get_texture_view(self.depth),
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.set_bind_group(0, &gpu.group, &[]);
        pass.set_vertex_buffer(0, gpu.vertices.slice(..));
        pass.draw(0..self.text.vertices.len() as u32, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::{GlyphVertex, WorldTextPaint, WorldTextVertices};

    #[test]
    fn building_next_labels_preserves_the_in_flight_vertices() {
        fn assert_send<T: Send>() {}
        assert_send::<WorldTextPaint>();

        let mut source = WorldTextVertices::default();
        let old = GlyphVertex {
            clip: [2., 3., 4., 1.],
            uv: [0., 0.],
            color: [1., 1., 1., 1.],
        };
        source.begin_frame().push(old);
        let in_flight = source.stock_paint().unwrap();
        let next = GlyphVertex {
            clip: [5., 6., 7., 1.],
            ..old
        };
        source.begin_frame().push(next);
        let following = source.stock_paint().unwrap();

        assert_eq!(in_flight.vertices.len(), 1);
        assert_eq!(in_flight.vertices[0].clip, old.clip);
        assert_eq!(following.vertices.len(), 1);
        assert_eq!(following.vertices[0].clip, next.clip);
    }
}
