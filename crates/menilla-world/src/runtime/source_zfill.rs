//! Source depth primes are transient transparent draws of the same mesh.
//! Keep the material wrapper across alpha episodes. The source node owns the
//! geometry, transform, skin, morph weights, clocks and cutout state.
use myth::assets::{ASSET_READ_BATCH_WIDTH, AssetServer, MaterialHandle};
use myth::resources::material::{
    CanonicalMaterialBindingStamp, MaterialPipelineOverrides, MaterialPublicationGate,
    MaterialSettings, ShaderTemplateMode, SharedStorageMaterialBindingSnapshot,
    SharedStorageMaterialSources,
};
use myth::resources::texture::TextureSource;
use myth::resources::{BufferRef, ResourceBuilder, ShaderDefines};
use myth::resources::{Material, MaterialTrait, RenderableMaterialTrait};
use myth::{prelude::*, renderer::TransparentCompanion};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::{Arc, Weak};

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
    fn supports_extracted_rendering(&self) -> bool {
        self.source.as_renderable().supports_extracted_rendering()
    }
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
    fn shared_storage_sources(&self) -> Option<SharedStorageMaterialSources<'_>> {
        self.source.as_renderable().shared_storage_sources()
    }
    fn shared_storage_binding_snapshot(&self) -> Option<SharedStorageMaterialBindingSnapshot> {
        self.source
            .as_renderable()
            .shared_storage_binding_snapshot()
    }
}
struct PrimeMaterial {
    handle: MaterialHandle,
    source: Weak<Material>,
}
struct AlphaEpisode {
    material: Weak<Material>,
    revision: u64,
    active: bool,
    seen: bool,
}
#[derive(Default)]
pub(super) struct PublishedDepthCompanions {
    by_source: HashMap<NodeHandle, MaterialHandle>,
    draws: Vec<TransparentCompanion>,
}

impl PublishedDepthCompanions {
    pub(super) fn material(&self, source: NodeHandle) -> Option<MaterialHandle> {
        self.by_source.get(&source).copied()
    }

    pub(super) fn draws(&self) -> &[TransparentCompanion] {
        &self.draws
    }
}

#[derive(Default)]
pub struct DepthPrimes {
    materials: HashMap<MaterialHandle, PrimeMaterial>,
    companions: Arc<PublishedDepthCompanions>,
    alpha_episodes: HashMap<MaterialHandle, AlphaEpisode>,
    assets: Option<AssetServer>,
    asset_epoch: u64,
}
impl DepthPrimes {
    /// `0 < alpha < 1` is the source tag's translucent band. Only the authored
    /// z-writing/tested, non-multiply batches are eligible.
    pub fn sync(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        batches: impl IntoIterator<Item = menilla_assets::source_order_metadata::Batch>,
        depth_fill: bool,
    ) {
        self.sync_nodes(
            scene,
            assets,
            batches
                .into_iter()
                .filter_map(|batch| (depth_fill && batch.primes_depth).then_some(batch.node)),
        );
    }

    /// The source catalog has already checked the authored fill predicate.
    pub(super) fn sync_nodes(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        nodes: impl IntoIterator<Item = NodeHandle>,
    ) {
        self.assets.get_or_insert_with(|| assets.clone());
        self.prune_materials(assets);
        if Arc::get_mut(&mut self.companions).is_none() {
            self.companions = Arc::default();
        }
        let companions = Arc::get_mut(&mut self.companions).unwrap();
        companions.draws.clear();
        companions.by_source.clear();
        for episode in self.alpha_episodes.values_mut() {
            episode.seen = false;
        }
        let mut active = HashSet::default();
        let mut candidates = nodes.into_iter().filter_map(|node| {
            // Same live-leaf predicate as render extraction, before opening
            // material state.
            if !scene.node(node)?.visible {
                return None;
            }
            let mesh = scene.mesh(node)?;
            if !mesh.visible {
                return None;
            }
            Some((node, mesh.material))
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
        for node in active {
            let Some(handle) = scene.mesh(node).map(|mesh| mesh.material) else {
                continue;
            };
            let Some(source) = assets.materials.get(handle) else {
                continue;
            };
            let entry = self
                .materials
                .entry(handle)
                .or_insert_with(|| PrimeMaterial {
                    handle: assets
                        .materials
                        .add(Material::new_custom(DepthPrimeMaterial {
                            source: source.clone(),
                        })),
                    source: Arc::downgrade(&source),
                });
            // Source identity can change at a reserved asset slot.
            if entry.source.as_ptr() != Arc::as_ptr(&source) {
                assets.materials.remove(entry.handle);
                entry.handle = assets
                    .materials
                    .add(Material::new_custom(DepthPrimeMaterial {
                        source: source.clone(),
                    }));
                entry.source = Arc::downgrade(&source);
            }
            companions.by_source.insert(node, entry.handle);
            companions.draws.push(TransparentCompanion {
                source: node,
                material: entry.handle,
            });
        }
    }

    fn prune_materials(&mut self, assets: &AssetServer) {
        let epoch = assets.materials.global_version();
        if self.asset_epoch == epoch {
            return;
        }
        self.materials.retain(|&handle, prime| {
            let live = assets
                .materials
                .get(handle)
                .is_some_and(|current| prime.source.as_ptr() == Arc::as_ptr(&current));
            if !live {
                assets.materials.remove(prime.handle);
            }
            live
        });
        self.asset_epoch = epoch;
    }

    pub(super) fn publication(&self) -> &Arc<PublishedDepthCompanions> {
        &self.companions
    }

    pub fn material(&self, source: NodeHandle) -> Option<MaterialHandle> {
        self.companions.material(source)
    }

    pub fn draws(&self) -> &[TransparentCompanion] {
        self.companions.draws()
    }
}

impl Drop for DepthPrimes {
    fn drop(&mut self) {
        if let Some(assets) = &self.assets {
            for prime in self.materials.values() {
                assets.materials.remove(prime.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::{source_order_metadata::Batch, surface_material::WowSurfaceMaterial};

    #[test]
    fn depth_prime_episodes_keep_scene_topology_and_reuse_the_live_material() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let geometry = assets.geometries.add(Geometry::new_plane(1., 1.));
        let fade = assets
            .materials
            .add(Material::new_custom(WowSurfaceMaterial::default()));
        let opaque = assets
            .materials
            .add(Material::new_custom(WowSurfaceMaterial::default()));
        let mut mesh = Mesh::new(geometry, fade);
        mesh.init_morph_targets(2, 4);
        let source = scene.add_mesh(mesh);
        scene.set_morph_weights(source, vec![0.25, 0.75]);
        let set_alpha = |alpha| {
            assets
                .materials
                .get(fade)
                .unwrap()
                .as_custom::<WowSurfaceMaterial>()
                .unwrap()
                .set_instance(Vec4::new(1., 1., 1., alpha));
        };
        set_alpha(0.5);
        scene.flush_render_state();
        let cursor = scene.render_mutations().cursor;
        assert!(scene.acknowledge_render_mutations(cursor));
        let topology = scene.render_mutations().topology_epoch;

        let batch = Batch {
            node: source,
            order: Default::default(),
            pivot: Vec3::ZERO,
            instance: 1,
            primes_depth: true,
        };
        let mut primes = DepthPrimes::default();
        primes.sync(&scene, &assets, [batch], true);
        let first = primes
            .material(source)
            .expect("the translucent source primes");
        assert!(scene.render_mutations().entries.is_empty());
        assert_eq!(primes.draws()[0].source, source);
        let epoch = assets.materials.global_version();

        scene.mesh_mut(source).unwrap().material = opaque;
        primes.sync(&scene, &assets, [batch], true);
        assert!(primes.draws().is_empty());
        scene.mesh_mut(source).unwrap().material = fade;
        set_alpha(0.25);
        primes.sync(&scene, &assets, [batch], true);
        assert_eq!(primes.material(source), Some(first));
        assert_eq!(assets.materials.global_version(), epoch);
        assert_eq!(scene.render_mutations().topology_epoch, topology);
        assert_eq!(scene.morph_weights(source), Some(&[0.25, 0.75][..]));

        scene.remove_node(source);
        assets.materials.remove(fade);
        primes.sync(&scene, &assets, [batch], true);
        assert!(primes.draws().is_empty());
        assert!(assets.materials.get(first).is_none());
    }
}
