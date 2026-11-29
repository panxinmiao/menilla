//! Pinned benilla liquid/surface.rs + liquid.wgsl, with Myth resource/scene bindings.
//! Source 7a403d0506fc4958f9aedb1f358d8032e3720240; Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    environment::liquid_assets::LiquidAssets,
    source_light_gpu::SourceLightBindings,
    source_wmo_portal::{
        visibility::{PieceLane, VisibilityFrame},
        Aabb, CameraVerdict, PlacementId, PreparedEnvironment,
    },
};
use crate::{environment_data::RegionEnvironment, terrain_data::TerrainArray};
use anyhow::{ensure, Result};
use benilla_formats::{LiquidKind, LiquidMesh};
use glam::{Affine3A, Mat4, Quat, Vec3, Vec4};
use myth::{
    assets::{AssetServer, AssetStorage},
    prelude::{NodeHandle, Scene},
    resources::{
        material::{
            AlphaMode, MaterialPipelineOverrides, MaterialPublicationGate, MaterialSettings,
            SharedStorageMaterialSources, Side,
        },
        myth_material,
        texture::TextureSource,
        Attribute, BufferRef, ColorSpace, Geometry, GeometryHandle, Image, ImageDimension,
        ImageHandle, Material, MaterialHandle, MaterialTrait, Mesh, PixelFormat,
        RenderableMaterialTrait, ResourceBuilder, ShaderDefines, SharedBuffer, Texture, TextureHandle,
        WgslStructName,
    },
};
use std::{
    any::Any,
    collections::HashMap,
    ops::Deref,
    sync::{Arc, Weak},
};

pub const LIQUID_SHADER: &str = include_str!("shaders/liquid_source_backend.wgsl");
#[myth_material(shader = "wow/liquid_source", shader_template_src = LIQUID_SHADER,
    depth_shader_template_src = LIQUID_SHADER, crate_path = "myth::resources")]
pub struct LiquidUniforms {
    #[uniform]
    pub kind: Vec4,
    #[uniform]
    pub path: Vec4,
    #[uniform]
    pub anim: Vec4,
    /// x=explicit material time, y=current room fog bit, z=enabled, w=view mip bias.
    #[uniform]
    pub runtime: Vec4,
    #[uniform]
    pub use_world_clock: u32,
}

#[derive(Debug)]
struct LiquidClock {
    buffer: SharedBuffer,
}

impl Default for LiquidClock {
    fn default() -> Self {
        Self {
            buffer: SharedBuffer::new(Arc::new(vec![0.0_f32]), Some("world liquid time")),
        }
    }
}

impl LiquidClock {
    fn seconds(&self) -> f32 {
        bytemuck::pod_read_unaligned(self.buffer.snapshot().bytes())
    }
    fn publish(&self, seconds: f32) {
        if self.seconds() != seconds {
            self.buffer.publish(Arc::new(vec![seconds]));
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourceLiquidMaterial {
    base: LiquidUniforms,
    frames: TextureHandle,
    lights: Arc<SourceLightBindings>,
    clock: Arc<LiquidClock>,
}
impl Deref for SourceLiquidMaterial {
    type Target = LiquidUniforms;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl SourceLiquidMaterial {
    pub fn new(
        frames: TextureHandle,
        count: u32,
        kind: LiquidKind,
        path: u32,
        scroll: bool,
        lights: Arc<SourceLightBindings>,
    ) -> Self {
        Self::for_world(frames, count, kind, path, scroll, lights, Arc::default())
    }

    fn for_world(
        frames: TextureHandle,
        count: u32,
        kind: LiquidKind,
        path: u32,
        scroll: bool,
        lights: Arc<SourceLightBindings>,
        clock: Arc<LiquidClock>,
    ) -> Self {
        let base = LiquidUniforms::default();
        let full = kind.is_fullbright();
        base.set_kind(Vec4::new(
            full as u8 as f32,
            (kind == LiquidKind::Ocean) as u8 as f32,
            (path == 2) as u8 as f32,
            6.0,
        ));
        base.set_path(Vec4::new(path as f32, 0., 0., 0.));
        base.set_anim(Vec4::new(0., count as f32, scroll as u8 as f32, 1.));
        {
            let mut settings = base.settings_mut();
            settings.alpha_mode = if full {
                AlphaMode::Opaque
            } else {
                AlphaMode::Blend
            };
            settings.depth_write = full;
            settings.side = Side::Double;
        }
        if !full {
            base.pipeline_overrides_mut().transparent_sort_bias = Some(-20_000.);
        }
        Self {
            base,
            frames,
            lights,
            clock,
        }
    }

    pub fn runtime(&self) -> Vec4 {
        let uniforms = self.base.uniforms();
        let mut value = uniforms.runtime;
        if uniforms.use_world_clock != 0 {
            value.x = self.clock.seconds();
        }
        value
    }

    pub fn set_runtime(&self, value: Vec4) {
        let mut uniforms = self.base.uniforms_mut();
        uniforms.runtime = value;
        uniforms.use_world_clock = 0;
    }

    fn apply_room(&self, fog: bool, visible: bool) {
        let fog = u8::from(fog) as f32;
        let visible = u8::from(visible) as f32;
        {
            let u = self.base.uniforms();
            if u.use_world_clock == 1 && u.runtime.y == fog && u.runtime.z == visible {
                return;
            }
        }
        let mut u = self.base.uniforms_mut();
        u.use_world_clock = 1;
        u.runtime.y = fog;
        u.runtime.z = visible;
    }
}
impl MaterialTrait for SourceLiquidMaterial {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl RenderableMaterialTrait for SourceLiquidMaterial {
    fn supports_extracted_rendering(&self) -> bool {
        // Light and clock bindings both retain the generation selected for this view.
        true
    }

    fn supports_forward_opaque_depth(&self) -> bool {
        // The opaque liquid variant uses liquid_surface in both passes.
        true
    }
    fn shader_name(&self) -> &'static str {
        self.base.shader_name()
    }
    fn shader_template(&self) -> Option<&'static str> {
        self.base.shader_template()
    }
    fn depth_shader_template(&self) -> Option<&'static str> {
        self.base.depth_shader_template()
    }
    fn publication_gate(&self) -> &MaterialPublicationGate {
        self.base.publication_gate()
    }
    fn version(&self) -> u64 {
        self.base.version()
    }
    fn settings(&self) -> MaterialSettings {
        self.base.settings()
    }
    fn pipeline_overrides(&self) -> MaterialPipelineOverrides {
        self.base.pipeline_overrides()
    }
    fn shader_defines(&self) -> ShaderDefines {
        self.base.shader_defines()
    }
    fn uniform_buffer(&self) -> BufferRef {
        self.base.uniform_buffer()
    }
    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        self.base.with_uniform_bytes(f);
    }
    fn shared_storage_sources(&self) -> Option<SharedStorageMaterialSources<'_>> {
        Some(SharedStorageMaterialSources::new(
            self.base.canonical_binding_stamp()?,
            [&self.lights.frame, &self.clock.buffer],
        ))
    }
    fn visit_textures(&self, f: &mut dyn FnMut(&TextureSource)) {
        f(&TextureSource::Asset(self.frames));
    }
    fn define_bindings<'a>(&'a self, b: &mut ResourceBuilder<'a>) {
        self.base.define_bindings(b);
        b.add_texture(
            "frames",
            Some(TextureSource::Asset(self.frames)),
            wgpu::TextureSampleType::Float { filterable: true },
            wgpu::TextureViewDimension::D2Array,
            wgpu::ShaderStages::FRAGMENT,
        );
        b.add_shared_storage_buffer(
            "source_frame",
            &self.lights.frame.snapshot(),
            true,
            wgpu::ShaderStages::VERTEX_FRAGMENT,
            Some(WgslStructName::Name("vec4<f32>".into())),
        );
        b.add_shared_storage_buffer(
            "liquid_clock",
            &self.clock.buffer.snapshot(),
            true,
            wgpu::ShaderStages::FRAGMENT,
            Some(WgslStructName::Name("f32".into())),
        );
    }
}

pub struct LiquidSurface {
    pub node: NodeHandle,
    /// Shared by surfaces with the same authored draw state and room fog owner.
    pub material: MaterialHandle,
    pub room: Option<(PlacementId, u16)>,
    material_index: usize,
    /// Absolute source-render SRT; the scene node subtracts the map origin.
    world_from_local: Affine3A,
    bound: Aabb,
}
pub struct PublishedLiquidWorld {
    pub root: NodeHandle,
    pub surfaces: Vec<LiquidSurface>,
    material_states: Vec<(bool, bool)>,
    pub skipped_frame_sets: usize,
    clock: Arc<LiquidClock>,
    lease: LiquidLease,
}
/// CPU resources prepared without a Scene. Dropping a canceled publication
/// releases its resources without leaving any scene nodes behind.
pub struct PreparedLiquidWorld {
    surfaces: Vec<PreparedLiquidSurface>,
    skipped_frame_sets: usize,
    origin: Vec3,
    clock: Arc<LiquidClock>,
    lease: LiquidLease,
}
struct PreparedLiquidSurface {
    mesh: Mesh,
    material_index: usize,
    room: Option<(PlacementId, u16)>,
    world_from_local: Affine3A,
    bound: Aabb,
}
impl PreparedLiquidWorld {
    /// Only source-ordered node attachment runs on the scene owner. Resource
    /// construction and texture packing have already finished on the worker.
    pub fn publish(self, scene: &mut Scene) -> PublishedLiquidWorld {
        let root = scene.create_node_with_name("source_liquid_world");
        scene.push_root_node(root);
        let mut surfaces = Vec::with_capacity(self.surfaces.len());
        for surface in self.surfaces {
            let material = surface.mesh.material;
            let node = scene.add_mesh_to_parent(surface.mesh, root);
            let (scale, rotation, translation) = surface.world_from_local.to_scale_rotation_translation();
            scene.edit_node(node)
                .set_position_vec(translation - self.origin)
                .set_rotation(rotation)
                .set_scale_xyz(scale.x, scale.y, scale.z)
                .set_visible(false)
                .set_shadows(false, false);
            surfaces.push(LiquidSurface {
                node, material, room: surface.room,
                material_index: surface.material_index,
                world_from_local: surface.world_from_local, bound: surface.bound,
            });
        }
        let material_states = vec![(false, false); self.lease.material_ids.len()];
        PublishedLiquidWorld { root, surfaces, material_states, clock: self.clock,
            skipped_frame_sets: self.skipped_frame_sets, lease: self.lease }
    }
}

/// Prepare an owned liquid publication using the same raw-source validation as
/// publish_world. No Scene, GPU submission, clock or callback is accessed.
pub fn prepare_world(
    assets: &AssetServer, environment: &RegionEnvironment, frames: &LiquidAssets,
    origin: Vec3, lights: Arc<SourceLightBindings>,
) -> Result<PreparedLiquidWorld> {
    prepare_world_impl(assets, LiquidEnvironment::Raw(environment), frames, origin, lights,
        #[cfg(feature = "scene-profile")] None,
    )
}

struct LiquidLease {
    geometries: Weak<AssetStorage<GeometryHandle, Geometry>>,
    materials: Weak<AssetStorage<MaterialHandle, Material>>,
    textures: Weak<AssetStorage<TextureHandle, Texture>>,
    images: Weak<AssetStorage<ImageHandle, Image>>,
    geometry_ids: Vec<GeometryHandle>,
    material_ids: Vec<MaterialHandle>,
    texture_ids: Vec<TextureHandle>,
    image_ids: Vec<ImageHandle>,
}
impl Drop for LiquidLease {
    fn drop(&mut self) {
        if let Some(s) = self.geometries.upgrade() {
            for h in &self.geometry_ids {
                s.remove(*h);
            }
        }
        if let Some(s) = self.materials.upgrade() {
            for h in &self.material_ids {
                s.remove(*h);
            }
        }
        if let Some(s) = self.textures.upgrade() {
            for h in &self.texture_ids {
                s.remove(*h);
            }
        }
        if let Some(s) = self.images.upgrade() {
            for h in &self.image_ids {
                s.remove(*h);
            }
        }
    }
}
impl PublishedLiquidWorld {
    /// One same-frame camera publication. Missing input hides surfaces; it is not
    /// an outdoor assumption. The host supplies the source render clock; this
    /// publication never advances or substitutes a clock.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        time_seconds: f32,
        camera: Option<(&CameraVerdict, Mat4)>,
    ) {
        let frame = camera.map(|(verdict, clip)| VisibilityFrame::new(verdict, clip));
        let Some(materials) = self.lease.materials.upgrade() else {
            return;
        };
        self.clock.publish(time_seconds);
        self.material_states.fill((false, false));
        for surface in &self.surfaces {
            let groups = surface.room.map(|(_, group)| [group]);
            let group = surface
                .room
                .zip(groups.as_ref())
                .map(|((id, _), g)| (id, g.as_slice()));
            let verdict = frame.as_ref().map(|f| {
                f.piece(
                    group,
                    PieceLane::WmoLiquid,
                    true,
                    &surface.world_from_local,
                    Some(&surface.bound),
                )
            });
            let visible = verdict.is_some_and(|v| v.visible());
            scene.edit_node(surface.node).set_visible(visible);
            // Geometry admission is per surface. A shader shared by several
            // admitted pieces uses the one room's fog and stays active while
            // any piece draws, including when only one fits a portal window.
            let (fog, enabled) = &mut self.material_states[surface.material_index];
            *fog = verdict.and_then(|v| v.interior_fog).unwrap_or(false);
            *enabled |= visible;
        }
        for (&handle, &(fog, enabled)) in self.lease.material_ids.iter().zip(&self.material_states)
        {
            if let Some(material) = materials.get(handle) {
                if let Some(material) = material.as_custom::<SourceLiquidMaterial>() {
                    material.apply_room(fog, enabled);
                }
            }
        }
    }
    /// Drop/destroy scene nodes before releasing the resource lease.
    pub fn despawn(self, scene: &mut Scene) {
        scene.remove_node(self.root);
    }
}

/// Publish original MCLQ and resolved MLIQ wet surfaces. Materials share the
/// world clock and the draw state of one liquid kind, path, scroll and room.
/// This is rendering only: the prepared environment remains the swim/query authority.
pub fn publish_world(
    assets: &AssetServer,
    scene: &mut Scene,
    environment: &RegionEnvironment,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedLiquidWorld> {
    publish_world_impl(assets, scene, LiquidEnvironment::Raw(environment), frames, origin, lights,
        #[cfg(feature = "scene-profile")] None,
    )
}

/// Existing publication, with three fixed consecutive CPU intervals only.
/// Validation, resource creation and failure semantics are unchanged.
#[cfg(feature = "scene-profile")]
pub fn publish_world_profiled(
    assets: &AssetServer,
    scene: &mut Scene,
    environment: &RegionEnvironment,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<(PublishedLiquidWorld, [std::time::Duration; 3])> {
    let mut profile = [std::time::Duration::ZERO; 3];
    let world = publish_world_impl(assets, scene, LiquidEnvironment::Raw(environment), frames, origin, lights, Some(&mut profile))?;
    Ok((world, profile))
}

/// Publish from the actual immutable owner whose constructor validated this
/// source. The source cannot be supplied separately or paired with a boolean.
pub fn publish_prepared_world(
    assets: &AssetServer,
    scene: &mut Scene,
    environment: &PreparedEnvironment,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedLiquidWorld> {
    publish_world_impl(assets, scene, LiquidEnvironment::Prepared(environment), frames, origin, lights,
        #[cfg(feature = "scene-profile")] None,
    )
}

#[cfg(feature = "scene-profile")]
pub fn publish_prepared_world_profiled(
    assets: &AssetServer,
    scene: &mut Scene,
    environment: &PreparedEnvironment,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<(PublishedLiquidWorld, [std::time::Duration; 3])> {
    let mut profile = [std::time::Duration::ZERO; 3];
    let world = publish_world_impl(assets, scene, LiquidEnvironment::Prepared(environment),
        frames, origin, lights, Some(&mut profile))?;
    Ok((world, profile))
}

enum LiquidEnvironment<'a> {
    Raw(&'a RegionEnvironment),
    Prepared(&'a PreparedEnvironment),
}
impl<'a> LiquidEnvironment<'a> {
    fn checked_source(self) -> Result<&'a RegionEnvironment> {
        match self {
            Self::Raw(source) => {
                source.validate_transport()?;
                Ok(source)
            }
            Self::Prepared(owner) => Ok(owner.source()),
        }
    }
}

#[cfg(feature = "scene-profile")]
fn mark_publication_phase(
    profile: &mut Option<&mut [std::time::Duration; 3]>,
    phase: &mut Option<web_time::Instant>,
    index: usize,
) {
    if let (Some(slots), Some(started)) = (profile.as_deref_mut(), phase.as_mut()) {
        let now = web_time::Instant::now();
        slots[index] = now.saturating_duration_since(*started);
        *started = now;
    }
}

fn publish_world_impl(
    assets: &AssetServer, scene: &mut Scene, environment: LiquidEnvironment<'_>,
    frames: &LiquidAssets, origin: Vec3, lights: Arc<SourceLightBindings>,
    #[cfg(feature = "scene-profile")] mut profile: Option<&mut [std::time::Duration; 3]>,
) -> Result<PublishedLiquidWorld> {
    let prepared = prepare_world_impl(assets, environment, frames, origin, lights,
        #[cfg(feature = "scene-profile")] profile.as_deref_mut(),
    )?;
    #[cfg(feature = "scene-profile")]
    let started = profile.as_ref().map(|_| web_time::Instant::now());
    let world = prepared.publish(scene);
    #[cfg(feature = "scene-profile")]
    if let (Some(slots), Some(started)) = (profile, started) {
        slots[2] += started.elapsed();
    }
    Ok(world)
}

fn prepare_world_impl(
    assets: &AssetServer,
    environment: LiquidEnvironment<'_>,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
    #[cfg(feature = "scene-profile")] mut profile: Option<&mut [std::time::Duration; 3]>,
) -> Result<PreparedLiquidWorld> {
    #[cfg(feature = "scene-profile")]
    let mut phase = profile.as_ref().map(|_| web_time::Instant::now());
    let environment = environment.checked_source()?;
    #[cfg(feature = "scene-profile")]
    mark_publication_phase(&mut profile, &mut phase, 0);
    frames.validate_transport()?;
    #[cfg(feature = "scene-profile")]
    mark_publication_phase(&mut profile, &mut phase, 1);
    ensure!(origin.is_finite(), "non-finite liquid origin");
    let mut lease = LiquidLease {
        geometries: Arc::downgrade(&assets.geometries),
        materials: Arc::downgrade(&assets.materials),
        textures: Arc::downgrade(&assets.textures),
        images: Arc::downgrade(&assets.images),
        geometry_ids: vec![],
        material_ids: vec![],
        texture_ids: vec![],
        image_ids: vec![],
    };
    let mut textures = HashMap::new();
    for f in &frames.frames {
        let image = assets.images.add(array_image(&f.array));
        lease.image_ids.push(image);
        let mut texture = Texture::new(
            Some("source liquid frames"),
            image,
            wgpu::TextureViewDimension::D2Array,
        );
        texture.color_space = ColorSpace::Linear;
        texture.generate_mipmaps = false;
        texture.sampler.address_mode_u = wgpu::AddressMode::Repeat;
        texture.sampler.address_mode_v = wgpu::AddressMode::Repeat;
        texture.sampler.mag_filter = wgpu::FilterMode::Linear;
        texture.sampler.min_filter = wgpu::FilterMode::Linear;
        texture.sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear;
        texture.sampler.anisotropy_clamp = Some(1);
        let texture = assets.textures.add(texture);
        lease.texture_ids.push(texture);
        textures.insert(f.kind, (texture, f.array.layers));
    }
    let mut out = PreparedLiquidWorld {
        surfaces: vec![], skipped_frame_sets: 0, origin, lease, clock: Arc::default(),
    };
    let mut material_classes = HashMap::new();
    let mut add = |lq: &LiquidMesh,
                   transform: Affine3A,
                   room: Option<(PlacementId, u16)>,
                   path: u32,
                   body: Option<[f32; 3]>| {
        if lq.indices.is_empty() {
            return;
        }
        let Some(&(texture, count)) = textures.get(&lq.kind) else {
            out.skipped_frame_sets += 1;
            return;
        };
        let scroll = path != 0 && matches!(lq.sound_nibble, 6 | 7);
        let material_index = *material_classes
            .entry((lq.kind, path, scroll, room))
            .or_insert_with(|| {
                let material = SourceLiquidMaterial::for_world(
                    texture,
                    count,
                    lq.kind,
                    path,
                    scroll,
                    Arc::clone(&lights),
                    Arc::clone(&out.clock),
                );
                let index = out.lease.material_ids.len();
                out.lease
                    .material_ids
                    .push(assets.materials.add(Material::new_custom(material)));
                index
            });
        let mat = out.lease.material_ids[material_index];
        let positions: Vec<_> = lq.positions.iter().map(|p| [-p[1], p[2], -p[0]]).collect();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for p in &positions {
            min = min.min(Vec3::from(*p));
            max = max.max(Vec3::from(*p));
        }
        let count = positions.len();
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(&positions, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "normal",
            Attribute::new_planar(&vec![[0., 1., 0.]; count], wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "uv",
            Attribute::new_planar(&lq.uvs, wgpu::VertexFormat::Float32x2),
        );
        let depth: Vec<_> = lq.depths.iter().map(|&d| [d, 0.]).collect();
        geometry.set_attribute(
            "uv1",
            Attribute::new_planar(&depth, wgpu::VertexFormat::Float32x2),
        );
        let [r, g, b] = body.unwrap_or([1.; 3]);
        geometry.set_attribute(
            "color",
            Attribute::new_planar(&vec![[r, g, b, 1.]; count], wgpu::VertexFormat::Float32x4),
        );
        geometry.set_indices_u32(&lq.indices);
        let geometry = assets.geometries.add(geometry);
        out.lease.geometry_ids.push(geometry);
        out.surfaces.push(PreparedLiquidSurface {
            mesh: Mesh::new(geometry, mat),
            room,
            material_index,
            world_from_local: transform,
            bound: Aabb::from_min_max(min, max),
        });
    };
    for l in &environment.adt_liquids {
        add(&l.mesh, Affine3A::IDENTITY, None, 0, None);
    }
    for placement in &environment.wmo_placements {
        let model = &environment.wmo_models[placement.model as usize];
        let has_instance =
            model.wmo_id != 0 || (!model.portal_refs.is_empty() && !model.portal_infos.is_empty());
        let t = placement.transform;
        let transform = Affine3A::from_scale_rotation_translation(
            Vec3::from(t.scale),
            Quat::from_array(t.rotation),
            Vec3::from(t.translation),
        );
        for (index, group) in model.groups.iter().enumerate() {
            let Some(group) = group else { continue };
            let Some(lq) = &group.liquid else { continue };
            let interior = group.bounds.as_ref().is_some_and(|b| b.interior);
            let body = if interior && !lq.kind.is_fullbright() {
                lq.material_id
                    .and_then(|id| model.material_diff_colors.get(id as usize).copied())
            } else {
                None
            };
            add(
                lq,
                transform,
                has_instance.then_some((placement.id, index as u16)),
                if interior { 2 } else { 1 },
                body,
            );
        }
    }
    #[cfg(feature = "scene-profile")]
    mark_publication_phase(&mut profile, &mut phase, 2);
    Ok(out)
}

fn array_image(array: &TerrainArray) -> Image {
    let mut bytes = Vec::with_capacity(array.bytes.len());
    let mut offset = 0;
    for mip in 0..array.mip_count {
        let len = (array.edge >> mip).max(1) as usize;
        let len = len * len * 4;
        for layer in 0..array.layers as usize {
            let start = layer * array.bytes_per_layer() + offset;
            bytes.extend_from_slice(&array.bytes[start..start + len]);
        }
        offset += len;
    }
    let mut image = Image::new(
        array.edge,
        array.edge,
        array.layers,
        ImageDimension::D2,
        PixelFormat::Rgba8Unorm,
        Some(bytes),
    );
    image.mip_level_count = array.mip_count;
    image
}

#[cfg(test)]
mod prepared_publication_tests {
    use super::*;
    use crate::{environment::liquid_assets::LiquidFrames, source_light_gpu::SourceLightPublisher};
    use benilla_formats::environment::AdtLiquid;

    fn source() -> RegionEnvironment {
        RegionEnvironment {
            adt_liquids: vec![AdtLiquid {
                source_path: "owner-proof.adt".into(),
                mesh: LiquidMesh {
                    grid: [2, 2], wet: vec![true], shared: vec![false],
                    positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]],
                    uvs: vec![[0., 0.], [1., 0.], [0., 1.], [1., 1.]],
                    depths: vec![0.5; 4], indices: vec![0, 1, 2, 2, 1, 3],
                    sound_nibble: 0, material_id: None, kind: LiquidKind::Still,
                },
            }],
            ..Default::default()
        }
    }
    fn frames() -> LiquidAssets {
        LiquidAssets {
            frames: vec![LiquidFrames { kind: LiquidKind::Still, array: TerrainArray {
                edge: 1, layers: 1, mip_count: 1, channels: 4, bytes: vec![16, 32, 64, 0],
            }}],
            ..Default::default()
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn canceled_worker_liquid_preparation_releases_only_its_owned_resources() {
        let assets = AssetServer::new();
        let other = assets.geometries.add(Geometry::new());
        let worker_assets = assets.clone();
        let prepared = std::thread::spawn(move || {
            prepare_world(&worker_assets, &source(), &frames(), Vec3::ZERO,
                SourceLightPublisher::new().bindings()).unwrap()
        }).join().unwrap();
        assert_eq!(prepared.surfaces.len(), 1, "a real surface must own actual resources");
        let geometry = prepared.lease.geometry_ids[0];
        let material = prepared.lease.material_ids[0];
        let texture = prepared.lease.texture_ids[0];
        let image = prepared.lease.image_ids[0];
        assert!(assets.geometries.get(geometry).is_some());
        // Cancel before attaching to any Scene. This is the streaming retarget
        // boundary; no host callback is needed to remove a hidden partial tree.
        drop(prepared);
        assert!(assets.geometries.get(geometry).is_none());
        assert!(assets.materials.get(material).is_none());
        assert!(assets.textures.get(texture).is_none());
        assert!(assets.images.get(image).is_none());
        assert!(assets.geometries.get(other).is_some(), "unrelated resources must survive");
    }

    #[test]
    fn shared_outdoor_water_keeps_independent_window_visibility() {
        use crate::source_liquid::EyeLiquid;
        use crate::source_wmo_portal::ExteriorWindows;

        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let mut source = source();
        let mut distant = source.adt_liquids[0].clone();
        for p in &mut distant.mesh.positions {
            p[1] -= 100.;
        }
        source.adt_liquids.push(distant);
        let mut world = publish_world(
            &assets,
            &mut scene,
            &source,
            &frames(),
            Vec3::ZERO,
            SourceLightPublisher::new().bindings(),
        )
        .unwrap();
        let near = world.surfaces[0].node;
        let far = world.surfaces[1].node;
        let handle = world.surfaces[0].material;
        assert_eq!(world.surfaces[1].material, handle);
        let material = assets.materials.get(handle).unwrap();
        let liquid = material.as_custom::<SourceLiquidMaterial>().unwrap();
        let mut camera = CameraVerdict {
            claim: None,
            fog: None,
            liquid: EyeLiquid {
                submersion: benilla_formats::Submersion::Dry,
                depth: 0.,
                eye_z: 0.,
                probe_z: 0.,
            },
            windows: ExteriorWindows::Windows(vec![[-1., -1., 1., 1.]]),
            placements: vec![],
            terrain_z: None,
        };
        let clip = Mat4::perspective_infinite_reverse_rh(1., 1., 0.1)
            * Mat4::look_at_rh(Vec3::new(-0.5, 2., 1.5), Vec3::new(-0.5, 0., -0.5), Vec3::Y);
        world.sync(&mut scene, 1., Some((&camera, clip)));
        assert!(scene.node(near).unwrap().visible);
        assert!(!scene.node(far).unwrap().visible);
        assert_eq!(liquid.runtime().z, 1.);
        camera.windows = ExteriorWindows::Windows(vec![]);
        world.sync(&mut scene, 2., Some((&camera, clip)));
        assert!(!scene.node(near).unwrap().visible);
        assert_eq!(liquid.runtime().z, 0.);
        camera.windows = ExteriorWindows::Unrestricted;
        world.sync(&mut scene, 3., Some((&camera, clip)));
        assert!(scene.node(near).unwrap().visible && scene.node(far).unwrap().visible);
        assert_eq!(liquid.runtime(), Vec4::new(3., 0., 1., 0.));
        world.despawn(&mut scene);
        assert!(assets.materials.get(handle).is_none());
    }

    #[test]
    fn raw_liquid_publication_and_preparation_reject_invalid_environment() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let mut invalid = source();
        invalid.adt_liquids[0].mesh.positions[0][0] = f32::NAN;
        assert!(PreparedEnvironment::new(Arc::new(invalid.clone())).is_err(),
            "a prepared proof cannot be constructed from invalid source data");
        let nodes = scene.nodes.len();
        assert!(publish_world(&assets, &mut scene, &invalid, &frames(), Vec3::ZERO,
            SourceLightPublisher::new().bindings()).is_err());
        assert_eq!(scene.nodes.len(), nodes, "legacy raw validation must precede publication");
    }

    #[test]
    fn prepared_liquid_publication_uses_its_immutable_source_owner() {
        let assets = AssetServer::new();
        let mut source = Arc::new(source());
        let prepared = PreparedEnvironment::new(source.clone()).unwrap();
        Arc::make_mut(&mut source).adt_liquids[0].mesh.positions[0][0] = f32::NAN;
        assert!(source.validate_transport().is_err());
        assert!(prepared.source().validate_transport().is_ok(),
            "mutating a caller's detached Arc must not alter the validated owner");
        let mut raw_scene = Scene::new();
        let mut prepared_scene = Scene::new();
        let lights = SourceLightPublisher::new().bindings();
        let frames = frames();
        let raw = publish_world(&assets, &mut raw_scene, prepared.source(), &frames,
            Vec3::new(3., 4., 5.), lights.clone()).unwrap();
        let trusted = publish_prepared_world(&assets, &mut prepared_scene, &prepared, &frames,
            Vec3::new(3., 4., 5.), lights).unwrap();
        assert_eq!(raw.surfaces.len(), 1, "the fixture must publish actual liquid geometry");
        assert_eq!(trusted.surfaces.len(), raw.surfaces.len());
        assert_eq!(trusted.skipped_frame_sets, raw.skipped_frame_sets);
        for (left, right) in raw.surfaces.iter().zip(&trusted.surfaces) {
            assert_eq!(left.room, right.room);
            assert_eq!(left.world_from_local, right.world_from_local);
            assert_eq!(left.bound.center, right.bound.center);
            assert_eq!(left.bound.half_extents, right.bound.half_extents);
            assert_eq!(raw_scene.node(left.node).unwrap().visible,
                prepared_scene.node(right.node).unwrap().visible);
        }
        raw.despawn(&mut raw_scene);
        trusted.despawn(&mut prepared_scene);
        assert!(raw_scene.nodes.is_empty() && prepared_scene.nodes.is_empty());
    }

    #[test]
    fn prepared_liquid_publication_still_checks_frames_and_origin() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let prepared = PreparedEnvironment::new(Arc::new(source())).unwrap();
        let lights = SourceLightPublisher::new().bindings();
        let mut invalid = frames();
        invalid.frames[0].array.bytes.clear();
        let nodes = scene.nodes.len();
        assert!(publish_prepared_world(&assets, &mut scene, &prepared, &invalid,
            Vec3::ZERO, lights.clone()).is_err());
        assert!(publish_prepared_world(&assets, &mut scene, &prepared, &frames(),
            Vec3::splat(f32::NAN), lights).is_err());
        assert_eq!(scene.nodes.len(), nodes,
            "proof reuse must not skip independent frame or origin validation");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "requires a native headless GPU; visible Still water, no installed files or account"]
    fn prepared_liquid_publication_matches_raw_visible_water_pixels() {
        use crate::model_lighting::{ModelLightHeader, LIGHT_HEADER_ROWS};
        use myth::{
            prelude::{Camera, Engine},
            renderer::{GpuDrivenMode, RenderPath, RendererInitConfig, RendererSettings},
            resources::{AntiAliasingMode, ToneMappingMode},
        };
        const SIZE: u32 = 32;
        fn render(engine: &mut Engine) -> Vec<u8> {
            for _ in 0..3 {
                assert!(engine.render_active_scene());
            }
            assert!(engine.renderer.latest_rdg_diagnostics().unwrap().queue_submitted());
            engine.readback_pixels().expect("visible liquid GPU readback")
        }
        fn enable(world: &PublishedLiquidWorld, assets: &AssetServer, scene: &mut Scene) {
            assert_eq!(world.surfaces.len(), 1, "the water fixture must not be empty");
            for surface in &world.surfaces {
                let material = assets.materials.get(surface.material).unwrap();
                let liquid = material.as_custom::<SourceLiquidMaterial>().unwrap();
                // Same public source consumer state as a visible outdoor frame:
                // time=0, room fog off, enabled, native-resolution mip bias.
                liquid.set_runtime(Vec4::new(0., 0., 1., 0.));
                scene.edit_node(surface.node).set_visible(true);
            }
        }
        let mut engine = Engine::new(RendererInitConfig::default(), RendererSettings {
            path: RenderPath::HighFidelity, gpu_driven: GpuDrivenMode::Off,
            ..Default::default()
        });
        pollster::block_on(engine.init_headless(SIZE, SIZE, None)).expect("liquid headless GPU");
        let mut lights = SourceLightPublisher::new();
        let mut header = ModelLightHeader { rows: [[0.; 4]; LIGHT_HEADER_ROWS] };
        header.rows[0] = [1., 1., 1., 0.]; // outdoor ambient
        header.rows[2] = [0., -1., 0., 0.]; // finite downward sun direction
        header.rows[13] = [0.1, 0.3, 0.7, 0.8];
        header.rows[14] = header.rows[13]; // constant nonzero Still-water swatch
        lights.publish_frame(&header, Vec3::new(-0.5, 2., 1.5), &[]).unwrap();
        let bindings = lights.bindings();
        let prepared = PreparedEnvironment::new(Arc::new(source())).unwrap();
        let mut frames = frames();
        frames.frames[0].array.layers = 2;
        frames.frames[0].array.bytes.extend_from_slice(&[224, 0, 0, 0]);
        {
            let scene = engine.scene_manager.create_active();
            scene.set_background_color(0., 0., 0.);
            scene.tone_mapping.set_mode(ToneMappingMode::Linear);
            scene.tone_mapping.set_exposure(1.);
            scene.tone_mapping.set_gamma(1.);
            scene.tone_mapping.set_contrast(1.);
            scene.tone_mapping.set_saturation(1.);
            scene.tone_mapping.set_film_grain(0.);
            scene.tone_mapping.set_chromatic_aberration(0.);
            scene.tone_mapping.set_vignette_intensity(0.);
            scene.tone_mapping.set_lut_texture(None);
            scene.bloom.set_enabled(false);
            scene.ssao.set_enabled(false);
            scene.ssgi.set_enabled(false);
            scene.ssr.set_enabled(false);
            scene.ssss.set_enabled(false);
            let mut camera = Camera::new_perspective(45., 1., 0.1);
            camera.aa_mode = AntiAliasingMode::None;
            let camera = scene.add_camera(camera);
            scene.edit_node(camera).set_position(-0.5, 2., 1.5)
                .look_at(Vec3::new(-0.5, 0., -0.5));
            scene.active_camera = Some(camera);
        }
        let background = render(&mut engine);
        let mut raw = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            let world = publish_world(&engine.assets, scene, prepared.source(), &frames,
                Vec3::ZERO, bindings.clone()).unwrap();
            enable(&world, &engine.assets, scene);
            world
        };
        let raw_pixels = render(&mut engine);
        let changed = raw_pixels.chunks_exact(4).zip(background.chunks_exact(4))
            .filter(|(water, clear)| water[..3] != clear[..3]).count();
        assert!(changed > 16, "visible water must change real GPU pixels, observed {changed}");
        let center = (((SIZE / 2) * SIZE + SIZE / 2) * 4) as usize;
        assert!(raw_pixels[center..center + 3].iter().any(|&v| v > 8),
            "the camera must look at the actual water surface");
        {
            let material = engine.assets.materials.get(raw.surfaces[0].material).unwrap();
            let liquid = material.as_custom::<SourceLiquidMaterial>().unwrap();
            let second_frame = 0.05;
            liquid.set_runtime(Vec4::new(second_frame, 0., 1., 0.));
            let reference = render(&mut engine);
            assert_ne!(&reference[center..center + 3], &raw_pixels[center..center + 3]);

            liquid.apply_room(false, true);
            let revision = liquid.publication_gate().idle_revision();
            let first = raw.clock.buffer.snapshot();
            raw.clock.publish(second_frame);
            assert_eq!(liquid.runtime(), Vec4::new(second_frame, 0., 1., 0.));
            assert_eq!(liquid.publication_gate().idle_revision(), revision);
            assert_eq!(bytemuck::pod_read_unaligned::<f32>(first.bytes()), 0.);
            assert_eq!(render(&mut engine), reference);

            raw.sync(engine.scene_manager.active_scene_mut().unwrap(), 1., None);
            let revision = liquid.publication_gate().idle_revision();
            raw.sync(engine.scene_manager.active_scene_mut().unwrap(), 2., None);
            assert_eq!(liquid.publication_gate().idle_revision(), revision);
            assert_eq!(liquid.runtime(), Vec4::new(2., 0., 0., 0.));
        }
        raw.despawn(engine.scene_manager.active_scene_mut().unwrap());
        assert_eq!(render(&mut engine), background, "raw water retirement must clear pixels");
        let trusted = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            let world = publish_prepared_world(&engine.assets, scene, &prepared, &frames,
                Vec3::ZERO, bindings.clone()).unwrap();
            enable(&world, &engine.assets, scene);
            world
        };
        let prepared_pixels = render(&mut engine);
        assert_eq!(prepared_pixels, raw_pixels,
            "reusing the environment owner must preserve the complete visible-water frame");
        trusted.despawn(engine.scene_manager.active_scene_mut().unwrap());
        assert_eq!(render(&mut engine), background, "prepared water retirement must clear pixels");
        let worker_assets = engine.assets.clone();
        let worker = std::thread::spawn(move || {
            prepare_world(&worker_assets, &source(), &self::frames(), Vec3::ZERO,
                bindings).unwrap()
        }).join().unwrap();
        let worker_world = {
            let scene = engine.scene_manager.active_scene_mut().unwrap();
            let world = worker.publish(scene);
            enable(&world, &engine.assets, scene);
            world
        };
        assert_eq!(render(&mut engine), raw_pixels,
            "worker resource preparation and main-thread attachment must preserve visible water");
        worker_world.despawn(engine.scene_manager.active_scene_mut().unwrap());
        assert_eq!(render(&mut engine), background,
            "worker prepared resource retirement must clear the complete frame");
        eprintln!("LIQUID_PREPARED_PIXELS_OBSERVED kind=Still changed_pixels={changed} exact_rgba=true queue_submitted=true");
    }
}
