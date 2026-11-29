//! M2 batch order (`0x70ae10`) for actual Myth scene draws. Native particles
//! and ribbons keep their existing far/near passes; this is not cross-kind FX
//! interleaving. Each view computes its own distances without changing clocks.
use super::source_zfill::{DepthPrimes, PublishedDepthCompanions};
use benilla_formats::{BatchOrder, TransparentElement, transparent_cmp};
use menilla_assets::source_order_metadata::{Batch, Bindings, metadata_revision};
use myth::{
    prelude::*,
    renderer::{
        ExtractedTransparentOrderView, TransparentCompanion, TransparentDrawIdentity,
        TransparentOrderCohort, TransparentOrderDraw, TransparentOrderEntry, TransparentOrderView,
    },
    scene::{
        NodeVisibilityCursor, SceneFrame, SceneFrameId, SceneMutationBatch, SceneMutationCursor,
    },
};
use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use smallvec::SmallVec;
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// One prepare call's observations, never an invalidation authority or a clock.
/// Mask bits: cold=1, scene=2, structure=4, access=8, metadata=16, length=32.
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct SourceOrderCollectDiagnostics {
    pub revision_check_ns: u64,
    pub catalog_rebuild_ns: u64,
    pub leaf_visibility_ns: u64,
    pub catalog_rebuilds: u32,
    pub invalidation_mask: u8,
    pub previous_revision: Option<(u32, u64, u64, u64, usize)>,
    pub current_revision: (u32, u64, u64, u64, usize),
    pub behaviors_scanned: usize,
    pub bindings_scanned: usize,
    pub batches_scanned: usize,
    pub visibility_catalog_reset: bool,
    pub visibility_frontier_invalid: bool,
    pub visibility_full_scan: bool,
    pub visibility_rows_scanned: usize,
    pub visibility_events_scanned: usize,
    pub visibility_rows_updated: usize,
}
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
impl SourceOrderCollectDiagnostics {
    pub fn stages_ns(self) -> [(&'static str, u64); 3] {
        [
            ("source_order_revision_check", self.revision_check_ns),
            ("source_order_catalog_rebuild", self.catalog_rebuild_ns),
            ("source_order_leaf_visibility", self.leaf_visibility_ns),
        ]
    }
}

#[derive(Default)]
pub struct SourceOrder {
    no_depth_fill: bool,
    primes: DepthPrimes,
    last: Vec<(NodeHandle, bool)>,
    catalog_revision: Option<(u32, u64, u64, u64, usize)>,
    catalog: Arc<OrderCatalog>,
    anchor_links: AnchorLinks,
    leaf_visibility_cursor: Option<NodeVisibilityCursor>,
    leaf_visibility: Vec<bool>,
    phase_times: [Duration; 5],
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    collect_diagnostics: SourceOrderCollectDiagnostics,
}

#[derive(Default)]
struct OrderCatalog {
    batches: Vec<CatalogBatch>,
    roots: Vec<(NodeHandle, Option<NodeHandle>)>,
    rows_by_node: HashMap<NodeHandle, SmallVec<[usize; 1]>>,
    depth_candidates: Vec<(usize, NodeHandle)>,
    parents: HashMap<NodeHandle, Option<NodeHandle>>,
    no_fill_roots: HashSet<NodeHandle>,
}

struct CatalogBatch {
    anchor: usize,
    batch: Batch,
}

/// Sort metadata and depth-companion requests for a prepared world view.
/// The main window still reads transforms from the matching borrowed scene
/// once its draw preparation has determined which leaves it needs to sort.
pub(crate) struct PreparedSourceOrder {
    scene_id: u32,
    camera_world: Affine3A,
    catalog: Arc<OrderCatalog>,
    anchor_links: AnchorLinks,
    companions: Arc<PublishedDepthCompanions>,
}

impl PreparedSourceOrder {
    pub(crate) fn depth_companions(&self) -> &[TransparentCompanion] {
        self.companions.draws()
    }
}
#[derive(Clone, Copy)]
struct RootAnchor {
    position: Vec3,
    no_fill: bool,
}

/// Model ownership is structural. Only the linked node's translation belongs
/// to the current pose. A prepared view keeps the links for its own catalog.
#[derive(Clone, Default)]
struct AnchorLinks {
    nodes: Arc<[(NodeHandle, bool)]>,
    frontier: Option<(u64, SceneMutationCursor)>,
}

impl AnchorLinks {
    fn refresh(&mut self, catalog: &OrderCatalog, scene: &Scene) {
        let batch = scene.render_mutations();
        let current = (batch.topology_epoch, batch.cursor);
        let reusable = self.frontier.is_some_and(|(epoch, cursor)| {
            epoch == batch.topology_epoch
                && (cursor == batch.cursor
                    || (!batch.requires_full_rebuild && batch.covers_cursor(cursor)))
        });
        if !reusable {
            self.nodes = (0..catalog.roots.len())
                .map(|index| catalog.key_node(scene, index))
                .collect();
        }
        self.frontier = Some(current);
    }

    /// Late edits between prepare and publication must still use the live
    /// hierarchy. World positions are always sampled from the supplied scene.
    fn for_batch(&self, batch: SceneMutationBatch<'_>) -> Option<&[(NodeHandle, bool)]> {
        (self.frontier == Some((batch.topology_epoch, batch.cursor))).then_some(&self.nodes)
    }
}

#[derive(Clone, Copy)]
struct RootFacts {
    no_fill: bool,
    key_depth: f32,
    view_depth: f32,
}
#[derive(Clone, Copy)]
struct LeafDraw {
    draw: TransparentDrawIdentity,
    band: f32,
}

struct LeafDraws {
    world: Affine3A,
    draws: [Option<LeafDraw>; 2],
}

#[derive(Clone, Copy)]
struct Key {
    order: BatchOrder,
    key_depth: f32,
    batch_depth: f32,
    fill_copy: bool,
    instance: u64,
    band: f32,
    view_depth: f32,
    draw: TransparentDrawIdentity,
}
impl Key {
    fn element(&self) -> TransparentElement<'_> {
        TransparentElement {
            order: &self.order,
            key_depth: self.key_depth,
            batch_depth: self.batch_depth,
            fill_copy: self.fill_copy,
            instance: self.instance,
        }
    }

    fn entry(self) -> TransparentOrderEntry {
        TransparentOrderEntry {
            draw: self.draw,
            merge_depth: self.view_depth + self.band,
        }
    }
}

/// Source metadata and anchors owned by the exact scene publication. The
/// renderer supplies current leaf transforms and material ordering facts only
/// for physically admitted transparent draws.
pub struct FrozenSourceOrder {
    frame_id: SceneFrameId,
    camera_world: Affine3A,
    catalog: Arc<OrderCatalog>,
    anchors: Vec<Option<RootAnchor>>,
    companions: Arc<PublishedDepthCompanions>,
}

impl FrozenSourceOrder {
    pub fn depth_companions(&self) -> &[TransparentCompanion] {
        self.companions.draws()
    }

    pub fn anchor_count(&self) -> usize {
        self.anchors.len()
    }

    /// Apply accepted pipeline facts and transforms after physical draw preparation.
    pub fn resolve(
        &self,
        view: ExtractedTransparentOrderView<'_>,
    ) -> anyhow::Result<TransparentOrderCohort> {
        let entries = self
            .sorted_keys(
                view.frame,
                view.draws,
                |index| view.world_transform(index),
                |index| view.is_companion(index),
            )?
            .into_iter()
            .map(Key::entry)
            .collect();
        Ok(TransparentOrderCohort::new(view.frame.scene_id(), entries)?)
    }

    fn sorted_keys(
        &self,
        frame_id: SceneFrameId,
        draws: &[TransparentOrderDraw],
        world_transform: impl Fn(usize) -> Option<Affine3A>,
        is_companion: impl Fn(usize) -> Option<bool>,
    ) -> anyhow::Result<Vec<Key>> {
        anyhow::ensure!(
            frame_id == self.frame_id,
            "source-order publication mismatch"
        );
        let mut accepted = HashMap::<_, [Option<usize>; 2]>::default();
        for (index, draw) in draws.iter().enumerate() {
            if !self.catalog.rows_by_node.contains_key(&draw.draw.node)
                || !matches!(draw.alpha_mode, AlphaMode::Blend | AlphaMode::BlendMask)
            {
                continue;
            }
            let companion =
                is_companion(index).expect("accepted draw belongs to the extracted view");
            if companion && self.companions.material(draw.draw.node) != Some(draw.draw.material) {
                continue;
            }
            let slots = accepted.entry(draw.draw.node).or_default();
            let slot = &mut slots[usize::from(companion)];
            anyhow::ensure!(
                slot.is_none(),
                "multiple source draws in one accepted leaf role"
            );
            *slot = Some(index);
        }
        let rows = self.catalog.accepted_rows(accepted.keys().copied());
        let mut keys = self.catalog.capture_keys(
            self.camera_world,
            rows,
            |node| {
                let indices = *accepted.get(&node)?;
                let index = indices.into_iter().flatten().next()?;
                Some(LeafDraws {
                    world: world_transform(index).expect("accepted draw has a sealed transform"),
                    draws: indices.map(|index| {
                        let draw = draws.get(index?)?;
                        Some(LeafDraw {
                            draw: draw.draw,
                            band: draw.transparent_sort_bias.unwrap_or(0.),
                        })
                    }),
                })
            },
            |anchor| self.anchors[anchor],
        );
        sort_keys(&mut keys);
        Ok(keys)
    }
}
impl SourceOrder {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub fn collect_diagnostics(&self) -> SourceOrderCollectDiagnostics {
        self.collect_diagnostics
    }
    pub fn timings(&self) -> Option<[(&'static str, Duration); 5]> {
        profile_order().then_some([
            ("source_order_collect", self.phase_times[0]),
            ("source_order_depth_primes", self.phase_times[1]),
            ("source_order_flush", self.phase_times[2]),
            ("source_order_keys", self.phase_times[3]),
            ("source_order_sort", self.phase_times[4]),
        ])
    }
    pub fn preview() -> Self {
        Self {
            no_depth_fill: true,
            ..Default::default()
        }
    }
    pub fn depth_primes(&self) -> usize {
        self.depth_companions().len()
    }
    pub fn depth_companions(&self) -> &[TransparentCompanion] {
        self.primes.draws()
    }
    /// Last resolved M2 subsequence for this view, with each depth-copy flag.
    pub fn last_order(&self) -> &[(NodeHandle, bool)] {
        &self.last
    }
    /// Publish source metadata and this frame's depth draws before culling.
    pub fn prepare_scene(&mut self, scene: &mut Scene, assets: &AssetServer) {
        self.phase_times = [Duration::ZERO; 5];
        self.last.clear();
        let mut probe = profile_order().then(Instant::now);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let revision_started = Instant::now();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.collect_diagnostics = SourceOrderCollectDiagnostics::default();
        }
        // Cache only source-sort metadata, like the upstream Changed<M2SortLink>
        // extraction. Physical admission and every current draw/key stay live.
        let revision = (
            scene.id(),
            scene.behavior_structure_revision(),
            scene.behavior_access_revision(),
            metadata_revision(),
            scene.behavior_instances().len(),
        );
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            let invalidation_mask = self.catalog_revision.map_or(1, |old| {
                u8::from(old.0 != revision.0) * 2
                    | u8::from(old.1 != revision.1) * 4
                    | u8::from(old.2 != revision.2) * 8
                    | u8::from(old.3 != revision.3) * 16
                    | u8::from(old.4 != revision.4) * 32
            });
            self.collect_diagnostics.previous_revision = self.catalog_revision;
            self.collect_diagnostics.current_revision = revision;
            self.collect_diagnostics.invalidation_mask = invalidation_mask;
            self.collect_diagnostics.revision_check_ns =
                revision_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let rebuild_started = Instant::now();
        if self.catalog_revision != Some(revision) {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.collect_diagnostics.catalog_rebuilds = 1;
                self.collect_diagnostics.behaviors_scanned = revision.4;
            }
            self.leaf_visibility_cursor = None;
            self.anchor_links.frontier = None;
            if Arc::get_mut(&mut self.catalog).is_none() {
                self.catalog = Arc::default();
            }
            let catalog = Arc::get_mut(&mut self.catalog).unwrap();
            catalog.batches.clear();
            catalog.roots.clear();
            catalog.rows_by_node.clear();
            catalog.depth_candidates.clear();
            catalog.parents.clear();
            catalog.no_fill_roots.clear();
            let mut anchors = HashMap::default();
            for source in scene
                .behavior_instances()
                .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
            {
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    self.collect_diagnostics.bindings_scanned += 1;
                    self.collect_diagnostics.batches_scanned += source.batches().len();
                }
                let root = source.root();
                let no_fill = self.no_depth_fill || source.no_depth_fill();
                if no_fill {
                    catalog.no_fill_roots.insert(root);
                }
                let parent = source.parent_key();
                // Hidden/opaque parents retain membership and duplicate roots
                // retain the original behavior order's last-binding-wins rule.
                if source.batches().is_empty() {
                    continue;
                }
                catalog.parents.insert(root, parent);
                let anchor = *anchors.entry((root, parent)).or_insert_with(|| {
                    let index = catalog.roots.len();
                    catalog.roots.push((root, parent));
                    index
                });
                for mut batch in source.batches().iter().copied() {
                    batch.primes_depth &= !no_fill;
                    let ordinal = catalog.batches.len();
                    if batch.primes_depth {
                        catalog.depth_candidates.push((ordinal, batch.node));
                    }
                    catalog
                        .rows_by_node
                        .entry(batch.node)
                        .or_default()
                        .push(ordinal);
                    catalog.batches.push(CatalogBatch { anchor, batch });
                }
            }
            // Keep the pre-scan revision: a concurrent change in another scene
            // can only make the next prepare rebuild conservatively.
            self.catalog_revision = Some(revision);
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        if self.collect_diagnostics.catalog_rebuilds != 0 {
            self.collect_diagnostics.catalog_rebuild_ns =
                rebuild_started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let visibility_started = Instant::now();
        if !self.no_depth_fill {
            self.refresh_leaf_visibility(scene);
        }
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.collect_diagnostics.leaf_visibility_ns = visibility_started
                .elapsed()
                .as_nanos()
                .min(u64::MAX as u128)
                as u64;
        }
        // The catalog already excludes author-disabled fill. Walk those compact
        // rows and leave current leaf, asset and alpha checks to DepthPrimes.
        record_phase(&mut probe, &mut self.phase_times[0]);
        let visible = &self.leaf_visibility;
        self.primes.sync_nodes(
            scene,
            assets,
            self.catalog
                .depth_candidates
                .iter()
                .filter_map(|&(ordinal, node)| visible[ordinal].then_some(node)),
        );
        record_phase(&mut probe, &mut self.phase_times[1]);
        // Flush late billboard/attachment transforms without advancing clocks.
        scene.flush_render_state();
        self.anchor_links.refresh(&self.catalog, scene);
        record_phase(&mut probe, &mut self.phase_times[2]);
    }

    /// Skip only physically hidden or missing leaves before depth-prime admission.
    /// Mesh/material state and every surviving leaf remain live checks in sync.
    fn refresh_leaf_visibility(&mut self, scene: &Scene) {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.collect_diagnostics.visibility_catalog_reset =
                self.leaf_visibility_cursor.is_none();
        }
        let frontier = self
            .leaf_visibility_cursor
            .map(|previous| scene.node_visibility_changes_since(previous));
        let cursor = frontier
            .as_ref()
            .map_or_else(|| scene.node_visibility_cursor(), |changes| changes.cursor);
        if frontier
            .as_ref()
            .is_none_or(|changes| changes.full_scan_needed)
        {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.collect_diagnostics.visibility_frontier_invalid = frontier
                    .as_ref()
                    .is_some_and(|changes| changes.full_scan_needed);
                self.collect_diagnostics.visibility_full_scan = true;
                self.collect_diagnostics.visibility_rows_scanned = self.catalog.batches.len();
            }
            self.leaf_visibility.clear();
            self.leaf_visibility.extend(
                self.catalog
                    .batches
                    .iter()
                    .map(|row| scene.node(row.batch.node).is_some_and(|node| node.visible)),
            );
        } else if let Some(changes) = &frontier {
            for node in changes.changed_nodes() {
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    self.collect_diagnostics.visibility_events_scanned += 1;
                }
                if let Some(rows) = self.catalog.rows_by_node.get(&node) {
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    {
                        self.collect_diagnostics.visibility_rows_updated += rows.len();
                    }
                    let visible = scene.node(node).is_some_and(|node| node.visible);
                    for &row in rows {
                        self.leaf_visibility[row] = visible;
                    }
                }
            }
        }
        // Keep the pre-flush frontier for any subsequent render-state edits.
        self.leaf_visibility_cursor = Some(cursor);
    }

    pub(crate) fn publish_for_composition(&self, camera_world: Affine3A) -> PreparedSourceOrder {
        PreparedSourceOrder {
            scene_id: self.catalog_revision.expect("prepared source order").0,
            camera_world,
            catalog: Arc::clone(&self.catalog),
            anchor_links: self.anchor_links.clone(),
            companions: Arc::clone(self.primes.publication()),
        }
    }

    pub(crate) fn resolve_prepared(
        &mut self,
        frame: PreparedSourceOrder,
        view: TransparentOrderView<'_>,
    ) -> TransparentOrderCohort {
        assert_eq!(
            frame.scene_id,
            view.scene.id(),
            "prepared source order belongs to another scene"
        );
        let probe = profile_order().then(Instant::now);
        let keys = frame.catalog.visible_keys(
            view.scene,
            frame.camera_world,
            &frame.anchor_links,
            &frame.companions,
            view.draws,
        );
        self.finish_order(frame.scene_id, keys, probe)
    }

    /// Sample the linked models' world positions for this publication. The
    /// render thread resolves only physically accepted draws against them.
    /// Call `prepare_scene` before publishing, after the last metadata edits.
    pub fn freeze(
        &self,
        frame: &SceneFrame<'_>,
        camera_world: Affine3A,
    ) -> anyhow::Result<FrozenSourceOrder> {
        let scene = frame.scene();
        // The metadata generation is global; another scene can advance it
        // independently while this scene's prepared catalog stays coherent.
        anyhow::ensure!(
            self.catalog_revision
                .is_some_and(|(id, structure, access, _, count)| {
                    id == scene.id()
                        && structure == scene.behavior_structure_revision()
                        && access == scene.behavior_access_revision()
                        && count == scene.behavior_instances().len()
                }),
            "prepare source order before publishing the scene"
        );
        let links = self.anchor_links.for_batch(frame.mutations());
        Ok(FrozenSourceOrder {
            frame_id: frame.id(),
            camera_world,
            catalog: Arc::clone(&self.catalog),
            anchors: (0..self.catalog.roots.len())
                .map(|anchor| self.catalog.resolve_anchor(scene, links, anchor))
                .collect(),
            companions: Arc::clone(self.primes.publication()),
        })
    }

    /// Resolve only this view's physically accepted transparent identities.
    /// Pipeline facts come from the same sealed recipe as its draw commands.
    pub fn visible_order(
        &mut self,
        view: TransparentOrderView<'_>,
        camera_world: Affine3A,
    ) -> TransparentOrderCohort {
        let probe = profile_order().then(Instant::now);
        let keys = self.catalog.visible_keys(
            view.scene,
            camera_world,
            &self.anchor_links,
            self.primes.publication(),
            view.draws,
        );
        self.finish_order(view.scene.id(), keys, probe)
    }

    /// Eager compatibility path; production views resolve after physical acceptance.
    #[cfg(test)]
    pub fn prepare(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        camera_world: Affine3A,
    ) -> TransparentOrderCohort {
        self.prepare_scene(scene, assets);
        let probe = profile_order().then(Instant::now);
        let keys = self.catalog.capture_keys(
            camera_world,
            0..self.catalog.batches.len(),
            |node| {
                scene_leaf(scene, node, self.primes.publication(), |draw| {
                    let material = assets.materials.get(draw.material)?;
                    matches!(
                        material.settings().alpha_mode,
                        AlphaMode::Blend | AlphaMode::BlendMask
                    )
                    .then(|| {
                        material
                            .pipeline_overrides()
                            .transparent_sort_bias
                            .unwrap_or(0.)
                    })
                })
            },
            |anchor| self.catalog.resolve_anchor(scene, None, anchor),
        );
        self.finish_order(scene.id(), keys, probe)
    }

    fn finish_order(
        &mut self,
        scene_id: u32,
        mut keys: Vec<Key>,
        mut probe: Option<Instant>,
    ) -> TransparentOrderCohort {
        record_phase(&mut probe, &mut self.phase_times[3]);
        sort_keys(&mut keys);
        self.last = keys.iter().map(|k| (k.draw.node, k.fill_copy)).collect();
        let cohort =
            TransparentOrderCohort::new(scene_id, keys.into_iter().map(Key::entry).collect())
                .expect("finite source view and distinct M2 mesh leaves");
        record_phase(&mut probe, &mut self.phase_times[4]);
        cohort
    }
}

impl OrderCatalog {
    fn visible_keys(
        &self,
        scene: &Scene,
        camera_world: Affine3A,
        anchor_links: &AnchorLinks,
        companions: &PublishedDepthCompanions,
        draws: &[TransparentOrderDraw],
    ) -> Vec<Key> {
        let accepted = accepted_bands(draws);
        let rows = self.accepted_rows(accepted.keys().map(|draw| draw.node));
        let links = anchor_links.for_batch(scene.render_mutations());
        self.capture_keys(
            camera_world,
            rows,
            |node| scene_leaf(scene, node, companions, |draw| accepted.get(&draw).copied()),
            |anchor| self.resolve_anchor(scene, links, anchor),
        )
    }

    fn accepted_rows(&self, nodes: impl IntoIterator<Item = NodeHandle>) -> Vec<usize> {
        let mut rows = Vec::new();
        for node in nodes {
            if let Some(ordinals) = self.rows_by_node.get(&node) {
                rows.extend_from_slice(ordinals);
            }
        }
        // A source and its prime can both select the same row. Distinct rows
        // sharing a leaf/root keep their original ordinal and stable tie order.
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    fn key_node(&self, scene: &Scene, anchor: usize) -> (NodeHandle, bool) {
        let (root, parent) = self.roots[anchor];
        let mut key_root = parent.unwrap_or(root);
        for _ in 0..64 {
            if let Some(Some(next)) = self.parents.get(&key_root) {
                key_root = *next;
            } else {
                break;
            }
        }
        // A separately parented model inherits the enclosing model key.
        if parent.is_none() {
            let mut current = scene.node(root).and_then(|node| node.parent());
            for _ in 0..64 {
                let Some(node) = current else { break };
                if self.parents.contains_key(&node) {
                    key_root = node;
                }
                current = scene.node(node).and_then(|node| node.parent());
            }
        }
        (key_root, self.no_fill_roots.contains(&key_root))
    }

    fn resolve_anchor(
        &self,
        scene: &Scene,
        links: Option<&[(NodeHandle, bool)]>,
        anchor: usize,
    ) -> Option<RootAnchor> {
        let (node, no_fill) =
            links.map_or_else(|| self.key_node(scene, anchor), |links| links[anchor]);
        Some(RootAnchor {
            position: Vec3::from(scene.world_transform(node)?.translation),
            no_fill,
        })
    }

    fn capture_keys(
        &self,
        camera_world: Affine3A,
        rows: impl IntoIterator<Item = usize>,
        mut leaf_for: impl FnMut(NodeHandle) -> Option<LeafDraws>,
        mut anchor_for: impl FnMut(usize) -> Option<RootAnchor>,
    ) -> Vec<Key> {
        let eye = Vec3::from(camera_world.translation);
        let view = camera_world.inverse();
        let squared = |p: Vec3| {
            let d = p.distance_squared(eye);
            if d.is_nan() { 0. } else { d }
        };
        let mut keys = Vec::new();
        // Only this view shares a root's resolved key. Duplicate bindings can
        // give the same root different parents, so both are part of the key.
        let mut roots = HashMap::default();
        for row in rows {
            let CatalogBatch { anchor, batch } = &self.batches[row];
            let Some(LeafDraws { world, draws }) = leaf_for(batch.node) else {
                continue;
            };
            let center = world
                .transform_point3(menilla_assets::wow_to_myth(batch.order.center()) - batch.pivot);
            let Some(facts) = *roots.entry(*anchor).or_insert_with(|| {
                let anchor = anchor_for(*anchor)?;
                Some(RootFacts {
                    no_fill: anchor.no_fill,
                    key_depth: squared(anchor.position),
                    view_depth: view.transform_point3(anchor.position).z,
                })
            }) else {
                continue;
            };
            let (key_depth, view_depth) = if facts.no_fill {
                (squared(center), view.transform_point3(center).z)
            } else {
                (facts.key_depth, facts.view_depth)
            };
            // Ordinary source first, then its companion, including complete
            // ties. The stable sort preserves the prior batch order.
            for (role, draw) in draws.into_iter().enumerate() {
                let Some(LeafDraw { draw, band }) = draw else {
                    continue;
                };
                keys.push(Key {
                    order: batch.order,
                    key_depth,
                    batch_depth: if !facts.no_fill && batch.order.depth_write {
                        f32::MAX
                    } else {
                        squared(center)
                    },
                    fill_copy: role == 1,
                    instance: batch.instance,
                    band,
                    view_depth,
                    draw,
                });
            }
        }
        keys
    }
}

fn scene_leaf(
    scene: &Scene,
    node: NodeHandle,
    companions: &PublishedDepthCompanions,
    mut band_for: impl FnMut(TransparentDrawIdentity) -> Option<f32>,
) -> Option<LeafDraws> {
    let mesh = scene
        .mesh(node)
        .filter(|mesh| mesh.visible && scene.node(node).is_some_and(|node| node.visible))?;
    let draws = [Some(mesh.material), companions.material(node)].map(|material| {
        let draw = TransparentDrawIdentity {
            node,
            geometry: mesh.geometry,
            material: material?,
        };
        Some(LeafDraw {
            draw,
            band: band_for(draw)?,
        })
    });
    if draws.iter().all(Option::is_none) {
        return None;
    }
    Some(LeafDraws {
        world: scene.world_transform(node)?,
        draws,
    })
}

fn accepted_bands(draws: &[TransparentOrderDraw]) -> HashMap<TransparentDrawIdentity, f32> {
    draws
        .iter()
        .filter(|draw| matches!(draw.alpha_mode, AlphaMode::Blend | AlphaMode::BlendMask))
        .map(|draw| (draw.draw, draw.transparent_sort_bias.unwrap_or(0.)))
        .collect()
}

fn sort_keys(keys: &mut [Key]) {
    keys.sort_by(|a, b| {
        a.band
            .total_cmp(&b.band)
            .then_with(|| transparent_cmp(&a.element(), &b.element()))
    });
}

fn profile_order() -> bool {
    // These five coarse intervals do not enable per-binding model profiling.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    {
        return true;
    }
    #[cfg(not(any(feature = "test-support", feature = "rdg-profile")))]
    {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| {
            std::env::var("MENILLA_PROFILE").as_deref() == Ok("1")
                || std::env::var("MENILLA_RENDER_PROFILE").as_deref() == Ok("1")
        })
    }
}
fn record_phase(probe: &mut Option<Instant>, elapsed: &mut Duration) {
    if let Some(started) = probe {
        let now = Instant::now();
        *elapsed = now.duration_since(*started);
        *started = now;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod gpu_tests;
#[cfg(test)]
mod tests;
