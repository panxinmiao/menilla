//! Source M2 ordering facts bound to actual instantiated mesh leaves.
use benilla_formats::{BatchOrder, ModelBlend, RenderSubmesh};
use myth::prelude::*;
use myth::scene::{BehaviorMetadata, BehaviorOwner};
use std::sync::{
    atomic::{AtomicU64, Ordering},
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
    pub root: NodeHandle,
    pub batches: Vec<Batch>,
    pub parent_key: Mutex<Option<NodeHandle>>,
}
impl SceneLogic for Bindings {}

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
    let id = format!("wow-transparent-order-{root:?}");
    if scene.behavior_instances().any(|b| b.metadata().id == id) {
        return;
    }
    static INSTANCES: AtomicU64 = AtomicU64::new(1);
    let instance = INSTANCES.fetch_add(1, Ordering::Relaxed);
    let attachments = ranges
        .iter()
        .cloned()
        .map(|range| (range, INSTANCES.fetch_add(1, Ordering::Relaxed)))
        .collect::<Vec<_>>();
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
    let batches = meshes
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
        .collect::<Vec<_>>();
    if batches.is_empty() {
        return;
    }
    let mut owner = BehaviorMetadata::new(id);
    owner.owner = BehaviorOwner::Node(root);
    scene
        .add_behavior(
            owner,
            Bindings {
                root,
                batches,
                parent_key: Mutex::new(None),
            },
        )
        .expect("source-order owner is live and its ID is unique");
}

pub fn set_parent_key(scene: &Scene, root: NodeHandle, parent: NodeHandle) {
    if let Some(binding) = scene
        .behavior_instances()
        .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
        .find(|b| b.root == root)
    {
        *binding
            .parent_key
            .lock()
            .expect("source sort parent poisoned") = Some(parent);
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
