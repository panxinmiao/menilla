//! Wgpu resource/pass adaptation only; source fragment math is unchanged.
use super::state::{quarter_size, wave_lut_texels, FfxFrame, WAVE_LUT_EDGE};
use anyhow::{ensure, Result};
use std::{borrow::Cow, num::NonZeroU64};
use wgpu::util::DeviceExt;

pub const SHADER: &str = include_str!("shaders/source_ffx_glow.wgsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfxExit {
    /// Own final pass: decode once, before the output's eventual sRGB encode.
    LinearDecoded,
    /// UI ground: premultiplied gamma values, before UI and its final decode.
    GammaPremultiplied,
}

struct Targets {
    size: [u32; 2],
    _a: wgpu::Texture,
    _b: wgpu::Texture,
    a: wgpu::TextureView,
    b: wgpu::TextureView,
    h: wgpu::BindGroup,
    v: wgpu::BindGroup,
}

/// Frame-owned physical bindings live on the feature, never in a no-drop RDG node.
pub(super) struct PreparedFfx {
    staging: wgpu::Buffer,
    down: wgpu::BindGroup,
    combine: wgpu::BindGroup,
    frame: FfxFrame,
    scissor: Option<[u32; 4]>,
}

/// One FFX view owns one target pair and one uniform buffer. No global texture
/// registry, scene state, queue submit or world/UI camera discovery lives here.
pub struct SourceFfxGpu {
    filter_layout: wgpu::BindGroupLayout,
    combine_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    wave_sampler: wgpu::Sampler,
    _wave_texture: wgpu::Texture,
    wave: wgpu::TextureView,
    uniform: wgpu::Buffer,
    filters: [wgpu::RenderPipeline; 3],
    combines: [wgpu::RenderPipeline; 2],
    targets: Option<Targets>,
}

impl SourceFfxGpu {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        output_format: wgpu::TextureFormat,
        exit: FfxExit,
    ) -> Self {
        let result = Self::new_uninitialized(device, output_format, exit);
        queue.write_texture(
            result.wave_texture().as_image_copy(),
            &wave_lut_texels(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WAVE_LUT_EDGE * 2),
                rows_per_image: Some(WAVE_LUT_EDGE),
            },
            result.wave_texture().size(),
        );
        result
    }

    /// The caller must initialize the LUT before executing. RDG stages it on
    /// each uncommitted attempt and acknowledges it only after queue submission.
    pub(super) fn new_uninitialized(
        device: &wgpu::Device,
        output_format: wgpu::TextureFormat,
        exit: FfxExit,
    ) -> Self {
        let tex = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let samp = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let filter_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("source_ffx_filter"),
            entries: &[tex(0), samp(1)],
        });
        let combine_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("source_ffx_combine"),
            entries: &[
                tex(0),
                samp(1),
                tex(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(32),
                    },
                    count: None,
                },
                tex(4),
                samp(5),
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("source_ffx_linear_clamp"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let wave_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("source_ffx_linear_repeat"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            ..Default::default()
        });
        let wave_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("source_ffx_wave_lut"),
            size: wgpu::Extent3d {
                width: WAVE_LUT_EDGE,
                height: WAVE_LUT_EDGE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let wave = wave_texture.create_view(&Default::default());
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("source_ffx_uniform"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let source = format!(
            "const GAMMA_OUT: bool = {};\n{SHADER}",
            exit == FfxExit::GammaPremultiplied
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("source_ffx_glow"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(source)),
        });
        let pipeline = |entry: &'static str, layout: &wgpu::BindGroupLayout, format| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(entry),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("fullscreen_vertex_shader"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let filters = ["fs_downsample", "fs_gauss_h", "fs_gauss_v"]
            .map(|entry| pipeline(entry, &filter_layout, wgpu::TextureFormat::Rgba16Float));
        let combines = ["fs_combine", "fs_combine_wave"]
            .map(|entry| pipeline(entry, &combine_layout, output_format));
        Self {
            filter_layout,
            combine_layout,
            sampler,
            wave_sampler,
            _wave_texture: wave_texture,
            wave,
            uniform,
            filters,
            combines,
            targets: None,
        }
    }

    fn filter_bind(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("source_ffx_filter_bind"),
            layout: &self.filter_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    fn prepare(&mut self, device: &wgpu::Device, viewport: [u32; 2]) {
        let size = quarter_size(viewport);
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return;
        }
        let tex = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let a_tex = tex("source_ffx_quarter_a");
        let b_tex = tex("source_ffx_quarter_b");
        let a = a_tex.create_view(&Default::default());
        let b = b_tex.create_view(&Default::default());
        let h = self.filter_bind(device, &a);
        let v = self.filter_bind(device, &b);
        self.targets = Some(Targets {
            size,
            _a: a_tex,
            _b: b_tex,
            a,
            b,
            h,
            v,
        });
    }

    /// Explicit source/destination; neither may alias. Source must be resolved
    /// sample_count=1 gamma-valued HDR with dimensions `viewport`. Destination
    /// is a colour-only sample_count=1 target of the constructor's format.
    /// UI embedding with a depth attachment/MSAA is a separate integration gate.
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        destination: &wgpu::TextureView,
        viewport: [u32; 2],
        frame: FfxFrame,
        scissor: Option<[u32; 4]>,
    ) -> Result<()> {
        let prepared = self.prepare_encode(device, source, viewport, frame, scissor)?;
        self.record(&prepared, encoder, destination);
        Ok(())
    }

    pub(super) fn wave_texture(&self) -> &wgpu::Texture {
        &self._wave_texture
    }

    pub(super) fn prepare_encode(
        &mut self,
        device: &wgpu::Device,
        source: &wgpu::TextureView,
        viewport: [u32; 2],
        frame: FfxFrame,
        scissor: Option<[u32; 4]>,
    ) -> Result<PreparedFfx> {
        ensure!(
            viewport[0] > 0 && viewport[1] > 0,
            "FFX viewport must be nonzero"
        );
        if let Some([x, y, w, h]) = scissor {
            ensure!(
                w > 0
                    && h > 0
                    && x.checked_add(w).is_some_and(|v| v <= viewport[0])
                    && y.checked_add(h).is_some_and(|v| v <= viewport[1]),
                "invalid FFX output scissor"
            );
        }
        self.prepare(device, viewport);
        let targets = self.targets.as_ref().unwrap();
        // Encoder-ordered staging preserves each encode's uniform even if the
        // host batches multiple encodes before a submit. No private queue submit.
        let staging = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("source_ffx_uniform_stage"),
            contents: bytemuck::cast_slice(&frame.uniform),
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        let down = self.filter_bind(device, source);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("source_ffx_combine_bind"),
            layout: &self.combine_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&targets.a),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&self.wave),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.wave_sampler),
                },
            ],
        });
        Ok(PreparedFfx {
            staging,
            down,
            combine: bind,
            frame,
            scissor,
        })
    }

    /// Command recording only. Pipelines, bindings and allocations are prepared
    /// first, so this is usable from Myth's immutable PassNode::execute.
    pub(super) fn record(
        &self,
        prepared: &PreparedFfx,
        encoder: &mut wgpu::CommandEncoder,
        destination: &wgpu::TextureView,
    ) {
        let targets = self.targets.as_ref().expect("prepared FFX quarter targets");
        encoder.copy_buffer_to_buffer(&prepared.staging, 0, &self.uniform, 0, 32);
        if prepared.frame.filter {
            for ((pipeline, bind), dst) in self
                .filters
                .iter()
                .zip([&prepared.down, &targets.h, &targets.v])
                .zip([&targets.a, &targets.b, &targets.a])
            {
                draw(encoder, pipeline, bind, dst, None);
            }
        }
        draw(
            encoder,
            &self.combines[usize::from(prepared.frame.wave)],
            &prepared.combine,
            destination,
            prepared.scissor,
        );
    }
}

fn draw(
    encoder: &mut wgpu::CommandEncoder,
    pipeline: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
    dst: &wgpu::TextureView,
    scissor: Option<[u32; 4]>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("source_ffx"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some([x, y, w, h]) = scissor {
        pass.set_scissor_rect(x, y, w, h);
    }
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}
