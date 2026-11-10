//! Persistent source static GX buffers and one opaque-before-main draw node.
//! Every destructible allocation stays on this Feature, never the graph arena.
use super::{pool::Pool, ItemState, Region, RECORD_FOG_BIT};
use crate::source_light_gpu::SourceLightBindings;
use anyhow::{ensure, Result};
use glam::{Mat4, Vec3};
use myth::{
    assets::AssetServer,
    renderer::{
        graph::core::{
            AssetTextureRead, AssetTextureVersionKey, ExecuteContext, GraphBlackboard, PassNode,
            PrepareContext, RenderGraph, TextureNodeId,
        },
        OpaqueDrawReplacementId,
    },
    resources::{texture::TextureSampler, SharedBufferSnapshot, TextureHandle},
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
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
pub struct FrameRegion {
    pub key: u64,
    pub region: Arc<Region>,
    /// Exact source verdicts, in region.draws order, including hidden items.
    pub states: Vec<ItemState>,
}
struct Frame {
    view: GxView,
    regions: Vec<FrameRegion>,
    // Feature-owned frame data; inactive regions still retain residency.
    active_indices: Vec<usize>,
    frame_light: SharedBufferSnapshot,
    probe_light: SharedBufferSnapshot,
}
#[derive(Clone, Copy)]
struct TextureImport {
    handle: TextureHandle,
    read: Option<AssetTextureRead>,
    sampler: Option<TextureSampler>,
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
    last_runs: usize,
    last_items: usize,
    geometry_uploads: u64,
    texture_copies: u64,
}
impl StaticGxPass {
    pub fn set_frame(
        &mut self,
        view: GxView,
        regions: Vec<FrameRegion>,
        lights: Arc<SourceLightBindings>,
    ) -> Result<()> {
        ensure!(
            view.clip_from_view.is_finite()
                && view.view_from_world.is_finite()
                && view.eye_absolute.is_finite()
                && view.mip_bias.is_finite(),
            "invalid retained source view"
        );
        let mut keys = HashSet::new();
        let mut active_indices = Vec::new();
        for (index, r) in regions.iter().enumerate() {
            ensure!(
                keys.insert(r.key) && r.states.len() == r.region.draws.len(),
                "retained region identity/state mismatch"
            );
            let mut active = false;
            ensure!(
                r.states.iter().all(|s| {
                    active |= s.drawn;
                    s.probe_slot < 8192
                }),
                "retained source probe slot outside table"
            );
            if active {
                active_indices.push(index);
            }
        }
        if let Some(gpu) = &mut self.gpu {
            gpu.regions.retain(|key, _| keys.contains(key));
            // Source render.rs resets its shared arrays when all published
            // populations are empty. Tile retirement alone keeps slots until
            // that boundary; an empty publication must release them even if
            // no subsequent render node is wired for this frame.
            if keys.is_empty() {
                gpu.pool = Pool::default();
                gpu.current_regions.clear();
                gpu.copies.clear();
            }
        }
        self.frame = Some(Frame {
            view,
            regions,
            active_indices,
            frame_light: lights.frame.snapshot(),
            probe_light: lights.probes.snapshot(),
        });
        Ok(())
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
        let Some(frame) = &self.frame else {
            return bb;
        };
        let (Some(color), Some(depth)) = (bb.scene_color, bb.scene_depth) else {
            return bb;
        };
        let color_desc = graph.texture_desc(color);
        let depth_desc = graph.texture_desc(depth);
        if color_desc.sample_count != 1
            || depth_desc.sample_count != 1
            || depth_desc.format != wgpu::TextureFormat::Depth32Float
            || !matches!(
                color_desc.format,
                wgpu::TextureFormat::Rgba16Float | wgpu::TextureFormat::Rgba8Unorm
            )
        {
            return bb;
        }
        self.imports.clear();
        let mut seen = HashSet::new();
        for &index in &frame.active_indices {
            let region = &frame.regions[index];
            for draw in &region.region.draws {
                if let Some(handle) = draw.texture.filter(|h| seen.insert(*h)) {
                    let read =
                        graph.import_texture_asset("source static GX albedo", assets, handle);
                    let sampler = read.and_then(|r| r.sampler_exact(assets));
                    self.imports.push(TextureImport {
                        handle,
                        read: read.filter(|_| sampler.is_some()),
                        sampler,
                    });
                }
            }
        }
        let (out_color, out_depth) = graph.add_pass("Source retained static GX", |builder| {
            builder.read_texture(color);
            builder.read_texture(depth);
            for import in &self.imports {
                if let Some(read) = import.read {
                    builder.read_texture(read.node());
                }
            }
            let out_color = builder.mutate_texture(color, "Source retained opaque color");
            let out_depth = builder.mutate_texture(depth, "Source retained opaque depth");
            (
                Node {
                    pass: self,
                    color: out_color,
                    depth: out_depth,
                    color_format: color_desc.format,
                    cohort,
                    ready: false,
                    runs: 0,
                    items: 0,
                    copies_encoded: AtomicBool::new(false),
                    replacement_encoded: AtomicBool::new(false),
                },
                (out_color, out_depth),
            )
        });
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
            "geometry_uploads":self.geometry_uploads,"texture_layer_copies":self.texture_copies,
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
    cohort: OpaqueDrawReplacementId,
    ready: bool,
    runs: usize,
    items: usize,
    copies_encoded: AtomicBool,
    replacement_encoded: AtomicBool,
}
impl<'a> PassNode<'a> for Node<'a> {
    fn prepare(&mut self, ctx: &mut PrepareContext<'a>) {
        let frame = self.pass.frame.as_ref().expect("wired source frame");
        let policy = uniform_sampler_policy(ctx, &self.pass.imports);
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
        ) && policy.is_some();
        self.runs = gpu
            .current_regions
            .iter()
            .map(|id| gpu.regions[id].runs.len())
            .sum();
        self.items = frame
            .active_indices
            .iter()
            .flat_map(|&index| &frame.regions[index].states)
            .filter(|s| s.drawn)
            .count();
    }
    fn execute(&self, ctx: &ExecuteContext, encoder: &mut wgpu::CommandEncoder) {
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
        if !self.ready || self.runs == 0 || !ctx.can_encode_opaque_replacement(self.cohort) {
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
        self.replacement_encoded.store(
            ctx.confirm_opaque_replacement(self.cohort),
            Ordering::Relaxed,
        );
    }
    fn after_submit(&mut self) {
        let frame = self.pass.frame.as_ref().expect("submitted source frame");
        let gpu = self.pass.gpu.as_mut().expect("submitted source GPU state");
        let copied: Vec<_> = if self.copies_encoded.load(Ordering::Relaxed) {
            gpu.copies.iter().map(|c| c.key).collect()
        } else {
            Vec::new()
        };
        gpu.pool.submitted(&copied);
        self.pass.texture_copies += copied.len() as u64;
        for key in &gpu.current_regions {
            let r = gpu.regions.get_mut(key).expect("current region retained");
            self.pass.geometry_uploads += u64::from(!r.uploaded);
            r.uploaded = true;
            r.records.clone_from(&r.pending_records);
        }
        gpu.last_frame = Some(frame.frame_light.clone());
        gpu.last_probes = Some(frame.probe_light.clone());
        self.pass.frames_submitted += 1;
        if self.replacement_encoded.load(Ordering::Relaxed) {
            self.pass.replacement_frames += 1;
            self.pass.last_items = self.items;
            self.pass.last_runs = self.runs;
        } else {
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
    records: Vec<[u32; 4]>,
    pending_records: Vec<[u32; 4]>,
    uploaded: bool,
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
) -> Option<TextureSampler> {
    let mut policy = None;
    for import in imports {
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
        for import in imports {
            let handle = import.handle;
            let Some(read) = import.read else {
                ready = false;
                continue;
            };
            if read.view_dimension() != wgpu::TextureViewDimension::D2 {
                ready = false;
                continue;
            }
            // A copied array layer does not validate this graph attempt's
            // captured asset snapshot. Drift/removal must close warm draws too.
            if ctx
                .views
                .try_get_tracked_texture_view(read.node())
                .is_none()
            {
                ready = false;
                continue;
            }
            let desc = read.desc();
            let Some(slot) =
                self.pool
                    .assign(ctx.device, read.version_key(), &desc, read.mip_count())
            else {
                ready = false;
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
        for &index in &frame.active_indices {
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
            self.current_regions.push(input.key);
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
            region.pending_records.clear();
            region.runs.clear();
            for (draw, state) in input.region.draws.iter().zip(&input.states) {
                let slot = match draw.texture {
                    Some(handle) => texture_slots.get(&handle).copied(),
                    None => Some((white, 0)),
                };
                let (class, layer) = slot.unwrap_or((white, 0));
                if slot.is_none() {
                    ready = false;
                }
                let sidn = u32::from(draw.sidn[0])
                    | (u32::from(draw.sidn[1]) << 8)
                    | (u32::from(draw.sidn[2]) << 16);
                region.pending_records.push([
                    u32::from(layer),
                    u32::from(draw.order),
                    sidn,
                    u32::from(!state.drawn)
                        | (u32::from(state.probe_slot) << 1)
                        | u32::from(state.interior_fog) * RECORD_FOG_BIT,
                ]);
                if !state.drawn {
                    continue;
                }
                let merge = region.runs.last_mut().filter(|r| {
                    r.class == class
                        && r.cutout == draw.cutout
                        && r.two_sided == draw.two_sided
                        && r.selection == draw.selection
                        && r.indices.end == draw.index_range.start
                });
                if let Some(run) = merge {
                    run.indices.end = draw.index_range.end;
                } else {
                    region.runs.push(Run {
                        class,
                        cutout: draw.cutout,
                        two_sided: draw.two_sided,
                        selection: draw.selection,
                        indices: draw.index_range.clone(),
                    });
                }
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
            if region.records != region.pending_records {
                ctx.queue_writes.write_unmanaged_buffer(
                    &region.table,
                    0,
                    bytemuck::cast_slice(&region.pending_records),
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
            source,
            groups: HashMap::new(),
            runs: Vec::new(),
            records: Vec::new(),
            pending_records: Vec::new(),
            uploaded: false,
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
