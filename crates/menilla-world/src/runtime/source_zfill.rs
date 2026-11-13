//! Source depth-prime copies: live only during an instance alpha episode.
//! The wrapper reads the same live material; clocks, lighting and cutout logic
//! are never sampled a second time.
use myth::assets::{AssetServer, MaterialHandle, ASSET_READ_BATCH_WIDTH};
use myth::prelude::*;
use myth::resources::material::{
    CanonicalMaterialBindingStamp, MaterialPipelineOverrides, MaterialPublicationGate,
    MaterialSettings, ShaderTemplateMode, SharedStorageMaterialBindingSnapshot,
};
use myth::resources::texture::TextureSource;
use myth::resources::{BufferRef, ResourceBuilder, ShaderDefines};
use myth::resources::{Material, MaterialTrait, RenderableMaterialTrait};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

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
struct AlphaEpisode {
    material: Weak<Material>,
    revision: u64,
    active: bool,
    seen: bool,
}
#[derive(Default)]
pub struct DepthPrimes {
    twins: HashMap<NodeHandle, Twin>,
    alpha_episodes: HashMap<MaterialHandle, AlphaEpisode>,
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
        for episode in self.alpha_episodes.values_mut() {
            episode.seen = false;
        }
        let mut active = HashSet::new();
        let mut candidates = batches.into_iter().filter_map(|batch| {
            // The authored fill predicate is immutable; reject it before
            // opening the current material. Still run stale-twin cleanup
            // below when fill is disabled for this view or instance.
            if !depth_fill || !batch.primes_depth {
                return None;
            }
            // Same live-leaf predicate as render extraction, before opening
            // material state. The stale-twin cleanup below still runs.
            if !scene.node(batch.node)?.visible {
                return None;
            }
            let mesh = scene.mesh(batch.node)?;
            if !mesh.visible {
                return None;
            }
            Some((batch.node, mesh.material))
        });
        let mut chunk = Vec::with_capacity(ASSET_READ_BATCH_WIDTH);
        let mut deferred = Vec::new();
        loop {
            chunk.clear();
            chunk.extend(candidates.by_ref().take(ASSET_READ_BATCH_WIDTH));
            if chunk.is_empty() {
                break;
            }
            deferred.clear();
            let materials = assets.materials.read_lock();
            for &(node, handle) in &chunk {
                let Some(material) = materials.get_loaded(handle) else {
                    continue;
                };
                let Some(surface) =
                    material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                else {
                    continue;
                };
                // A loaded owner proves the Weak identity is current. Only a
                // revision captured with the alpha under its gate can be reused.
                let cached = self.alpha_episodes.get_mut(&handle).filter(|cached| {
                    cached.material.as_ptr() == Arc::as_ptr(&material.asset)
                        && surface.publication_gate().idle_revision() == Some(cached.revision)
                });
                let in_episode = if let Some(cached) = cached {
                    cached.seen = true;
                    cached.active
                } else if let Some(publication) = surface.publication_gate().try_read() {
                    let alpha = surface.instance().w;
                    let revision = publication.revision();
                    drop(publication);
                    let in_episode = alpha > 0. && alpha < 1.;
                    self.alpha_episodes.insert(
                        handle,
                        AlphaEpisode {
                            material: Arc::downgrade(&material.asset),
                            revision,
                            active: in_episode,
                            seen: true,
                        },
                    );
                    in_episode
                } else {
                    // A writer may itself need the asset store. Wait on its
                    // gate only after releasing this bounded storage read.
                    deferred.push((node, handle, material.asset.clone()));
                    continue;
                };
                if in_episode {
                    active.insert(node);
                }
            }
            drop(materials);
            for (node, handle, material) in deferred.drain(..) {
                let Some(surface) =
                    material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                else {
                    continue;
                };
                let publication = surface.publication_gate().read();
                let alpha = surface.instance().w;
                let revision = publication.revision();
                drop(publication);
                let in_episode = alpha > 0. && alpha < 1.;
                self.alpha_episodes.insert(
                    handle,
                    AlphaEpisode {
                        material: Arc::downgrade(&material),
                        revision,
                        active: in_episode,
                        seen: true,
                    },
                );
                if in_episode {
                    active.insert(node);
                }
            }
        }
        self.alpha_episodes.retain(|_, episode| episode.seen);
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
    /// Resolve an accepted depth copy through the existing live lease owners.
    pub fn source_for(&self, twin: NodeHandle) -> Option<NodeHandle> {
        self.twins
            .iter()
            .find_map(|(&source, lease)| (lease.node == twin).then_some(source))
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
