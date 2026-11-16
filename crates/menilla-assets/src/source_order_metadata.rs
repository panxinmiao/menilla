//! Source M2 ordering facts bound to actual instantiated mesh leaves.
use benilla_formats::{BatchOrder, ModelBlend, RenderSubmesh};
use myth::prelude::*;
use myth::scene::{BehaviorMetadata, BehaviorOwner};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};

#[derive(Clone, Copy)]
pub struct Batch {
    pub node: NodeHandle,
    pub order: BatchOrder,
    pub pivot: Vec3,
    pub instance: u64,
    pub primes_depth: bool,
}
pub struct Bindings {
    root: NodeHandle,
    batches: Vec<Batch>,
    parent_key: Mutex<Option<NodeHandle>>,
    no_depth_fill: AtomicBool,
}
impl SceneLogic for Bindings {}

static METADATA_REVISION: AtomicU64 = AtomicU64::new(1);

/// Source-sort facts changed through the shared-scene setters below. Scene
/// membership and mutable behavior borrowing have their own engine revisions.
/// A change in another scene conservatively invalidates this revision too.
pub fn metadata_revision() -> u64 {
    METADATA_REVISION.load(Ordering::Acquire)
}

fn metadata_changed() {
    METADATA_REVISION
        .fetch_update(Ordering::Release, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .expect("source-sort metadata revision exhausted");
}

impl Bindings {
    pub fn new(root: NodeHandle, batches: Vec<Batch>) -> Self {
        Self {
            root,
            batches,
            parent_key: Mutex::new(None),
            no_depth_fill: AtomicBool::new(false),
        }
    }

    pub fn root(&self) -> NodeHandle {
        self.root
    }

    pub fn batches(&self) -> &[Batch] {
        &self.batches
    }

    pub fn parent_key(&self) -> Option<NodeHandle> {
        *self.parent_key.lock().expect("source sort parent poisoned")
    }

    pub fn no_depth_fill(&self) -> bool {
        self.no_depth_fill.load(Ordering::Relaxed)
    }
}

fn same_batches(left: &[Batch], right: &[Batch]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.node == right.node
                && left.order == right.order
                && left.pivot.to_array().map(f32::to_bits)
                    == right.pivot.to_array().map(f32::to_bits)
                && left.instance == right.instance
                && left.primes_depth == right.primes_depth
        })
}

/// Install once after instantiation, before rendering. WMO batches have no M2
/// order and remain ordinary transparent draws.
pub fn install<'a>(
    scene: &mut Scene,
    root: NodeHandle,
    meshes: impl IntoIterator<Item = &'a RenderSubmesh>,
    metadata: Option<&serde_json::Value>,
) {
    let ranges = metadata
        .and_then(|m| m["appearance"]["attachments"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let start = row["mesh_start"].as_u64()? as usize;
            let count = row["mesh_count"].as_u64()? as usize;
            Some(start..start.checked_add(count)?)
        })
        .collect::<Vec<_>>();
    install_ranges(scene, root, meshes, &ranges);
}

pub(crate) fn install_ranges<'a>(
    scene: &mut Scene,
    root: NodeHandle,
    meshes: impl IntoIterator<Item = &'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>],
) {
    install_ranges_impl(scene,root,meshes,ranges,None)
}
fn install_ranges_impl<'a>(
    scene: &mut Scene, root: NodeHandle, meshes: impl IntoIterator<Item=&'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>], exact: Option<&[(usize,NodeHandle)]>,
) {
    let id = format!("wow-transparent-order-{root:?}");
    if scene.behavior_instances().any(|b| b.metadata().id == id) {
        return;
    }
    let batches = gather_batches(scene, root, meshes, ranges, &[], exact);
    if batches.is_empty() {
        return;
    }
    let mut owner = BehaviorMetadata::new(id);
    owner.owner = BehaviorOwner::Node(root);
    // Source M2SortLink is passive metadata; rendering reads it without a simulation callback.
    owner.enabled = false;
    scene
        .add_behavior(
            owner,
            Bindings::new(root, batches),
        )
        .expect("source-order owner is live and its ID is unique");
}

fn gather_batches<'a>(
    scene: &Scene,
    root: NodeHandle,
    meshes: impl IntoIterator<Item = &'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>],
    previous: &[Batch],
    exact: Option<&[(usize,NodeHandle)]>,
) -> Vec<Batch> {
    static INSTANCES: AtomicU64 = AtomicU64::new(1);
    let instance = previous.first().map_or_else(
        || INSTANCES.fetch_add(1, Ordering::Relaxed),
        |batch| batch.instance,
    );
    let legacy;
    let nodes = if let Some(exact)=exact { exact } else {
    let mut nodes = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some(value) = scene.node(node) {
            pending.extend_from_slice(value.children());
            if scene.mesh(node).is_some() {
                let parse = |name: &str| {
                    name.strip_prefix("batch_")
                        .and_then(|s| s.split('_').next())
                        .or_else(|| name.strip_prefix("native_batch_"))?
                        .parse::<usize>()
                        .ok()
                };
                let batch = scene
                    .name(node)
                    .and_then(parse)
                    .or_else(|| scene.mesh(node).and_then(|m| parse(&m.name)));
                if let Some(batch) = batch {
                    nodes.push((batch, node));
                }
            }
        }
    }
        legacy=nodes;
        &legacy
    };
    let attachments = ranges
        .iter()
        .cloned()
        .map(|range| {
            let surviving = nodes
                .iter()
                .filter(|(index, _)| range.contains(index))
                .find_map(|(_, node)| {
                    previous
                        .iter()
                        .find(|batch| batch.node == *node)
                        .map(|batch| batch.instance)
                });
            (
                range,
                surviving.unwrap_or_else(|| INSTANCES.fetch_add(1, Ordering::Relaxed)),
            )
        })
        .collect::<Vec<_>>();
    meshes
        .into_iter()
        .enumerate()
        .filter_map(|(index, mesh)| {
            let order = mesh.order?;
            let node = nodes.iter().find(|(batch, _)| *batch == index)?.1;
            Some(Batch {
                node,
                order,
                // Current native publication retains full model-local vertices
                // and skinning. Unlike an upstream detached BillboardCard,
                // this leaf has not been rebased about the billboard pivot.
                pivot: Vec3::ZERO,
                instance: attachments
                    .iter()
                    .find(|(range, _)| range.contains(&index))
                    .map_or(instance, |(_, id)| *id),
                primes_depth: !mesh.no_depth_write
                    && !mesh.no_depth_test
                    && !matches!(mesh.blend, ModelBlend::Mod | ModelBlend::Mod2x),
            })
        })
        .collect::<Vec<_>>()
}

/// Rebind mesh leaves while retaining the living body/item instance keys and flags.
pub(crate) fn rebind_ranges<'a>(
    scene: &mut Scene,
    root: NodeHandle,
    meshes: impl IntoIterator<Item = &'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>],
) {
    rebind_ranges_impl(scene,root,meshes,ranges,None)
}
pub(crate) fn rebind_ranges_with_nodes<'a>(
    scene: &mut Scene, root: NodeHandle, meshes: impl IntoIterator<Item=&'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>], nodes: &[(usize,NodeHandle)],
) {
    rebind_ranges_impl(scene,root,meshes,ranges,Some(nodes))
}
fn rebind_ranges_impl<'a>(
    scene: &mut Scene, root: NodeHandle, meshes: impl IntoIterator<Item=&'a RenderSubmesh>,
    ranges: &[std::ops::Range<usize>], exact: Option<&[(usize,NodeHandle)]>,
) {
    let previous = scene
        .behavior_instances()
        .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
        .find(|b| b.root == root)
        .map(|b| b.batches.clone());
    let Some(previous) = previous else {
        install_ranges_impl(scene, root, meshes, ranges, exact);
        return;
    };
    let batches = gather_batches(scene, root, meshes, ranges, &previous, exact);
    if let Some(binding) =
        scene.behavior_mut::<Bindings>(&format!("wow-transparent-order-{root:?}"))
    {
        if !same_batches(&binding.batches, &batches) {
            binding.batches = batches;
            metadata_changed();
        }
    }
}

pub fn set_parent_key(scene: &Scene, root: NodeHandle, parent: NodeHandle) {
    if let Some(binding) = scene
        .behavior_instances()
        .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
        .find(|b| b.root == root)
    {
        let mut current = binding
            .parent_key
            .lock()
            .expect("source sort parent poisoned");
        if *current != Some(parent) {
            *current = Some(parent);
            metadata_changed();
        }
    }
}

/// Source model creation flag 4: a ModelFFX backdrop sorts each batch by its
/// centre and has no depth-prime twin. Models standing beside it keep their law.
pub fn set_no_depth_fill(scene: &Scene, root: NodeHandle, no_fill: bool) {
    if let Some(binding) = scene
        .behavior_instances()
        .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
        .find(|b| b.root == root)
    {
        if binding.no_depth_fill.swap(no_fill, Ordering::Relaxed) != no_fill {
            metadata_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_native_appearance_keeps_attachment_instances_on_actual_mesh_leaves() {
        let assets = AssetServer::new();
        let mut decoded = crate::DecodedModel::static_mesh(
            "sort-instance",
            vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            vec![[0., 0., 1.]; 3],
            vec![[0., 0.]; 3],
            vec![0, 1, 2],
            vec![255; 4],
            [1, 1],
        )
        .unwrap();
        decoded.meshes[0].order = Some(BatchOrder::default());
        let batch = decoded.meshes[0].clone();
        decoded.meshes.extend([batch.clone(), batch]);
        decoded.metadata["appearance"]["attachments"] = serde_json::json!([
            {"mesh_start":1,"mesh_count":2}
        ]);
        let appearance = crate::NativeAppearance {
            key: "sort-instance".into(),
            model: serde_json::Value::Null,
            decoded: std::sync::Arc::new(decoded),
        };
        let first = crate::publish_appearance(&assets, &appearance).unwrap();
        let cached = crate::publish_appearance(&assets, &appearance).unwrap();
        assert_eq!(first.handle, cached.handle);
        let mut scene = Scene::new();
        let root = scene.instantiate(&assets.prefabs.get(cached.handle).unwrap());
        let camera = scene.add_camera(Camera::new_perspective(45., 1., 0.1));
        cached
            .attach_runtime(
                &mut scene,
                &assets,
                root,
                camera,
                crate::SharedSceneClock::default(),
                crate::material_animation::ModelAnimationKind::PlacedDoodad,
            )
            .unwrap();
        let bound = scene
            .behavior_instances()
            .find_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
            .unwrap();
        assert_eq!(bound.batches.len(), 3);
        assert_ne!(
            bound.batches[0].instance, bound.batches[1].instance,
            "equipment is its own source sort instance"
        );
        assert_eq!(
            bound.batches[1].instance, bound.batches[2].instance,
            "all batches in one item retain one instance key"
        );
        for batch in &bound.batches {
            assert!(scene.mesh(batch.node).is_some(), "bind actual split leaves");
            assert_eq!(
                batch.pivot,
                Vec3::ZERO,
                "native leaves retain full bind positions"
            );
        }
    }
}
