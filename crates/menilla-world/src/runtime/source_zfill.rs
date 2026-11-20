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
            let Some(handle) = scene.mesh(node).map(|mesh| mesh.material) else {
                continue;
            };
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
                let Some(mut copy) = scene.mesh(node).cloned() else {
                    continue;
                };
                let material = assets
                    .materials
                    .add(Material::new_custom(DepthPrimeMaterial {
                        source: source.clone(),
                    }));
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
            sync_twin_mesh(scene, node, self.twins[&node].node);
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

// Both mutable Scene APIs conservatively publish RENDERABLE and morph dirtiness.
// Inspect the existing owners first; no-op twins must not manufacture mutations.
fn sync_twin_mesh(scene: &mut Scene, source: NodeHandle, twin: NodeHandle) {
    // None preserves the old twin weights. Some([]) is an authored component,
    // distinct from no component, and still replaces a missing/nonempty one.
    let weights = scene
        .morph_weights(source)
        .filter(|weights| scene.morph_weights(twin) != Some(*weights))
        .map(<[f32]>::to_vec);
    if let Some(weights) = weights {
        scene.set_morph_weights(twin, weights);
    }

    let (geometry, influences) = {
        let (Some(source), Some(target)) = (scene.mesh(source), scene.mesh(twin)) else {
            return;
        };
        let source_weights = source.morph_target_influences();
        let target_weights = target.morph_target_influences();
        // Match Mesh::set_morph_target_influences: it writes only the common
        // prefix and does not resize the target's morph layout.
        let count = source_weights.len().min(target_weights.len());
        (
            (source.geometry != target.geometry).then_some(source.geometry),
            (source_weights[..count] != target_weights[..count])
                .then(|| source_weights[..count].to_vec()),
        )
    };
    if geometry.is_none() && influences.is_none() {
        return;
    }
    if let Some(target) = scene.mesh_mut(twin) {
        if let Some(geometry) = geometry {
            target.geometry = geometry;
        }
        if let Some(influences) = influences {
            target.set_morph_target_influences(&influences);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::{
        source_order_metadata::Batch,
        surface_material::WowSurfaceMaterial,
    };
    use myth::scene::SceneMutationFlags;

    fn mesh(assets: &AssetServer, targets: u32) -> Mesh {
        let geometry = assets.geometries.add(Geometry::new_plane(1., 1.));
        let surface = WowSurfaceMaterial::default();
        surface.set_instance(Vec4::new(1., 1., 1., 0.5));
        let material = assets.materials.add(Material::new_custom(surface));
        let mut mesh = Mesh::new(geometry, material);
        mesh.init_morph_targets(targets, 4);
        mesh
    }

    fn batch(node: NodeHandle) -> Batch {
        Batch {
            node,
            order: Default::default(),
            pivot: Vec3::ZERO,
            instance: 1,
            primes_depth: true,
        }
    }

    fn acknowledge(scene: &mut Scene) {
        scene.flush_render_state();
        let cursor = scene.render_mutations().cursor;
        assert!(scene.acknowledge_render_mutations(cursor));
        assert!(!scene.render_mutations().requires_full_rebuild);
        assert!(scene.render_mutations().entries.is_empty());
    }

    #[test]
    fn unchanged_depth_prime_sync_preserves_render_mutation_frontier() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = scene.add_mesh(mesh(&assets, 2));
        scene.set_morph_weights(source, vec![0.25, 0.75]);
        scene.flush_render_state();
        let mut primes = DepthPrimes::default();
        primes.sync(&mut scene, &assets, [batch(source)], true);
        let twin = primes.twin(source).unwrap();
        acknowledge(&mut scene);
        let cursor = scene.render_mutations().cursor;
        let revision = scene.mesh(twin).unwrap().morph_revision();

        for _ in 0..3 {
            primes.sync(&mut scene, &assets, [batch(source)], true);
            scene.flush_render_state();
            assert_eq!(scene.render_mutations().cursor, cursor);
            assert!(scene.render_mutations().entries.is_empty());
            assert_eq!(scene.mesh(twin).unwrap().morph_revision(), revision);
            assert_eq!(scene.morph_weights(twin), Some(&[0.25, 0.75][..]));
        }
    }

    #[test]
    fn depth_prime_sync_propagates_changed_geometry_and_both_weight_owners() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = scene.add_mesh(mesh(&assets, 2));
        scene.set_morph_weights(source, vec![0.25, 0.75]);
        scene.flush_render_state();
        let mut primes = DepthPrimes::default();
        primes.sync(&mut scene, &assets, [batch(source)], true);
        let twin = primes.twin(source).unwrap();
        acknowledge(&mut scene);

        let geometry = assets.geometries.add(Geometry::new_plane(2., 2.));
        scene.mesh_mut(source).unwrap().geometry = geometry;
        scene.set_morph_weights(source, vec![0.5, 0.125]);
        // Remove the source edits from the journal so the following mutation
        // witness can only be produced by syncing the existing twin.
        acknowledge(&mut scene);
        primes.sync(&mut scene, &assets, [batch(source)], true);
        assert!(scene.render_mutations().entries.iter().any(|mutation| {
            mutation.node == twin && mutation.flags.contains(SceneMutationFlags::RENDERABLE)
        }));
        assert_eq!(scene.mesh(twin).unwrap().geometry, geometry);
        assert_eq!(scene.morph_weights(twin), Some(&[0.5, 0.125][..]));
        scene.flush_render_state();
        assert_eq!(scene.mesh(twin).unwrap().morph_target_influences(), [0.5, 0.125]);

        // With no source-level component the old path leaves the twin's
        // component alone, but a real mesh influence edit must still mirror.
        let source = scene.add_mesh(mesh(&assets, 2));
        let mut target_mesh = scene.mesh(source).unwrap().clone();
        target_mesh.init_morph_targets(1, 4);
        let target = scene.add_mesh(target_mesh);
        scene.mesh_mut(source).unwrap().set_morph_target_influences(&[0.75, 0.25]);
        acknowledge(&mut scene);
        sync_twin_mesh(&mut scene, source, target);
        assert_eq!(scene.mesh(target).unwrap().morph_target_influences(), [0.75]);
        assert_eq!(scene.morph_weights(target), None);
        assert!(scene.render_mutations().entries.iter().any(|mutation| mutation.node == target));
        acknowledge(&mut scene);
        let cursor = scene.render_mutations().cursor;
        sync_twin_mesh(&mut scene, source, target);
        assert_eq!(scene.render_mutations().cursor, cursor,
            "different morph layouts with an equal effective prefix are idle");
    }

    #[test]
    fn depth_prime_sync_preserves_absent_and_empty_scene_weights_and_retirement() {
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let source = scene.add_mesh(mesh(&assets, 1));
        let target = scene.add_mesh(mesh(&assets, 1));
        scene.set_morph_weights(target, vec![0.5]);
        acknowledge(&mut scene);
        sync_twin_mesh(&mut scene, source, target);
        assert_eq!(scene.morph_weights(target), Some(&[0.5][..]),
            "an absent source component must not clear the target component");
        scene.set_morph_weights(source, Vec::new());
        acknowledge(&mut scene);
        sync_twin_mesh(&mut scene, source, target);
        assert_eq!(scene.morph_weights(target), Some(&[][..]));
        let empty_target = scene.add_mesh(mesh(&assets, 1));
        sync_twin_mesh(&mut scene, source, empty_target);
        assert_eq!(scene.morph_weights(empty_target), Some(&[][..]),
            "Some(empty) must also create a missing target component");
        acknowledge(&mut scene);
        let cursor = scene.render_mutations().cursor;
        sync_twin_mesh(&mut scene, source, target);
        assert_eq!(scene.render_mutations().cursor, cursor);

        let mut primes = DepthPrimes::default();
        primes.sync(&mut scene, &assets, [batch(source)], true);
        let twin = primes.twin(source).unwrap();
        primes.sync(&mut scene, &assets, [batch(source)], false);
        assert_eq!(primes.twin(source), None);
        assert!(scene.node(twin).is_none());
        primes.sync(&mut scene, &assets, [batch(source)], true);
        let twin = primes.twin(source).unwrap();
        scene.remove_node(source);
        primes.sync(&mut scene, &assets, [batch(source)], true);
        assert_eq!(primes.twin(source), None);
        assert!(scene.node(twin).is_none());
    }
}
