//! Direct pinned ADT terrain material: authored layers/mips, MCAL/MCSH, source
//! per-vertex lighting and fog. This consumes source_terrain transport only;
//! the compatibility atlas is deliberately not an accepted input.
//! Cell assembly follows benilla 63167449 terrain_stream/furnish.rs and
//! benilla-assets/adt.rs::chunks_to_mesh: 4x4 MCIN chunks share one tile material.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::source_light_gpu::SourceLightBindings;
use crate::terrain_data::{TerrainArray, TerrainTile};
use anyhow::{ensure, Result};
use glam::{Vec3, Vec4};
use myth::{
    assets::{AssetServer, AssetStorage, Prefab, PrefabNode, SharedPrefab},
    resources::{
        material::{
            MaterialPublicationGate, MaterialSettings, SharedStorageMaterialBindingSnapshot,
        },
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
    fn supports_extracted_rendering(&self) -> bool {
        // The tile owns its array texture handles and primary uniform. The
        // per-view lighting binding refers to one read-only shared generation.
        true
    }
    fn supports_forward_opaque_depth(&self) -> bool {
        // Both passes compute coverage with terrain_surface.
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
    fn shared_storage_binding_snapshot(&self) -> Option<SharedStorageMaterialBindingSnapshot> {
        Some(SharedStorageMaterialBindingSnapshot::new(
            self.base.canonical_binding_stamp()?,
            [self.lights.frame.snapshot()],
        ))
    }
}

/// The source terrain cell spans four chunks on each MCIN grid axis.
pub const TERRAIN_CELL_SPAN: u32 = 4;
pub const TERRAIN_CELLS_PER_TILE: u32 = 16;

/// Original MCIN slot (row * 16 + column) to its source row-major terrain cell.
pub fn terrain_cell_index(chunk: u32) -> u32 {
    (chunk / 16 / TERRAIN_CELL_SPAN) * 4 + (chunk % 16 / TERRAIN_CELL_SPAN)
}

#[derive(Clone)]
pub struct PublishedTerrainTile {
    pub handle: PrefabHandle,
    pub material: MaterialHandle,
    /// (source ADT chunk index, prefab cell node index). Chunks in one cell
    /// share the node and its exterior/portal admission, as in the source.
    pub chunks: Vec<(u32, usize)>,
    _lease: Arc<TerrainLease>,
}
impl PublishedTerrainTile {
    /// The published layer, alpha and shadow arrays share the tile's lifetime.
    pub fn texture_handles(&self) -> [TextureHandle; 3] {
        self._lease
            .texture_ids
            .as_slice()
            .try_into()
            .expect("terrain lease contains the layer, alpha and shadow arrays")
    }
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

/// One tile material shared by exact source 4x4-chunk cells; retain the lease until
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
    for cell in 0..TERRAIN_CELLS_PER_TILE {
        // Source MCIN order is row-major. Do not infer spatial cells from the
        // vertex positions: selected/hole-emptied chunks retain their MCIN slot.
        let mut parts: Vec<_> = tile
            .chunks
            .iter()
            .filter(|c| c.indices.len() >= 3 && terrain_cell_index(c.index) == cell)
            .collect();
        parts.sort_unstable_by_key(|c| c.index);
        if parts.is_empty() {
            continue; // An entirely hole-emptied cell has no mesh in the source.
        }
        let total: usize = parts.iter().map(|c| c.positions.len()).sum();
        u32::try_from(total)?;
        let mut positions = Vec::with_capacity(total);
        let mut normals = Vec::with_capacity(total);
        let mut uvs = Vec::with_capacity(total);
        let mut uv1 = Vec::with_capacity(total);
        let mut colors = Vec::with_capacity(total);
        let mut indices = Vec::with_capacity(parts.iter().map(|c| c.indices.len()).sum());
        for chunk in &parts {
            let base = u32::try_from(positions.len())?;
            positions.extend(
                chunk
                    .positions
                    .iter()
                    .map(|p| (Vec3::from(*p) - origin).to_array()),
            );
            normals.extend_from_slice(&chunk.normals);
            uvs.extend_from_slice(&chunk.uvs);
            colors.extend(std::iter::repeat_n(
                chunk.layers.map(|v| v as f32),
                chunk.positions.len(),
            ));
            uv1.extend(std::iter::repeat_n(
                [chunk.alpha as f32, chunk.shadow as f32],
                chunk.positions.len(),
            ));
            // Keep every authored triangle, winding and hole; only vertex IDs
            // change to address the concatenated cell streams.
            indices.extend(chunk.indices.iter().map(|i| i + base));
        }
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(&positions, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "normal",
            Attribute::new_planar(&normals, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "uv",
            Attribute::new_planar(&uvs, wgpu::VertexFormat::Float32x2),
        );
        geometry.set_attribute(
            "uv1",
            Attribute::new_planar(&uv1, wgpu::VertexFormat::Float32x2),
        );
        geometry.set_attribute(
            "color",
            Attribute::new_planar(&colors, wgpu::VertexFormat::Float32x4),
        );
        geometry.set_indices_u32(&indices);
        crate::model::interleave_publication_attributes(&mut geometry)?;
        let geometry = assets.geometries.add(geometry);
        lease.geometry_ids.push(geometry);
        let mut node = PrefabNode::new();
        node.name = Some(format!("source_terrain_cell_{cell}"));
        node.mesh = Some(Mesh::new(geometry, material));
        let index = prefab.nodes.len();
        prefab.nodes.push(node);
        prefab.nodes[0].children_indices.push(index);
        chunks.extend(parts.iter().map(|c| (c.index, index)));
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain_data::{TerrainChunk, SOURCE_TERRAIN_VERSION};

    fn array(edge: u32, layers: u32, mip_count: u32, channels: u32) -> TerrainArray {
        let mut a = TerrainArray {
            edge,
            layers,
            mip_count,
            channels,
            bytes: vec![],
        };
        a.bytes = vec![127; a.bytes_per_layer() * layers as usize];
        a
    }

    fn attribute<const N: usize>(g: &Geometry, name: &str, vertex: usize) -> [f32; N] {
        let a = g.get_attribute(name).unwrap();
        let bytes = a.data.as_ref().unwrap();
        let start = a.offset as usize + vertex * a.stride as usize;
        std::array::from_fn(|i| {
            f32::from_le_bytes(
                bytes[start + i * 4..start + (i + 1) * 4]
                    .try_into()
                    .unwrap(),
            )
        })
    }

    #[test]
    fn source_cells_preserve_authored_triangles_and_every_vertex_attribute() {
        let mut tile = TerrainTile {
            version: SOURCE_TERRAIN_VERSION,
            source_path: "source-cell-contract.adt".into(),
            chunks: (0..256)
                .map(|index| {
                    let (row, col) = (index / 16, index % 16);
                    let (x, z) = (col as f32 * 10., row as f32 * 10.);
                    TerrainChunk {
                        index,
                        positions: vec![
                            [x, 1., z],
                            [x + 8., 2., z],
                            [x, 3., z + 8.],
                            [x + 8., 4., z + 8.],
                        ],
                        normals: vec![
                            [0., 1., 0.],
                            [0.25, 0.75, 0.],
                            [0., 0.75, 0.25],
                            [0.25, 0.5, 0.25],
                        ],
                        uvs: vec![[0., 0.], [0.875, 0.], [0., 0.875], [0.875, 0.875]],
                        indices: if row >= 12 && col >= 12 {
                            vec![] // One whole cell is holes and must stay absent.
                        } else if index % 7 == 0 {
                            vec![0, 2, 3] // A partial hole must not restore the other triangle.
                        } else {
                            vec![0, 2, 1, 1, 2, 3]
                        },
                        layers: [index % 4, (index + 1) % 4, (index + 2) % 4, (index + 3) % 4],
                        alpha: index % 2,
                        shadow: index as i32 % 3 - 1,
                    }
                })
                .collect(),
            layer_array: array(256, 4, 8, 4),
            alpha_array: array(64, 2, 1, 4),
            shadow_array: array(64, 2, 1, 1),
            missing_layers: vec![],
        };
        // Sparse/selected transport may reorder chunks; MCIN slots remain authoritative.
        tile.chunks.reverse();
        let assets = AssetServer::new();
        let lights = crate::source_light_gpu::SourceLightPublisher::new();
        let origin = Vec3::new(111.25, -13.5, 78.75);
        let published = publish_tile(&assets, &tile, origin, lights.bindings()).unwrap();
        let prefab = assets.prefabs.get(published.handle).unwrap();
        assert_eq!(prefab.nodes[0].children_indices.len(), 15);
        let mut triangle_count = 0;
        for &node in &prefab.nodes[0].children_indices {
            let n = &prefab.nodes[node];
            let cell = n
                .name
                .as_ref()
                .unwrap()
                .strip_prefix("source_terrain_cell_")
                .unwrap()
                .parse::<u32>()
                .unwrap();
            let mesh = n.mesh.as_ref().unwrap();
            assert_eq!(mesh.material, published.material);
            let g = assets.geometries.get(mesh.geometry).unwrap();
            assert!(g.static_vertex_streams());
            let index = g.index_attribute().unwrap();
            assert_eq!(index.format, wgpu::IndexFormat::Uint32);
            let actual: Vec<u32> = index
                .data
                .as_ref()
                .unwrap()
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let mut expected_indices = vec![];
            let mut vertex = 0;
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = Vec3::splat(f32::NEG_INFINITY);
            // Independent source row/column walk, rather than the production cell mapper.
            for row in (cell / 4 * 4)..(cell / 4 * 4 + 4) {
                for col in (cell % 4 * 4)..(cell % 4 * 4 + 4) {
                    let c = tile
                        .chunks
                        .iter()
                        .find(|c| c.index == row * 16 + col)
                        .unwrap();
                    if c.indices.is_empty() {
                        continue;
                    }
                    assert!(published.chunks.contains(&(c.index, node)));
                    expected_indices.extend(c.indices.iter().map(|i| i + vertex as u32));
                    for local in 0..c.positions.len() {
                        let p = Vec3::from(c.positions[local]) - origin;
                        lo = lo.min(p);
                        hi = hi.max(p);
                        assert_eq!(attribute::<3>(&g, "position", vertex), p.to_array());
                        assert_eq!(attribute::<3>(&g, "normal", vertex), c.normals[local]);
                        assert_eq!(attribute::<2>(&g, "uv", vertex), c.uvs[local]);
                        assert_eq!(
                            attribute::<2>(&g, "uv1", vertex),
                            [c.alpha as f32, c.shadow as f32]
                        );
                        assert_eq!(
                            attribute::<4>(&g, "color", vertex),
                            c.layers.map(|v| v as f32)
                        );
                        vertex += 1;
                    }
                }
            }
            assert_eq!(g.get_attribute("position").unwrap().count as usize, vertex);
            assert_eq!(actual, expected_indices);
            assert_eq!(g.bounding_box.min.to_array(), lo.to_array());
            assert_eq!(g.bounding_box.max.to_array(), hi.to_array());
            triangle_count += actual.len() / 3;
        }
        assert_eq!(
            triangle_count,
            tile.chunks
                .iter()
                .map(|c| c.indices.len() / 3)
                .sum::<usize>()
        );
        assert_eq!(published.chunks.len(), 240);
    }
}
