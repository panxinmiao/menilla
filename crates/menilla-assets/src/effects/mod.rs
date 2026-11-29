//! Myth backend for benilla's effect lane.
//!
//! The blending contract follows pinned benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3,
//! `benilla-world/src/particles/{buffer,render}.rs` and `shaders/wow_effect.wgsl`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Authored texture/vertex colours remain gamma values. The source HDR path blends
//! into Rgba16Float before FFX; the retained legacy path uses an 8-bit gamma target
//! after the existing linear scene presentation. These paths are explicitly distinct.
//! World draws can load the current HDR attachment and test the scene's reverse Z directly.
//! Streams that write depth publish private coverage for subsequent transparent pieces.

use std::{borrow::Borrow, collections::HashMap, ops::Range, sync::Arc};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod depth_chain_tests;

use bytemuck::{Pod, Zeroable};
use myth::renderer::core::{gpu::Tracked, PreparedBindGroupId};
use myth::renderer::graph::core::{
    ExecuteContext, GraphBlackboard, PassNode, PrepareContext, RenderGraph, TextureDesc,
    TextureNodeId,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct FxVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "scene-profile", derive(PartialEq))]
pub struct FxTexture {
    pub width: u32,
    pub height: u32,
    /// Original decoded BLP bytes, without sRGB decoding or brightness-to-alpha conversion.
    pub rgba: Vec<u8>,
    /// Optional authored/generated mip levels after the base image. Existing
    /// spell atlases keep their current base-only path; ground masks use mips.
    pub mipmaps: Vec<Vec<u8>>,
}

impl FxTexture {
    fn valid_mips(&self) -> bool {
        let mut width = self.width;
        let mut height = self.height;
        if width == 0 || height == 0 || self.rgba.len() != width as usize * height as usize * 4 {
            return false;
        }
        for mip in &self.mipmaps {
            if width == 1 && height == 1 {
                return false;
            }
            width = (width / 2).max(1);
            height = (height / 2).max(1);
            if mip.len() != width as usize * height as usize * 4 {
                return false;
            }
        }
        true
    }
}

/// Always advances by one complete image, even when that image is larger
/// than the byte budget. Mips belong to the same publication transaction.
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(all(test, not(target_arch = "wasm32")), allow(dead_code))]
fn texture_upload_end(
    textures: &[Arc<FxTexture>],
    submitted: usize,
    byte_budget: usize,
    count_budget: usize,
) -> usize {
    let mut end = submitted.min(textures.len());
    let mut bytes = 0usize;
    for texture in textures.iter().skip(end) {
        let size = texture
            .mipmaps
            .iter()
            .fold(texture.rgba.len(), |sum, mip| sum.saturating_add(mip.len()));
        if end > submitted
            && (end - submitted >= count_budget.max(1) || bytes.saturating_add(size) > byte_budget)
        {
            break;
        }
        bytes = bytes.saturating_add(size);
        end += 1;
    }
    end
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FxBlend {
    Opaque,
    AlphaKey,
    #[default]
    Alpha,
    Add,
    NoAlphaAdd,
    Multiply,
    Mod2x,
    /// Model material GL_DST_COLOR/ZERO; unlike the fading quad Multiply lane.
    ModelMultiply,
}

/// Source draw state. Quad Scene lighting is fragment world-up; geometry uses
/// the shared authored model surface program with a primary colour lit per vertex.
#[derive(Clone, Debug)]
pub struct FxLighting {
    pub rows: [[f32; 4]; 16],
    pub normals: Vec<[f32; 3]>,
    /// Point-light RGB and bound count, including lights contributing zero RGB.
    pub points: Vec<[f32; 4]>,
    pub texture1: Option<usize>,
    pub sampler1: usize,
}
impl FxLighting {
    pub fn unlit() -> Self {
        Self {
            rows: [[0.; 4]; 16],
            normals: vec![],
            points: vec![],
            texture1: None,
            sampler1: 0,
        }
    }
    pub fn scene() -> Self {
        let mut rows = [[0.; 4]; 16];
        rows[8][0] = 1.;
        Self {
            rows,
            normals: Vec::new(),
            points: Vec::new(),
            texture1: None,
            sampler1: 0,
        }
    }
    pub fn model(
        contract: crate::model_material::ModelMaterialContract,
        normals: Vec<[f32; 3]>,
        points: Vec<[f32; 4]>,
        tint: [f32; 4],
    ) -> Self {
        let u = contract.uniforms;
        let mut rows = [[0.; 4]; 16];
        rows[..9].copy_from_slice(&[
            u.clutter_fade,
            u.model_flags,
            u.sun_scale,
            u.tint,
            u.sidn,
            u.anim_slots,
            u.stage1,
            tint,
            [2., contract.alpha_reference.unwrap_or(0.), 0., 0.],
        ]);
        Self {
            rows,
            normals,
            points,
            texture1: None,
            sampler1: 0,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LitVertex {
    vertex: FxVertex,
    normal: [f32; 3],
    point: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct FxBatch {
    /// Source owner depth plus the model's last sort rung. Stable sorting by this
    /// key merges independently simulated owners without reordering their layers.
    pub owner_sort_key: Option<f32>,
    pub texture: usize,
    pub blend: FxBlend,
    pub vertices: Vec<FxVertex>,
    pub indices: Vec<u32>,
    pub depth_write: bool,
    pub depth_test: bool,
    pub two_sided: bool,
    pub wrap_u: bool,
    pub wrap_v: bool,
    /// The source-qualified ground-decal bias. Positive moves closer under reverse Z;
    /// benilla's `sky_order::Rung::DECAL_RASTER` is 32768, ordinary effects use zero.
    pub depth_bias: i32,
    pub lighting: Option<FxLighting>,
}

impl Default for FxBatch {
    fn default() -> Self {
        Self {
            owner_sort_key: None,
            texture: 0,
            blend: FxBlend::Alpha,
            vertices: Vec::new(),
            indices: Vec::new(),
            depth_write: false,
            depth_test: true,
            two_sided: true,
            wrap_u: false,
            wrap_v: false,
            depth_bias: 0,
            lighting: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct FxFrame {
    /// Already in the runtime's back-to-front / authored layer order.
    pub batches: Vec<FxBatch>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct PipelineKey {
    vertex_lighting: bool,
    blend: FxBlend,
    depth_write: bool,
    depth_test: bool,
    two_sided: bool,
    depth_bias: i32,
}

#[cfg_attr(feature = "scene-profile", derive(PartialEq))]
struct Draw {
    texture: usize,
    texture1: Option<usize>,
    sampler1: usize,
    sampler: usize,
    srgb: bool,
    key: PipelineKey,
    vertices: Range<u64>,
    indices: Range<u32>,
}

struct GpuTexture {
    texture: wgpu::Texture,
    bind_groups: [wgpu::BindGroup; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewUniform {
    view_projection: [[f32; 4]; 4],
    viewport: [f32; 4],
    view_from_world: [[f32; 4]; 4],
    light: [[f32; 4]; 21],
}

struct GpuState {
    texture_layout: wgpu::BindGroupLayout,
    view_layout: wgpu::BindGroupLayout,
    view_buffer: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    draw_buffer: wgpu::Buffer,
    draw_capacity: u64,
    samplers: [wgpu::Sampler; 4],
    stage1_groups: HashMap<(usize, usize, usize, usize), wgpu::BindGroup>,
    textures: Vec<GpuTexture>,
    shader: wgpu::ShaderModule,
    pipelines: HashMap<(PipelineKey, wgpu::TextureFormat), wgpu::RenderPipeline>,
    vertex_buffer: wgpu::Buffer,
    vertex_capacity: u64,
    index_buffer: wgpu::Buffer,
    index_capacity: u64,
    background_pipeline: Option<wgpu::RenderPipeline>,
    background_layout: Option<Tracked<wgpu::BindGroupLayout>>,
    background_kind: Option<(u8, wgpu::TextureFormat, bool)>,
    output_pipeline: Option<wgpu::RenderPipeline>,
    output_layout: Tracked<wgpu::BindGroupLayout>,
    output_format: Option<wgpu::TextureFormat>,
}

/// Validated CPU draw buffers. Texture indices refer to the originating effect stream.
#[derive(Default)]
#[cfg_attr(feature = "scene-profile", derive(PartialEq))]
pub struct FxGeometry {
    rejected_batches: u64,
    // Each draw addresses its own vertex slice with the batch's original indices.
    vertex_bytes: Vec<u8>,
    vertex_count: usize,
    draw_rows: Vec<[[f32; 4]; 16]>,
    indices: Vec<u32>,
    draws: Vec<Draw>,
}

impl FxGeometry {
    /// Prepare draw buffers on the CPU using the originating stream's texture count.
    pub fn prepare(frame: &FxFrame, texture_count: usize) -> Arc<Self> {
        let mut geometry = Self::default();
        geometry.pack_frame(frame, texture_count);
        Arc::new(geometry)
    }

    fn pack_frame(&mut self, frame: &FxFrame, texture_count: usize) {
        self.rejected_batches = 0;
        self.vertex_bytes.clear();
        self.vertex_count = 0;
        self.indices.clear();
        self.draws.clear();
        self.draw_rows.clear();
        for batch in &frame.batches {
            if batch.indices.is_empty() || batch.vertices.is_empty() {
                continue;
            }
            if batch
                .lighting
                .as_ref()
                .and_then(|l| l.texture1)
                .is_some_and(|t| t >= texture_count)
                || batch
                    .lighting
                    .as_ref()
                    .is_some_and(|l| l.sampler1 > 3 || (l.rows[6][0] > 0.5 && l.texture1.is_none()))
                || batch.texture >= texture_count
                || !batch.indices.len().is_multiple_of(3)
                || batch
                    .indices
                    .iter()
                    .any(|&i| i as usize >= batch.vertices.len())
                || batch.vertices.iter().any(|v| {
                    v.position
                        .iter()
                        .chain(&v.uv)
                        .chain(&v.color)
                        .any(|v| !v.is_finite())
                })
            {
                self.rejected_batches += 1;
                continue;
            }
            if batch.lighting.as_ref().is_some_and(|l| {
                l.rows.iter().flatten().any(|v| !v.is_finite())
                    || (!l.normals.is_empty() && l.normals.len() != batch.vertices.len())
                    || (!l.points.is_empty() && l.points.len() != batch.vertices.len())
                    || l.normals
                        .iter()
                        .flatten()
                        .chain(l.points.iter().flatten())
                        .any(|v| !v.is_finite())
            }) {
                self.rejected_batches += 1;
                continue;
            }
            self
                .draw_rows
                .push(batch.lighting.as_ref().map_or([[0.; 4]; 16], |l| l.rows));
            let vertex_start = self.vertex_bytes.len() as u64;
            let first = self.indices.len() as u32;
            let vertex_lighting = batch
                .lighting
                .as_ref()
                .filter(|l| !l.normals.is_empty() || !l.points.is_empty());
            if let Some(lighting) = vertex_lighting {
                self
                    .vertex_bytes
                    .reserve(batch.vertices.len() * size_of::<LitVertex>());
                for (index, &vertex) in batch.vertices.iter().enumerate() {
                    self
                        .vertex_bytes
                        .extend_from_slice(bytemuck::bytes_of(&LitVertex {
                            vertex,
                            normal: lighting.normals.get(index).copied().unwrap_or_default(),
                            point: lighting.points.get(index).copied().unwrap_or_default(),
                        }));
                }
            } else {
                self
                    .vertex_bytes
                    .extend_from_slice(bytemuck::cast_slice(&batch.vertices));
            }
            self.vertex_count += batch.vertices.len();
            self.indices.extend_from_slice(&batch.indices);
            self.draws.push(Draw {
                texture: batch.texture,
                texture1: batch.lighting.as_ref().and_then(|l| l.texture1),
                sampler1: batch.lighting.as_ref().map_or(0, |l| l.sampler1),
                sampler: usize::from(batch.wrap_u) | (usize::from(batch.wrap_v) << 1),
                srgb: batch
                    .lighting
                    .as_ref()
                    .is_some_and(|l| l.rows[8][0] < 1.5 && l.rows[8][3] > 0.5),
                key: PipelineKey {
                    vertex_lighting: vertex_lighting.is_some(),
                    blend: batch.blend,
                    depth_write: batch.depth_write,
                    depth_test: batch.depth_test,
                    two_sided: batch.two_sided,
                    depth_bias: batch.depth_bias,
                },
                vertices: vertex_start..self.vertex_bytes.len() as u64,
                indices: first..self.indices.len() as u32,
            });
        }
    }
}

/// Packed effect draw data for one view. Texture IDs refer to this stream's
/// append-only catalogue. GPU resources and upload progress stay with the consumer.
#[derive(Clone)]
#[cfg_attr(feature = "scene-profile", derive(PartialEq))]
pub struct FxPaint {
    textures: Arc<Vec<Arc<FxTexture>>>,
    geometry: Arc<FxGeometry>,
    view_from_world: [[f32; 4]; 4],
    light: [[f32; 4]; 21],
    view_projection: [[f32; 4]; 4],
}

pub struct WowEffectPass {
    paint: FxPaint,
    gpu: Option<GpuState>,
    uploaded_textures: usize,
    frames_submitted: u64,
    rejected_batches: u64,
    submitted_gamma_hdr: bool,
    submitted_ui_gamma: bool,
}

impl WowEffectPass {
    pub fn textures_ready(&self) -> bool {
        self.uploaded_textures == self.paint.textures.len()
    }

    pub fn extend_textures(&mut self, textures: impl IntoIterator<Item = FxTexture>) {
        Arc::make_mut(&mut self.paint.textures).extend(textures.into_iter().map(Arc::new));
    }

    pub fn new(textures: Vec<FxTexture>) -> Self {
        let identity = myth::prelude::Mat4::IDENTITY.to_cols_array_2d();
        Self {
            paint: FxPaint {
                textures: Arc::new(textures.into_iter().map(Arc::new).collect()),
                geometry: Arc::default(),
                view_from_world: identity,
                light: [[0.; 4]; 21],
                view_projection: identity,
            },
            gpu: None,
            uploaded_textures: 0,
            frames_submitted: 0,
            rejected_batches: 0,
            submitted_gamma_hdr: false,
            submitted_ui_gamma: false,
        }
    }

    pub fn set_source_light(
        &mut self,
        light: Option<&crate::model_lighting::ModelLightHeader>,
        eye: myth::prelude::Vec3,
        target: myth::prelude::Vec3,
    ) {
        self.set_source_light_with_up(light, eye, target, myth::prelude::Vec3::Y);
    }
    pub fn set_source_light_with_up(
        &mut self,
        light: Option<&crate::model_lighting::ModelLightHeader>,
        eye: myth::prelude::Vec3,
        target: myth::prelude::Vec3,
        up: myth::prelude::Vec3,
    ) {
        self.paint.light = light.map_or([[0.; 4]; 21], |f| f.rows);
        self.paint.view_from_world =
            myth::prelude::Mat4::look_at_rh(eye, target, up).to_cols_array_2d();
    }
    pub fn set_view_projection(&mut self, view_projection: [[f32; 4]; 4]) {
        self.paint.view_projection = view_projection;
    }

    pub fn set_frame(&mut self, frame: impl Borrow<FxFrame>, view_projection: [[f32; 4]; 4]) {
        self.set_view_projection(view_projection);
        if Arc::get_mut(&mut self.paint.geometry).is_none() {
            // An earlier frame still owns its buffers. This frame replaces
            // every row, so allocate empty storage instead of copying it.
            self.paint.geometry = Arc::default();
        }
        let geometry = Arc::get_mut(&mut self.paint.geometry).unwrap();
        geometry.pack_frame(frame.borrow(), self.paint.textures.len());
        self.rejected_batches += geometry.rejected_batches;
    }

    /// The source stream's current append-only texture catalogue size.
    pub fn texture_count(&self) -> usize {
        self.paint.textures.len()
    }

    /// Install worker-prepared geometry from this stream and retain this view's light.
    pub fn set_prepared_frame(
        &mut self,
        geometry: Arc<FxGeometry>,
        view_projection: [[f32; 4]; 4],
    ) {
        self.rejected_batches += geometry.rejected_batches;
        self.paint.geometry = geometry;
        self.set_view_projection(view_projection);
    }

    pub fn capture_paint(&self) -> FxPaint {
        self.paint.clone()
    }

    /// Add after post-processing and before HUD composition. The optional second result is
    /// a sampleable **gamma-byte** image for the following UI pass; it must not be sRGB encoded
    /// a second time. `scene_color` keeps the engine's ordinary linear sampling contract.
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        blackboard: GraphBlackboard,
    ) -> (GraphBlackboard, Option<TextureNodeId>) {
        let Some(source) = blackboard.scene_color else {
            return (blackboard, None);
        };
        // Upload resident source textures even before the first emitter births.
        if self.paint.geometry.draws.is_empty() && self.textures_ready() {
            return (blackboard, None);
        }
        let out_desc = graph.texture_desc(blackboard.surface_out);
        let depth = blackboard.scene_depth;
        let background = SceneCopy::new(graph, source, depth);
        let (target, gamma) = graph.add_pass("WoW spell effects", |builder| {
            builder.read_texture(source);
            if let Some(depth) = depth {
                builder.read_texture(depth);
            }
            let gamma = builder.create_texture(
                "WoW effect gamma surface",
                TextureDesc::new_2d(
                    out_desc.size.width,
                    out_desc.size.height,
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                ),
            );
            let scratch_depth = builder.create_texture(
                "WoW effect private reverse depth",
                TextureDesc::new_2d(
                    out_desc.size.width,
                    out_desc.size.height,
                    wgpu::TextureFormat::Depth32Float,
                    wgpu::TextureUsages::RENDER_ATTACHMENT,
                ),
            );
            let target = builder.mutate_texture(blackboard.surface_out, "WoW effect presentation");
            (
                EffectNode {
                    pass: self,
                    background: Some(background),
                    gamma,
                    depth_attachment: scratch_depth,
                    target: Some(target),
                    output_group: None,
                    gamma_format: wgpu::TextureFormat::Rgba8Unorm,
                    width: out_desc.size.width,
                    height: out_desc.size.height,
                    output_format: out_desc.format,
                },
                (target, gamma),
            )
        });
        (
            GraphBlackboard {
                surface_out: target,
                ..blackboard
            },
            Some(gamma),
        )
    }

    /// Source scene lane, before FFX and UI. `source` must contain authored
    /// gamma values from every preceding scene writer. Format validation cannot
    /// establish that semantic fact: never pass the ordinary mixed/PBR scene.
    /// This returns gamma HDR and does not write or decode a presentation target.
    pub fn wire_gamma_hdr<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        depth: Option<TextureNodeId>,
    ) -> anyhow::Result<TextureNodeId> {
        self.wire_gamma_hdr_with_depth(graph, source, depth)
            .map(|(color, _)| color)
    }
    /// Publishes the depth SSA as well, so a following native liquid/transparent
    /// pass sees opaque and AlphaKey effect coverage from this exact stream.
    pub fn wire_gamma_hdr_with_depth<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        depth: Option<TextureNodeId>,
    ) -> anyhow::Result<(TextureNodeId, Option<TextureNodeId>)> {
        self.wire_source_gamma_with_depth(graph, source, depth, GammaTarget::SampledHdr)
    }

    /// Consumes the world's current authored-gamma color version. Subsequent
    /// draws must use the returned color and depth. The optional paint is a
    /// publication from the same stream as this render consumer.
    pub fn wire_world_gamma_hdr<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        color: TextureNodeId,
        depth: Option<TextureNodeId>,
        paint: Option<FxPaint>,
    ) -> anyhow::Result<(TextureNodeId, Option<TextureNodeId>)> {
        if let Some(paint) = paint {
            self.paint = paint;
        }
        self.wire_source_gamma_with_depth(graph, color, depth, GammaTarget::WorldAttachment)
    }

    /// Use one source stream's paints in order. A new stream starts with an
    /// empty consumer so texture indices cannot name another stream's cache.
    pub fn wire_published_gamma_hdr<'a>(
        &'a mut self,
        paint: FxPaint,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        depth: Option<TextureNodeId>,
    ) -> anyhow::Result<(TextureNodeId, Option<TextureNodeId>)> {
        self.paint = paint;
        self.wire_gamma_hdr_with_depth(graph, source, depth)
    }

    /// FrameXML model tiles blend in source byte gamma and clamp every write.
    /// The caller establishes this domain; no HDR accumulation or decode occurs here.
    pub fn wire_gamma_unorm<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        depth: Option<TextureNodeId>,
    ) -> anyhow::Result<TextureNodeId> {
        self.wire_source_gamma_with_depth(graph, source, depth, GammaTarget::SampledUi)
            .map(|(color, _)| color)
    }
    fn wire_source_gamma_with_depth<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        source: TextureNodeId,
        depth: Option<TextureNodeId>,
        target: GammaTarget,
    ) -> anyhow::Result<(TextureNodeId, Option<TextureNodeId>)> {
        let format = match target {
            GammaTarget::SampledUi => wgpu::TextureFormat::Rgba8Unorm,
            GammaTarget::SampledHdr | GammaTarget::WorldAttachment => {
                wgpu::TextureFormat::Rgba16Float
            }
        };
        let desc = graph.texture_desc(source);
        anyhow::ensure!(
            desc.format == format
                && desc.sample_count == 1
                && desc.size.depth_or_array_layers == 1
                && desc.dimension == wgpu::TextureDimension::D2
                && desc.usage.contains(wgpu::TextureUsages::TEXTURE_BINDING),
            "source FX requires a resolved sampled gamma scene of the declared HDR/UI domain"
        );
        if let Some(depth) = depth {
            let d = graph.texture_desc(depth);
            anyhow::ensure!(
                d.sample_count == 1
                    && d.size == desc.size
                    && d.usage.contains(wgpu::TextureUsages::TEXTURE_BINDING),
                "source FX depth must match the resolved scene grid"
            );
        }
        if self.paint.geometry.draws.is_empty() && self.textures_ready() {
            return Ok((source, depth));
        }
        let shared_depth = depth.filter(|&id| {
            let d = graph.texture_desc(id);
            matches!(target, GammaTarget::WorldAttachment)
                && desc.mip_level_count == 1
                && desc.usage.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
                && d.format == wgpu::TextureFormat::Depth32Float
                && d.dimension == wgpu::TextureDimension::D2
                && d.mip_level_count == 1
                && d.usage.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
                && !self
                    .paint
                    .geometry
                    .draws
                    .iter()
                    .any(|draw| draw.key.depth_write)
        });
        let background = shared_depth
            .is_none()
            .then(|| SceneCopy::new(graph, source, depth));
        let label = match (target, shared_depth) {
            (GammaTarget::WorldAttachment, Some(_)) => "WoW world HDR effects",
            (GammaTarget::SampledUi, _) => "WoW source UI byte effects",
            _ => "WoW source HDR effects",
        };
        Ok(graph.add_pass(label, |builder| {
            let (gamma, depth_attachment) = if let Some(depth) = shared_depth {
                (
                    builder.mutate_texture(source, "WoW world color with effects"),
                    builder.read_texture(depth),
                )
            } else {
                builder.read_texture(source);
                if let Some(depth) = depth {
                    builder.read_texture(depth);
                }
                let usage =
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
                (
                    builder.create_texture(
                        "WoW source gamma with effects",
                        TextureDesc::new_2d(
                            desc.size.width,
                            desc.size.height,
                            format,
                            usage | wgpu::TextureUsages::COPY_SRC,
                        ),
                    ),
                    builder.create_texture(
                        "WoW source FX private reverse depth",
                        TextureDesc::new_2d(
                            desc.size.width,
                            desc.size.height,
                            wgpu::TextureFormat::Depth32Float,
                            usage,
                        ),
                    ),
                )
            };
            (
                EffectNode {
                    pass: self,
                    background,
                    gamma,
                    depth_attachment,
                    target: None,
                    output_group: None,
                    gamma_format: format,
                    width: desc.size.width,
                    height: desc.size.height,
                    output_format: format,
                },
                (gamma, Some(depth_attachment)),
            )
        }))
    }

    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({
            "backend":"Myth custom WoW effect pass",
            "blend_space":if self.submitted_gamma_hdr {"source gamma HDR Rgba16Float before FFX/UI"} else if self.submitted_ui_gamma {"source UI byte gamma Rgba8Unorm; per-write clamp"} else {"legacy 8-bit gamma after linear presentation"},
            "source_gamma_hdr_submitted":self.submitted_gamma_hdr,
            "draws":self.paint.geometry.draws.len(), "vertices":self.paint.geometry.vertex_count,
            "vertex_upload_bytes":self.paint.geometry.vertex_bytes.len(),
            "triangles":self.paint.geometry.indices.len()/3, "textures":self.paint.textures.len(),
            "textures_uploaded":self.uploaded_textures,
            "mipmapped_textures":self.paint.textures.iter().filter(|t| !t.mipmaps.is_empty()).count(),
            "texture_mip_levels":self.paint.textures.iter().map(|t|1+t.mipmaps.len()).sum::<usize>(),
            "frames_submitted":self.frames_submitted,
            "rejected_batches":self.rejected_batches,
            "depth":"scene reverse-Z; depth-writing effects publish private coverage",
        })
    }
}

enum GammaTarget {
    WorldAttachment,
    SampledHdr,
    SampledUi,
}

struct SceneCopy {
    color: TextureNodeId,
    depth: Option<TextureNodeId>,
    depth_kind: u8,
    bind_group: Option<PreparedBindGroupId>,
}

impl SceneCopy {
    fn new(graph: &RenderGraph<'_>, color: TextureNodeId, depth: Option<TextureNodeId>) -> Self {
        let depth_kind = depth.map_or(0, |id| {
            if graph.texture_desc(id).format.is_depth_stencil_format() {
                1
            } else {
                2
            }
        });
        Self {
            color,
            depth,
            depth_kind,
            bind_group: None,
        }
    }
}

struct EffectNode<'a> {
    pass: &'a mut WowEffectPass,
    background: Option<SceneCopy>,
    gamma: TextureNodeId,
    depth_attachment: TextureNodeId,
    target: Option<TextureNodeId>,
    output_group: Option<PreparedBindGroupId>,
    gamma_format: wgpu::TextureFormat,
    width: u32,
    height: u32,
    output_format: wgpu::TextureFormat,
}

impl<'a> PassNode<'a> for EffectNode<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        if self.pass.gpu.is_none() {
            self.pass.gpu = Some(GpuState::new(ctx.device));
        }
        let gpu = self.pass.gpu.as_mut().expect("effect GPU initialized");
        gpu.upload_textures(ctx, &self.pass.paint.textures, self.pass.uploaded_textures);
        gpu.upload_frame(
            ctx,
            &self.pass.paint.geometry.vertex_bytes,
            &self.pass.paint.geometry.indices,
        );
        gpu.upload_draws(ctx, &self.pass.paint.geometry.draw_rows);
        gpu.prepare_stage1(ctx.device, &self.pass.paint.geometry.draws);
        let uniforms = ViewUniform {
            view_projection: self.pass.paint.view_projection,
            viewport: [self.width as f32, self.height as f32, 0.0, 0.0],
            view_from_world: self.pass.paint.view_from_world,
            light: self.pass.paint.light,
        };
        ctx.queue_writes
            .write_unmanaged_buffer(&gpu.view_buffer, 0, bytemuck::bytes_of(&uniforms));
        for draw in &self.pass.paint.geometry.draws {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                gpu.pipelines.entry((draw.key, self.gamma_format))
            {
                entry.insert(effect_pipeline_for_target(
                    ctx.device,
                    &gpu.view_layout,
                    &gpu.texture_layout,
                    &gpu.shader,
                    draw.key,
                    self.gamma_format,
                ));
            }
        }
        let Some(background) = &mut self.background else {
            return;
        };
        let source_is_gamma = self.target.is_none();
        let background_key = (background.depth_kind, self.gamma_format, source_is_gamma);
        if gpu.background_kind != Some(background_key) {
            let (layout, pipeline) = background_pipeline_for_target(
                ctx.device,
                background.depth_kind,
                &gpu.view_layout,
                self.gamma_format,
                source_is_gamma,
            );
            gpu.background_layout = Some(Tracked::new(layout));
            gpu.background_pipeline = Some(pipeline);
            gpu.background_kind = Some(background_key);
        }
        background.bind_group = Some(
            ctx.build_bind_group(
                gpu.background_layout.as_ref().expect("background layout"),
                Some("WoW effect scene inputs"),
            )
            .bind_texture(0, background.color)
            .bind_texture(1, background.depth.unwrap_or(background.color))
            .build(),
        );
        if self.target.is_none() {
            return;
        }
        if gpu.output_format != Some(self.output_format) {
            gpu.output_pipeline = Some(output_pipeline(
                ctx.device,
                &gpu.output_layout,
                self.output_format,
            ));
            gpu.output_format = Some(self.output_format);
        }
        self.output_group = Some(
            ctx.build_bind_group(&gpu.output_layout, Some("WoW effect gamma output"))
                .bind_texture(0, self.gamma)
                .build(),
        );
    }

    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        let gpu = self.pass.gpu.as_ref().expect("prepared effect GPU");
        // This one graph node records a gamma render and its decode. Gamma must be stored even
        // if the graph's last logical use is this node, because the second hardware pass reads it.
        let gamma_color = wgpu::RenderPassColorAttachment {
            view: ctx.get_texture_view(self.gamma),
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: if self.background.is_some() {
                    wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                } else {
                    wgpu::LoadOp::Load
                },
                store: wgpu::StoreOp::Store,
            },
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("WoW gamma byte blend"),
                color_attachments: &[Some(gamma_color)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: ctx.get_texture_view(self.depth_attachment),
                    // Omitting operations binds shared scene depth read-only.
                    depth_ops: self.background.as_ref().map(|_| wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        // Source HDR/UI lanes publish this attachment's SSA to
                        // the next world pass; a discarded depth has no contents
                        // for rain/mist/liquid and subsequent effects to sample.
                        store: if self.target.is_none() {
                            wgpu::StoreOp::Store
                        } else {
                            wgpu::StoreOp::Discard
                        },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(background) = &self.background {
                pass.set_pipeline(
                    gpu.background_pipeline
                        .as_ref()
                        .expect("background pipeline"),
                );
                pass.set_bind_group(0, &gpu.view_group, &[]);
                pass.set_bind_group(
                    1,
                    ctx.resolve_prepared_bind_group(
                        background.bind_group.expect("background group"),
                    ),
                    &[],
                );
                pass.draw(0..3, 0..1);
            }
            pass.set_index_buffer(gpu.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            for (index, draw) in self.pass.paint.geometry.draws.iter().enumerate() {
                // Browser uploads are spread across frames. Never sample an
                // uninitialized texture while the loading screen is active.
                if draw.texture >= gpu.textures.len()
                    || draw.texture1.is_some_and(|t| t >= gpu.textures.len())
                {
                    continue;
                }
                pass.set_pipeline(&gpu.pipelines[&(draw.key, self.gamma_format)]);
                pass.set_bind_group(0, &gpu.view_group, &[]);
                pass.set_bind_group(
                    1,
                    draw.texture1
                        .map(|second| {
                            &gpu.stage1_groups[&(draw.texture, second, draw.sampler, draw.sampler1)]
                        })
                        .unwrap_or(
                            &gpu.textures[draw.texture].bind_groups
                                [draw.sampler + usize::from(draw.srgb) * 4],
                        ),
                    &[],
                );
                pass.set_vertex_buffer(0, gpu.vertex_buffer.slice(draw.vertices.clone()));
                // The shader gets one draw-row index from the instance range.
                let row = index as u32;
                pass.draw_indexed(draw.indices.clone(), 0, row..row + 1);
            }
        }
        if let Some(target_id) = self.target {
            let target = wgpu::RenderPassColorAttachment {
                view: ctx.get_texture_view(target_id),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("WoW gamma decode to presentation"),
                color_attachments: &[Some(target)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(gpu.output_pipeline.as_ref().expect("output pipeline"));
            pass.set_bind_group(
                0,
                ctx.resolve_prepared_bind_group(self.output_group.expect("output group")),
                &[],
            );
            pass.draw(0..3, 0..1);
        }
    }

    fn after_submit(&mut self) {
        self.pass.uploaded_textures = self.pass.gpu.as_ref().map_or(0, |gpu| gpu.textures.len());
        self.pass.frames_submitted += 1;
        self.pass.submitted_gamma_hdr =
            self.target.is_none() && self.gamma_format == wgpu::TextureFormat::Rgba16Float;
        self.pass.submitted_ui_gamma =
            self.target.is_none() && self.gamma_format == wgpu::TextureFormat::Rgba8Unorm;
    }
}

fn texture_entry(binding: u32, sample_type: wgpu::TextureSampleType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

impl GpuState {
    fn new(device: &wgpu::Device) -> Self {
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW effect camera layout"),
            entries: &[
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
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let view_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("WoW effect camera"),
            size: size_of::<ViewUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let draw_capacity = 16 * 16;
        let draw_buffer = buffer(device, draw_capacity, wgpu::BufferUsages::STORAGE);
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("WoW effect camera group"),
            layout: &view_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: draw_buffer.as_entire_binding(),
                },
            ],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW original effect texture layout"),
            entries: &[
                texture_entry(0, wgpu::TextureSampleType::Float { filterable: true }),
                texture_entry(2, wgpu::TextureSampleType::Float { filterable: true }),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let output_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW gamma presentation layout"),
            entries: &[texture_entry(
                0,
                wgpu::TextureSampleType::Float { filterable: false },
            )],
        });
        let samplers = std::array::from_fn(|index| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("WoW effect atlas sampler"),
                address_mode_u: if index & 1 != 0 {
                    wgpu::AddressMode::Repeat
                } else {
                    wgpu::AddressMode::ClampToEdge
                },
                address_mode_v: if index & 2 != 0 {
                    wgpu::AddressMode::Repeat
                } else {
                    wgpu::AddressMode::ClampToEdge
                },
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("WoW authored effect shader"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}\n{}",
                    include_str!("../shaders/model_lighting_source.wgsl"),
                    include_str!("../shaders/model_surface_source.wgsl"),
                    include_str!("shaders/wow_effect.wgsl")
                )
                .into(),
            ),
        });
        Self {
            texture_layout,
            view_layout,
            view_buffer,
            view_group,
            draw_buffer,
            draw_capacity,
            samplers,
            stage1_groups: HashMap::new(),
            textures: Vec::new(),
            shader,
            pipelines: HashMap::new(),
            vertex_buffer: buffer(device, 4, wgpu::BufferUsages::VERTEX),
            vertex_capacity: 4,
            index_buffer: buffer(device, 4, wgpu::BufferUsages::INDEX),
            index_capacity: 4,
            background_pipeline: None,
            background_layout: None,
            background_kind: None,
            output_pipeline: None,
            output_layout: Tracked::new(output_layout),
            output_format: None,
        }
    }

    fn upload_textures(
        &mut self,
        ctx: &PrepareContext,
        textures: &[Arc<FxTexture>],
        submitted: usize,
    ) {
        #[cfg(target_arch = "wasm32")]
        let end = texture_upload_end(textures, submitted, 4 * 1024 * 1024, 8);
        #[cfg(not(target_arch = "wasm32"))]
        let end = textures.len();
        for (index, source) in textures.iter().enumerate().take(end).skip(submitted) {
            assert!(
                source.valid_mips(),
                "invalid raw effect texture or mip chain"
            );
            if index >= self.textures.len() {
                let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("WoW raw gamma effect atlas"),
                    size: wgpu::Extent3d {
                        width: source.width,
                        height: source.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1 + source.mipmaps.len() as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
                });
                let view = texture.create_view(&Default::default());
                let srgb_view = texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
                    ..Default::default()
                });
                let bind_groups = std::array::from_fn(|sampler| {
                    let sample_view = if sampler >= 4 { &srgb_view } else { &view };
                    ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("WoW effect atlas group"),
                        layout: &self.texture_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(sample_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::Sampler(&self.samplers[0]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(sample_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(
                                    &self.samplers[sampler % 4],
                                ),
                            },
                        ],
                    })
                });
                self.textures.push(GpuTexture {
                    texture,
                    bind_groups,
                });
            }
            for (level, rgba) in std::iter::once(&source.rgba)
                .chain(&source.mipmaps)
                .enumerate()
            {
                let width = (source.width >> level).max(1);
                let height = (source.height >> level).max(1);
                let mut destination = self.textures[index].texture.as_image_copy();
                destination.mip_level = level as u32;
                ctx.queue_writes.write_texture(
                    destination,
                    rgba,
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
        }
    }

    fn prepare_stage1(&mut self, device: &wgpu::Device, draws: &[Draw]) {
        for draw in draws {
            let Some(second) = draw.texture1 else {
                continue;
            };
            if draw.texture >= self.textures.len() || second >= self.textures.len() {
                continue;
            }
            let key = (draw.texture, second, draw.sampler, draw.sampler1);
            if self.stage1_groups.contains_key(&key) {
                continue;
            }
            let a = self.textures[draw.texture]
                .texture
                .create_view(&Default::default());
            let b = self.textures[second]
                .texture
                .create_view(&Default::default());
            self.stage1_groups.insert(
                key,
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("effect model two stages"),
                    layout: &self.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&a),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.samplers[draw.sampler]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&b),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::Sampler(&self.samplers[draw.sampler1]),
                        },
                    ],
                }),
            );
        }
    }
    fn upload_draws(&mut self, ctx: &PrepareContext, rows: &[[[f32; 4]; 16]]) {
        if rows.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(rows);
        if bytes.len() as u64 > self.draw_capacity {
            self.draw_capacity = (bytes.len() as u64).next_power_of_two();
            self.draw_buffer = buffer(ctx.device, self.draw_capacity, wgpu::BufferUsages::STORAGE);
            self.view_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("effect source rows"),
                layout: &self.view_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.view_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.draw_buffer.as_entire_binding(),
                    },
                ],
            });
        }
        ctx.queue_writes
            .write_unmanaged_buffer(&self.draw_buffer, 0, bytes);
    }
    fn upload_frame(&mut self, ctx: &PrepareContext, vb: &[u8], indices: &[u32]) {
        let ib = bytemuck::cast_slice(indices);
        if vb.len() as u64 > self.vertex_capacity {
            self.vertex_capacity = (vb.len() as u64).next_power_of_two();
            self.vertex_buffer =
                buffer(ctx.device, self.vertex_capacity, wgpu::BufferUsages::VERTEX);
        }
        if ib.len() as u64 > self.index_capacity {
            self.index_capacity = (ib.len() as u64).next_power_of_two();
            self.index_buffer = buffer(ctx.device, self.index_capacity, wgpu::BufferUsages::INDEX);
        }
        ctx.queue_writes
            .write_unmanaged_buffer(&self.vertex_buffer, 0, vb);
        ctx.queue_writes
            .write_unmanaged_buffer(&self.index_buffer, 0, ib);
    }
}

fn buffer(device: &wgpu::Device, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("WoW effect dynamic geometry"),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn blend_state(mode: FxBlend) -> Option<wgpu::BlendState> {
    use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O};
    let (src_factor, dst_factor) = match mode {
        FxBlend::Opaque | FxBlend::AlphaKey => return None,
        FxBlend::Alpha => (F::SrcAlpha, F::OneMinusSrcAlpha),
        FxBlend::Add => (F::SrcAlpha, F::One),
        FxBlend::NoAlphaAdd => (F::One, F::One),
        // Shader premultiplies MOD's source RGB by alpha; fading tends to identity.
        FxBlend::Multiply => (F::Dst, F::OneMinusSrcAlpha),
        FxBlend::ModelMultiply => (F::Dst, F::Zero),
        FxBlend::Mod2x => (F::Dst, F::Src),
    };
    Some(wgpu::BlendState {
        color: C {
            src_factor,
            dst_factor,
            operation: O::Add,
        },
        alpha: C {
            src_factor: F::Zero,
            dst_factor: F::One,
            operation: O::Add,
        },
    })
}

fn effect_pipeline_for_target(
    device: &wgpu::Device,
    view_layout: &wgpu::BindGroupLayout,
    texture_layout: &wgpu::BindGroupLayout,
    shader: &wgpu::ShaderModule,
    key: PipelineKey,
    target_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW effect pipeline layout"),
        bind_group_layouts: &[Some(view_layout), Some(texture_layout)],
        immediate_size: 0,
    });
    let fragment = match key.blend {
        FxBlend::AlphaKey => "fs_alpha_key",
        FxBlend::Opaque => "fs_opaque",
        FxBlend::Multiply => "fs_multiply",
        FxBlend::Mod2x => "fs_mod2x",
        _ => "fs_effect",
    };
    let (vertex, stride, attributes): (_, _, &[wgpu::VertexAttribute]) = if key.vertex_lighting {
        (
            "vs_lit_effect",
            size_of::<LitVertex>(),
            &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Float32x2, 2 => Float32x4, 3 => Float32x3, 4 => Float32x4
            ],
        )
    } else {
        (
            "vs_effect",
            size_of::<FxVertex>(),
            &wgpu::vertex_attr_array![
                0 => Float32x3, 1 => Float32x2, 2 => Float32x4
            ],
        )
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("WoW original effect blend"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            compilation_options: Default::default(),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: stride as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes,
            }],
        },
        primitive: wgpu::PrimitiveState {
            cull_mode: if key.two_sided {
                None
            } else {
                Some(wgpu::Face::Back)
            },
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(key.depth_write),
            depth_compare: Some(if key.depth_test {
                wgpu::CompareFunction::GreaterEqual
            } else {
                wgpu::CompareFunction::Always
            }),
            stencil: Default::default(),
            bias: wgpu::DepthBiasState {
                constant: key.depth_bias,
                slope_scale: 0.0,
                clamp: 0.0,
            },
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: blend_state(key.blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn fullscreen_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    depth: bool,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("WoW gamma fullscreen conversion"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: depth.then_some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_fullscreen"),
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
}

fn background_pipeline_for_target(
    device: &wgpu::Device,
    depth_kind: u8,
    view_layout: &wgpu::BindGroupLayout,
    target_format: wgpu::TextureFormat,
    source_is_gamma: bool,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let color_expression = if source_is_gamma {
        "textureLoad(scene_color, color_pixel, 0)"
    } else {
        "vec4<f32>(linear_to_srgb(textureLoad(scene_color, color_pixel, 0).rgb), 1.0)"
    };
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("WoW scene copy layout"),
        entries: &[
            texture_entry(0, wgpu::TextureSampleType::Float { filterable: false }),
            texture_entry(
                1,
                if depth_kind == 1 {
                    wgpu::TextureSampleType::Depth
                } else {
                    wgpu::TextureSampleType::Float { filterable: false }
                },
            ),
        ],
    });
    let depth_type = if depth_kind == 1 {
        "texture_depth_2d"
    } else {
        "texture_2d<f32>"
    };
    let depth_sample = match depth_kind {
        1 => "textureLoad(scene_depth, depth_pixel, 0)",
        2 => "textureLoad(scene_depth, depth_pixel, 0).r",
        _ => "0.0",
    };
    let text = format!(
        "{}\n{}\n{}",
        include_str!("shaders/wow_gamma.wgsl"),
        format_args!(
            "struct View {{ view_projection: mat4x4<f32>, viewport: vec4<f32> }};\n@group(0) @binding(0) var<uniform> view: View;\n@group(1) @binding(0) var scene_color: texture_2d<f32>;\n@group(1) @binding(1) var scene_depth: {depth_type};"
        ),
        format_args!(
            "struct CopyOut {{ @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 }};\n@fragment fn fs_fullscreen(in: FullscreenOut) -> CopyOut {{\n let uv = in.position.xy / view.viewport.xy;\n let color_pixel = clamp(vec2<i32>(uv * vec2<f32>(textureDimensions(scene_color))), vec2<i32>(0), vec2<i32>(textureDimensions(scene_color)) - 1);\n let depth_pixel = clamp(vec2<i32>(uv * vec2<f32>(textureDimensions(scene_depth))), vec2<i32>(0), vec2<i32>(textureDimensions(scene_depth)) - 1);\n var out: CopyOut; out.color = {color_expression}; out.depth = {depth_sample}; return out; }}"
        ),
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("WoW gamma scene and depth copy"),
        source: wgpu::ShaderSource::Wgsl(text.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW scene copy pipeline layout"),
        bind_group_layouts: &[Some(view_layout), Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = fullscreen_pipeline(device, &shader, &pipeline_layout, target_format, true);
    (layout, pipeline)
}

fn output_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let rgb = if format.is_srgb() {
        "srgb_to_linear(c.rgb)"
    } else {
        "c.rgb"
    };
    let text = format!(
        "{}\n@group(0) @binding(0) var gamma_color: texture_2d<f32>;\n@fragment fn fs_fullscreen(in: FullscreenOut) -> @location(0) vec4<f32> {{ let c = textureLoad(gamma_color, vec2<i32>(in.position.xy), 0); return vec4<f32>({rgb}, 1.0); }}",
        include_str!("shaders/wow_gamma.wgsl")
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("WoW final gamma decode"),
        source: wgpu::ShaderSource::Wgsl(text.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW final gamma pipeline layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    fullscreen_pipeline(device, &shader, &pipeline_layout, format, false)
}
