//! Source depth primes are transient transparent draws of the same mesh.
//! Keep the material wrapper across alpha episodes. The source node owns the
//! geometry, transform, skin, morph weights, clocks and cutout state.
use menilla_assets::source_light_gpu::SourceLightBindings;
use myth::assets::{AssetServer, MaterialHandle};
use myth::resources::asset_changes::AssetChangeCursor;
use myth::resources::material::{
    CanonicalMaterialBindingStamp, MaterialPipelineOverrides, MaterialPublicationGate,
    MaterialSettings, ShaderTemplateMode, SharedStorageMaterialBindingSnapshot,
    SharedStorageMaterialSources,
};
use myth::resources::texture::TextureSource;
use myth::resources::{BufferRef, ResourceBuilder, ShaderDefines, SharedBufferSnapshot};
use myth::resources::{Material, MaterialTrait, RenderableMaterialTrait};
use myth::{prelude::*, renderer::TransparentCompanion};
use rustc_hash::FxHashMap as HashMap;
use smallvec::SmallVec;
use std::collections::hash_map::Entry;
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
    source: Weak<Material>,
    authored: f32,
    placement: Option<(Arc<SourceLightBindings>, u32)>,
    prime: Option<MaterialHandle>,
}

impl AlphaEpisode {
    fn alpha(
        &self,
        frames: &mut SmallVec<[(Arc<SourceLightBindings>, SharedBufferSnapshot); 1]>,
    ) -> f32 {
        let Some((owner, component)) = &self.placement else {
            return self.authored;
        };
        let frame = match frames
            .iter()
            .position(|(other, _)| Arc::ptr_eq(other, owner))
        {
            Some(index) => &frames[index].1,
            None => {
                frames.push((Arc::clone(owner), owner.frame.snapshot()));
                &frames.last().unwrap().1
            }
        };
        let (values, _) = frame.bytes().as_chunks::<4>();
        self.authored
            * values
                .get(*component as usize)
                .copied()
                .map_or(1., f32::from_ne_bytes)
    }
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
    cursor: AssetChangeCursor,
    edits: Vec<MaterialHandle>,
    active_pairs: Vec<(NodeHandle, MaterialHandle)>,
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
        self.sync_visible_nodes(
            scene,
            assets,
            nodes
                .into_iter()
                .filter(|&handle| scene.node(handle).is_some_and(|node| node.visible)),
        );
    }

    /// The caller has checked node visibility. Mesh visibility, material and
    /// placement alpha are sampled here.
    pub(super) fn sync_visible_nodes(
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
        #[cfg(test)]
        {
            self.sampled_materials = 0;
        }
        let mut frames = SmallVec::new();
        let mut count = 0;
        let mut changed = false;
        for node in nodes {
            let Some(mesh) = scene.mesh(node).filter(|mesh| mesh.visible) else {
                continue;
            };
            let handle = mesh.material;
            let episode = match self.alpha_episodes.entry(handle) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let Some(source) = assets.materials.get(handle) else {
                        continue;
                    };
                    #[cfg(test)]
                    {
                        self.sampled_materials += 1;
                    }
                    // The material journal covers its authored value and binding.
                    // The placement value belongs to the world buffer's own clock.
                    let (authored, placement) = source
                        .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                        .map_or((1., None), |surface| {
                            let _publication = surface.publication_gate().read();
                            (surface.instance().w, surface.placement_alpha_binding())
                        });
                    entry.insert(AlphaEpisode {
                        source: Arc::downgrade(&source),
                        authored,
                        placement,
                        prime: None,
                    })
                }
            };
            let alpha = episode.alpha(&mut frames);
            if !(alpha > 0. && alpha < 1.) {
                continue;
            }
            let prime = match episode.prime {
                Some(prime) => prime,
                None => {
                    let Some(source) = episode.source.upgrade() else {
                        continue;
                    };
                    let prime = Self::prime_for(&mut self.materials, assets, handle, &source);
                    episode.prime = Some(prime);
                    prime
                }
            };
            let pair = (node, prime);
            if self.active_pairs.get(count) != Some(&pair) {
                self.active_pairs.truncate(count);
                self.active_pairs.push(pair);
                changed = true;
            }
            count += 1;
        }

        // The retained sequence avoids hashing active nodes on stable frames.
        // Compare keyed declarations after changes so reordering or duplicate
        // candidates can still reuse the publication.
        if !changed && count == self.active_pairs.len() {
            return;
        }
        self.active_pairs.truncate(count);
        self.pending.clear();
        self.pending.extend(self.active_pairs.iter().copied());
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
        materials: &mut HashMap<MaterialHandle, PrimeMaterial>,
        assets: &AssetServer,
        handle: MaterialHandle,
        source: &Arc<Material>,
    ) -> MaterialHandle {
        if let Some(previous) = materials.get(&handle) {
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
        materials.insert(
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
    fn depth_companion_follows_placement_alpha_with_unchanged_material_revision() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        use menilla_assets::model_lighting::{LIGHT_HEADER_ROWS, ModelLightHeader};
        let mut publisher = menilla_assets::source_light_gpu::SourceLightPublisher::new();
        let lights = publisher.bindings();
        let header = ModelLightHeader {
            rows: [[0.; 4]; LIGHT_HEADER_ROWS],
        };
        let slot = lights.placement_alphas.allocate();
        let surface = WowSurfaceMaterial::default().with_source_lighting(lights);
        assert!(surface.bind_placement_alpha(&slot));
        let revision = surface.publication_gate().idle_revision().unwrap();
        let handle = assets.materials.add(Material::new_custom(surface));
        let geometry = assets.geometries.add(Geometry::new_plane(1., 1.));
        let node = scene.add_mesh(Mesh::new(geometry, handle));
        let mut primes = DepthPrimes::default();
        let mut was_active = false;
        let mut first_prime = None;
        let mut publications = Vec::new();
        for alpha in [1., 0.375, 0., 0.625, 1.] {
            slot.set(alpha);
            primes.sync_nodes(&scene, &assets, [node, node]);
            assert_eq!(primes.material(node).is_some(), was_active);
            publisher.publish_prepacked_frame(&header, &[]).unwrap();
            primes.sync_nodes(&scene, &assets, [node]);
            was_active = alpha > 0. && alpha < 1.;
            assert_eq!(primes.material(node).is_some(), was_active);
            assert_eq!(
                primes.sampled_materials, 0,
                "the placement table did not edit the material"
            );
            if let Some(prime) = primes.material(node) {
                assert_eq!(*first_prime.get_or_insert(prime), prime);
            }
            publications.push((Arc::clone(primes.publication()), primes.material(node)));
        }
        for (publication, expected) in publications {
            assert_eq!(
                publication.material(node),
                expected,
                "retained companion episode changed"
            );
        }
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(surface.publication_gate().idle_revision(), Some(revision));
        surface.set_instance(Vec4::splat(0.5));
        primes.sync_nodes(&scene, &assets, [node]);
        assert!(primes.material(node).is_some());
        assert_eq!(surface.effective_instance(), Vec4::splat(0.5));
    }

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
