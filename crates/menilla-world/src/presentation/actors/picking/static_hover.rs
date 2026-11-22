//! Model-root visibility for native cursor hover. Exact mesh casts stay live.
use super::{IndexedStaticPicks, PublishedStaticModel, WorldView};
use myth::{
    prelude::{NodeHandle, Scene},
    scene::{NodeVisibilityCursor, SceneMutationBatch, SceneMutationCursor, SceneMutationFlags},
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Clone, Copy)]
struct Source {
    root: NodeHandle,
    placement: (bool, u32),
    model_index: usize,
}

#[derive(Clone, Copy)]
struct Frontier {
    residency: (u64, usize),
    topology: u64,
    visibility: NodeVisibilityCursor,
    render: SceneMutationCursor,
}

#[derive(Default)]
pub(super) struct StaticHoverIndex {
    frontier: Option<Frontier>,
    sources: Vec<Source>,
    roots: Arc<FxHashSet<NodeHandle>>,
    dependencies: FxHashMap<NodeHandle, Vec<usize>>,
    visible: BTreeSet<usize>,
}

impl StaticHoverIndex {
    pub(super) fn prepare(&mut self, view: &WorldView, scene: &Scene) -> Option<()> {
        let residency = (view.client_static_collision_revision, view.placements.len());
        self.refresh(scene, residency, || collect_sources(view))
    }

    pub(super) fn indexed<'a>(
        &mut self,
        view: &'a WorldView,
        scene: &Scene,
    ) -> Option<IndexedStaticPicks<'a>> {
        self.prepare(view, scene)?;
        let visible = self
            .visible
            .iter()
            .map(|&index| {
                let source = self.sources[index];
                let placement = view.placements.get(&source.placement)?;
                let collider = source
                    .model_index
                    .checked_sub(usize::from(source.placement.0))?;
                let (root, _) = placement.colliders.get(collider)?;
                if *root != source.root {
                    return None;
                }
                let key = placement.model_keys.get(source.model_index)?;
                let model = &view.models.get(key)?.model;
                Some(PublishedStaticModel { root: *root, model })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(IndexedStaticPicks {
            roots: self.roots.clone(),
            visible,
        })
    }

    fn refresh(
        &mut self,
        scene: &Scene,
        residency: (u64, usize),
        sources: impl FnOnce() -> Option<Vec<Source>>,
    ) -> Option<()> {
        let batch = scene.render_mutations();
        let mut affected = FxHashSet::default();
        let reusable = self.frontier.is_some_and(|previous| {
            self.changes(scene, residency, &batch, previous, &mut affected)
        });
        if reusable {
            for index in affected {
                let root = self.sources[index].root;
                if root_visible(scene, root)? {
                    self.visible.insert(index);
                } else {
                    self.visible.remove(&index);
                }
            }
        } else {
            // If scene/storage knowledge is missing, prove the current view
            // from live handles again before publishing a shortened list.
            self.frontier = None;
            self.rebuild(scene, sources()?)?;
        }
        self.frontier = Some(Frontier {
            residency,
            topology: batch.topology_epoch,
            visibility: scene.node_visibility_cursor(),
            render: batch.cursor,
        });
        Some(())
    }

    fn changes(
        &self,
        scene: &Scene,
        residency: (u64, usize),
        batch: &SceneMutationBatch<'_>,
        previous: Frontier,
        affected: &mut FxHashSet<usize>,
    ) -> bool {
        if previous.residency != residency
            || batch.requires_full_rebuild
            || !batch.covers_cursor(previous.render)
        {
            return false;
        }
        let visibility = scene.node_visibility_changes_since(previous.visibility);
        if visibility.full_scan_needed {
            return false;
        }
        let topology_changed = previous.topology != batch.topology_epoch;
        let hierarchy_flags =
            SceneMutationFlags::TOPOLOGY | SceneMutationFlags::ADDED | SceneMutationFlags::REMOVED;
        let mut saw_hierarchy = false;
        for mutation in batch
            .entries
            .iter()
            .filter(|m| m.sequence > previous.render.sequence())
        {
            if topology_changed && mutation.flags.intersects(hierarchy_flags) {
                saw_hierarchy = true;
                // The old dependency map detects detach/deletion. Walking the
                // new parent chain detects a previously foreign subtree joined
                // underneath any existing resident static root.
                if self.dependencies.contains_key(&mutation.node)
                    || reaches_static_root(scene, mutation.node, &self.roots) != Some(false)
                {
                    return false;
                }
            }
            if mutation.flags.contains(SceneMutationFlags::RENDERABLE) {
                if let Some(roots) = self.dependencies.get(&mutation.node) {
                    affected.extend(roots.iter().copied());
                }
            }
        }
        if topology_changed && !saw_hierarchy {
            return false;
        }
        for node in visibility.changed_nodes() {
            if let Some(roots) = self.dependencies.get(&node) {
                affected.extend(roots.iter().copied());
            }
        }
        true
    }

    fn rebuild(&mut self, scene: &Scene, sources: Vec<Source>) -> Option<()> {
        let mut dependencies = FxHashMap::<NodeHandle, Vec<usize>>::default();
        let mut visible = BTreeSet::new();
        let mut stack = Vec::new();
        let mut visited = FxHashSet::default();
        for (index, source) in sources.iter().enumerate() {
            if index_root(
                scene,
                source.root,
                index,
                &mut dependencies,
                &mut stack,
                &mut visited,
            )? {
                visible.insert(index);
            }
        }
        self.roots = Arc::new(sources.iter().map(|source| source.root).collect());
        self.sources = sources;
        self.dependencies = dependencies;
        self.visible = visible;
        Some(())
    }
}

fn collect_sources(view: &WorldView) -> Option<Vec<Source>> {
    let mut sources = Vec::new();
    for (&placement, row) in &view.placements {
        let start = usize::from(placement.0);
        let models = row.model_keys.iter().enumerate().skip(start);
        for ((root, _), (model_index, key)) in row.colliders.iter().zip(models) {
            view.models.get(key)?;
            sources.push(Source {
                root: *root,
                placement,
                model_index,
            });
        }
    }
    Some(sources)
}

fn reaches_static_root(
    scene: &Scene,
    start: NodeHandle,
    roots: &FxHashSet<NodeHandle>,
) -> Option<bool> {
    let mut next = Some(start);
    for _ in 0..=scene.nodes().len() {
        let Some(node) = next else { return Some(false) };
        if roots.contains(&node) {
            return Some(true);
        }
        // A vanished unrelated node can have no new parent. A vanished known
        // node was already caught in the old dependency map.
        next = scene.node(node).and_then(|view| view.parent());
    }
    None
}

fn index_root(
    scene: &Scene,
    root: NodeHandle,
    index: usize,
    dependencies: &mut FxHashMap<NodeHandle, Vec<usize>>,
    stack: &mut Vec<(NodeHandle, bool)>,
    visited: &mut FxHashSet<NodeHandle>,
) -> Option<bool> {
    stack.clear();
    visited.clear();
    let mut parents_visible = true;
    let mut next = scene.node(root)?.parent();
    while let Some(parent) = next {
        if !visited.insert(parent) {
            return None;
        }
        let node = scene.node(parent)?;
        dependencies.entry(parent).or_default().push(index);
        parents_visible &= node.visible;
        next = node.parent();
    }

    stack.push((root, parents_visible));
    let mut has_visible_mesh = false;
    while let Some((handle, parent_visible)) = stack.pop() {
        if !visited.insert(handle) {
            return None;
        }
        let node = scene.node(handle)?;
        dependencies.entry(handle).or_default().push(index);
        let visible = parent_visible && node.visible;
        has_visible_mesh |= visible && scene.mesh(handle).is_some_and(|mesh| mesh.visible);
        for &child in node.children() {
            if scene.node(child)?.parent() != Some(handle) {
                return None;
            }
            stack.push((child, visible));
        }
    }
    Some(has_visible_mesh)
}

/// Topology and storage have already been proved by the caller. Hidden
/// branches can be skipped because their nodes remain in the dependency map.
fn root_visible(scene: &Scene, root: NodeHandle) -> Option<bool> {
    let mut ancestor = Some(root);
    while let Some(handle) = ancestor {
        let node = scene.node(handle)?;
        if !node.visible {
            return Some(false);
        }
        ancestor = node.parent();
    }
    let mut stack = vec![root];
    while let Some(handle) = stack.pop() {
        let node = scene.node(handle)?;
        if node.visible {
            if scene.mesh(handle).is_some_and(|mesh| mesh.visible) {
                return Some(true);
            }
            stack.extend_from_slice(node.children());
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myth::prelude::{AssetServer, Geometry, Material, Mesh, Vec4};

    #[test]
    fn static_hover_reseats_real_mesh_visibility_and_hierarchy_changes() {
        let assets = AssetServer::new();
        let geometry = assets.geometries.add(Geometry::new_box(1., 1., 1.));
        let material = assets.materials.add(Material::new_unlit(Vec4::ONE));
        let mut scene = Scene::new();
        let hidden_parent = scene.create_node();
        let first = scene.create_node();
        let second = scene.create_node();
        scene.attach(first, hidden_parent);
        scene.edit_node(hidden_parent).set_visible(false);
        let first_mesh = scene.add_mesh_to_parent(Mesh::new(geometry, material), first);
        let second_mesh = scene.add_mesh_to_parent(Mesh::new(geometry, material), second);

        let mut index = StaticHoverIndex::default();
        let refresh = |index: &mut StaticHoverIndex, scene: &mut Scene| {
            index
                .refresh(scene, (1, 2), || {
                    Some(
                        [first, second]
                            .into_iter()
                            .enumerate()
                            .map(|(i, root)| Source {
                                root,
                                placement: (false, i as u32),
                                model_index: 0,
                            })
                            .collect(),
                    )
                })
                .unwrap();
            assert!(scene.acknowledge_render_mutations(scene.render_mutations().cursor));
        };
        let shortlist = |index: &StaticHoverIndex| {
            index
                .visible
                .iter()
                .map(|&i| index.sources[i].root)
                .collect::<Vec<_>>()
        };
        refresh(&mut index, &mut scene);
        assert_eq!(shortlist(&index), [second]);
        assert!(index.roots.contains(&first));
        let all_roots = index.roots.clone();

        scene.edit_node(hidden_parent).set_visible(true);
        scene.mesh_mut(second_mesh).unwrap().visible = false;
        refresh(&mut index, &mut scene);
        assert_eq!(shortlist(&index), [first]);
        assert!(Arc::ptr_eq(&all_roots, &index.roots));

        let unrelated = scene.create_node();
        scene.edit_node(unrelated).set_visible(false);
        refresh(&mut index, &mut scene);
        assert_eq!(shortlist(&index), [first]);
        assert!(Arc::ptr_eq(&all_roots, &index.roots));

        // An existing mesh can enter another root without a visibility event.
        scene.attach(first_mesh, second);
        refresh(&mut index, &mut scene);
        assert_eq!(shortlist(&index), [second]);
        assert!(!Arc::ptr_eq(&all_roots, &index.roots));

        scene.attach(second, unrelated);
        refresh(&mut index, &mut scene);
        assert!(shortlist(&index).is_empty());
        scene.edit_node(unrelated).set_visible(true);
        scene.add_mesh_to_parent(Mesh::new(geometry, material), first);
        refresh(&mut index, &mut scene);
        assert_eq!(shortlist(&index), [first, second]);
    }
}
