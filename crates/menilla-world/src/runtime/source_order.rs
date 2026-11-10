//! M2 batch order (`0x70ae10`) for actual Myth scene draws. Native particles
//! and ribbons keep their existing far/near passes; this is not cross-kind FX
//! interleaving. Each view computes its own distances without changing clocks.
use super::source_zfill::DepthPrimes;
use benilla_formats::{transparent_cmp, BatchOrder, TransparentElement};
use menilla_assets::source_order_metadata::{metadata_revision, Batch, Bindings};
use myth::{
    prelude::*,
    renderer::{TransparentDrawIdentity, TransparentOrderCohort, TransparentOrderEntry},
};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use web_time::Instant;

#[derive(Default)]
pub struct SourceOrder {
    no_depth_fill: bool,
    primes: DepthPrimes,
    last: Vec<(NodeHandle, bool)>,
    catalog_revision: Option<(u32, u64, u64, u64, usize)>,
    catalog: Vec<(NodeHandle, Option<NodeHandle>, Batch)>,
    entries: Vec<(NodeHandle, Option<NodeHandle>, Batch)>,
    parents: HashMap<NodeHandle, Option<NodeHandle>>,
    no_fill_roots: HashSet<NodeHandle>,
    phase_times: [Duration; 5],
}
#[derive(Clone, Copy)]
struct RootFacts {
    no_fill: bool,
    key_depth: f32,
    view_depth: f32,
}
#[derive(Clone, Copy)]
struct Key {
    order: BatchOrder,
    key_depth: f32,
    batch_depth: f32,
    fill_copy: bool,
    instance: u64,
    band: f32,
    merge: f32,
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
}
impl SourceOrder {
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
        self.primes.len()
    }
    /// Exact planned M2 subsequence for observers, with each depth-copy flag.
    pub fn last_order(&self) -> &[(NodeHandle, bool)] {
        &self.last
    }
    pub fn prepare(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        camera_world: Affine3A,
    ) -> TransparentOrderCohort {
        self.phase_times = [Duration::ZERO; 5];
        let mut probe = profile_order().then(Instant::now);
        // Cache only source-sort metadata, like the upstream Changed<M2SortLink>
        // extraction. Physical admission and every current draw/key stay live.
        let revision = (
            scene.id(),
            scene.behavior_structure_revision(),
            scene.behavior_access_revision(),
            metadata_revision(),
            scene.behavior_instances().len(),
        );
        if self.catalog_revision != Some(revision) {
            self.catalog.clear();
            self.parents.clear();
            self.no_fill_roots.clear();
            for source in scene
                .behavior_instances()
                .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
            {
                let root = source.root();
                let no_fill = self.no_depth_fill || source.no_depth_fill();
                if no_fill {
                    self.no_fill_roots.insert(root);
                }
                let parent = source.parent_key();
                // Hidden/opaque parents retain membership and duplicate roots
                // retain the original behavior order's last-binding-wins rule.
                if !source.batches().is_empty() {
                    self.parents.insert(root, parent);
                }
                self.catalog
                    .extend(source.batches().iter().copied().map(|mut batch| {
                        batch.primes_depth &= !no_fill;
                        (root, parent, batch)
                    }));
            }
            // Keep the pre-scan revision: a concurrent change in another scene
            // can only make the next prepare rebuild conservatively.
            self.catalog_revision = Some(revision);
        }
        // The twin sync and render settlement do not change these source flags;
        // even an empty view must still retire its previous depth-prime twins.
        self.entries.clear();
        self.entries
            .extend(self.catalog.iter().copied().filter(|(_, _, batch)| {
                scene.node(batch.node).is_some_and(|node| node.visible)
                    && scene.mesh(batch.node).is_some_and(|mesh| mesh.visible)
            }));
        record_phase(&mut probe, &mut self.phase_times[0]);
        self.primes.sync(
            scene,
            assets,
            self.entries.iter().map(|(_, _, b)| *b),
            !self.no_depth_fill,
        );
        record_phase(&mut probe, &mut self.phase_times[1]);
        // Flush late billboard/attachment transforms and new twins without
        // advancing simulation, source curves, material clocks or events.
        scene.flush_render_state();
        record_phase(&mut probe, &mut self.phase_times[2]);
        let eye = Vec3::from(camera_world.translation);
        let view = camera_world.inverse();
        let squared = |p: Vec3| {
            let d = p.distance_squared(eye);
            if d.is_nan() {
                0.
            } else {
                d
            }
        };
        let mut keys = Vec::new();
        // Only this view shares a root's resolved key. Duplicate bindings can
        // give the same root different parents, so both are part of the key.
        let mut roots = HashMap::new();
        for &(root, parent, batch) in &self.entries {
            // Like the upstream Transparent3d consumer, order only the live
            // transparent material lane. Opaque/Mask batches remain in the
            // root map above: an attached transparent still inherits their
            // model's key. Read the actual current material on every view,
            // because source alpha episodes swap steady/fading handles.
            let draws = [
                Some((batch.node, false)),
                self.primes.twin(batch.node).map(|node| (node, true)),
            ]
            .map(|source| {
                let (node, copy) = source?;
                let draw = scene.mesh(node)?;
                // The source orders the view's live Transparent3d phase. Keep
                // every parent's metadata, but never inspect a hidden leaf's material.
                if !draw.visible || !scene.node(node)?.visible {
                    return None;
                }
                let material = assets.materials.get(draw.material)?;
                if !matches!(
                    material.settings().alpha_mode,
                    AlphaMode::Blend | AlphaMode::BlendMask
                ) {
                    return None;
                }
                let band = material
                    .pipeline_overrides()
                    .transparent_sort_bias
                    .unwrap_or(0.);
                Some((
                    TransparentDrawIdentity {
                        node,
                        geometry: draw.geometry,
                        material: draw.material,
                    },
                    copy,
                    band,
                ))
            });
            if draws.iter().all(Option::is_none) {
                continue;
            }
            let Some(world) = scene.world_transform(batch.node) else {
                continue;
            };
            if scene.mesh(batch.node).is_none() {
                continue;
            }
            let center = world
                .transform_point3(menilla_assets::wow_to_myth(batch.order.center()) - batch.pivot);
            let Some(facts) = *roots.entry((root, parent)).or_insert_with(|| {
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
                    let mut current = scene.node(root).and_then(|n| n.parent());
                    for _ in 0..64 {
                        let Some(node) = current else { break };
                        if self.parents.contains_key(&node) {
                            key_root = node;
                        }
                        current = scene.node(node).and_then(|n| n.parent());
                    }
                }
                let anchor = scene
                    .world_transform(key_root)
                    .map(|t| Vec3::from(t.translation))?;
                Some(RootFacts {
                    no_fill: self.no_fill_roots.contains(&key_root),
                    key_depth: squared(anchor),
                    view_depth: view.transform_point3(anchor).z,
                })
            }) else {
                continue;
            };
            let (key_depth, view_depth) = if facts.no_fill {
                (squared(center), view.transform_point3(center).z)
            } else {
                (facts.key_depth, facts.view_depth)
            };
            for (draw, copy, band) in draws.into_iter().flatten() {
                keys.push(Key {
                    order: batch.order,
                    key_depth,
                    batch_depth: if !facts.no_fill && batch.order.depth_write {
                        f32::MAX
                    } else {
                        squared(center)
                    },
                    fill_copy: copy,
                    instance: batch.instance,
                    band,
                    merge: view_depth + band,
                    draw,
                });
            }
        }
        record_phase(&mut probe, &mut self.phase_times[3]);
        keys.sort_by(|a, b| {
            a.band
                .total_cmp(&b.band)
                .then_with(|| transparent_cmp(&a.element(), &b.element()))
        });
        self.last = keys.iter().map(|k| (k.draw.node, k.fill_copy)).collect();
        let cohort = TransparentOrderCohort::new(
            scene.id(),
            keys.into_iter()
                .map(|key| TransparentOrderEntry {
                    draw: key.draw,
                    merge_depth: key.merge,
                })
                .collect(),
        )
        .expect("finite source view and distinct M2 mesh leaves");
        record_phase(&mut probe, &mut self.phase_times[4]);
        cohort
    }
}

fn profile_order() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("MENILLA_PROFILE").as_deref() == Ok("1")
            || std::env::var("MENILLA_RENDER_PROFILE").as_deref() == Ok("1")
    })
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
