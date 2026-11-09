//! M2 batch order (`0x70ae10`) for actual Myth scene draws. Native particles
//! and ribbons keep their existing far/near passes; this is not cross-kind FX
//! interleaving. Each view computes its own distances without changing clocks.
use super::source_zfill::DepthPrimes;
use benilla_formats::{transparent_cmp, BatchOrder, TransparentElement};
use menilla_assets::source_order_metadata::{Batch, Bindings};
use myth::{
    prelude::*,
    renderer::{TransparentDrawIdentity, TransparentOrderCohort, TransparentOrderEntry},
};
use std::{
    collections::{HashMap, HashSet},
    sync::atomic::Ordering,
    time::Duration,
};
use web_time::Instant;

#[derive(Default)]
pub struct SourceOrder {
    no_depth_fill: bool,
    primes: DepthPrimes,
    last: Vec<(NodeHandle, bool)>,
    entries: Vec<(NodeHandle, Option<NodeHandle>, Batch)>,
    parents: HashMap<NodeHandle, Option<NodeHandle>>,
    no_fill_roots: HashSet<NodeHandle>,
    phase_times: [Duration; 5],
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
        // Retain allocation only; every view re-reads all current source facts.
        self.entries.clear();
        self.parents.clear();
        self.no_fill_roots.clear();
        for source in scene
            .behavior_instances()
            .filter_map(|b| (b.logic() as &dyn std::any::Any).downcast_ref::<Bindings>())
        {
            let no_fill = self.no_depth_fill || source.no_depth_fill.load(Ordering::Relaxed);
            if no_fill {
                self.no_fill_roots.insert(source.root);
            }
            let parent = *source
                .parent_key
                .lock()
                .expect("source sort parent poisoned");
            // Preserve every nonempty model's key, including hidden/opaque
            // parents. The prior per-batch map had this same membership and
            // last-binding-wins rule, but repeatedly inserted the same root.
            if !source.batches.is_empty() {
                self.parents.insert(source.root, parent);
            }
            // Snapshot only the source leaf's physical admission here. The
            // following twin sync and render settlement do not change these
            // flags; material, geometry and world state remain live below.
            self.entries
                .extend(source.batches.iter().copied().filter_map(|mut b| {
                    let mesh = scene.mesh(b.node)?;
                    if !mesh.visible || !scene.node(b.node)?.visible {
                        return None;
                    }
                    b.primes_depth &= !no_fill;
                    Some((source.root, parent, b))
                }));
        }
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
            let Some(world) = scene.world_transform(batch.node) else {
                continue;
            };
            if scene.mesh(batch.node).is_none() {
                continue;
            }
            let center = world
                .transform_point3(menilla_assets::wow_to_myth(batch.order.center()) - batch.pivot);
            let Some(anchor) = scene
                .world_transform(key_root)
                .map(|t| Vec3::from(t.translation))
            else {
                continue;
            };
            let no_fill = self.no_fill_roots.contains(&key_root);
            let point = if no_fill { center } else { anchor };
            for (draw, copy, band) in draws.into_iter().flatten() {
                keys.push(Key {
                    order: batch.order,
                    key_depth: squared(point),
                    batch_depth: if !no_fill && batch.order.depth_write {
                        f32::MAX
                    } else {
                        squared(center)
                    },
                    fill_copy: copy,
                    instance: batch.instance,
                    band,
                    merge: view.transform_point3(point).z + band,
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
    *ENABLED.get_or_init(|| std::env::var("MENILLA_PROFILE").as_deref() == Ok("1"))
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
