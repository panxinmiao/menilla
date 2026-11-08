//! Source depth-prime copies: live only during an instance alpha episode.
//! The wrapper reads the same live material; clocks, lighting and cutout logic
//! are never sampled a second time.
use myth::assets::{AssetServer, MaterialHandle};
use myth::prelude::*;
use myth::resources::material::{
    CanonicalMaterialBindingStamp, MaterialPipelineOverrides, MaterialPublicationGate,
    MaterialSettings, ShaderTemplateMode, SharedStorageMaterialBindingSnapshot,
};
use myth::resources::texture::TextureSource;
use myth::resources::{BufferRef, ResourceBuilder, ShaderDefines};
use myth::resources::{Material, MaterialTrait, RenderableMaterialTrait};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
struct DepthPrimeMaterial {
    source: Arc<Material>,
}
impl MaterialTrait for DepthPrimeMaterial {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
impl RenderableMaterialTrait for DepthPrimeMaterial {
    fn shader_name(&self) -> &'static str {
        self.source.as_renderable().shader_name()
    }
    fn shader_template(&self) -> Option<&'static str> {
        self.source.as_renderable().shader_template()
    }
    fn shader_template_mode(&self) -> ShaderTemplateMode {
        self.source.as_renderable().shader_template_mode()
    }
    fn depth_shader_template(&self) -> Option<&'static str> {
        self.source.as_renderable().depth_shader_template()
    }
    fn publication_gate(&self) -> &MaterialPublicationGate {
        self.source.publication_gate()
    }
    fn version(&self) -> u64 {
        self.source.as_renderable().version()
    }
    fn shader_defines(&self) -> ShaderDefines {
        self.source.as_renderable().shader_defines()
    }
    fn settings(&self) -> MaterialSettings {
        let mut settings = self.source.settings();
        settings.alpha_mode = AlphaMode::Blend;
        settings.blend_state = Some(wgpu::BlendState::REPLACE);
        settings.depth_write = true;
        settings.depth_test = true;
        settings
    }
    fn pipeline_overrides(&self) -> MaterialPipelineOverrides {
        MaterialPipelineOverrides {
            color_write_mask: Some(wgpu::ColorWrites::empty()),
            // Source ZFILL_SORT_BIAS: prime behind the colour fragment in
            // reverse Z so the later strict Greater test still elects it.
            raster_depth_bias: Some(wgpu::DepthBiasState {
                constant: -8,
                slope_scale: 0.,
                clamp: 0.,
            }),
            ..self.source.pipeline_overrides()
        }
    }
    fn visit_textures(&self, visitor: &mut dyn FnMut(&TextureSource)) {
        self.source.as_renderable().visit_textures(visitor)
    }
    fn define_bindings<'a>(&'a self, builder: &mut ResourceBuilder<'a>) {
        self.source.as_renderable().define_bindings(builder)
    }
    fn uniform_buffer(&self) -> BufferRef {
        self.source.as_renderable().uniform_buffer()
    }
    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        self.source.as_renderable().with_uniform_bytes(f)
    }
    fn canonical_binding_stamp(&self) -> Option<CanonicalMaterialBindingStamp> {
        self.source.as_renderable().canonical_binding_stamp()
    }
    fn shared_storage_binding_snapshot(&self) -> Option<SharedStorageMaterialBindingSnapshot> {
        self.source
            .as_renderable()
            .shared_storage_binding_snapshot()
    }
}
struct Twin {
    node: NodeHandle,
    material: MaterialHandle,
    source: MaterialHandle,
    source_material: Arc<Material>,
}
#[derive(Default)]
pub struct DepthPrimes {
    twins: HashMap<NodeHandle, Twin>,
    assets: Option<AssetServer>,
}
impl DepthPrimes {
    /// `0 < alpha < 1` is the source tag's translucent band. Only the authored
    /// z-writing/tested, non-multiply batches are eligible.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        batches: impl IntoIterator<Item = menilla_assets::source_order_metadata::Batch>,
        depth_fill: bool,
    ) {
        self.assets.get_or_insert_with(|| assets.clone());
        let active: std::collections::HashSet<_> = batches
            .into_iter()
            .filter_map(|batch| {
                // The authored fill predicate is immutable; reject it before
                // opening the current material. Still run stale-twin cleanup
                // below when fill is disabled for this view or instance.
                if !depth_fill || !batch.primes_depth {
                    return None;
                }
                let mesh = scene.mesh(batch.node)?;
                // Same live-leaf predicate as render extraction, before opening
                // material state. The stale-twin cleanup below still runs.
                if !mesh.visible || !scene.node(batch.node)?.visible {
                    return None;
                }
                let material = assets.materials.get(mesh.material)?;
                let surface =
                    material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()?;
                let alpha = surface.instance().w;
                (alpha > 0. && alpha < 1.).then_some(batch.node)
            })
            .collect();
        let stale: Vec<_> = self
            .twins
            .keys()
            .copied()
            .filter(|node| !active.contains(node))
            .collect();
        for node in stale {
            let twin = self.twins.remove(&node).unwrap();
            scene.remove_node(twin.node);
            assets.materials.remove(twin.material);
        }
        for node in active {
            let Some(mesh) = scene.mesh(node).cloned() else {
                continue;
            };
            let handle = mesh.material;
            let Some(source) = assets.materials.get(handle) else {
                continue;
            };
            if self
                .twins
                .get(&node)
                .is_some_and(|t| t.source != handle || !Arc::ptr_eq(&t.source_material, &source))
            {
                let twin = self.twins.remove(&node).unwrap();
                scene.remove_node(twin.node);
                assets.materials.remove(twin.material);
            }
            if !self.twins.contains_key(&node) {
                let material = assets
                    .materials
                    .add(Material::new_custom(DepthPrimeMaterial {
                        source: source.clone(),
                    }));
                let mut copy = mesh.clone();
                copy.material = material;
                copy.cast_shadows = false;
                let twin = scene.add_mesh_to_parent(copy, node);
                if let Some(binding) = scene.skin_binding(node).cloned() {
                    scene.bind_skeleton(twin, binding.skeleton, binding.bind_mode);
                }
                self.twins.insert(
                    node,
                    Twin {
                        node: twin,
                        material,
                        source: handle,
                        source_material: source,
                    },
                );
            }
            let twin = &self.twins[&node];
            if let Some(weights) = scene.morph_weights(node).map(<[f32]>::to_vec) {
                scene.set_morph_weights(twin.node, weights);
            }
            if let Some(target) = scene.mesh_mut(twin.node) {
                target.geometry = mesh.geometry;
                target.set_morph_target_influences(mesh.morph_target_influences());
            }
        }
    }
    pub fn twin(&self, node: NodeHandle) -> Option<NodeHandle> {
        self.twins.get(&node).map(|t| t.node)
    }
    pub fn len(&self) -> usize {
        self.twins.len()
    }
    pub fn is_empty(&self) -> bool {
        self.twins.is_empty()
    }
}

impl Drop for DepthPrimes {
    fn drop(&mut self) {
        if let Some(assets) = &self.assets {
            for twin in self.twins.values() {
                assets.materials.remove(twin.material);
            }
        }
    }
}
