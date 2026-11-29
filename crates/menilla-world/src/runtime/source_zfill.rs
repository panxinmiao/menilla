//! Source depth primes are transient transparent draws of the same mesh.
//! Keep the material wrapper across alpha episodes. The source node owns the
//! geometry, transform, skin, morph weights, clocks and cutout state.
use myth::assets::{AssetServer, MaterialHandle};
use myth::resources::asset_changes::AssetChangeCursor;
use myth::resources::material::{
    CanonicalMaterialBindingStamp, MaterialPipelineOverrides, MaterialPublicationGate,
    MaterialSettings, ShaderTemplateMode, SharedStorageMaterialBindingSnapshot,
    SharedStorageMaterialSources,
};
use myth::resources::texture::TextureSource;
use myth::resources::{BufferRef, ResourceBuilder, ShaderDefines};
use myth::resources::{Material, MaterialTrait, RenderableMaterialTrait};
use myth::{prelude::*, renderer::TransparentCompanion};
use rustc_hash::FxHashMap as HashMap;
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
    alpha_episodes: HashMap<MaterialHandle, Option<MaterialHandle>>,
    cursor: AssetChangeCursor,
    edits: Vec<MaterialHandle>,
    pending: HashMap<NodeHandle, MaterialHandle>,
    #[cfg(test)]
    sampled_materials: usize,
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
        if self
            .assets
            .as_ref()
            .is_some_and(|old| !old.same_namespace(assets))
        {
            *self = Self::default();
        }
        self.assets.get_or_insert_with(|| assets.clone());
        let publications = assets.materials.publications();
        self.cursor = match publications.changes_since(self.cursor, &mut self.edits) {
            Some(frontier) => {
                for handle in &self.edits {
                    self.alpha_episodes.remove(handle);
                }
                frontier
            }
            None => {
                // The first sample and a reader that fell behind both start
                // from live material state. Keep edits after this frontier.
                self.alpha_episodes.clear();
                publications.cursor()
            }
        };
        self.prune_materials(assets);
        self.pending.clear();
        #[cfg(test)]
        {
            self.sampled_materials = 0;
        }
        for node in nodes {
            if !scene.node(node).is_some_and(|node| node.visible) {
                continue;
            }
            let Some(mesh) = scene.mesh(node).filter(|mesh| mesh.visible) else {
                continue;
            };
            let handle = mesh.material;
            let prime = if let Some(&prime) = self.alpha_episodes.get(&handle) {
                prime
            } else {
                let Some(source) = assets.materials.get(handle) else {
                    continue;
                };
                #[cfg(test)]
                {
                    self.sampled_materials += 1;
                }
                // No asset-store lock is held while the source writer finishes.
                let active = source
                    .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                    .is_some_and(|surface| {
                        let _publication = surface.publication_gate().read();
                        let alpha = surface.instance().w;
                        alpha > 0. && alpha < 1.
                    });
                let prime = active.then(|| self.prime_for(assets, handle, &source));
                self.alpha_episodes.insert(handle, prime);
                prime
            };
            if let Some(prime) = prime {
                self.pending.insert(node, prime);
            }
        }

        if self.pending != self.companions.by_source {
            // A retained packet keeps its declarations. Most alpha writes stay
            // inside the same translucent episode and leave this table intact.
            if Arc::get_mut(&mut self.companions).is_none() {
                self.companions = Arc::default();
            }
            let current = Arc::get_mut(&mut self.companions).unwrap();
            std::mem::swap(&mut current.by_source, &mut self.pending);
            current.draws.clear();
            current.draws.extend(
                current
                    .by_source
                    .iter()
                    .map(|(&source, &material)| TransparentCompanion { source, material }),
            );
        }
    }

    fn prime_for(
        &mut self,
        assets: &AssetServer,
        handle: MaterialHandle,
        source: &Arc<Material>,
    ) -> MaterialHandle {
        if let Some(previous) = self.materials.get(&handle) {
            if previous.source.as_ptr() == Arc::as_ptr(source) {
                return previous.handle;
            }
            assets.materials.remove(previous.handle);
        }
        let prime = assets
            .materials
            .add(Material::new_custom(DepthPrimeMaterial {
                source: source.clone(),
            }));
        self.materials.insert(
            handle,
            PrimeMaterial {
                handle: prime,
                source: Arc::downgrade(source),
            },
        );
        prime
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
                self.alpha_episodes.remove(&handle);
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
        let frozen = Arc::clone(primes.publication());
        primes.sync(&scene, &assets, [batch, batch], true);
        assert_eq!(primes.sampled_materials, 0);
        assert!(Arc::ptr_eq(&frozen, primes.publication()));
        set_alpha(0.3);
        primes.sync(&scene, &assets, [batch], true);
        assert_eq!(primes.sampled_materials, 1);
        assert!(Arc::ptr_eq(&frozen, primes.publication()));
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

        let replacement = WowSurfaceMaterial::default();
        replacement.set_instance(Vec3::ONE.extend(0.2));
        assets
            .materials
            .insert_ready(fade, Material::new_custom(replacement));
        primes.sync(&scene, &assets, [batch], true);
        let rebound = primes.material(source).unwrap();
        assert_ne!(first, rebound);
        assert_eq!(frozen.material(source), Some(first));
        assert!(assets.materials.get(first).is_none());
        scene.remove_node(source);
        assets.materials.remove(fade);
        primes.sync(&scene, &assets, [batch], true);
        assert!(primes.draws().is_empty());
        assert!(assets.materials.get(rebound).is_none());
    }
}
