//! Myth opaque scene lane, preserving sky before model/world transparents.
//! Far z=0, GreaterEqual explicit reverse-Z, no depth writes, no face culling.
//! Do NOT composite the opaque dome in a BeforePostProcess hook: that could
//! erase transparent models whose background has no opaque depth.
use super::{dome_mesh, SkyColors};
use menilla_assets::model_lighting::ResolvedSky;
use myth::assets::{AssetServer, AssetStorage};
use myth::prelude::*;
use myth::resources::{material::MaterialSettings, myth_material, Attribute};
use std::sync::{Arc, Weak};

pub const SHADER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../menilla-assets/src/environment/shaders/source_sky_backend.wgsl"
));
#[myth_material(shader="wow/source_sky", shader_template_src=SHADER, depth_shader_template_src=SHADER, opaque_far_background, extracted_rendering, crate_path="myth::resources")]
pub struct SourceSkyMaterial {
    #[uniform]
    pub sky0: Vec4,
    #[uniform]
    pub sky1: Vec4,
    #[uniform]
    pub sky2: Vec4,
    #[uniform]
    pub sky3: Vec4,
    #[uniform]
    pub sky4: Vec4,
    #[uniform]
    pub fog: Vec4,
    #[uniform]
    pub warp: Vec4,
}
impl SourceSkyMaterial {
    pub fn source() -> Self {
        let result = Self::default();
        *result.settings_mut() = MaterialSettings {
            alpha_mode: AlphaMode::Opaque,
            blend_state: None,
            alpha_to_coverage: false,
            depth_write: false,
            depth_test: true,
            side: Side::Double,
        };
        result.pipeline_overrides_mut().depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
        result
    }
    fn set_colors(&self, c: SkyColors) {
        self.set_sky0(Vec4::from_array(c.sky[0]));
        self.set_sky1(Vec4::from_array(c.sky[1]));
        self.set_sky2(Vec4::from_array(c.sky[2]));
        self.set_sky3(Vec4::from_array(c.sky[3]));
        self.set_sky4(Vec4::from_array(c.sky[4]));
        self.set_fog(Vec4::from_array(c.fog));
        self.set_warp(Vec4::from_array(c.warp));
    }
}
/// World/view-owned resources. Keep until its scene has been removed; separate
/// preview views need separate dome owners and actual camera updates.
pub struct SourceDome {
    pub node: NodeHandle,
    geometry: GeometryHandle,
    material: MaterialHandle,
    geometries: Weak<AssetStorage<GeometryHandle, Geometry>>,
    materials: Weak<AssetStorage<MaterialHandle, Material>>,
    colors: Option<SkyColors>,
}
impl SourceDome {
    pub fn spawn(assets: &AssetServer, scene: &mut Scene) -> Self {
        let (positions, indices) = dome_mesh();
        let mut geometry = Geometry::new();
        geometry.set_attribute(
            "position",
            Attribute::new_planar(&positions, wgpu::VertexFormat::Float32x3),
        );
        geometry.set_indices_u32(&indices);
        let geometry = assets.geometries.add(geometry);
        let material = assets
            .materials
            .add(Material::new_custom(SourceSkyMaterial::source()));
        let mut mesh = Mesh::new(geometry, material);
        mesh.cast_shadows = false;
        mesh.receive_shadows = false;
        let node = scene.add_mesh(mesh);
        if let Some(n) = scene.node_mut(node) {
            n.visible = false;
        }
        Self {
            node,
            geometry,
            material,
            geometries: Arc::downgrade(&assets.geometries),
            materials: Arc::downgrade(&assets.materials),
            colors: None,
        }
    }
    /// `eye` is actual current camera in this scene's coordinates. The dome is
    /// world aligned, so it must not inherit camera rotation. `projection_far`
    /// is source PerspectiveProjection.far (3000 in the source world), NOT the
    /// 350-yard detailed-world/light fog farclip or an infinite matrix element.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        eye: Vec3,
        projection_far: f32,
        light: Option<&ResolvedSky>,
        visible: bool,
    ) {
        let ready =
            light.is_some() && eye.is_finite() && projection_far.is_finite() && projection_far > 0.;
        if let Some(n) = scene.node_mut(self.node) {
            n.visible = visible && ready;
        }
        if !ready {
            return;
        }
        scene
            .edit_node(self.node)
            .set_position_vec(eye)
            .set_rotation(Quat::IDENTITY)
            .set_scale(projection_far * 0.9);
        let colors = SkyColors::from_resolved(light.unwrap());
        if self.colors != Some(colors) {
            if let Some(material) = self.materials.upgrade().and_then(|s| s.get(self.material)) {
                if let Some(m) = material.as_custom::<SourceSkyMaterial>() {
                    m.set_colors(colors);
                    self.colors = Some(colors);
                }
            }
        }
    }
}
impl Drop for SourceDome {
    fn drop(&mut self) {
        if let Some(store) = self.geometries.upgrade() {
            store.remove(self.geometry);
        }
        if let Some(store) = self.materials.upgrade() {
            store.remove(self.material);
        }
    }
}
