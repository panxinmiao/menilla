//! View-owned publication/cleanup of already decoded sky data. No I/O here.
use menilla_assets::environment::DecodedTexture;
use myth::assets::AssetServer;
use myth::prelude::*;
use myth::resources::{Attribute, ImageDimension, PixelFormat, TextureSampler};
use std::collections::BTreeMap;

pub struct SkyResources {
    pub assets: AssetServer,
    geometry: Vec<GeometryHandle>,
    pub materials: Vec<MaterialHandle>,
    images: Vec<ImageHandle>,
    textures: Vec<TextureHandle>,
    cache: BTreeMap<(String, bool, bool, bool), TextureHandle>,
}
impl SkyResources {
    pub fn new(assets: &AssetServer) -> Self {
        Self {
            assets: assets.clone(),
            geometry: vec![],
            materials: vec![],
            images: vec![],
            textures: vec![],
            cache: BTreeMap::new(),
        }
    }
    pub fn geometry(
        &mut self,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
        uvs: &[[f32; 2]],
        colors: &[[f32; 4]],
        indices: &[u32],
    ) -> GeometryHandle {
        let mut g = Geometry::new();
        g.set_attribute(
            "position",
            Attribute::new_planar(positions, wgpu::VertexFormat::Float32x3),
        );
        if !normals.is_empty() {
            g.set_attribute(
                "normal",
                Attribute::new_planar(normals, wgpu::VertexFormat::Float32x3),
            );
        }
        g.set_attribute(
            "uv",
            Attribute::new_planar(uvs, wgpu::VertexFormat::Float32x2),
        );
        if !colors.is_empty() {
            g.set_attribute(
                "color",
                Attribute::new_planar(colors, wgpu::VertexFormat::Float32x4),
            );
        }
        g.set_indices_u32(indices);
        let h = self.assets.geometries.add(g);
        self.geometry.push(h);
        h
    }
    pub fn release_geometry(&mut self, handle: GeometryHandle) {
        self.assets.geometries.remove(handle);
        self.geometry.retain(|h| *h != handle);
    }
    pub fn material(&mut self, m: Material) -> MaterialHandle {
        let h = self.assets.materials.add(m);
        self.materials.push(h);
        h
    }
    pub fn texture(
        &mut self,
        name: &str,
        data: Option<&DecodedTexture>,
        wrap: [bool; 2],
        srgb: bool,
    ) -> Option<TextureHandle> {
        let data = data?;
        let key = (name.to_owned(), wrap[0], wrap[1], srgb);
        if let Some(&h) = self.cache.get(&key) {
            return Some(h);
        }
        let mut image = Image::new(
            data.width,
            data.height,
            1,
            ImageDimension::D2,
            PixelFormat::Rgba8Unorm,
            Some(data.mips.concat()),
        );
        image.mip_level_count = data.mips.len() as u32;
        let image = self.assets.images.add(image);
        self.images.push(image);
        let mut t = Texture::new_2d(Some(name), image);
        t.color_space = if srgb {
            ColorSpace::Srgb
        } else {
            ColorSpace::Linear
        };
        t.generate_mipmaps = false;
        t.sampler = TextureSampler::LINEAR_CLAMP;
        t.sampler.address_mode_u = if wrap[0] {
            wgpu::AddressMode::Repeat
        } else {
            wgpu::AddressMode::ClampToEdge
        };
        t.sampler.address_mode_v = if wrap[1] {
            wgpu::AddressMode::Repeat
        } else {
            wgpu::AddressMode::ClampToEdge
        };
        let h = self.assets.textures.add(t);
        self.textures.push(h);
        self.cache.insert(key, h);
        Some(h)
    }
}
impl Drop for SkyResources {
    fn drop(&mut self) {
        for &h in &self.geometry {
            self.assets.geometries.remove(h);
        }
        for &h in &self.materials {
            self.assets.materials.remove(h);
        }
        for &h in &self.textures {
            self.assets.textures.remove(h);
        }
        for &h in &self.images {
            self.assets.images.remove(h);
        }
    }
}
pub fn wow(v: [f32; 3]) -> Vec3 {
    Vec3::new(-v[1], v[2], -v[0])
}
pub fn wow_rotation(q: [f32; 4]) -> Quat {
    let basis = Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0., 0., -1.),
        Vec3::new(-1., 0., 0.),
        Vec3::new(0., 1., 0.),
    ));
    (basis * Quat::from_array(q) * basis.inverse()).normalize()
}
pub fn node(scene: &mut Scene, geometry: GeometryHandle, material: MaterialHandle) -> NodeHandle {
    let mut m = Mesh::new(geometry, material);
    m.cast_shadows = false;
    m.receive_shadows = false;
    let n = scene.add_mesh(m);
    scene.node_mut(n).unwrap().visible = false;
    n
}
