//! Pinned benilla liquid/surface.rs + liquid.wgsl, with Myth resource/scene bindings.
//! Source 7a403d0506fc4958f9aedb1f358d8032e3720240; Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    environment::liquid_assets::LiquidAssets,
    source_light_gpu::SourceLightBindings,
    source_wmo_portal::{
        visibility::{PieceLane, VisibilityFrame},
        Aabb, CameraVerdict, PlacementId,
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
            AlphaMode, MaterialPipelineOverrides, MaterialPublicationGate, MaterialSettings, Side,
        },
        myth_material,
        texture::TextureSource,
        Attribute, BufferRef, ColorSpace, Geometry, GeometryHandle, Image, ImageDimension,
        ImageHandle, Material, MaterialHandle, MaterialTrait, Mesh, PixelFormat,
        RenderableMaterialTrait, ResourceBuilder, ShaderDefines, Texture, TextureHandle,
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
    /// x=source render time, y=current room fog bit, z=enabled, w=view mip bias.
    #[uniform]
    pub runtime: Vec4,
}
#[derive(Clone, Debug)]
pub struct SourceLiquidMaterial {
    base: LiquidUniforms,
    frames: TextureHandle,
    lights: Arc<SourceLightBindings>,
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
        }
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
    }
}

pub struct LiquidSurface {
    pub node: NodeHandle,
    pub material: MaterialHandle,
    pub room: Option<(PlacementId, u16)>,
    /// Absolute source-render SRT; the scene node subtracts the map origin.
    world_from_local: Affine3A,
    bound: Aabb,
}
pub struct PublishedLiquidWorld {
    pub root: NodeHandle,
    pub surfaces: Vec<LiquidSurface>,
    pub skipped_frame_sets: usize,
    lease: LiquidLease,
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
            if let Some(material) = materials.get(surface.material) {
                if let Some(material) = material.as_custom::<SourceLiquidMaterial>() {
                    let current = material.runtime();
                    material.set_runtime(Vec4::new(
                        time_seconds,
                        verdict.and_then(|v| v.interior_fog).unwrap_or(false) as u8 as f32,
                        visible as u8 as f32,
                        current.w,
                    ));
                }
            }
        }
    }
    /// Drop/destroy scene nodes before releasing the resource lease.
    pub fn despawn(self, scene: &mut Scene) {
        scene.remove_node(self.root);
    }
}

/// Publish original MCLQ and resolved MLIQ wet surfaces. Each surface has a small
/// per-room/time uniform; texture arrays and the global light owner are shared.
/// This is rendering only: the prepared environment remains the swim/query authority.
pub fn publish_world(
    assets: &AssetServer,
    scene: &mut Scene,
    environment: &RegionEnvironment,
    frames: &LiquidAssets,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedLiquidWorld> {
    environment.validate_transport()?;
    frames.validate_transport()?;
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
    let root = scene.create_node_with_name("source_liquid_world");
    // create_node_with_name allocates an unattached node; the root registration
    // is required for scene traversal and origin-relative child transforms.
    scene.push_root_node(root);
    let mut out = PublishedLiquidWorld {
        root,
        surfaces: vec![],
        skipped_frame_sets: 0,
        lease,
    };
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
        let mat = assets
            .materials
            .add(Material::new_custom(SourceLiquidMaterial::new(
                texture,
                count,
                lq.kind,
                path,
                scroll,
                lights.clone(),
            )));
        out.lease.material_ids.push(mat);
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
        let node = scene.add_mesh_to_parent(Mesh::new(geometry, mat), root);
        let (scale, rotation, translation) = transform.to_scale_rotation_translation();
        scene
            .edit_node(node)
            .set_position_vec(translation - origin)
            .set_rotation(rotation)
            .set_scale_xyz(scale.x, scale.y, scale.z)
            .set_visible(false)
            .set_shadows(false, false);
        out.surfaces.push(LiquidSurface {
            node,
            material: mat,
            room,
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
