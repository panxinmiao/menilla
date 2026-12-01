//! Ordered quad backend for benilla-ui, adapted from benilla-app/ui_pass.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_text::CellUpload, Draw, RetainedTextureView, ServicePreview, TexturePixels};
#[path = "gpu_font_atlas.rs"]
mod font_atlas;
#[path = "source_models_gpu.rs"]
pub mod source_models;
use benilla_ui::script::BlendMode;
use bytemuck::{Pod, Zeroable};
use myth::renderer::graph::core::{
    ExecuteContext, GraphBlackboard, PassNode, PrepareContext, RenderGraph, TextureDesc,
    TextureNodeId,
};
use std::{collections::HashMap, sync::Arc};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    color: [f32; 4],
    local: [f32; 2],
    flags: [f32; 2],
    uv_clamp: [f32; 4],
    blend: f32,
}
struct GpuTexture {
    _texture: wgpu::Texture,
    group: wgpu::BindGroup,
}
pub(super) struct Gpu {
    texture_layout: wgpu::BindGroupLayout,
    mask_layout: wgpu::BindGroupLayout,
    mask_group: Option<(usize, wgpu::BindGroup)>,
    sample_layout: wgpu::BindGroupLayout,
    output_layout: wgpu::BindGroupLayout,
    ramp_buffer: wgpu::Buffer,
    uploaded_ramp: Option<f32>,
    sampler: wgpu::Sampler,
    map_sampler: wgpu::Sampler,
    map_groups: HashMap<usize, wgpu::BindGroup>,
    minimap: Option<GpuTexture>,
    minimap_view: Option<wgpu::TextureView>,
    minimap_pipeline: Option<wgpu::RenderPipeline>,
    textures: Vec<GpuTexture>,
    uploaded_textures: usize,
    font_atlas: Option<GpuTexture>,
    model_gpu: Vec<source_models::ModelGpu>,
    external_model_groups: Vec<Option<wgpu::BindGroup>>,
    retained_view_groups: HashMap<usize, (wgpu::TextureView, wgpu::BindGroup)>,
    premultiplied: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    character_group: Option<wgpu::BindGroup>,
    inspect_group: Option<wgpu::BindGroup>,
    service_groups: [Option<wgpu::BindGroup>; ServicePreview::ALL.len()],
    glue_group: Option<wgpu::BindGroup>,
    movie_groups: HashMap<usize, wgpu::BindGroup>,
    target_group: Option<wgpu::BindGroup>,
    player_group: Option<wgpu::BindGroup>,
    portrait_groups: Vec<Option<wgpu::BindGroup>>,
    vertices: Option<wgpu::Buffer>,
    vertex_capacity: u64,
    shader: wgpu::ShaderModule,
    pipelines: HashMap<(BlendMode, wgpu::TextureFormat), wgpu::RenderPipeline>,
    copy_pipelines: HashMap<(bool, wgpu::TextureFormat), wgpu::RenderPipeline>,
    output_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    source_group: Option<wgpu::BindGroup>,
    output_group: Option<wgpu::BindGroup>,
}
#[derive(Clone)]
struct GlyphBatch {
    sequence: u64,
    cells: Arc<[CellUpload]>,
}

/// The inline model and its optional rendered pane at one FrameXML paint slot.
pub struct UiModelPaint {
    pub model: Arc<super::source_models::Model>,
    pub frame: super::source_models::Frame,
    pub retained_view: Option<RetainedTextureView>,
}

/// The ordered paint and resource inputs for one FrameXML frame. Install
/// accepted packets in source order so atlas overwrites stay ordered. Pending
/// glyph cells are retained by the publisher until the renderer accepts them.
#[must_use = "install or drop the captured paint"]
pub struct UiPaintFrame {
    quads: [Vec<Draw>; 2],
    minimap_mask: Option<usize>,
    textures: Arc<Vec<Arc<TexturePixels>>>,
    glyphs: Arc<Vec<GlyphBatch>>,
    models: Arc<Vec<UiModelPaint>>,
    retained_views: Arc<HashMap<usize, RetainedTextureView>>,
    pointer_draw: Option<usize>,
    display_gamma: Option<f32>,
}

impl UiPaintFrame {
    pub fn set_pointer(&mut self, draw: Draw) {
        debug_assert!(self.pointer_draw.is_none());
        self.pointer_draw = Some(self.quads[0].len());
        self.quads[0].push(draw);
    }

    pub fn append_overlay(&mut self, overlay: &[Draw], texture: usize) {
        self.quads[0].extend(overlay.iter().cloned().map(|mut draw| {
            draw.texture = texture;
            draw
        }));
    }
}

/// Acknowledges that the renderer now owns pending writes through this
/// sequence. GPU submission may still fail and retry on the renderer.
#[must_use = "return the install acknowledgement to the paint publisher"]
pub struct InstalledUiPaint {
    glyph_sequence: u64,
    quads: [Vec<Draw>; 2],
}

/// Source-side paint storage. Texture IDs are append-only for one StockUi.
#[derive(Default)]
pub struct UiPaintPublisher {
    textures: Arc<Vec<Arc<TexturePixels>>>,
    glyphs: Arc<Vec<GlyphBatch>>,
    models: Arc<Vec<UiModelPaint>>,
    retained_views: Arc<HashMap<usize, RetainedTextureView>>,
    epoch: Arc<()>,
    glyph_sequence: u64,
    quads: [Vec<Draw>; 2],
    display_gamma: Option<f32>,
}

impl UiPaintPublisher {
    /// Identifies the owning UI across loading, Lua reload and deferred replies.
    pub fn epoch(&self) -> Arc<()> {
        Arc::clone(&self.epoch)
    }

    pub fn set_view(&mut self, texture: usize, view: Option<RetainedTextureView>) {
        match view {
            Some(view) => {
                if self.retained_views.get(&texture).is_none_or(|old| old.view() != view.view()) {
                    Arc::make_mut(&mut self.retained_views).insert(texture, view);
                }
            }
            None => {
                if self.retained_views.contains_key(&texture) {
                    Arc::make_mut(&mut self.retained_views).remove(&texture);
                }
            }
        }
    }

    pub fn has_view(&self, texture: usize) -> bool {
        self.retained_views.contains_key(&texture)
    }

    pub fn set_models(&mut self, models: Vec<UiModelPaint>) {
        if !models.is_empty() || !self.models.is_empty() {
            self.models = Arc::new(models);
        }
    }

    pub fn set_display_gamma(&mut self, gamma: f32) {
        self.display_gamma = Some(normalize_gamma(gamma));
    }

    pub fn capture(
        &mut self,
        draws: &[Draw],
        minimap_draws: &[Draw],
        textures: &[TexturePixels],
        minimap_mask: Option<usize>,
        font_uploads: Vec<CellUpload>,
    ) -> UiPaintFrame {
        if !font_uploads.is_empty() {
            self.glyph_sequence += 1;
            Arc::make_mut(&mut self.glyphs).push(GlyphBatch {
                sequence: self.glyph_sequence,
                cells: font_uploads.into(),
            });
        }
        let first_new_texture = self.textures.len();
        if first_new_texture < textures.len() {
            Arc::make_mut(&mut self.textures)
                .extend(textures[first_new_texture..].iter().map(shared_texture));
        }
        let [ordinary, minimap] = &mut self.quads;
        copy_paint_quads(ordinary, draws, minimap_mask);
        minimap.clear();
        minimap.extend_from_slice(minimap_draws);
        UiPaintFrame {
            quads: std::mem::take(&mut self.quads),
            minimap_mask,
            textures: Arc::clone(&self.textures),
            glyphs: Arc::clone(&self.glyphs),
            models: Arc::clone(&self.models),
            retained_views: Arc::clone(&self.retained_views),
            pointer_draw: None,
            display_gamma: self.display_gamma,
        }
    }

    pub fn acknowledge(&mut self, receipt: InstalledUiPaint) {
        let accepted = self
            .glyphs
            .partition_point(|batch| batch.sequence <= receipt.glyph_sequence);
        if accepted > 0 {
            Arc::make_mut(&mut self.glyphs).drain(..accepted);
        }
        self.quads = receipt.quads;
    }
}

fn normalize_gamma(gamma: f32) -> f32 {
    if gamma.is_nan() {
        1.
    } else {
        gamma.clamp(0.25, 4.)
    }
}

fn shared_texture(texture: &TexturePixels) -> Arc<TexturePixels> {
    Arc::new(TexturePixels {
        wrap: texture.wrap,
        width: texture.width,
        height: texture.height,
        rgba: texture.rgba.clone(),
    })
}

fn copy_paint_quads(output: &mut Vec<Draw>, draws: &[Draw], minimap_mask: Option<usize>) {
    output.clear();
    output.extend(
        draws
            .iter()
            .filter(|draw| minimap_mask.is_some() || draw.circle_rect.is_none())
            .cloned(),
    );
}

/// Persistent UI renderer, including texture and font writes waiting for submission.
#[derive(Default)]
pub struct RenderData {
    gpu: Option<Gpu>,
    models: Arc<Vec<UiModelPaint>>,
    retained_views: Arc<HashMap<usize, RetainedTextureView>>,
    minimap_mask: Option<usize>,
    pub textures: Vec<Arc<TexturePixels>>,
    font_uploads: Vec<Arc<[CellUpload]>>,
    accepted_glyph_sequence: u64,
    character_preview: Option<wgpu::TextureView>,
    character_preview_dirty: bool,
    inspect_preview: Option<wgpu::TextureView>,
    inspect_preview_dirty: bool,
    service_previews: [Option<wgpu::TextureView>; ServicePreview::ALL.len()],
    service_dirty: [bool; ServicePreview::ALL.len()],
    glue_scene: Option<wgpu::TextureView>,
    glue_scene_dirty: bool,
    movie_views: HashMap<usize, wgpu::TextureView>,
    movie_views_dirty: bool,
    target_portrait: Option<wgpu::TextureView>,
    target_portrait_dirty: bool,
    player_portrait: Option<wgpu::TextureView>,
    player_portrait_dirty: bool,
    portrait_views: Vec<Option<wgpu::TextureView>>,
    portrait_dirty: Vec<bool>,
    pub draws: Vec<Draw>,
    pointer_draw: Option<usize>,
    pub minimap_draws: Vec<Draw>,
    display_gamma: Option<f32>,
    size: (u32, u32),
    submitted: u64,
}
impl RenderData {
    /// Benilla's continuous form of the 1.12 display gamma ramp. Applied once
    /// after painting the scene and UI in gamma bytes, never to a backdrop.
    pub fn set_display_gamma(&mut self, gamma: f32) {
        self.display_gamma = Some(normalize_gamma(gamma));
    }

    /// The same glyph sheet sampled by world name geometry. Stock UI graph
    /// preparation still publishes all of its pending glyph cells once.
    pub fn world_font_texture(&mut self, device: &wgpu::Device) -> wgpu::Texture {
        self.gpu
            .get_or_insert_with(|| Gpu::new(device))
            .ensure_font_atlas(device)
            ._texture
            .clone()
    }

    pub fn set_movie_view(&mut self, texture: usize, view: Option<wgpu::TextureView>) {
        if let Some(view) = view {
            self.movie_views.insert(texture, view);
        } else {
            self.movie_views.remove(&texture);
        }
        self.movie_views_dirty = true;
    }

    /// Host supplies the ordered draws and their authored minimap mask; the shared graph owns GPU work.
    pub fn publish_frame(
        &mut self,
        draws: &[Draw],
        minimap_draws: &[Draw],
        textures: &[TexturePixels],
        minimap_mask: Option<usize>,
        font_uploads: Vec<CellUpload>,
    ) {
        self.minimap_mask = minimap_mask;
        if !font_uploads.is_empty() {
            self.font_uploads.push(font_uploads.into());
        }
        self.pointer_draw = None;
        copy_paint_quads(&mut self.draws, draws, minimap_mask);
        self.minimap_draws.clear();
        self.minimap_draws.extend_from_slice(minimap_draws);
        self.extend_texture_pixels(textures);
    }

    pub fn extend_texture_pixels(&mut self, textures: &[TexturePixels]) {
        self.textures.extend(
            textures
                .iter()
                .skip(self.textures.len())
                .map(shared_texture),
        );
    }

    /// Install the newest paint while retaining earlier writes that have not
    /// reached the queue. One renderer consumes one source UI texture namespace.
    pub fn install_paint(&mut self, paint: UiPaintFrame) -> InstalledUiPaint {
        let UiPaintFrame {
            quads: [draws, minimap_draws],
            minimap_mask,
            textures,
            glyphs,
            models,
            retained_views,
            pointer_draw,
            display_gamma,
        } = paint;
        self.minimap_mask = minimap_mask;
        self.pointer_draw = pointer_draw;
        self.display_gamma = display_gamma;
        self.models = models;
        self.retained_views = retained_views;
        let first_pending =
            glyphs.partition_point(|batch| batch.sequence <= self.accepted_glyph_sequence);
        for batch in &glyphs[first_pending..] {
            self.font_uploads.push(Arc::clone(&batch.cells));
            self.accepted_glyph_sequence = batch.sequence;
        }
        self.textures
            .extend(textures.iter().skip(self.textures.len()).cloned());
        InstalledUiPaint {
            glyph_sequence: self.accepted_glyph_sequence,
            quads: [
                std::mem::replace(&mut self.draws, draws),
                std::mem::replace(&mut self.minimap_draws, minimap_draws),
            ],
        }
    }

    pub fn set_unit_portrait(&mut self, slot: usize, view: Option<wgpu::TextureView>) {
        assert!(slot < super::portraits::SLOTS.len());
        self.portrait_views
            .resize_with(super::portraits::SLOTS.len(), || None);
        self.portrait_dirty
            .resize(super::portraits::SLOTS.len(), false);
        self.portrait_views[slot] = view;
        self.portrait_dirty[slot] = true;
    }
    pub fn has_unit_portrait(&self, slot: usize) -> bool {
        self.portrait_views.get(slot).is_some_and(Option::is_some)
    }
    pub fn set_player_portrait(&mut self, view: wgpu::TextureView) {
        self.player_portrait = Some(view);
        self.player_portrait_dirty = true;
    }
    pub fn set_target_portrait(&mut self, view: wgpu::TextureView) {
        self.target_portrait = Some(view);
        self.target_portrait_dirty = true;
    }
    pub fn set_character_preview(&mut self, view: wgpu::TextureView) {
        self.character_preview = Some(view);
        self.character_preview_dirty = true;
    }
    pub fn set_inspect_preview(&mut self, view: Option<wgpu::TextureView>) {
        if self.inspect_preview.is_some() || view.is_some() {
            self.inspect_preview = view;
            self.inspect_preview_dirty = true;
        }
    }
    pub fn has_inspect_preview(&self) -> bool {
        self.inspect_preview.is_some()
    }
    pub fn set_service_preview(&mut self, pane: ServicePreview, view: Option<wgpu::TextureView>) {
        let index = pane as usize;
        if self.service_previews[index].is_some() || view.is_some() {
            self.service_previews[index] = view;
            self.service_dirty[index] = true;
        }
    }
    pub fn has_service_preview(&self, pane: ServicePreview) -> bool {
        self.service_previews[pane as usize].is_some()
    }
    pub fn submitted_frames(&self) -> u64 {
        self.submitted
    }
    pub fn has_target_portrait(&self) -> bool {
        self.target_portrait.is_some()
    }
    pub fn has_player_portrait(&self) -> bool {
        self.player_portrait.is_some()
    }
    pub fn has_character_preview(&self) -> bool {
        self.character_preview.is_some()
    }
    pub fn set_glue_scene_view(&mut self, view: Option<wgpu::TextureView>) {
        self.glue_scene = view;
        self.glue_scene_dirty = true;
    }
    pub fn has_glue_scene(&self) -> bool {
        self.glue_scene.is_some()
    }
}
pub struct WowUiNode<'a> {
    pass: &'a mut RenderData,
    source: TextureNodeId,
    source_is_gamma: bool,
    gamma: TextureNodeId,
    gamma_format: wgpu::TextureFormat,
    display_gamma: f32,
    target: TextureNodeId,
    format: wgpu::TextureFormat,
}
impl RenderData {
    /// Replace this output owner's one source cursor quad even when the
    /// ordinary FrameXML draw list was reused. A normal publish resets the
    /// index together with that list; overlays never accumulate across frames.
    pub fn set_pointer_draw(&mut self, draw: Option<Draw>) {
        if let Some(index) = self.pointer_draw.take() {
            if index < self.draws.len() {
                self.draws.remove(index);
            }
        }
        if let Some(draw) = draw {
            self.pointer_draw = Some(self.draws.len());
            self.draws.push(draw);
        }
    }
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.wire_target(graph, bb, gamma_source, None, false)
    }
    /// Prepare the same source-gamma backdrop in a sampleable intermediate.
    /// This also executes when there are no UI draws. The presentation surface
    /// remains untouched and is never sampled, including native swap chains.
    pub fn wire_background<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
    ) -> GraphBlackboard {
        let target = layered_background_desc(graph.texture_desc(bb.surface_out));
        self.wire_target(graph, bb, None, Some(target), true)
    }
    /// Composite a prepared backdrop even when the overlay contains no quads.
    /// A tooltip disappearing must not discard the UI already painted beneath it.
    pub fn wire_composite<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
    ) -> GraphBlackboard {
        self.wire_target(graph, bb, gamma_source, None, true)
    }
    fn wire_target<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        gamma_source: Option<TextureNodeId>,
        intermediate: Option<TextureDesc>,
        force_background: bool,
    ) -> GraphBlackboard {
        let Some(source) = gamma_source.or(bb.scene_color) else {
            return bb;
        };
        let display_gamma = if intermediate.is_some() {
            1.
        } else {
            self.display_gamma.unwrap_or(1.)
        };
        // A source FFX ground still needs the final decode when HUD is hidden.
        if self.draws.is_empty()
            && gamma_source.is_none()
            && !force_background
            && display_gamma == 1.
        {
            return bb;
        }
        let out = intermediate.unwrap_or_else(|| graph.texture_desc(bb.surface_out));
        self.size = (out.size.width, out.size.height);
        // Pinned ui_pass/ui_gamma: UI blends and clamps in gamma bytes at
        // every write, including the FFX backdrop's initial combine.
        let gamma_format = wgpu::TextureFormat::Rgba8Unorm;
        let render = self;
        let target = graph.add_pass("Original WoW FrameXML HUD", |builder| {
            builder.read_texture(source);
            let gamma = builder.create_texture(
                "WoW UI gamma composite",
                TextureDesc::new_2d(
                    out.size.width,
                    out.size.height,
                    gamma_format,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                ),
            );
            let target = if intermediate.is_some() {
                builder.create_texture("WoW UI sampleable backdrop", out)
            } else {
                builder.replace_texture(bb.surface_out, "WoW UI presentation")
            };
            (
                WowUiNode {
                    pass: render,
                    source,
                    source_is_gamma: gamma_source.is_some(),
                    gamma,
                    gamma_format,
                    display_gamma,
                    target,
                    format: out.format,
                },
                target,
            )
        });
        GraphBlackboard {
            surface_out: target,
            ..bb
        }
    }
}

fn layered_background_desc(mut surface: TextureDesc) -> TextureDesc {
    surface.usage |= wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
    surface
}

fn hud_batches(
    draws: &[Draw],
    mut first_quad: usize,
) -> impl Iterator<Item = (&Draw, std::ops::Range<u32>)> {
    // Texture picks group 0 and the premultiplied pipeline. Map coverage
    // switches samplers. UVs, tint and mask coordinates are in the vertices.
    draws
        .chunk_by(|a, b| {
            a.texture == b.texture
                && a.blend == b.blend
                && a.clip == b.clip
                && a.circle_rect.is_some() == b.circle_rect.is_some()
        })
        .map(move |run| {
            let start = first_quad * 6;
            first_quad += run.len();
            (&run[0], start as u32..(first_quad * 6) as u32)
        })
}

/// The stock UI writes gamma bytes to ordinary Unorm targets. An sRGB view
/// decodes those bytes on sampling; float targets store the explicit decode.
pub fn presentation_sample_is_gamma(format: wgpu::TextureFormat) -> bool {
    !format.is_srgb()
        && !matches!(
            format,
            wgpu::TextureFormat::Rgba16Float | wgpu::TextureFormat::Rgba32Float
        )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "gpu_paint_tests.rs"]
mod paint_tests;

#[cfg(test)]
mod layered_background_tests {
    use super::*;
    #[test]
    fn one_cursor_quad_replaces_itself_on_reused_frames_and_resets_with_source_publish() {
        let quad = |texture| Draw {
            corners: [[0.; 2]; 4],
            uv: super::super::FULL_UV,
            colors: [[1.; 4]; 4],
            texture,
            blend: benilla_ui::script::BlendMode::Blend,
            circular: false,
            desaturated: false,
            clip: [0., 0., 64., 64.],
            circle_rect: None,
        };
        let mut render = RenderData::default();
        render.publish_frame(&[quad(1)], &[], &[], None, vec![]);
        for texture in [10, 11, 10, 11] {
            render.set_pointer_draw(Some(quad(texture)));
            assert_eq!(render.draws.len(), 2);
            assert_eq!(render.draws[0].texture, 1);
            assert_eq!(render.draws[1].texture, texture);
        }
        render.set_pointer_draw(None);
        assert_eq!(render.draws.len(), 1);
        render.set_pointer_draw(Some(quad(10)));
        render.publish_frame(&[quad(2), quad(3)], &[], &[], None, vec![]);
        render.set_pointer_draw(Some(quad(11)));
        assert_eq!(
            render.draws.iter().map(|d| d.texture).collect::<Vec<_>>(),
            [2, 3, 11]
        );
        render.set_pointer_draw(None);
        assert_eq!(
            render.draws.iter().map(|d| d.texture).collect::<Vec<_>>(),
            [2, 3]
        );
    }
    #[test]
    fn a_layered_backdrop_is_sampleable_and_preserves_the_present_target_format() {
        for format in [
            wgpu::TextureFormat::Bgra8UnormSrgb,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba16Float,
        ] {
            let surface =
                TextureDesc::new_2d(960, 640, format, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let intermediate = layered_background_desc(surface);
            assert_eq!(intermediate.format, format);
            assert_eq!(intermediate.size, surface.size);
            assert!(intermediate.usage.contains(
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT
            ));
        }
        assert!(!presentation_sample_is_gamma(
            wgpu::TextureFormat::Bgra8UnormSrgb
        ));
        assert!(!presentation_sample_is_gamma(
            wgpu::TextureFormat::Rgba8UnormSrgb
        ));
        assert!(!presentation_sample_is_gamma(
            wgpu::TextureFormat::Rgba16Float
        ));
        assert!(!presentation_sample_is_gamma(
            wgpu::TextureFormat::Rgba32Float
        ));
        assert!(presentation_sample_is_gamma(
            wgpu::TextureFormat::Bgra8Unorm
        ));
        assert!(presentation_sample_is_gamma(
            wgpu::TextureFormat::Rgba8Unorm
        ));
    }
}

impl<'a> PassNode<'a> for WowUiNode<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        if self.pass.gpu.is_none() {
            self.pass.gpu = Some(Gpu::new(ctx.device));
        }
        let gpu = self.pass.gpu.as_mut().unwrap();
        let needs_font = self
            .pass
            .draws
            .iter()
            .any(|d| d.texture == super::FONT_ATLAS_TEXTURE);
        gpu.publish_font_cells(ctx, &self.pass.font_uploads, needs_font);
        gpu.portrait_groups
            .resize_with(self.pass.portrait_views.len(), || None);
        for (index, view) in self.pass.portrait_views.iter().enumerate() {
            if self.pass.portrait_dirty[index]
                || (view.is_some() && gpu.portrait_groups[index].is_none())
            {
                gpu.portrait_groups[index] =
                    view.as_ref().map(|view| map_group(ctx.device, gpu, view));
                self.pass.portrait_dirty[index] = false;
            }
        }
        gpu.retained_view_groups.retain(|id, _| self.pass.retained_views.contains_key(id));
        for (&id, view) in self.pass.retained_views.as_ref() {
            if gpu.retained_view_groups.get(&id).is_some_and(|(bound, _)| bound == view.view()) {
                continue;
            }
            let sampler = if matches!(id, super::CHARACTER_PREVIEW_TEXTURE | super::INSPECT_PREVIEW_TEXTURE
                | super::PLAYER_PORTRAIT_TEXTURE | super::TARGET_PORTRAIT_TEXTURE)
                || ServicePreview::from_texture(id).is_some()
                || (super::DRESSUP_TEXTURE_BASE..super::source_models::TEXTURE_BASE).contains(&id)
            {
                &gpu.sampler
            } else {
                &gpu.map_sampler
            };
            let group = ui_view_group(ctx.device, &gpu.texture_layout, view.view(), sampler);
            gpu.retained_view_groups.insert(id, (view.view().clone(), group));
        }
        gpu.model_gpu.truncate(self.pass.models.len());
        gpu.external_model_groups = self
            .pass
            .models
            .iter()
            .map(|model| {
                model
                    .retained_view
                    .as_ref()
                    .map(|view| map_group(ctx.device, gpu, view.view()))
            })
            .collect();
        for (index, paint) in self.pass.models.iter().enumerate() {
            if index >= gpu.model_gpu.len() {
                gpu.model_gpu
                    .push(source_models::ModelGpu::new(ctx, Arc::clone(&paint.model)));
            } else if !gpu.model_gpu[index].is_model(&paint.model) {
                gpu.model_gpu[index] = source_models::ModelGpu::new(ctx, Arc::clone(&paint.model));
            }
            gpu.model_gpu[index].prepare(
                ctx,
                std::slice::from_ref(&paint.frame),
                &gpu.texture_layout,
                &gpu.map_sampler,
            );
        }
        if (!self.pass.models.is_empty() || self.pass.glue_scene.is_some()
            || self.pass.retained_views.contains_key(&super::GLUE_SCENE_TEXTURE))
            && !gpu.premultiplied.contains_key(&self.gamma_format)
        {
            gpu.premultiplied.insert(
                self.gamma_format,
                quad_pipeline(
                    ctx.device,
                    gpu,
                    BlendMode::Blend,
                    self.gamma_format,
                    "fs_premultiplied",
                ),
            );
        }

        if self.pass.glue_scene_dirty
            || (self.pass.glue_scene.is_some() && gpu.glue_group.is_none())
        {
            gpu.glue_group = self
                .pass
                .glue_scene
                .as_ref()
                .map(|view| map_group(ctx.device, gpu, view));
            self.pass.glue_scene_dirty = false;
        }
        if self.pass.movie_views_dirty {
            gpu.movie_groups = self.pass.movie_views.iter().map(|(&id, view)| {
                (id, map_group(ctx.device, gpu, view))
            }).collect();
            self.pass.movie_views_dirty = false;
        }
        if self.pass.character_preview_dirty
            || (self.pass.character_preview.is_some() && gpu.character_group.is_none())
        {
            gpu.character_group = self.pass.character_preview.as_ref().map(|view| {
                ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("WoW CharacterModelFrame live view"),
                    layout: &gpu.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                        },
                    ],
                })
            });
            self.pass.character_preview_dirty = false;
        }
        if self.pass.inspect_preview_dirty
            || (self.pass.inspect_preview.is_some() && gpu.inspect_group.is_none())
        {
            gpu.inspect_group = self.pass.inspect_preview.as_ref().map(|view| {
                ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("WoW InspectModelFrame live view"),
                    layout: &gpu.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                        },
                    ],
                })
            });
            self.pass.inspect_preview_dirty = false;
        }
        for pane in ServicePreview::ALL {
            let index = pane as usize;
            let view = self.pass.service_previews[index].as_ref();
            if self.pass.service_dirty[index] || (view.is_some() && gpu.service_groups[index].is_none()) {
                gpu.service_groups[index] = view.map(|view| {
                    ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("WoW NPC service model pane"),
                        layout: &gpu.texture_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                            },
                        ],
                    })
                });
                self.pass.service_dirty[index] = false;
            }
        }
        if self.pass.target_portrait_dirty
            || (self.pass.target_portrait.is_some() && gpu.target_group.is_none())
        {
            gpu.target_group = self.pass.target_portrait.as_ref().map(|view| {
                ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("WoW TargetFrame portrait"),
                    layout: &gpu.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                        },
                    ],
                })
            });
            self.pass.target_portrait_dirty = false;
        }
        if self.pass.player_portrait_dirty
            || (self.pass.player_portrait.is_some() && gpu.player_group.is_none())
        {
            gpu.player_group = self.pass.player_portrait.as_ref().map(|view| {
                ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("WoW PlayerFrame live portrait"),
                    layout: &gpu.texture_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&gpu.sampler),
                        },
                    ],
                })
            });
            self.pass.player_portrait_dirty = false;
        }
        for tex in self.pass.textures.iter().skip(gpu.textures.len()) {
            let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Original WoW UI texture"),
                size: wgpu::Extent3d {
                    width: tex.width,
                    height: tex.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("WoW UI texture group"),
                layout: &gpu.texture_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(if tex.wrap {
                            &gpu.sampler
                        } else {
                            &gpu.map_sampler
                        }),
                    },
                ],
            });
            gpu.textures.push(GpuTexture {
                _texture: texture,
                group,
            });
        }
        // Allocation and upload have separate lifetimes. An aborted graph
        // retains its allocations, but must stage their pixels again.
        let first_pending = gpu.uploaded_textures;
        for (source, target) in self
            .pass
            .textures
            .iter()
            .zip(&gpu.textures)
            .skip(first_pending)
        {
            ctx.queue_writes.write_texture(
                target._texture.as_image_copy(),
                &source.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(source.width * 4),
                    rows_per_image: Some(source.height),
                },
                target._texture.size(),
            );
        }
        let mask_id = self.pass.minimap_mask.unwrap_or(0);
        if !self.pass.draws.is_empty()
            && gpu.mask_group.as_ref().is_none_or(|(id, _)| *id != mask_id)
        {
            let view = gpu.textures[mask_id]
                ._texture
                .create_view(&Default::default());
            let group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Original minimap authored coverage mask"),
                layout: &gpu.mask_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&gpu.map_sampler),
                    },
                ],
            });
            gpu.mask_group = Some((mask_id, group));
        }
        let mini_active = self
            .pass
            .draws
            .iter()
            .any(|draw| draw.texture == super::MINIMAP_COMPOSITE_TEXTURE);
        if mini_active && gpu.minimap.is_none() {
            let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Original WMO minimap 256-square composite"),
                size: wgpu::Extent3d {
                    width: 256,
                    height: 256,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let group = map_group(ctx.device, gpu, &view);
            gpu.minimap = Some(GpuTexture {
                _texture: texture,
                group,
            });
            gpu.minimap_view = Some(view);
            gpu.minimap_pipeline = Some(quad_pipeline(
                ctx.device,
                gpu,
                BlendMode::AlphaKey,
                wgpu::TextureFormat::Rgba16Float,
                "fs_minimap_tile",
            ));
        }
        let mut vertices =
            Vec::with_capacity((self.pass.draws.len() + self.pass.minimap_draws.len()) * 6);
        for (d, size) in self
            .pass
            .minimap_draws
            .iter()
            .map(|d| (d, (256, 256)))
            .chain(self.pass.draws.iter().map(|d| (d, self.pass.size)))
        {
            let uv_clamp = self
                .pass
                .textures
                .get(d.texture)
                .and_then(|t| super::source_texture::uv_clamp_window(&d.uv, (t.width, t.height)))
                .unwrap_or([1., 1., 0., 0.]);
            for i in [0, 1, 2, 0, 2, 3] {
                vertices.push(Vertex {
                    position: [
                        d.corners[i][0] / size.0 as f32 * 2. - 1.,
                        1. - d.corners[i][1] / size.1 as f32 * 2.,
                    ],
                    uv: d.uv[i],
                    uv_clamp,
                    color: d.colors[i],
                    local: d.circle_rect.map_or(super::FULL_UV[i], |r| {
                        [
                            (d.corners[i][0] - r[0]) / (r[2] - r[0]),
                            (d.corners[i][1] - r[1]) / (r[3] - r[1]),
                        ]
                    }),
                    flags: [
                        if d.circle_rect.is_some() {
                            2.
                        } else {
                            u8::from(d.circular) as f32
                        },
                        if super::source_models::texture_slot(d.texture).is_some()
                            || d.texture == super::GLUE_SCENE_TEXTURE
                        {
                            3.
                        } else if d.texture == super::MINIMAP_COMPOSITE_TEXTURE {
                            2.
                        } else {
                            u8::from(d.desaturated) as f32
                        },
                    ],
                    blend: match d.blend {
                        BlendMode::Disable => 0.,
                        BlendMode::AlphaKey => 1.,
                        BlendMode::Blend => 2.,
                        BlendMode::Add => 3.,
                        BlendMode::Mod => 4.,
                    },
                });
            }
            if !gpu.pipelines.contains_key(&(d.blend, self.gamma_format)) {
                gpu.pipelines.insert(
                    (d.blend, self.gamma_format),
                    ui_pipeline(ctx.device, gpu, d.blend, self.gamma_format),
                );
            }
            if (d.circle_rect.is_some() || size == (256, 256))
                && d.texture < gpu.textures.len()
                && !gpu.map_groups.contains_key(&d.texture)
            {
                let view = gpu.textures[d.texture]
                    ._texture
                    .create_view(&Default::default());
                let group = map_group(ctx.device, gpu, &view);
                gpu.map_groups.insert(d.texture, group);
            }
        }
        let bytes = bytemuck::cast_slice(&vertices);
        if bytes.len() as u64 > gpu.vertex_capacity {
            gpu.vertex_capacity = (bytes.len() as u64).next_power_of_two();
            gpu.vertices = Some(ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("WoW UI vertices"),
                size: gpu.vertex_capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if !bytes.is_empty() {
            ctx.queue_writes
                .write_unmanaged_buffer(gpu.vertices.as_ref().unwrap(), 0, bytes);
        }
        gpu.source_group = Some(sample_group(
            ctx.device,
            &gpu.sample_layout,
            ctx.views.get_texture_view(self.source),
        ));
        if gpu.uploaded_ramp != Some(self.display_gamma) {
            let ramp = [self.display_gamma, 0., 0., 0.];
            ctx.queue_writes
                .write_unmanaged_buffer(&gpu.ramp_buffer, 0, bytemuck::cast_slice(&ramp));
        }
        gpu.output_group = Some(ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("WoW UI presented image and gamma ramp"),
            layout: &gpu.output_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        ctx.views.get_texture_view(self.gamma),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu.ramp_buffer.as_entire_binding(),
                },
            ],
        }));
        if !gpu
            .copy_pipelines
            .contains_key(&(self.source_is_gamma, self.gamma_format))
        {
            gpu.copy_pipelines.insert(
                (self.source_is_gamma, self.gamma_format),
                fullscreen_pipeline(
                    ctx.device,
                    &gpu.sample_layout,
                    self.gamma_format,
                    if self.source_is_gamma {
                        "rgb"
                    } else {
                        "linear_to_srgb(rgb)"
                    },
                    false,
                ),
            );
        }
        gpu.output_pipelines.entry(self.format).or_insert_with(|| {
            fullscreen_pipeline(
                ctx.device,
                &gpu.output_layout,
                self.format,
                if self.format.is_srgb()
                    || matches!(
                        self.format,
                        wgpu::TextureFormat::Rgba16Float | wgpu::TextureFormat::Rgba32Float
                    )
                {
                    "srgb_to_linear(rgb)"
                } else {
                    "rgb"
                },
                true,
            )
        });
    }
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        let gpu = self.pass.gpu.as_ref().unwrap();
        for models in &gpu.model_gpu {
            models.execute(encoder);
        }
        if self
            .pass
            .draws
            .iter()
            .any(|d| d.texture == super::MINIMAP_COMPOSITE_TEXTURE)
        {
            let mut target = attachment(gpu.minimap_view.as_ref().unwrap());
            target.ops.load = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Original WMO minimap group composite"),
                color_attachments: &[Some(target)],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(gpu.minimap_pipeline.as_ref().unwrap());
            pass.set_vertex_buffer(0, gpu.vertices.as_ref().unwrap().slice(..));
            pass.set_bind_group(1, &gpu.mask_group.as_ref().unwrap().1, &[]);
            for (i, draw) in self.pass.minimap_draws.iter().enumerate() {
                pass.set_bind_group(0, &gpu.map_groups[&draw.texture], &[]);
                pass.draw((i * 6) as u32..(i * 6 + 6) as u32, 0..1);
            }
        }
        {
            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("WoW UI original gamma arithmetic"),
                color_attachments: &[Some(attachment(ctx.get_texture_view(self.gamma)))],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&gpu.copy_pipelines[&(self.source_is_gamma, self.gamma_format)]);
            p.set_bind_group(0, gpu.source_group.as_ref().unwrap(), &[]);
            p.draw(0..3, 0..1);
            // Background-only composites have no item/font textures, mask or
            // quad vertices. The fullscreen copy and decode still run.
            if !self.pass.draws.is_empty() {
                p.set_vertex_buffer(0, gpu.vertices.as_ref().unwrap().slice(..));
                p.set_bind_group(1, &gpu.mask_group.as_ref().unwrap().1, &[]);
            }
            for (d, vertices) in hud_batches(&self.pass.draws, self.pass.minimap_draws.len()) {
                let x = d.clip[0].max(0.).floor() as u32;
                let y = d.clip[1].max(0.).floor() as u32;
                let right = (d.clip[2].ceil() as u32).min(self.pass.size.0);
                let bottom = (d.clip[3].ceil() as u32).min(self.pass.size.1);
                if right <= x || bottom <= y {
                    continue;
                }
                p.set_scissor_rect(x, y, right - x, bottom - y);
                if super::source_models::texture_slot(d.texture).is_some()
                    || d.texture == super::GLUE_SCENE_TEXTURE
                {
                    let Some(pipeline) = gpu.premultiplied.get(&self.gamma_format) else {
                        continue;
                    };
                    p.set_pipeline(pipeline);
                } else {
                    p.set_pipeline(&gpu.pipelines[&(d.blend, self.gamma_format)]);
                }

                let group = if let Some((_, group)) = gpu.retained_view_groups.get(&d.texture) {
                    group
                } else if let Some(slot) = super::source_models::texture_slot(d.texture) {
                    let Some(group) = gpu
                        .external_model_groups
                        .get(slot)
                        .and_then(Option::as_ref)
                        .or_else(|| gpu.model_gpu.get(slot).and_then(|m| m.group(0)))
                    else {
                        continue;
                    };
                    group
                } else if d.texture == super::GLUE_SCENE_TEXTURE {
                    let Some(group) = gpu.glue_group.as_ref() else {
                        continue;
                    };
                    group
                } else if (super::MOVIE_TEXTURE_BASE..super::MOVIE_TEXTURE_LIMIT).contains(&d.texture) {
                    let Some(group) = gpu.movie_groups.get(&d.texture) else { continue; };
                    group
                } else if d.texture == super::FONT_ATLAS_TEXTURE {
                    &gpu.font_atlas
                        .as_ref()
                        .expect("font sheet published before draws")
                        .group
                } else if d.texture == super::MINIMAP_COMPOSITE_TEXTURE {
                    &gpu.minimap.as_ref().unwrap().group
                } else if d.texture == super::CHARACTER_PREVIEW_TEXTURE {
                    let Some(group) = gpu.character_group.as_ref() else {
                        continue;
                    };
                    group
                } else if d.texture == super::INSPECT_PREVIEW_TEXTURE {
                    let Some(group) = gpu.inspect_group.as_ref() else {
                        continue;
                    };
                    group
                } else if let Some(pane) = ServicePreview::from_texture(d.texture) {
                    let Some(group) = gpu.service_groups[pane as usize].as_ref() else {
                        continue;
                    };
                    group
                } else if let Some(slot) = super::portraits::texture_slot(d.texture) {
                    let Some(group) = gpu.portrait_groups.get(slot).and_then(Option::as_ref) else {
                        continue;
                    };
                    group
                } else if d.texture == super::TARGET_PORTRAIT_TEXTURE {
                    let Some(group) = gpu.target_group.as_ref() else {
                        continue;
                    };
                    group
                } else if d.texture == super::PLAYER_PORTRAIT_TEXTURE {
                    let Some(group) = gpu.player_group.as_ref() else {
                        continue;
                    };
                    group
                } else {
                    // A retained widget may close between extracting its quad and publishing
                    // paint. Its released slot has no backing entry in the file texture atlas.
                    let Some(texture) = gpu.textures.get(d.texture) else {
                        continue;
                    };
                    if d.circle_rect.is_some() {
                        gpu.map_groups
                            .get(&d.texture)
                            .unwrap_or(&texture.group)
                    } else {
                        &texture.group
                    }
                };
                p.set_bind_group(0, group, &[]);
                p.draw(vertices, 0..1);
            }
        }
        {
            let mut p = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("WoW UI gamma decode"),
                color_attachments: &[Some(attachment(ctx.get_texture_view(self.target)))],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&gpu.output_pipelines[&self.format]);
            p.set_bind_group(0, gpu.output_group.as_ref().unwrap(), &[]);
            p.draw(0..3, 0..1);
        }
    }
    fn after_submit(&mut self) {
        let gpu = self.pass.gpu.as_mut().unwrap();
        gpu.uploaded_ramp = Some(self.display_gamma);
        gpu.uploaded_textures = gpu.textures.len();
        self.pass.font_uploads.clear();
        self.pass.submitted += 1;
    }
}
fn attachment(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            store: wgpu::StoreOp::Store,
        },
    }
}
fn texture_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
fn sample_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("WoW UI source image"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(view),
        }],
    })
}
impl Gpu {
    fn new(device: &wgpu::Device) -> Self {
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW UI texture layout"),
            entries: &[
                texture_entry(0, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sample_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW UI composite layout"),
            entries: &[texture_entry(0, false)],
        });
        let output_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW UI display layout"),
            entries: &[
                texture_entry(0, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let ramp_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("WoW UI gamma ramp"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("WoW screen coverage mask layout"),
            entries: &[
                texture_entry(0, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("WoW UI sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            ..Default::default()
        });
        let map_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("WoW minimap clamp linear mip-zero sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("WoW original UI quad"),
            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
        });
        Self {
            texture_layout,
            mask_layout,
            mask_group: None,
            sample_layout,
            output_layout,
            ramp_buffer,
            uploaded_ramp: None,
            sampler,
            map_sampler,
            map_groups: HashMap::new(),
            minimap: None,
            minimap_view: None,
            minimap_pipeline: None,
            textures: Vec::new(),
            uploaded_textures: 0,
            font_atlas: None,
            model_gpu: Vec::new(),
            external_model_groups: Vec::new(),
            retained_view_groups: HashMap::new(),
            premultiplied: HashMap::new(),
            character_group: None,
            inspect_group: None,
            service_groups: Default::default(),
            glue_group: None,
            movie_groups: HashMap::new(),
            target_group: None,
            player_group: None,
            portrait_groups: Vec::new(),
            vertices: None,
            vertex_capacity: 0,
            shader,
            pipelines: HashMap::new(),
            copy_pipelines: HashMap::new(),
            output_pipelines: HashMap::new(),
            source_group: None,
            output_group: None,
        }
    }
}
fn ui_pipeline(
    device: &wgpu::Device,
    gpu: &Gpu,
    blend: BlendMode,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    quad_pipeline(
        device,
        gpu,
        blend,
        format,
        if blend == BlendMode::AlphaKey {
            "fs_key"
        } else {
            "fs_quad"
        },
    )
}
fn map_group(device: &wgpu::Device, gpu: &Gpu, view: &wgpu::TextureView) -> wgpu::BindGroup {
    ui_view_group(device, &gpu.texture_layout, view, &gpu.map_sampler)
}

fn ui_view_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("WoW sampled UI view"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}
fn quad_pipeline(
    device: &wgpu::Device,
    gpu: &Gpu,
    blend: BlendMode,
    format: wgpu::TextureFormat,
    fragment: &str,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW UI quad layout"),
        bind_group_layouts: &[Some(&gpu.texture_layout), Some(&gpu.mask_layout)],
        immediate_size: 0,
    });
    let color = wgpu::BlendComponent {
        src_factor: if blend == BlendMode::Mod {
            wgpu::BlendFactor::Dst
        } else {
            wgpu::BlendFactor::One
        },
        dst_factor: match blend {
            BlendMode::Add => wgpu::BlendFactor::One,
            BlendMode::Mod => wgpu::BlendFactor::Zero,
            _ => wgpu::BlendFactor::OneMinusSrcAlpha,
        },
        operation: wgpu::BlendOperation::Add,
    };
    let blend_state = if fragment == "fs_minimap_tile" {
        None
    } else {
        Some(wgpu::BlendState {
            color,
            alpha: wgpu::BlendComponent::OVER,
        })
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor{label:Some("WoW UI painter-order quad"),layout:Some(&layout),
        vertex:wgpu::VertexState{module:&gpu.shader,entry_point:Some("vs_quad"),compilation_options:Default::default(),
            buffers:&[wgpu::VertexBufferLayout{array_stride:std::mem::size_of::<Vertex>() as u64,step_mode:wgpu::VertexStepMode::Vertex,
                attributes:&wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Float32x4,3=>Float32x2,4=>Float32x2,5=>Float32x4,6=>Float32]}]},
        primitive:Default::default(),depth_stencil:None,multisample:Default::default(),
        fragment:Some(wgpu::FragmentState{module:&gpu.shader,entry_point:Some(fragment),compilation_options:Default::default(),
            targets:&[Some(wgpu::ColorTargetState{format,blend:blend_state,write_mask:wgpu::ColorWrites::ALL})]}),
        multiview_mask:None,cache:None})
}
fn fullscreen_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    expression: &str,
    display_ramp: bool,
) -> wgpu::RenderPipeline {
    let (uniform, rgb) = if display_ramp {
        (
            "@group(0) @binding(1) var<uniform> ramp: vec4<f32>;",
            "var rgb = c.rgb; if (ramp.x != 1.0) { rgb = pow(rgb, vec3<f32>(ramp.x)); }",
        )
    } else {
        ("", "let rgb = c.rgb;")
    };
    let source = format!(
        "{}\n@group(0) @binding(0) var image: texture_2d<f32>;\n{uniform}\n@fragment fn fs_image(i:FullscreenOut)->@location(0) vec4<f32>{{ let p=clamp(vec2<i32>(i.position.xy),vec2<i32>(0),vec2<i32>(textureDimensions(image))-1); let c=textureLoad(image,p,0); {rgb} return vec4<f32>({expression},1.0);}}",
        include_str!("gamma.wgsl"),
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("WoW UI gamma transform"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("WoW UI gamma layout"),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("WoW UI gamma transform"),
        layout: Some(&layout),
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
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// Existing integration fixtures observe retained resources and replace only the
/// fragment oracle. Absent from normal player builds.
#[cfg(feature = "test-support")]
impl RenderData {
    pub fn audit_font_texture(&self) -> Option<wgpu::Texture> {
        Some(self.gpu.as_ref()?.font_atlas.as_ref()?._texture.clone())
    }
    pub fn audit_model_shader(&self) -> Option<wgpu::ShaderModule> {
        self.gpu
            .as_ref()?
            .model_gpu
            .first()
            .map(|model| model.audit_shader())
    }
    pub fn audit_replace_model_shader(&mut self, shader: &wgpu::ShaderModule) {
        if let Some(gpu) = &mut self.gpu {
            for model in &mut gpu.model_gpu {
                model.audit_replace_shader(shader);
            }
        }
    }
    pub fn audit_model_tile_texture(&self, index: usize) -> Option<wgpu::Texture> {
        self.gpu
            .as_ref()?
            .model_gpu
            .first()?
            .audit_tile_texture(index)
    }
    pub fn audit_model_tile_count(&self) -> usize {
        self.gpu.as_ref().map_or(0, |gpu| {
            gpu.model_gpu
                .iter()
                .map(|model| model.audit_tile_count())
                .sum()
        })
    }
}
