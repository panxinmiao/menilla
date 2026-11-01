//! Direct pinned ADT terrain material: authored layers/mips, MCAL/MCSH, source
//! per-vertex lighting and fog. This consumes source_terrain transport only;
//! the compatibility atlas is deliberately not an accepted input.
use crate::source_light_gpu::SourceLightBindings;
use crate::terrain_data::{TerrainArray, TerrainTile};
use anyhow::{ensure, Result};
use glam::{Vec3, Vec4};
use myth::{
    assets::{AssetServer, AssetStorage, Prefab, PrefabNode, SharedPrefab},
    resources::{
        material::{MaterialPublicationGate, MaterialSettings},
        myth_material,
        texture::TextureSource,
        Attribute, BufferRef, ColorSpace, Geometry, GeometryHandle, Image, ImageDimension,
        ImageHandle, Material, MaterialHandle, MaterialTrait, Mesh, PixelFormat, PrefabHandle,
        RenderableMaterialTrait, ResourceBuilder, ShaderDefines, Texture, TextureHandle,
        WgslStructName,
    },
};
use std::{
    any::Any,
    ops::Deref,
    sync::{Arc, Weak},
};

pub const TERRAIN_SHADER: &str = include_str!("shaders/terrain_source_backend.wgsl");

#[myth_material(shader = "wow/terrain_source", shader_template_src = TERRAIN_SHADER,
    depth_shader_template_src = TERRAIN_SHADER, crate_path = "myth::resources")]
pub struct TerrainUniforms {
    #[uniform]
    pub params: Vec4,
    #[uniform]
    pub source_origin: Vec4,
    #[uniform(default = "1u32")]
    pub enabled: u32,
    /// Source view.mip_bias: the host may update this for its render scale.
    #[uniform]
    pub mip_bias: f32,
}

#[derive(Clone, Debug)]
pub struct SourceTerrainMaterial {
    base: TerrainUniforms,
    textures: [TextureHandle; 3],
    lights: Arc<SourceLightBindings>,
}
impl Deref for SourceTerrainMaterial {
    type Target = TerrainUniforms;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
impl SourceTerrainMaterial {
    pub fn new(
        textures: [TextureHandle; 3],
        lights: Arc<SourceLightBindings>,
        origin: Vec3,
    ) -> Self {
        let base = TerrainUniforms::default();
        base.set_params(Vec4::new(benilla_formats::TERRAIN_LAYER_TILES, 0., 0., 0.));
        base.set_source_origin(origin.extend(0.));
        Self {
            base,
            textures,
            lights,
        }
    }
}
impl MaterialTrait for SourceTerrainMaterial {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
impl RenderableMaterialTrait for SourceTerrainMaterial {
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
    fn shader_defines(&self) -> ShaderDefines {
        self.base.shader_defines()
    }
    fn settings(&self) -> MaterialSettings {
        self.base.settings()
    }
    fn visit_textures(&self, f: &mut dyn FnMut(&TextureSource)) {
        for t in &self.textures {
            f(&TextureSource::Asset(*t));
        }
    }
    fn define_bindings<'a>(&'a self, builder: &mut ResourceBuilder<'a>) {
        self.base.define_bindings(builder);
        for (name, handle) in ["layers", "alpha", "shadow"].into_iter().zip(self.textures) {
            builder.add_texture(
                name,
                Some(TextureSource::Asset(handle)),
                wgpu::TextureSampleType::Float { filterable: true },
                wgpu::TextureViewDimension::D2Array,
                wgpu::ShaderStages::FRAGMENT,
            );
        }
        builder.add_shared_storage_buffer(
            "source_frame",
            &self.lights.frame.snapshot(),
            true,
            wgpu::ShaderStages::VERTEX_FRAGMENT,
            Some(WgslStructName::Name("vec4<f32>".into())),
        );
    }
    fn uniform_buffer(&self) -> BufferRef {
        self.base.uniform_buffer()
    }
    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        self.base.with_uniform_bytes(f);
    }
}

#[derive(Clone)]
pub struct PublishedTerrainTile {
    pub handle: PrefabHandle,
    pub material: MaterialHandle,
    /// (source ADT chunk index, prefab node index), for per-chunk visibility.
    pub chunks: Vec<(u32, usize)>,
    _lease: Arc<TerrainLease>,
}
struct TerrainLease {
    prefabs: Weak<AssetStorage<PrefabHandle, SharedPrefab>>,
    geometries: Weak<AssetStorage<GeometryHandle, Geometry>>,
    materials: Weak<AssetStorage<MaterialHandle, Material>>,
    textures: Weak<AssetStorage<TextureHandle, Texture>>,
    images: Weak<AssetStorage<ImageHandle, Image>>,
    prefab: Option<PrefabHandle>,
    material: Option<MaterialHandle>,
    geometry_ids: Vec<GeometryHandle>,
    texture_ids: Vec<TextureHandle>,
    image_ids: Vec<ImageHandle>,
}
impl Drop for TerrainLease {
    fn drop(&mut self) {
        if let (Some(s), Some(h)) = (self.prefabs.upgrade(), self.prefab) {
            s.remove(h);
        }
        if let Some(s) = self.geometries.upgrade() {
            for h in &self.geometry_ids {
                s.remove(*h);
            }
        }
        if let (Some(s), Some(h)) = (self.materials.upgrade(), self.material) {
            s.remove(h);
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

/// One tile material shared by exact source chunk meshes; retain the lease until
/// all instantiated nodes leave the scene. Source origin matches model lighting.
/// Source LayerMajor data is losslessly reordered to Myth's MipMajor upload.
pub fn publish_tile(
    assets: &AssetServer,
    tile: &TerrainTile,
    origin: Vec3,
    lights: Arc<SourceLightBindings>,
) -> Result<PublishedTerrainTile> {
    ensure!(
        tile.validate() && origin.is_finite(),
        "invalid source terrain publication"
    );
    let mut lease = TerrainLease {
        prefabs: Arc::downgrade(&assets.prefabs),
        geometries: Arc::downgrade(&assets.geometries),
        materials: Arc::downgrade(&assets.materials),
        textures: Arc::downgrade(&assets.textures),
        images: Arc::downgrade(&assets.images),
        prefab: None,
        material: None,
        geometry_ids: vec![],
        texture_ids: vec![],
        image_ids: vec![],
    };
    for (label, source) in [
        ("source terrain layers", &tile.layer_array),
        ("source terrain alpha", &tile.alpha_array),
        ("source terrain shadow", &tile.shadow_array),
    ] {
        let image = assets.images.add(array_image(source));
        lease.image_ids.push(image);
        let mut texture = Texture::new(Some(label), image, wgpu::TextureViewDimension::D2Array);
        texture.color_space = ColorSpace::Linear;
        texture.generate_mipmaps = false;
        texture.sampler.address_mode_u = wgpu::AddressMode::Repeat;
        texture.sampler.address_mode_v = wgpu::AddressMode::Repeat;
        texture.sampler.mag_filter = wgpu::FilterMode::Linear;
        texture.sampler.min_filter = wgpu::FilterMode::Linear;
        texture.sampler.mipmap_filter = wgpu::MipmapFilterMode::Linear;
        texture.sampler.anisotropy_clamp = Some(1);
        lease.texture_ids.push(assets.textures.add(texture));
    }
    let textures: [TextureHandle; 3] = lease.texture_ids.as_slice().try_into().unwrap();
    let material = assets
        .materials
        .add(Material::new_custom(SourceTerrainMaterial::new(
            textures, lights, origin,
        )));
    lease.material = Some(material);
    let mut prefab = Prefab::new();
    let mut root = PrefabNode::new();
    root.name = Some(tile.source_path.clone());
    prefab.nodes.push(root);
    prefab.root_indices.push(0);
    let mut chunks = Vec::new();
    for chunk in &tile.chunks {
        if chunk.indices.len() < 3 {
            continue;
        }
        let positions: Vec<_> = chunk
            .positions
            .iter()
            .map(|p| (Vec3::from(*p) - origin).to_array())
            .collect();
        let colors = vec![chunk.layers.map(|v| v as f32); positions.len()];
        let uv1 = vec![[chunk.alpha as f32, chunk.shadow as f32]; positions.len()];
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(&positions, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "normal",
            Attribute::new_planar(&chunk.normals, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "uv",
            Attribute::new_planar(&chunk.uvs, wgpu::VertexFormat::Float32x2),
        );
        geometry.set_attribute(
            "uv1",
            Attribute::new_planar(&uv1, wgpu::VertexFormat::Float32x2),
        );
        geometry.set_attribute(
            "color",
            Attribute::new_planar(&colors, wgpu::VertexFormat::Float32x4),
        );
        geometry.set_indices_u32(&chunk.indices);
        crate::model::interleave_publication_attributes(&mut geometry)?;
        let geometry = assets.geometries.add(geometry);
        lease.geometry_ids.push(geometry);
        let mut node = PrefabNode::new();
        node.name = Some(format!("source_terrain_chunk_{}", chunk.index));
        node.mesh = Some(Mesh::new(geometry, material));
        let index = prefab.nodes.len();
        prefab.nodes.push(node);
        prefab.nodes[0].children_indices.push(index);
        chunks.push((chunk.index, index));
    }
    let handle = assets.prefabs.add(Arc::new(prefab));
    lease.prefab = Some(handle);
    Ok(PublishedTerrainTile {
        handle,
        material,
        chunks,
        _lease: Arc::new(lease),
    })
}

fn array_image(source: &TerrainArray) -> Image {
    let mut image = Image::new(
        source.edge,
        source.edge,
        source.layers,
        ImageDimension::D2,
        if source.channels == 1 {
            PixelFormat::R8Unorm
        } else {
            PixelFormat::Rgba8Unorm
        },
        Some(mip_major_bytes(source)),
    );
    image.mip_level_count = source.mip_count;
    image
}

/// Only byte order changes: there is no mip regeneration or resampling here.
fn mip_major_bytes(source: &TerrainArray) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(source.bytes.len());
    let stride = source.bytes_per_layer();
    let mut mip_offset = 0;
    for level in 0..source.mip_count {
        let edge = (source.edge >> level).max(1) as usize;
        let count = edge * edge * source.channels as usize;
        for layer in 0..source.layers as usize {
            let start = layer * stride + mip_offset;
            bytes.extend_from_slice(&source.bytes[start..start + count]);
        }
        mip_offset += count;
    }
    bytes
}
