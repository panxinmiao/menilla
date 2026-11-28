//! Persistent source static GX buffers and one opaque-before-main draw node.
//! Every destructible allocation stays on this Feature, never the graph arena.
use super::{ItemState, Region, pool::Pool};
use crate::source_light_gpu::SourceLightBindings;
use anyhow::{Result, ensure};
use glam::{Mat4, Vec3};
use myth::{
    assets::AssetServer,
    renderer::{
        OpaqueDrawReplacementId,
        graph::core::{
            AssetTextureRead, AssetTextureVersionKey, ExecuteContext, GraphBlackboard, PassNode,
            PrepareContext, RenderGraph, TextureNodeId,
        },
    },
    resources::{SharedBufferSnapshot, TextureHandle, texture::TextureSampler},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const SHADER: &str = include_str!("../shaders/static_gx_backend.wgsl");

#[derive(Clone, Copy)]
pub struct GxView {
    pub clip_from_view: Mat4,
    /// Absolute source-render world to view, not the origin-rebased host matrix.
    pub view_from_world: Mat4,
    pub eye_absolute: Vec3,
    pub mip_bias: f32,
}
#[derive(Clone)]
pub struct FrameRegion {
    pub key: u64,
    pub region: Arc<Region>,
    /// Verdicts in region.draws order, or empty when the entire region is hidden.
    pub states: Vec<ItemState>,
}

/// Owned source inputs for one static GX view and its resident region set.
/// The renderer selects texture generations when publishing the matching view.
/// Cloning duplicates frame state and shares immutable bakes and light bytes.
#[derive(Clone)]
pub struct StaticGxFrame {
    frame: Frame,
    region_keys: HashSet<u64>,
}

impl StaticGxFrame {
    /// Capture after publishing source lights, before advancing the world.
    pub fn new(
        view: GxView,
        regions: Vec<FrameRegion>,
        lights: &SourceLightBindings,
    ) -> Result<Self> {
        ensure!(
            view.clip_from_view.is_finite()
                && view.view_from_world.is_finite()
                && view.eye_absolute.is_finite()
                && view.mip_bias.is_finite(),
            "invalid retained source view"
        );
        let mut region_keys = HashSet::new();
        let mut active_indices = Vec::new();
        let mut drawn_items = 0;
        let mut drawn_textures = Vec::new();
        let mut seen = HashSet::new();
        for (index, region) in regions.iter().enumerate() {
            ensure!(
                region_keys.insert(region.key)
                    && (region.states.is_empty()
                        || region.states.len() == region.region.draws.len()),
                "retained region identity/state mismatch"
            );
            let previous_count = drawn_items;
            for (state, draw) in region.states.iter().zip(&region.region.draws) {
                ensure!(
                    state.probe_slot < 8192,
                    "retained source probe slot outside table"
                );
                if state.drawn {
                    drawn_items += 1;
                    if let Some(handle) = draw.texture.filter(|handle| seen.insert(*handle)) {
                        drawn_textures.push(handle);
                    }
                }
            }
            if drawn_items != previous_count {
                active_indices.push(index);
            }
        }
        Ok(Self {
            frame: Frame {
                view,
                regions,
                active_indices,
                drawn_items,
                drawn_textures,
                frame_light: lights.frame.snapshot(),
                probe_light: lights.probes.snapshot(),
            },
            region_keys,
        })
    }
}

#[derive(Clone)]
struct Frame {
    view: GxView,
    regions: Vec<FrameRegion>,
    // Inactive regions still retain residency.
    active_indices: Vec<usize>,
    drawn_items: usize,
    drawn_textures: Vec<TextureHandle>,
    frame_light: SharedBufferSnapshot,
    probe_light: SharedBufferSnapshot,
}

impl Frame {
    /// Visible textures are required. Only explicit prewarm requests need the
    /// remaining textures in their selected regions.
    fn texture_demands<'a>(
        &'a self,
        drawing: bool,
        warm_indices: &'a [usize],
    ) -> impl Iterator<Item = (TextureHandle, bool)> + 'a {
        let drawn = if drawing {
            self.drawn_textures.as_slice()
        } else {
            &[]
        };
        let warm = warm_indices.iter().flat_map(move |&index| {
            self.regions[index]
                .region
                .draws
                .iter()
                .filter_map(|draw| draw.texture)
        });
        let mut seen = HashSet::new();
        drawn
            .iter()
            .map(|&handle| (handle, true))
            .chain(warm.map(|handle| (handle, false)))
            .filter(move |(handle, _)| warm_indices.is_empty() || seen.insert(*handle))
    }
}

#[derive(Clone, Copy)]
struct TextureImport {
    handle: TextureHandle,
    read: Option<AssetTextureRead>,
    sampler: Option<TextureSampler>,
    draw_required: bool,
    warm_pending: bool,
}

/// Explicit loading work only. A region is committed after submission, and a
/// region allowance does not bound the upload time of one large source region.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResidentPrewarmStatus {
    pub requested: bool,
    pub pending_regions: usize,
    pub pending_textures: usize,
    pub completed: bool,
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ViewUniform {
    clip_from_view: [[f32; 4]; 4],
    view_from_world: [[f32; 4]; 4],
    world_position: [f32; 4],
    params: [f32; 4],
}
#[derive(Default)]
pub struct StaticGxPass {
    frame: Option<Frame>,
    gpu: Option<Gpu>,
    // Attempt-local metadata is Feature-owned so the graph's no-Drop arena
    // cannot leak Vecs, Arcs, imported snapshots or GPU handles each frame.
    imports: Vec<TextureImport>,
    frames_submitted: u64,
    replacement_frames: u64,
    fallback_frames: u64,
    last_fallback: Option<&'static str>,
    last_runs: usize,
    last_items: usize,
    geometry_uploads: u64,
    texture_copies: u64,
    prewarm_requested: bool,
    prewarm_scene: Option<u32>,
    prewarm_budget: usize,
    prewarm_submitted: bool,
    prewarm_format: Option<wgpu::TextureFormat>,
    prewarm_unsupported_target: bool,
    prewarm_pending_textures: usize,
    warm_indices: Vec<usize>,
}
impl StaticGxPass {
    pub fn request_resident_prewarm(&mut self, region_budget: usize) {
        if !self.prewarm_requested {
            self.prewarm_scene = None;
        }
        self.prewarm_requested = true;
        self.prewarm_budget = region_budget.max(1);
        self.prewarm_submitted = false;
        self.prewarm_format = None;
        self.prewarm_unsupported_target = false;
        self.prewarm_pending_textures = 0;
        if let Some(gpu) = &mut self.gpu {
            for region in gpu.regions.values_mut() {
                region.prewarmed_format = None;
            }
        }
    }

    /// End the explicit demand without retiring ordinary GPU owners.
    pub fn cancel_resident_prewarm(&mut self) {
        self.prewarm_requested = false;
        self.prewarm_scene = None;
        self.prewarm_submitted = false;
        self.prewarm_pending_textures = 0;
        self.warm_indices.clear();
    }

    pub fn resident_prewarm_status(&self) -> ResidentPrewarmStatus {
        if !self.prewarm_requested {
            return ResidentPrewarmStatus::default();
        }
        let pending_regions = if self.prewarm_unsupported_target {
            0
        } else {
            self.frame.as_ref().map_or(0, |frame| {
                frame
                    .regions
                    .iter()
                    .filter(|input| !self.region_prewarmed(input))
                    .count()
            })
        };
        ResidentPrewarmStatus {
            requested: true,
            pending_regions,
            pending_textures: self.prewarm_pending_textures,
            completed: self.prewarm_submitted
                && pending_regions == 0
                && self.prewarm_pending_textures == 0,
        }
    }

    /// Bind a loading request to its first scene and retire it on scene change.
    pub fn prewarm_requested_for_scene(&mut self, scene: u32) -> bool {
        if self.prewarm_requested && *self.prewarm_scene.get_or_insert(scene) != scene {
            self.cancel_resident_prewarm();
        }
        self.prewarm_requested
    }

    fn region_prewarmed(&self, input: &FrameRegion) -> bool {
        self.gpu
            .as_ref()
            .and_then(|gpu| gpu.regions.get(&input.key))
            .is_some_and(|region| {
                Arc::ptr_eq(&region.source, &input.region)
                    && region.uploaded
                    && region.prewarmed_format.is_some()
                    && region.prewarmed_format == self.prewarm_format
            })
    }

    pub fn set_frame(
        &mut self,
        view: GxView,
        regions: Vec<FrameRegion>,
        lights: Arc<SourceLightBindings>,
    ) -> Result<()> {
        match StaticGxFrame::new(view, regions, &lights) {
            Ok(frame) => {
                self.install_frame(frame);
                Ok(())
            }
            Err(error) => {
                self.clear_frame();
                Err(error)
            }
        }
    }

    /// Discard the previous view when this scene cannot publish a current one.
    pub fn clear_frame(&mut self) {
        self.frame = None;
        self.prewarm_submitted = false;
    }

    /// Move this publication to another renderer without copying the region states.
    pub fn take_frame(&mut self) -> Option<StaticGxFrame> {
        let frame = self.frame.take()?;
        let region_keys = frame.regions.iter().map(|region| region.key).collect();
        Some(StaticGxFrame { frame, region_keys })
    }

    /// Install the packet on the renderer that owns this pass and its GPU cache.
    pub fn install_frame(&mut self, published: StaticGxFrame) {
        let StaticGxFrame { frame, region_keys } = published;
        if let Some(gpu) = &mut self.gpu {
            gpu.regions.retain(|key, _| region_keys.contains(key));
            // Source render.rs resets its shared arrays when all published
            // populations are empty. Tile retirement alone keeps slots until
            // that boundary; an empty publication must release them even if
            // no subsequent render node is wired for this frame.
            if region_keys.is_empty() {
                gpu.pool = Pool::default();
                gpu.current_regions.clear();
                gpu.prepared_region_keys.clear();
                gpu.warm_region_keys.clear();
                gpu.copies.clear();
            }
        }
        self.frame = Some(frame);
    }

    /// Wire only at BeforeOpaque. An unready/unsupported attempt never confirms
    /// its cohort, so ordinary source mesh draws remain responsible for pixels.
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        assets: &AssetServer,
        cohort: OpaqueDrawReplacementId,
    ) -> GraphBlackboard {
        self.wire_impl(graph, bb, Some(assets), Some(cohort))
    }

    /// Wire replacement from the attempt's selected albedo textures and
    /// samplers. Every drawn texture must already be a ready graph selection;
    /// an absent dependency leaves the cohort with ordinary source draws.
    pub fn wire_extracted<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        cohort: OpaqueDrawReplacementId,
    ) -> GraphBlackboard {
        self.wire_impl(graph, bb, None, Some(cohort))
    }

    /// A live resource demand with no fabricated opaque draw/replacement.
    pub fn wire_prewarm<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        assets: &AssetServer,
    ) -> GraphBlackboard {
        if !self.prewarm_requested || self.resident_prewarm_status().completed {
            return bb;
        }
        self.wire_impl(graph, bb, Some(assets), None)
    }

    fn wire_impl<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
        assets: Option<&AssetServer>,
        cohort: Option<OpaqueDrawReplacementId>,
    ) -> GraphBlackboard {
        let Some(frame) = &self.frame else {
            return bb;
        };
        let (Some(color), Some(depth)) = (bb.scene_color, bb.scene_depth) else {
            return bb;
        };
        let color_desc = graph.texture_desc(color);
        let depth_desc = graph.texture_desc(depth);
        let target_supported = color_desc.sample_count == 1
            && depth_desc.sample_count == 1
            && depth_desc.format == wgpu::TextureFormat::Depth32Float
            && matches!(
                color_desc.format,
                wgpu::TextureFormat::Rgba16Float | wgpu::TextureFormat::Rgba8Unorm
            );
        let prewarm = assets.is_some() && self.prewarm_requested;
        if !target_supported && !prewarm {
            return bb;
        }
        let cohort = cohort.filter(|_| target_supported);
        if assets.is_some() {
            self.prewarm_format = Some(color_desc.format);
            self.prewarm_unsupported_target = !target_supported;
        }
        self.warm_indices.clear();
        if prewarm && target_supported {
            self.warm_indices = frame
                .regions
                .iter()
                .enumerate()
                .filter(|(_, input)| !self.region_prewarmed(input))
                .take(self.prewarm_budget)
                .map(|(index, _)| index)
                .collect();
        }
        self.imports.clear();
        for (handle, draw_required) in frame.texture_demands(cohort.is_some(), &self.warm_indices) {
            let (read, sampler, warm_pending) = if let Some(assets) = assets {
                let read = graph.import_texture_asset("source static GX albedo", assets, handle);
                let sampler = read.and_then(|r| r.sampler_exact(assets));
                let warm_pending = (read.is_some() && sampler.is_none())
                    || (read.is_none()
                        && (assets.textures.is_loading(handle)
                            || assets
                                .textures
                                .get(handle)
                                .is_some_and(|texture| assets.images.is_loading(texture.image))));
                (read.filter(|_| sampler.is_some()), sampler, warm_pending)
            } else {
                graph
                    .import_selected_texture_asset("source static GX albedo", handle)
                    .map_or((None, None, false), |(read, sampler)| {
                        (Some(read), Some(sampler), false)
                    })
            };
            self.imports.push(TextureImport {
                handle,
                read,
                sampler,
                draw_required,
                warm_pending,
            });
        }
        let (out_color, out_depth) = graph.add_pass("Source retained static GX", |builder| {
            if cohort.is_some() {
                builder.read_texture(color);
                builder.read_texture(depth);
            }
            if prewarm {
                builder.mark_side_effect();
            }
            for import in &self.imports {
                if let Some(read) = import.read {
                    builder.read_texture(read.node());
                }
            }
            let (out_color, out_depth) = if cohort.is_some() {
                (
                    builder.mutate_texture(color, "Source retained opaque color"),
                    builder.mutate_texture(depth, "Source retained opaque depth"),
                )
            } else {
                (color, depth)
            };
            (
                Node {
                    pass: self,
                    color: out_color,
                    depth: out_depth,
                    color_format: color_desc.format,
                    cohort,
                    target_supported,
                    prewarm,
                    ready: false,
                    runs: 0,
                    items: 0,
                    copies_encoded: AtomicBool::new(false),
                    replacement_encoded: AtomicBool::new(false),
                },
                (out_color, out_depth),
            )
        });
        if cohort.is_none() {
            return bb;
        }
        GraphBlackboard {
            scene_color: Some(out_color),
            scene_depth: Some(out_depth),
            scene_hiz: None,
            ..bb
        }
    }
    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"regions":self.frame.as_ref().map_or(0,|f|f.regions.len()),
            "frame_active_regions":self.frame.as_ref().map_or(0,|f|f.active_indices.len()),
            "items":self.frame.as_ref().map_or(0,|f|f.regions.iter().map(|r|r.region.draws.len()).sum::<usize>()),
            "last_replaced_items":self.last_items,"last_draw_runs":self.last_runs,
            "frames_submitted":self.frames_submitted,"replacement_frames":self.replacement_frames,"fallback_frames":self.fallback_frames,
            "last_fallback":self.last_fallback,
            "geometry_uploads":self.geometry_uploads,"texture_layer_copies":self.texture_copies,
            "prewarm_requested":self.prewarm_requested,"prewarm_completed":self.resident_prewarm_status().completed,
            "prewarm_pending_regions":self.resident_prewarm_status().pending_regions,
            "prewarm_pending_textures":self.prewarm_pending_textures,"prewarm_unsupported_target":self.prewarm_unsupported_target,
            "pipeline_count":self.gpu.as_ref().map_or(0,|g|g.pipelines.len()),
            "texture_pool_classes":self.gpu.as_ref().map_or(0,|g|g.pool.classes.len()),
            "texture_pool_layers":self.gpu.as_ref().map_or(0,|g|g.pool.layer_count()),
            "texture_array_payload_bytes":self.gpu.as_ref().map_or(0,|g|g.pool.payload_bytes()),
            "sampler_anisotropy":self.gpu.as_ref().and_then(|g|g.sampler_policy.anisotropy_clamp),
            "sampler_mipmap_filter":self.gpu.as_ref().map(|g|format!("{:?}",g.sampler_policy.mipmap_filter)),
            "light_buffers":"same immutable source snapshots, pass-owned GPU mirror; no second light sample"})
    }
}

struct Node<'a> {
    pass: &'a mut StaticGxPass,
    color: TextureNodeId,
    depth: TextureNodeId,
    color_format: wgpu::TextureFormat,
    cohort: Option<OpaqueDrawReplacementId>,
    target_supported: bool,
    prewarm: bool,
    ready: bool,
    runs: usize,
    items: usize,
    copies_encoded: AtomicBool,
    replacement_encoded: AtomicBool,
}
impl<'a> PassNode<'a> for Node<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        let frame = self.pass.frame.as_ref().expect("wired source frame");
        if self.prewarm {
            self.pass.prewarm_pending_textures = 0;
        }
        if !self.target_supported || frame.regions.is_empty() {
            return;
        }
        let policy = uniform_sampler_policy(ctx, &self.pass.imports, self.cohort.is_some());
        let fallback_policy = ctx
            .sampler_registry
            .resolve_descriptor(&TextureSampler::default());
        let gpu = self
            .pass
            .gpu
            .get_or_insert_with(|| Gpu::new(ctx.device, frame, policy.unwrap_or(fallback_policy)));
        self.ready = gpu.prepare(
            ctx,
            frame,
            &self.pass.imports,
            self.color_format,
            policy.unwrap_or(fallback_policy),
            &self.pass.warm_indices,
            self.cohort.is_some(),
        );
        if self.prewarm {
            self.pass.prewarm_pending_textures = gpu.warm_pending_textures;
        }
        self.ready &= policy.is_some();
        self.runs = gpu
            .current_regions
            .iter()
            .map(|id| gpu.regions[id].runs.len())
            .sum();
        self.items = frame.drawn_items;
    }
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
        if !self.target_supported
            || self
                .pass
                .frame
                .as_ref()
                .is_none_or(|f| f.regions.is_empty())
        {
            self.copies_encoded.store(true, Ordering::Relaxed);
            return;
        }
        let gpu = self.pass.gpu.as_ref().expect("prepared source GPU state");
        // Copies land before the retained draw in the same encoder. A failed
        // source import was excluded in prepare and keeps the cohort ordinary.
        for copy in &gpu.copies {
            let source = ctx.get_texture(copy.node);
            let destination = &gpu.pool.classes[usize::from(copy.class)].texture;
            for mip in 0..copy.mips {
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: source,
                        mip_level: mip,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: destination,
                        mip_level: mip,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: u32::from(copy.layer),
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: (copy.width >> mip).max(1),
                        height: (copy.height >> mip).max(1),
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        self.copies_encoded.store(true, Ordering::Relaxed);
        let Some(cohort) = self.cohort else {
            return;
        };
        if !self.ready || self.runs == 0 || !ctx.can_encode_opaque_replacement(cohort) {
            return;
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Source retained opaque ranges"),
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
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, &gpu.view_group, &[]);
            for key in &gpu.current_regions {
                let region = &gpu.regions[key];
                pass.set_vertex_buffer(0, region.vertices.slice(..));
                pass.set_index_buffer(region.indices.slice(..), wgpu::IndexFormat::Uint32);
                for run in &region.runs {
                    pass.set_pipeline(
                        &gpu.pipelines[&(run.cutout, run.two_sided, self.color_format)],
                    );
                    pass.set_bind_group(1, &region.groups[&run.class], &[]);
                    pass.draw_indexed(run.indices.clone(), 0, 0..1);
                }
            }
        }
        self.replacement_encoded
            .store(ctx.confirm_opaque_replacement(cohort), Ordering::Relaxed);
    }
    fn after_submit(&mut self) {
        let frame = self.pass.frame.as_ref().expect("submitted source frame");
        if self.target_supported && !frame.regions.is_empty() {
            let gpu = self.pass.gpu.as_mut().expect("submitted source GPU state");
            let copied: Vec<_> = if self.copies_encoded.load(Ordering::Relaxed) {
                gpu.copies.iter().map(|c| c.key).collect()
            } else {
                Vec::new()
            };
            gpu.pool.submitted(&copied);
            self.pass.texture_copies += copied.len() as u64;
            for key in gpu.current_regions.iter().chain(&gpu.prepared_region_keys) {
                let r = gpu.regions.get_mut(key).expect("current region retained");
                self.pass.geometry_uploads += u64::from(!r.uploaded);
                r.uploaded = true;
                r.records_dirty = false;
            }
            for key in &gpu.warm_region_keys {
                gpu.regions
                    .get_mut(key)
                    .expect("prepared warm region retained")
                    .prewarmed_format = Some(self.color_format);
            }
            gpu.last_frame = Some(frame.frame_light.clone());
            gpu.last_probes = Some(frame.probe_light.clone());
        }
        if self.prewarm {
            self.pass.prewarm_submitted = true;
        }
        self.pass.frames_submitted += 1;
        if self.replacement_encoded.load(Ordering::Relaxed) {
            self.pass.last_fallback = None;
            self.pass.replacement_frames += 1;
            self.pass.last_items = self.items;
            self.pass.last_runs = self.runs;
        } else if self.cohort.is_some() {
            self.pass.last_fallback = Some(if !self.ready {
                "region textures or sampler unavailable"
            } else if self.runs == 0 {
                "no visible draw ranges"
            } else {
                "ordinary opaque or depth ownership unavailable"
            });
            self.pass.fallback_frames += 1;
            self.pass.last_items = 0;
            self.pass.last_runs = 0;
        }
    }
}

struct CopyRequest {
    key: AssetTextureVersionKey,
    node: TextureNodeId,
    class: u16,
    layer: u16,
    width: u32,
    height: u32,
    mips: u32,
}
struct Run {
    class: u16,
    cutout: bool,
    two_sided: bool,
    selection: Option<u16>,
    indices: Range<u32>,
}
struct GpuRegion {
    source: Arc<Region>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    cell: wgpu::Buffer,
    table: wgpu::Buffer,
    groups: HashMap<u16, wgpu::BindGroup>,
    runs: Vec<Run>,
    /// Visible texture class per source draw. A hidden draw has no range.
    draw_classes: Vec<Option<u16>>,
    records: Vec<[u32; 4]>,
    /// The current CPU table still needs to reach a successful submission.
    records_dirty: bool,
    #[cfg(test)]
    run_rebuilds: usize,
    uploaded: bool,
    prewarmed_format: Option<wgpu::TextureFormat>,
}
struct Gpu {
    view_layout: wgpu::BindGroupLayout,
    cell_layout: wgpu::BindGroupLayout,
    view_buffer: wgpu::Buffer,
    frame_buffer: wgpu::Buffer,
    probe_buffer: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    last_frame: Option<SharedBufferSnapshot>,
    last_probes: Option<SharedBufferSnapshot>,
    frame_size: usize,
    probe_size: usize,
    repeat: wgpu::Sampler,
    clamp: wgpu::Sampler,
    sampler_policy: TextureSampler,
    shaders: [wgpu::ShaderModule; 2],
    pipelines: HashMap<(bool, bool, wgpu::TextureFormat), wgpu::RenderPipeline>,
    regions: HashMap<u64, GpuRegion>,
    current_regions: Vec<u64>,
    prepared_region_keys: Vec<u64>,
    warm_region_keys: Vec<u64>,
    warm_pending_textures: usize,
    pool: Pool,
    copies: Vec<CopyRequest>,
}

fn buffer(
    device: &wgpu::Device,
    size: usize,
    usage: wgpu::BufferUsages,
    label: &str,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16) as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn buffer_entry(binding: u32, uniform: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: if uniform {
                wgpu::BufferBindingType::Uniform
            } else {
                wgpu::BufferBindingType::Storage { read_only: true }
            },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

// The source packed vertex word handles U/V repeat independently. Keep that
// source mechanism, but copy every other sampler decision from the exact
// imported Texture snapshot and the renderer's current sampler policy. A cell
// lane with mixed filtering policies stays ordinary until it has separate
// sampler groups rather than silently changing one texture's footprint.
fn uniform_sampler_policy(
    ctx: &PrepareContext<'_>,
    imports: &[TextureImport],
    draw_only: bool,
) -> Option<TextureSampler> {
    let mut policy = None;
    for import in imports
        .iter()
        .filter(|import| !draw_only || import.draw_required)
    {
        import.read?;
        let mut authored = import.sampler?;
        if !matches!(
            authored.address_mode_u,
            wgpu::AddressMode::Repeat | wgpu::AddressMode::ClampToEdge
        ) || !matches!(
            authored.address_mode_v,
            wgpu::AddressMode::Repeat | wgpu::AddressMode::ClampToEdge
        ) || authored.compare.is_some()
            || authored.border_color.is_some()
        {
            return None;
        }
        authored.address_mode_u = wgpu::AddressMode::Repeat;
        authored.address_mode_v = wgpu::AddressMode::Repeat;
        authored.address_mode_w = wgpu::AddressMode::Repeat;
        let resolved = ctx.sampler_registry.resolve_descriptor(&authored);
        if policy.is_some_and(|p| p != resolved) {
            return None;
        }
        policy = Some(resolved);
    }
    Some(policy.unwrap_or_else(|| {
        ctx.sampler_registry
            .resolve_descriptor(&TextureSampler::default())
    }))
}

fn make_samplers(device: &wgpu::Device, policy: TextureSampler) -> [wgpu::Sampler; 2] {
    [wgpu::AddressMode::Repeat, wgpu::AddressMode::ClampToEdge].map(|address_mode| {
        device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Source GX exact filtering sampler"),
            address_mode_u: address_mode,
            address_mode_v: address_mode,
            address_mode_w: address_mode,
            mag_filter: policy.mag_filter,
            min_filter: policy.min_filter,
            mipmap_filter: policy.mipmap_filter,
            lod_min_clamp: policy.lod_min_clamp,
            lod_max_clamp: policy.lod_max_clamp,
            compare: policy.compare,
            anisotropy_clamp: policy
                .anisotropy_clamp
                .expect("renderer-resolved source sampler"),
            border_color: policy.border_color,
        })
    })
}

impl Gpu {
    fn new(device: &wgpu::Device, frame: &Frame, sampler_policy: TextureSampler) -> Self {
        let view_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Source GX view/light layout"),
            entries: &[
                buffer_entry(0, true),
                buffer_entry(1, false),
                buffer_entry(2, false),
            ],
        });
        let cell_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Source GX cell layout"),
            entries: &[
                buffer_entry(0, true),
                buffer_entry(1, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let view_buffer = buffer(
            device,
            size_of::<ViewUniform>(),
            wgpu::BufferUsages::UNIFORM,
            "source GX camera",
        );
        let frame_buffer = buffer(
            device,
            frame.frame_light.bytes().len(),
            wgpu::BufferUsages::STORAGE,
            "source GX frame light mirror",
        );
        let probe_buffer = buffer(
            device,
            frame.probe_light.bytes().len(),
            wgpu::BufferUsages::STORAGE,
            "source GX probe mirror",
        );
        let view_group = make_view_group(
            device,
            &view_layout,
            &view_buffer,
            &frame_buffer,
            &probe_buffer,
        );
        let [repeat, clamp] = make_samplers(device, sampler_policy);
        let shaders = [false, true].map(|cutout| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("fixed631 source static GX"),
                source: wgpu::ShaderSource::Wgsl(
                    SHADER
                        .replace("__GX_CUTOUT__", if cutout { "true" } else { "false" })
                        .into(),
                ),
            })
        });
        Self {
            view_layout,
            cell_layout,
            view_buffer,
            frame_buffer,
            probe_buffer,
            view_group,
            last_frame: None,
            last_probes: None,
            frame_size: frame.frame_light.bytes().len(),
            probe_size: frame.probe_light.bytes().len(),
            repeat,
            clamp,
            sampler_policy,
            shaders,
            pipelines: HashMap::new(),
            regions: HashMap::new(),
            current_regions: Vec::new(),
            prepared_region_keys: Vec::new(),
            warm_region_keys: Vec::new(),
            warm_pending_textures: 0,
            pool: Pool::default(),
            copies: Vec::new(),
        }
    }
    fn prepare(
        &mut self,
        ctx: &mut PrepareContext<'_>,
        frame: &Frame,
        imports: &[TextureImport],
        color_format: wgpu::TextureFormat,
        sampler_policy: TextureSampler,
        warm_indices: &[usize],
        draw_enabled: bool,
    ) -> bool {
        if self.sampler_policy != sampler_policy {
            [self.repeat, self.clamp] = make_samplers(ctx.device, sampler_policy);
            self.sampler_policy = sampler_policy;
            for region in self.regions.values_mut() {
                region.groups.clear();
            }
        }
        let mut rebuilt = false;
        if self.frame_size != frame.frame_light.bytes().len() {
            self.frame_size = frame.frame_light.bytes().len();
            self.frame_buffer = buffer(
                ctx.device,
                self.frame_size,
                wgpu::BufferUsages::STORAGE,
                "source GX resized frame light",
            );
            self.last_frame = None;
            rebuilt = true;
        }
        if self.probe_size != frame.probe_light.bytes().len() {
            self.probe_size = frame.probe_light.bytes().len();
            self.probe_buffer = buffer(
                ctx.device,
                self.probe_size,
                wgpu::BufferUsages::STORAGE,
                "source GX resized probes",
            );
            self.last_probes = None;
            rebuilt = true;
        }
        if rebuilt {
            self.view_group = make_view_group(
                ctx.device,
                &self.view_layout,
                &self.view_buffer,
                &self.frame_buffer,
                &self.probe_buffer,
            );
        }
        let view = ViewUniform {
            clip_from_view: frame.view.clip_from_view.to_cols_array_2d(),
            view_from_world: frame.view.view_from_world.to_cols_array_2d(),
            world_position: frame.view.eye_absolute.extend(0.).to_array(),
            params: [frame.view.mip_bias, 0., 0., 0.],
        };
        ctx.queue_writes
            .write_unmanaged_buffer(&self.view_buffer, 0, bytemuck::bytes_of(&view));
        if !self
            .last_frame
            .as_ref()
            .is_some_and(|s| s.same_snapshot(&frame.frame_light))
        {
            ctx.queue_writes.write_unmanaged_buffer(
                &self.frame_buffer,
                0,
                frame.frame_light.bytes(),
            );
        }
        if !self
            .last_probes
            .as_ref()
            .is_some_and(|s| s.same_snapshot(&frame.probe_light))
        {
            ctx.queue_writes.write_unmanaged_buffer(
                &self.probe_buffer,
                0,
                frame.probe_light.bytes(),
            );
        }
        let white = self.pool.white(ctx);
        self.copies.clear();
        let mut queued_copies = HashSet::new();
        let mut texture_slots = HashMap::new();
        let mut ready = true;
        let mut unavailable_textures = HashSet::new();
        for import in imports {
            let handle = import.handle;
            let Some(read) = import.read else {
                ready &= !import.draw_required;
                // Known loading/epoch drift retries. Failed, removed or
                // unsupported sources retain ordinary fallback; they cannot
                // keep an explicit loading cover alive indefinitely.
                if import.warm_pending {
                    unavailable_textures.insert(handle);
                }
                continue;
            };
            if read.view_dimension() != wgpu::TextureViewDimension::D2 {
                ready &= !import.draw_required;
                continue;
            }
            // A copied array layer does not validate this graph attempt's
            // captured asset snapshot. Drift/removal must close warm draws too.
            if ctx
                .views
                .try_get_tracked_texture_view(read.node())
                .is_none()
            {
                ready &= !import.draw_required;
                unavailable_textures.insert(handle);
                continue;
            }
            let desc = read.desc();
            let Some(slot) =
                self.pool
                    .assign(ctx.device, read.version_key(), &desc, read.mip_count())
            else {
                // An unsupported GX transport stays ordinary. It is not an
                // outstanding loading upload that can become ready by retrying.
                ready &= !import.draw_required;
                continue;
            };
            if !slot.copied {
                if queued_copies.insert(read.version_key()) {
                    self.copies.push(CopyRequest {
                        key: read.version_key(),
                        node: read.node(),
                        class: slot.class,
                        layer: slot.layer,
                        width: desc.size.width,
                        height: desc.size.height,
                        mips: read.mip_count(),
                    });
                }
            }
            texture_slots.insert(handle, (slot.class, slot.layer));
        }
        self.current_regions.clear();
        self.prepared_region_keys.clear();
        self.warm_region_keys.clear();
        let warm_textures: HashSet<_> = warm_indices
            .iter()
            .flat_map(|&index| &frame.regions[index].region.draws)
            .filter_map(|draw| draw.texture)
            .collect();
        self.warm_pending_textures = warm_textures.intersection(&unavailable_textures).count();
        let drawn = frame
            .active_indices
            .iter()
            .copied()
            .filter(|_| draw_enabled)
            .map(|index| (index, true));
        let warm_only = warm_indices
            .iter()
            .copied()
            .filter(|index| !draw_enabled || frame.active_indices.binary_search(index).is_err())
            .map(|index| (index, false));
        for (index, drawing) in drawn.chain(warm_only) {
            let input = &frame.regions[index];
            if self
                .regions
                .get(&input.key)
                .is_none_or(|r| !Arc::ptr_eq(&r.source, &input.region))
            {
                self.regions
                    .insert(input.key, GpuRegion::new(ctx.device, input.region.clone()));
            }
            let region = self.regions.get_mut(&input.key).unwrap();
            if drawing {
                self.current_regions.push(input.key);
            } else {
                self.prepared_region_keys.push(input.key);
            }
            let warming = warm_indices.binary_search(&index).is_ok();
            if warming
                && input
                    .region
                    .draws
                    .iter()
                    .filter_map(|draw| draw.texture)
                    .all(|handle| !unavailable_textures.contains(&handle))
            {
                self.warm_region_keys.push(input.key);
            }
            if !region.uploaded {
                ctx.queue_writes.write_unmanaged_buffer(
                    &region.vertices,
                    0,
                    bytemuck::cast_slice(&input.region.vertices),
                );
                ctx.queue_writes.write_unmanaged_buffer(
                    &region.indices,
                    0,
                    bytemuck::cast_slice(&input.region.indices),
                );
                ctx.queue_writes.write_unmanaged_buffer(
                    &region.cell,
                    0,
                    bytemuck::cast_slice(&input.region.origin.extend(0.).to_array()),
                );
            }
            let mut runs_changed = false;
            for (index, draw) in input.region.draws.iter().enumerate() {
                // An explicitly prewarmed region may have no visible source leaves.
                let state = input.states.get(index).copied().unwrap_or_default();
                let slot = match draw.texture {
                    Some(handle) => texture_slots.get(&handle).copied(),
                    None => Some((white, 0)),
                };
                let (class, layer) = slot.unwrap_or((white, 0));
                if slot.is_none() {
                    ready &= !state.drawn;
                }
                let record = &mut region.records[index];
                let flags = state.record_flags();
                if record[0] != u32::from(layer) || record[3] != flags {
                    record[0] = u32::from(layer);
                    record[3] = flags;
                    region.records_dirty = true;
                }
                let draw_class = state.drawn.then_some(class);
                if region.draw_classes[index] != draw_class {
                    region.draw_classes[index] = draw_class;
                    runs_changed = true;
                }
                if warming || state.drawn {
                    region.groups.entry(class).or_insert_with(|| {
                        make_cell_group(
                            ctx.device,
                            &self.cell_layout,
                            &region.cell,
                            &region.table,
                            &self.pool.classes[usize::from(class)].view,
                            &self.repeat,
                            &self.clamp,
                        )
                    });
                }
            }
            if runs_changed {
                region.rebuild_runs();
            }
            if region.records_dirty {
                ctx.queue_writes.write_unmanaged_buffer(
                    &region.table,
                    0,
                    bytemuck::cast_slice(&region.records),
                );
            }
            for run in &region.runs {
                self.pipelines
                    .entry((run.cutout, run.two_sided, color_format))
                    .or_insert_with(|| {
                        pipeline(
                            ctx.device,
                            &self.view_layout,
                            &self.cell_layout,
                            &self.shaders[usize::from(run.cutout)],
                            run.two_sided,
                            color_format,
                        )
                    });
            }
            if warming {
                // Resource variants are requested from the immutable source
                // descriptors, without adding hidden items to draw runs.
                for draw in &input.region.draws {
                    self.pipelines
                        .entry((draw.cutout, draw.two_sided, color_format))
                        .or_insert_with(|| {
                            pipeline(
                                ctx.device,
                                &self.view_layout,
                                &self.cell_layout,
                                &self.shaders[usize::from(draw.cutout)],
                                draw.two_sided,
                                color_format,
                            )
                        });
                }
            }
        }
        ready
    }
}
impl GpuRegion {
    fn new(device: &wgpu::Device, source: Arc<Region>) -> Self {
        Self {
            vertices: buffer(
                device,
                source.vertices.len() * size_of::<super::Vertex>(),
                wgpu::BufferUsages::VERTEX,
                "retained GX vertices",
            ),
            indices: buffer(
                device,
                source.indices.len() * 4,
                wgpu::BufferUsages::INDEX,
                "retained GX indices",
            ),
            cell: buffer(
                device,
                16,
                wgpu::BufferUsages::UNIFORM,
                "retained GX recentring",
            ),
            table: buffer(
                device,
                source.draws.len() * 16,
                wgpu::BufferUsages::STORAGE,
                "retained GX item records",
            ),
            records: source
                .draws
                .iter()
                .map(|draw| {
                    let [r, g, b] = draw.sidn;
                    [0, u32::from(draw.order), u32::from_le_bytes([r, g, b, 0]), 0]
                })
                .collect(),
            draw_classes: vec![None; source.draws.len()],
            records_dirty: true,
            source,
            groups: HashMap::new(),
            runs: Vec::new(),
            #[cfg(test)]
            run_rebuilds: 0,
            uploaded: false,
            prewarmed_format: None,
        }
    }

    fn rebuild_runs(&mut self) {
        #[cfg(test)]
        {
            self.run_rebuilds += 1;
        }
        self.runs.clear();
        for (draw, &class) in self.source.draws.iter().zip(&self.draw_classes) {
            let Some(class) = class else { continue };
            let merge = self.runs.last_mut().filter(|r| {
                r.class == class
                    && r.cutout == draw.cutout
                    && r.two_sided == draw.two_sided
                    && r.selection == draw.selection
                    && r.indices.end == draw.index_range.start
            });
            if let Some(run) = merge {
                run.indices.end = draw.index_range.end;
            } else {
                self.runs.push(Run {
                    class,
                    cutout: draw.cutout,
                    two_sided: draw.two_sided,
                    selection: draw.selection,
                    indices: draw.index_range.clone(),
                });
            }
        }
    }
}
fn make_view_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::Buffer,
    frame: &wgpu::Buffer,
    probes: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("source GX view and source light snapshots"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: frame.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: probes.as_entire_binding(),
            },
        ],
    })
}
fn make_cell_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    cell: &wgpu::Buffer,
    records: &wgpu::Buffer,
    array: &wgpu::TextureView,
    repeat: &wgpu::Sampler,
    clamp: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("source GX region and pooled albedo"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: cell.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: records.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(array),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(repeat),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(clamp),
            },
        ],
    })
}
fn pipeline(
    device: &wgpu::Device,
    view: &wgpu::BindGroupLayout,
    cell: &wgpu::BindGroupLayout,
    shader: &wgpu::ShaderModule,
    two_sided: bool,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("source static GX pipeline"),
        bind_group_layouts: &[Some(view), Some(cell)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {label:Some("source static GX opaque/cutout"),layout:Some(&layout),
        vertex:wgpu::VertexState {module:shader,entry_point:Some("vertex"),compilation_options:Default::default(),buffers:&[wgpu::VertexBufferLayout {array_stride:size_of::<super::Vertex>() as u64,step_mode:wgpu::VertexStepMode::Vertex,attributes:&wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x2,3=>Uint32,4=>Float32x3,5=>Float32x4]}]},
        primitive:wgpu::PrimitiveState {cull_mode:if two_sided {None}else{Some(wgpu::Face::Back)},..Default::default()},
        depth_stencil:Some(wgpu::DepthStencilState {format:wgpu::TextureFormat::Depth32Float,depth_write_enabled:Some(true),depth_compare:Some(wgpu::CompareFunction::GreaterEqual),stencil:Default::default(),bias:Default::default()}),
        multisample:Default::default(),fragment:Some(wgpu::FragmentState {module:shader,entry_point:Some("fragment"),compilation_options:Default::default(),targets:&[Some(wgpu::ColorTargetState {format,blend:None,write_mask:wgpu::ColorWrites::ALL})]}),multiview_mask:None,cache:None,
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "prewarm_tests.rs"]
mod prewarm_tests;
