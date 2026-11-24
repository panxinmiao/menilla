//! Pinned clouds/mod.rs state and clouds/layer.rs geometry, with Myth resources.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! No alternate coverage field: glare queries the same bytes this owner uploads.
use super::cloud_kernel::{CloudFrame, CloudKernel, COLS};
use menilla_assets::model_lighting::ResolvedClouds;
use myth::assets::{AssetServer, AssetStorage};
use myth::prelude::*;
use myth::resources::{
    material::MaterialSettings, myth_material, uniforms::Mat3Uniform, Attribute, ImageDimension,
    PixelFormat,
};
use std::sync::{Arc, Weak};

pub use super::cloud_kernel::{occ1_moon, occ1_sun};

pub struct CloudCoverage {
    kernel: CloudKernel,
    primed: bool,
    frozen: bool,
    last_density: f32,
    last_frame: Option<CloudFrame>,
    was_submerged: bool,
}
impl CloudCoverage {
    /// `frozen` is the host's explicit capture policy, not a gameplay pause.
    pub fn new(frozen: bool) -> Self {
        Self {
            kernel: CloudKernel::default(),
            primed: false,
            frozen,
            last_density: 0.,
            last_frame: None,
            was_submerged: false,
        }
    }
    pub fn coverage(&self, direction: Vec3) -> f32 {
        self.kernel.coverage(direction)
    }
    pub fn rgba(&self) -> &[[u8; 4]] {
        self.kernel.rgba()
    }
    pub fn tick(&mut self, dt: f32, light: &ResolvedClouds, submerged: bool) -> bool {
        let surfaced = self.was_submerged && !submerged;
        self.was_submerged = submerged;
        let density = light.density;
        let frame = CloudFrame {
            sun: light.colors[0],
            slope: light.colors[1],
            gbase: light.colors[2],
            bcc: light.storm_bcc,
            glow_dir: light.glow_dir,
            glow_track: light.glow_track,
        };
        if !self.primed || surfaced || (self.frozen && density != self.last_density) {
            self.primed = true;
            self.last_density = density;
            self.last_frame = Some(frame);
            self.kernel.rebuild(density, &frame);
            true
        } else if self.frozen {
            if self.last_frame != Some(frame) {
                self.last_frame = Some(frame);
                self.kernel.recolor(&frame);
                true
            } else {
                false
            }
        } else {
            self.kernel.tick(dt, density, &frame)
        }
    }
}

pub const CLOUD_SHADER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../menilla-assets/src/environment/shaders/source_cloud_backend.wgsl"
));
#[myth_material(shader="wow/source_cloud",shader_template_src=CLOUD_SHADER,depth_shader_template_src=CLOUD_SHADER,extracted_rendering,crate_path="myth::resources")]
pub struct SourceCloudMaterial {
    #[texture]
    pub map: TextureSlot,
}
impl SourceCloudMaterial {
    pub fn source(texture: TextureHandle) -> Self {
        let m = Self::default();
        m.set_map(Some(texture));
        *m.settings_mut() = MaterialSettings {
            alpha_mode: AlphaMode::Blend,
            blend_state: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            alpha_to_coverage: false,
            depth_write: false,
            depth_test: true,
            side: Side::Double,
        };
        m.pipeline_overrides_mut().depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
        m.pipeline_overrides_mut().transparent_sort_bias = Some(-6.0e5);
        m
    }
}

pub struct CloudMesh {
    pub positions: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}
/// Source ring order, polar sampler UV and half-alpha rim, without remeshing.
pub fn cloud_mesh() -> CloudMesh {
    const COLAT: [f32; 12] = [
        0., 0.025, 0.05, 0.075, 0.10, 0.125, 0.15, 0.175, 0.205, 0.23, 0.245, 0.25,
    ];
    const ALPHA: [f32; 12] = [1., 1., 1., 1., 1., 1., 1., 1., 1., 128. / 255., 0., 0.];
    const N: usize = 16;
    let mut m = CloudMesh {
        positions: Vec::with_capacity(192),
        uvs: Vec::with_capacity(192),
        colors: Vec::with_capacity(192),
        indices: Vec::with_capacity(1056),
    };
    let shift = std::f32::consts::FRAC_PI_4.cos();
    for (ring, (&colat, &alpha)) in COLAT.iter().zip(ALPHA.iter()).enumerate() {
        let phi = colat * std::f32::consts::PI;
        let r = ring as f32 / 24.;
        for j in 0..N {
            let az = j as f32 / N as f32 * std::f32::consts::TAU;
            let (sa, ca) = az.sin_cos();
            let d = Vec3::new(phi.sin() * sa, phi.cos() - shift, phi.sin() * ca).normalize();
            m.positions.push(d.to_array());
            m.uvs.push([sa * r + 0.5, ca * r + 0.5]);
            m.colors.push([1., 1., 1., alpha]);
        }
    }
    for ring in 0..11u32 {
        for j in 0..N as u32 {
            let jn = (j + 1) % N as u32;
            let a = ring * N as u32 + j;
            let b = (ring + 1) * N as u32 + j;
            let c = ring * N as u32 + jn;
            let d = (ring + 1) * N as u32 + jn;
            m.indices.extend_from_slice(&[a, b, c, c, b, d]);
        }
    }
    m
}

/// Camera/world-owned cloud layer; resources persist across 10 Hz updates.
pub struct SourceClouds {
    pub node: NodeHandle,
    pub coverage: CloudCoverage,
    geometry: GeometryHandle,
    material: MaterialHandle,
    texture: TextureHandle,
    image: ImageHandle,
    geometries: Weak<AssetStorage<GeometryHandle, Geometry>>,
    materials: Weak<AssetStorage<MaterialHandle, Material>>,
    textures: Weak<AssetStorage<TextureHandle, Texture>>,
    images: Weak<AssetStorage<ImageHandle, Image>>,
}
impl SourceClouds {
    pub fn spawn(assets: &AssetServer, scene: &mut Scene, frozen: bool) -> Self {
        let data = cloud_mesh();
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(&data.positions, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_attribute(
            "uv",
            Attribute::new_planar(&data.uvs, wgpu::VertexFormat::Float32x2),
        );
        geometry.set_attribute(
            "color",
            Attribute::new_planar(&data.colors, wgpu::VertexFormat::Float32x4),
        );
        geometry.set_indices_u32(&data.indices);
        let geometry = assets.geometries.add(geometry);
        let image = assets.images.add(Image::new_dynamic(
            COLS as u32,
            COLS as u32,
            1,
            ImageDimension::D2,
            PixelFormat::Rgba8Unorm,
            vec![0; COLS * COLS * 4],
        ));
        let mut tex = Texture::new_2d(Some("source cloud tile"), image);
        tex.color_space = ColorSpace::Linear; // storage is raw gamma, no sRGB decode
        tex.generate_mipmaps = false;
        tex.sampler = myth::resources::texture::TextureSampler::LINEAR_CLAMP;
        let texture = assets.textures.add(tex);
        let material = assets
            .materials
            .add(Material::new_custom(SourceCloudMaterial::source(texture)));
        let mut mesh = Mesh::new(geometry, material);
        mesh.cast_shadows = false;
        mesh.receive_shadows = false;
        // Parent integration must supply the source view-z + CLOUDS_BIAS ordering.
        let node = scene.add_mesh(mesh);
        scene.node_mut(node).unwrap().visible = false;
        Self {
            node,
            coverage: CloudCoverage::new(frozen),
            geometry,
            material,
            texture,
            image,
            geometries: Arc::downgrade(&assets.geometries),
            materials: Arc::downgrade(&assets.materials),
            textures: Arc::downgrade(&assets.textures),
            images: Arc::downgrade(&assets.images),
        }
    }
    /// Advances even while hidden, exactly like source tick_clouds. The host
    /// supplies render delta, completed room/water verdict and actual camera.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        eye: Vec3,
        far: f32,
        light: Option<&ResolvedClouds>,
        delta: f32,
        submerged: bool,
        visible: bool,
    ) {
        let ready = light.is_some() && eye.is_finite() && far.is_finite() && far > 0.;
        if let Some(n) = scene.node_mut(self.node) {
            n.visible = ready && visible;
        }
        if !ready {
            return;
        }
        scene
            .edit_node(self.node)
            .set_position_vec(eye)
            .set_rotation(Quat::IDENTITY)
            .set_scale(far * 0.87);
        if self.coverage.tick(delta, light.unwrap(), submerged) {
            if let Some(images) = self.images.upgrade() {
                // AssetStorage performs the version mutation; never mutate Image behind it.
                images
                    .update_dynamic_data(self.image, self.coverage.rgba().as_flattened())
                    .expect("source cloud tile keeps its dimensions");
            }
        }
    }
}
impl Drop for SourceClouds {
    fn drop(&mut self) {
        if let Some(s) = self.geometries.upgrade() {
            s.remove(self.geometry);
        }
        if let Some(s) = self.materials.upgrade() {
            s.remove(self.material);
        }
        if let Some(s) = self.textures.upgrade() {
            s.remove(self.texture);
        }
        if let Some(s) = self.images.upgrade() {
            s.remove(self.image);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn light() -> ResolvedClouds {
        ResolvedClouds {
            density: 0.6,
            colors: [[1., 0.78, 0.54], [0.17, 0.41, 0.52], [0.1, 0.1, 0.12]],
            storm_bcc: 0.,
            glow_dir: Vec3::new(0.6, 0.5, 0.1).normalize(),
            glow_track: 1.,
        }
    }
    #[test]
    fn original_mesh_ring_contract() {
        let m = cloud_mesh();
        assert_eq!(m.positions.len(), 192);
        assert_eq!(m.indices.len(), 1056);
        assert_eq!(&m.indices[..6], &[0, 16, 1, 1, 16, 17]);
        for i in 0..192 {
            assert!((Vec3::from_array(m.positions[i]).length() - 1.).abs() < 1e-6);
            assert_eq!(
                m.colors[i][3],
                if i < 144 {
                    1.
                } else if i < 160 {
                    128. / 255.
                } else {
                    0.
                }
            );
        }
    }
    #[test]
    fn capture_recolors_without_advancing_but_surface_forces_rebuild() {
        let mut c = CloudCoverage::new(true);
        let mut l = light();
        assert!(c.tick(0., &l, false));
        let first = c.rgba().to_vec();
        assert!(!c.tick(100., &l, false));
        assert_eq!(first, c.rgba());
        l.colors[0][0] = 0.1;
        assert!(c.tick(0., &l, false));
        assert!(!c.tick(0., &l, true));
        assert!(c.tick(0., &l, false));
    }
    #[test]
    fn cloudy_layer_has_gamma_premultiplied_contract() {
        let m = SourceCloudMaterial::default();
        assert!(CLOUD_SHADER.contains("texel.rgb * a"));
        assert!(!CLOUD_SHADER.contains("linear_to_srgb"));
        drop(m);
    }
}
