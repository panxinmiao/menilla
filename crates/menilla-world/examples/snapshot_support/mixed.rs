use anyhow::{Context, Result, ensure};
use menilla_assets::{
    source_order_metadata::{Batch, Bindings, set_no_depth_fill},
    static_gx::{StaticGxFrame, StaticGxPass},
    surface_material::WowSurfaceMaterial,
};
use menilla_world::{
    WorldView,
    runtime::source_order::{FrozenSourceOrder, SourceOrder},
    snapshot_fixture::{GxBakeCache, GxSource},
};
use myth::{
    assets::AssetServer,
    prelude::*,
    renderer::{
        ExtractedView, OpaqueDrawIdentity, OpaqueDrawReplacementCohort,
        graph::FrameComposer,
        graph::core::{HookDepthRequirement, HookStage},
    },
    scene::{BehaviorMetadata, BehaviorOwner, SceneFrame},
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
};

pub struct Mixed {
    leaves: HashMap<NodeHandle, NodeHandle>,
    anchors: Vec<(NodeHandle, NodeHandle)>,
    translucent: Vec<NodeHandle>,
    gx_cache: GxBakeCache,
    order: SourceOrder,
    live_gx: StaticGxPass,
    extracted_gx: StaticGxPass,
}

#[derive(Clone)]
pub struct GxPublication {
    frame: StaticGxFrame,
    draws: Vec<OpaqueDrawIdentity>,
}

impl GxPublication {
    fn cohort(&self, scene: u32) -> Result<OpaqueDrawReplacementCohort> {
        Ok(
            OpaqueDrawReplacementCohort::new(scene, self.draws.clone())?
                .with_depth_only_ownership(),
        )
    }

    pub fn wire_extracted<'a>(
        self,
        gx: &'a mut StaticGxPass,
        view: ExtractedView<'a>,
        scene: u32,
        order: FrozenSourceOrder,
        ordered_count: &'a Cell<usize>,
    ) -> Result<ExtractedView<'a>> {
        let cohort = self.cohort(scene)?;
        let ticket = cohort.id();
        gx.install_frame(self.frame);
        Ok(view
            .with_transparent_order_provider(move |view| {
                let order = order
                    .resolve(view)
                    .expect("same projected publication and accepted draws");
                ordered_count.set(order.len());
                order
            })
            .with_opaque_draw_replacement(cohort)
            .add_custom_pass_with_depth(
                HookStage::BeforeOpaque,
                HookDepthRequirement::OpaqueDepthAttachment,
                move |graph, bb| gx.wire_extracted(graph, bb, ticket),
            ))
    }
}

impl Mixed {
    pub fn install(
        world: &WorldView,
        source: &Scene,
        assets: &AssetServer,
        projection: &mut Scene,
    ) -> Result<Self> {
        let gx = GxSource::collect(world, source, assets)?;
        let mut leaves = HashMap::new();
        for node in gx.drawn_leaves() {
            add_leaf(source, projection, &mut leaves, node)?;
        }
        ensure!(!leaves.is_empty(), "no admitted WMO GX leaves in fixture");

        let bindings: Vec<_> = source
            .behavior_instances()
            .filter_map(|behavior| {
                (behavior.logic() as &dyn std::any::Any).downcast_ref::<Bindings>()
            })
            .collect();
        let roots = bindings
            .iter()
            .map(|binding| binding.root())
            .collect::<HashSet<_>>();
        let mut anchors = Vec::new();
        let mut translucent = Vec::new();
        for binding in bindings {
            let source_root = binding.root();
            // Scope to independent authored M2 instances. A detached attachment
            // would need the enclosing model's entire parent-sort chain.
            let mut parent = source.node(source_root).and_then(|node| node.parent());
            let mut enclosing_root = false;
            while let Some(node) = parent {
                if roots.contains(&node) {
                    enclosing_root = true;
                    break;
                }
                parent = source.node(node).and_then(|node| node.parent());
            }
            if enclosing_root || binding.parent_key().is_some() {
                continue;
            }
            let mut batches = Vec::new();
            for batch in binding.batches() {
                if !accept_translucent(source, assets, batch.node) {
                    continue;
                }
                let node = add_leaf(source, projection, &mut leaves, batch.node)?;
                translucent.push(node);
                batches.push(Batch { node, ..*batch });
            }
            if batches.is_empty() {
                continue;
            }
            let root = projection.add_node(Node::new());
            anchors.push((source_root, root));
            let mut info = BehaviorMetadata::new(format!("fixture source order {root:?}"));
            info.owner = BehaviorOwner::Node(root);
            info.enabled = false;
            projection.add_behavior(info, Bindings::new(root, batches))?;
            set_no_depth_fill(projection, root, binding.no_depth_fill());
        }
        ensure!(
            !translucent.is_empty(),
            "no rigid M2 translucent source leaves in fixture"
        );
        Ok(Self {
            leaves,
            anchors,
            translucent,
            gx_cache: GxBakeCache::default(),
            order: SourceOrder::default(),
            live_gx: StaticGxPass::default(),
            extracted_gx: StaticGxPass::default(),
        })
    }

    pub fn prepare(
        &mut self,
        world: &WorldView,
        source: &Scene,
        assets: &AssetServer,
        projection: &mut Scene,
    ) -> Result<GxPublication> {
        for (&from, &to) in &self.leaves {
            let mesh = source.mesh(from).context("mixed source mesh retired")?;
            let projected = projection
                .mesh(to)
                .context("mixed projected mesh retired")?;
            if (&mesh.geometry, &mesh.material, mesh.visible)
                != (&projected.geometry, &projected.material, projected.visible)
            {
                projection.set_mesh(to, mesh.clone());
            }
            let visible = source
                .node(from)
                .context("mixed source leaf retired")?
                .visible;
            projection.edit_node(to).set_visible(visible);
            sync_transform(source, projection, from, to)?;
        }
        for &(from, to) in &self.anchors {
            sync_transform(source, projection, from, to)?;
        }
        self.order.prepare_scene(projection, assets);
        let (frame, draws) =
            GxSource::collect(world, source, assets)?.publish(&mut self.gx_cache, &self.leaves)?;
        ensure!(!draws.is_empty(), "no retained WMO claims in this frame");
        Ok(GxPublication { frame, draws })
    }

    pub fn freeze_order(
        &self,
        frame: &SceneFrame<'_>,
        camera: Affine3A,
    ) -> Result<FrozenSourceOrder> {
        self.order.freeze(frame, camera)
    }

    pub fn wire_live<'a>(
        &'a mut self,
        composer: FrameComposer<'a>,
        publication: GxPublication,
        frame: &SceneFrame<'_>,
        assets: &'a AssetServer,
        camera: Affine3A,
    ) -> Result<FrameComposer<'a>> {
        let frozen = self.order.freeze(frame, camera)?;
        let cohort = publication.cohort(frame.id().scene_id())?;
        let ticket = cohort.id();
        self.live_gx.install_frame(publication.frame);
        let order = &mut self.order;
        let gx = &mut self.live_gx;
        Ok(composer
            .with_transparent_companions(frozen.depth_companions())
            .with_transparent_order_provider(move |view| order.resolve_frozen(&frozen, view))
            .with_opaque_draw_replacement(cohort)
            .add_custom_pass_with_depth(
                HookStage::BeforeOpaque,
                HookDepthRequirement::OpaqueDepthAttachment,
                move |graph, bb| gx.wire(graph, bb, assets, ticket),
            ))
    }

    pub fn wire_extracted<'a>(
        &'a mut self,
        view: ExtractedView<'a>,
        publication: GxPublication,
        scene: u32,
        order: FrozenSourceOrder,
        ordered_count: &'a Cell<usize>,
    ) -> Result<ExtractedView<'a>> {
        publication.wire_extracted(&mut self.extracted_gx, view, scene, order, ordered_count)
    }

    pub fn evidence(&self, tick: u32, ordered: usize) -> Result<Value> {
        self.evidence_with_extracted(tick, ordered, &self.extracted_gx.stats())
    }

    pub fn live_witness(&self) -> (Value, usize) {
        (self.live_gx.stats(), self.order.last_order().len())
    }

    pub fn evidence_with_extracted(
        &self,
        tick: u32,
        ordered: usize,
        extracted: &Value,
    ) -> Result<Value> {
        let live = self.live_gx.stats();
        for record in [&live, extracted] {
            ensure!(
                record["replacement_frames"].as_u64() == Some(u64::from(tick))
                    && record["last_replaced_items"]
                        .as_u64()
                        .is_some_and(|count| count > 0)
                    && record["texture_layer_copies"]
                        .as_u64()
                        .is_some_and(|count| count > 0),
                "retained textured GX did not draw on frame {tick}: {record}"
            );
        }
        ensure!(
            ordered > 0 && ordered == self.order.last_order().len(),
            "no matching source order on frame {tick}: live {}, extracted {ordered}",
            self.order.last_order().len()
        );
        Ok(json!({
            "ordinary_gx_items": live["last_replaced_items"],
            "extracted_gx_items": extracted["last_replaced_items"],
            "extracted_gx_texture_copies_total": extracted["texture_layer_copies"],
            "source_order_entries": ordered,
            "source_depth_twins": self.order.last_order().iter().filter(|(_, is_twin)| *is_twin).count(),
        }))
    }

    pub fn hide_translucent(&mut self, projection: &mut Scene, assets: &AssetServer) {
        for &node in &self.translucent {
            projection.edit_node(node).set_visible(false);
        }
        self.order.prepare_scene(projection, assets);
    }
}

fn accept_translucent(scene: &Scene, assets: &AssetServer, node: NodeHandle) -> bool {
    let Some(mesh) = scene.mesh(node) else {
        return false;
    };
    if scene.skin_binding(node).is_some()
        || scene.morph_weights(node).is_some()
        || !assets
            .geometries
            .get(mesh.geometry)
            .is_some_and(|geometry| !geometry.has_morph_targets())
    {
        return false;
    }
    assets.materials.get(mesh.material).is_some_and(|material| {
        material.as_custom::<WowSurfaceMaterial>().is_some()
            && matches!(
                material.settings().alpha_mode,
                AlphaMode::Blend | AlphaMode::BlendMask
            )
    })
}

fn add_leaf(
    source: &Scene,
    projection: &mut Scene,
    leaves: &mut HashMap<NodeHandle, NodeHandle>,
    from: NodeHandle,
) -> Result<NodeHandle> {
    let mesh = source.mesh(from).context("missing mixed source mesh")?;
    Ok(*leaves
        .entry(from)
        .or_insert_with(|| projection.add_mesh(mesh.clone())))
}

fn sync_transform(
    source: &Scene,
    projection: &mut Scene,
    from: NodeHandle,
    to: NodeHandle,
) -> Result<()> {
    let matrix = source
        .world_transform(from)
        .context("missing mixed source transform")?;
    ensure!(matrix.is_finite(), "invalid mixed source transform");
    projection.set_node_local_affine_override(to, Some(matrix));
    Ok(())
}
