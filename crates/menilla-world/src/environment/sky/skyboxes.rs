//! Pinned skybox.rs build/visibility/camera anchoring, backend-only adaptation.
//! Keeps authored origin and unit scale; no pose bake, centering or faux sphere.
use super::{
    resources::{node, wow, wow_rotation, SkyResources},
    SkyboxSelection,
};
use benilla_formats::{BoneSpin, ModelBlend, RenderSubmesh};
use menilla_assets::{
    environment::sky_assets::SkyAssets,
    model_material::{MaterialContext, ModelMaterialContract},
    source_light_gpu::SourceLightBindings,
    surface_material::WowSurfaceMaterial,
};
use myth::assets::AssetServer;
use myth::prelude::*;
use std::sync::Arc;

struct Part {
    path: String,
    node: NodeHandle,
    steady: MaterialHandle,
    fade: MaterialHandle,
    spin: Option<BoneSpin>,
}
pub struct SourceSkyboxes {
    resources: SkyResources,
    parts: Vec<Part>,
    frozen: bool,
    pub(crate) ghost_request: Option<String>,
}
impl SourceSkyboxes {
    #[cfg(test)]
    pub(crate) fn source_nodes(&self) -> Vec<(String, NodeHandle)> {
        let mut batches = std::collections::BTreeMap::<&str, usize>::new();
        self.parts
            .iter()
            .map(|part| {
                let batch = batches.entry(&part.path).or_default();
                let path = format!("skybox/{}/{}", part.path, *batch);
                *batch += 1;
                (path, part.node)
            })
            .collect()
    }
    pub fn spawn(
        assets: &AssetServer,
        scene: &mut Scene,
        data: &SkyAssets,
        lights: Arc<SourceLightBindings>,
        frozen: bool,
    ) -> Self {
        let mut skyboxes = Self {
            resources: SkyResources::new(assets),
            parts: Vec::new(),
            frozen,
            ghost_request: None,
        };
        skyboxes.append(scene, data, lights);
        skyboxes
    }

    pub(crate) fn append(
        &mut self,
        scene: &mut Scene,
        data: &SkyAssets,
        lights: Arc<SourceLightBindings>,
    ) {
        let resources = &mut self.resources;
        let parts = &mut self.parts;
        for (path, model) in &data.skyboxes {
            for (index, sub) in model.batches.iter().enumerate() {
                let positions = sub
                    .positions
                    .iter()
                    .map(|p| wow(*p).to_array())
                    .collect::<Vec<_>>();
                let normals = sub
                    .normals
                    .iter()
                    .map(|p| wow(*p).to_array())
                    .collect::<Vec<_>>();
                // Source does not upload M2 vertex colours on its skybox lane.
                let geometry =
                    resources.geometry(&positions, &normals, &sub.uvs, &[], &sub.indices);
                let texture = sub.texture.as_deref().and_then(|n| {
                    resources.texture(n, data.textures.get(n), [sub.wrap_x, sub.wrap_y], false)
                });
                let mut source = sub.clone();
                source.no_depth_write = true;
                source.no_depth_test = false;
                source.uv_anim = None;
                source.rgb_anim = None;
                source.stage1 = None;
                let mut mk = |fade| {
                    let c = ModelMaterialContract::from_mesh(
                        &source,
                        MaterialContext {
                            fade_variant: fade,
                            sky_depth: true,
                            batch_order: u16::try_from(index + 1).unwrap_or(0),
                            ..Default::default()
                        },
                    );
                    let m = WowSurfaceMaterial::from_contract(&c)
                        .with_source_lighting(Arc::clone(&lights));
                    m.set_map(texture);
                    m.pipeline_overrides_mut().depth_compare =
                        Some(wgpu::CompareFunction::GreaterEqual);
                    if c.alpha_lane == menilla_assets::model_material::AlphaLane::Blend {
                        m.pipeline_overrides_mut().transparent_sort_bias =
                            Some(c.transparent_sort_bias);
                    }
                    resources.material(Material::new_custom(m))
                };
                let steady = mk(false);
                let fade = if matches!(
                    sub.blend,
                    ModelBlend::Blend | ModelBlend::Mod | ModelBlend::Mod2x
                ) {
                    steady
                } else {
                    mk(true)
                };
                parts.push(Part {
                    path: path.clone(),
                    node: node(scene, geometry, steady),
                    steady,
                    fade,
                    spin: sole_bone(sub).and_then(|b| model.spins.get(&b)).cloned(),
                });
            }
        }
    }
    pub(crate) fn visible_path(&self, scene: &Scene) -> Option<&str> {
        self.parts
            .iter()
            .find(|p| scene.node(p.node).is_some_and(|n| n.visible))
            .map(|p| p.path.as_str())
    }
    pub fn has(&self, path: &str) -> bool {
        self.parts.iter().any(|p| p.path == path)
    }
    /// Remove live nodes before releasing their GPU resource owner.
    pub fn despawn(self, scene: &mut Scene) {
        for part in &self.parts {
            scene.remove_node(part.node);
        }
    }
    pub fn part_count(&self) -> usize {
        self.parts.len()
    }
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        eye: Vec3,
        seconds: f32,
        want: &SkyboxSelection,
        enabled: bool,
    ) {
        for part in &self.parts {
            let show =
                enabled && want.weight > 0. && want.path.as_deref() == Some(part.path.as_str());
            scene.edit_node(part.node).set_visible(show);
            let (rot, pivot) = if !self.frozen {
                part.spin
                    .as_ref()
                    .map(|s| (wow_rotation(s.sample(seconds)), wow(s.pivot)))
                    .unwrap_or((Quat::IDENTITY, Vec3::ZERO))
            } else {
                (Quat::IDENTITY, Vec3::ZERO)
            };
            scene
                .edit_node(part.node)
                .set_position_vec(eye + pivot - rot * pivot)
                .set_rotation(rot)
                .set_scale(1.);
            if !show {
                continue;
            }
            let material = if want.weight < 1. {
                part.fade
            } else {
                part.steady
            };
            if let Some(m) = scene.mesh_mut(part.node) {
                m.material = material;
            }
            if let Some(asset) = self.resources.assets.materials.get(material) {
                if let Some(m) = asset.as_custom::<WowSurfaceMaterial>() {
                    // Source alpha_bits never writes zero (the untagged opaque sentinel).
                    m.set_source_tag(((want.weight.min(1.) * 63.).round() as u32).max(1));
                }
            }
        }
    }
}
pub fn sole_bone(sub: &RenderSubmesh) -> Option<u16> {
    let bone = sub.joints.first()?[0];
    (sub.weights.len() == sub.joints.len()
        && sub
            .joints
            .iter()
            .zip(&sub.weights)
            .all(|(j, w)| j[0] == bone && w[0] > 0.999))
    .then_some(bone)
}
