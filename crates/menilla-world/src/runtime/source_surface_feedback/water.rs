use super::params::{
    RING_INTERVAL, WadeState, foam_params, foam_uv, rand01, record_alpha, record_size,
    wake_cooldown,
};
use super::*;
use std::collections::HashMap;
const POOL_SIZE: usize = 128;
const SELF_SLOTS: usize = 32;
const CELL: f32 = 100. / 3.;
#[derive(Default)]
struct WaterIndex {
    cells: HashMap<[i32; 2], Vec<usize>>,
}
impl WaterIndex {
    fn cell(x: f32, y: f32) -> [i32; 2] {
        [(x / CELL).floor() as i32, (y / CELL).floor() as i32]
    }
    fn new(chunks: &[WaterChunkInfo]) -> Self {
        let mut s = Self::default();
        for (id, c) in chunks.iter().enumerate() {
            if !c.foam_enabled() {
                continue;
            }
            let Some([lo, hi]) = c.xy_bounds() else {
                continue;
            };
            let [x0, y0] = Self::cell(lo[0], lo[1]);
            let [x1, y1] = Self::cell(hi[0], hi[1]);
            for x in x0..=x1 {
                for y in y0..=y1 {
                    s.cells.entry([x, y]).or_default().push(id);
                }
            }
        }
        s
    }
    fn over(&self, x: f32, y: f32) -> &[usize] {
        self.cells.get(&Self::cell(x, y)).map_or(&[], Vec::as_slice)
    }
    fn over_box(&self, lo: [f32; 2], hi: [f32; 2]) -> Vec<usize> {
        let [x0, y0] = Self::cell(lo[0], lo[1]);
        let [x1, y1] = Self::cell(hi[0], hi[1]);
        let mut out = vec![];
        for x in x0..=x1 {
            for y in y0..=y1 {
                for &id in self.cells.get(&[x, y]).map_or(&[][..], Vec::as_slice) {
                    if !out.contains(&id) {
                        out.push(id)
                    }
                }
            }
        }
        out
    }
}
struct Record {
    center: [f32; 2],
    heading: f32,
    size0: f32,
    growth: f32,
    lifetime: f32,
    peak: f32,
    born: f32,
    ring: bool,
    patch: Vec<WetPatch>,
    chunk: usize,
}

struct WetPatch {
    chunk: usize,
    vertices: Vec<Vec3>,
}

struct Unit {
    last_pos: Option<Vec3>,
    last_yaw: Option<f32>,
    ready: f32,
    wading: bool,
    rng: u32,
    active: bool,
}
impl Unit {
    fn new(seed: u32) -> Self {
        Self {
            last_pos: None,
            last_yaw: None,
            ready: 0.,
            wading: false,
            rng: seed | 1,
            active: false,
        }
    }
}
pub(crate) struct WaterFoam {
    pool: Vec<Option<Record>>,
    self_cursor: usize,
    other_cursor: usize,
    units: BTreeMap<NodeHandle, Unit>,
    index: WaterIndex,
    emitted: u64,
}
fn alloc_slot(cursor: &mut usize, base: usize, len: usize) -> usize {
    let i = base + *cursor;
    *cursor = (*cursor + 1) % len;
    i
}
fn patch(
    center: [f32; 2],
    size: f32,
    chunks: &[WaterChunkInfo],
    candidates: &[usize],
) -> Option<(Vec<WetPatch>, usize)> {
    let (lo_x, hi_x, lo_y, hi_y) = (
        center[0] - size,
        center[0] + size,
        center[1] - size,
        center[1] + size,
    );
    let mut parts = Vec::new();
    let mut host = None;
    for &id in candidates {
        let info = chunks.get(id)?;
        if !info.overlaps(lo_x, hi_x, lo_y, hi_y) {
            continue;
        }
        if host.is_none() && info.contains(center[0], center[1]) {
            host = Some(id)
        }
        let mut vertices = Vec::new();
        info.for_each_wet_cell(|[tl, tr, bl, br]| {
            let x = [tl[0], tr[0], bl[0], br[0]];
            let y = [tl[1], tr[1], bl[1], br[1]];
            let (cx0, cx1) = (
                x.into_iter().fold(f32::MAX, f32::min),
                x.into_iter().fold(f32::MIN, f32::max),
            );
            let (cy0, cy1) = (
                y.into_iter().fold(f32::MAX, f32::min),
                y.into_iter().fold(f32::MIN, f32::max),
            );
            if cx1 < lo_x || cx0 > hi_x || cy1 < lo_y || cy0 > hi_y {
                return;
            }
            vertices.extend([tl, bl, br, tl, br, tr].map(menilla_assets::wow_to_myth));
        });
        if !vertices.is_empty() {
            parts.push(WetPatch {
                chunk: id,
                vertices,
            });
        }
    }
    let host = host?;
    (!parts.is_empty()).then_some((parts, host))
}
impl WaterFoam {
    pub(crate) fn new(chunks: &[WaterChunkInfo]) -> Self {
        Self {
            pool: (0..POOL_SIZE).map(|_| None).collect(),
            self_cursor: 0,
            other_cursor: 0,
            units: BTreeMap::new(),
            index: WaterIndex::new(chunks),
            emitted: 0,
        }
    }
    /// Keep only resident receivers when the publisher replaces or reorders the liquid list.
    pub(crate) fn rebind(&mut self, chunks: &[WaterChunkInfo], next: &[Option<usize>]) {
        self.index = WaterIndex::new(chunks);
        for slot in &mut self.pool {
            let Some(record) = slot else {
                continue;
            };
            let Some(host) = next.get(record.chunk).copied().flatten() else {
                *slot = None;
                continue;
            };
            record.chunk = host;
            record.patch.retain_mut(|part| {
                let Some(index) = next.get(part.chunk).copied().flatten() else {
                    return false;
                };
                part.chunk = index;
                true
            });
            if record.patch.is_empty() {
                *slot = None;
            }
        }
    }

    pub(crate) fn sync(
        &mut self,
        chunks: &[WaterChunkInfo],
        units: impl IntoIterator<Item = SurfaceUnit>,
        now: f32,
        dt: f32,
        ripples: i32,
    ) {
        let dt = dt.max(1.0e-4);
        for u in self.units.values_mut() {
            u.active = false
        }
        for unit in units {
            // The local source partition has a fixed stream; peers use stable root identity.
            let seed = if unit.local {
                0x5EED_F0A5
            } else {
                root_seed(unit.root) ^ 0xA11C_E5ED
            };
            let uf = self
                .units
                .entry(unit.root)
                .or_insert_with(|| Unit::new(seed));
            let prev = uf.last_pos.replace(unit.position);
            let prev_yaw = uf.last_yaw.replace(unit.yaw);
            let vel = prev.map_or(Vec3::ZERO, |p| (unit.position - p) / dt);
            let w = menilla_assets::myth_to_wow(vel);
            let speed = (w[0] * w[0] + w[1] * w[1]).sqrt();
            let yaw_rate = prev_yaw.map_or(0., |p| {
                let mut d = unit.yaw - p;
                while d > std::f32::consts::PI {
                    d -= std::f32::consts::TAU
                }
                while d < -std::f32::consts::PI {
                    d += std::f32::consts::TAU
                }
                (d / dt).abs()
            });
            let translating = unit.movement_flags.map_or(speed > 0.5, |f| f & 0xf != 0);
            let turning = unit
                .movement_flags
                .map_or(yaw_rate > 0.35, |f| f & 0x30 != 0);
            let state = if translating {
                WadeState::Translating {
                    speed,
                    heading: w[1].atan2(w[0]),
                }
            } else if turning {
                WadeState::Turning
            } else {
                WadeState::Standing
            };
            uf.active = true;
            let wow = menilla_assets::myth_to_wow(unit.position);
            let gate = (2. * unit.height).max(1.);
            let Some(surface) = self
                .index
                .over(wow[0], wow[1])
                .iter()
                .find_map(|&i| chunks.get(i)?.surface_z_at(wow[0], wow[1]))
            else {
                uf.wading = false;
                continue;
            };
            let depth = surface - wow[2];
            let wading = depth > 0.4 * unit.height;
            let oneshot = wading != uf.wading;
            uf.wading = wading;
            if !oneshot && now < uf.ready {
                continue;
            }
            let Some(p) = foam_params(state, oneshot, unit.scale, gate, depth, &mut uf.rng) else {
                continue;
            };
            let heading = match (p.ring, state) {
                (false, WadeState::Translating { heading, .. }) => heading,
                _ => rand01(&mut uf.rng) * std::f32::consts::TAU,
            };
            let size = p.size0 + p.growth * p.lifetime;
            let center = [wow[0], wow[1]];
            let candidates = self.index.over_box(
                [center[0] - size, center[1] - size],
                [center[0] + size, center[1] + size],
            );
            if let Some((patch, chunk)) = patch(center, size, chunks, &candidates) {
                if ripples != 0 {
                    let cursor = if unit.local {
                        &mut self.self_cursor
                    } else {
                        &mut self.other_cursor
                    };
                    let slot = if unit.local {
                        alloc_slot(cursor, 0, SELF_SLOTS)
                    } else {
                        alloc_slot(cursor, SELF_SLOTS, POOL_SIZE - SELF_SLOTS)
                    };
                    self.pool[slot] = Some(Record {
                        center,
                        heading,
                        size0: p.size0,
                        growth: p.growth,
                        lifetime: p.lifetime,
                        peak: p.peak,
                        born: now,
                        ring: p.ring,
                        patch,
                        chunk,
                    });
                    self.emitted += 1;
                }
            }
            uf.ready = if oneshot {
                now
            } else if p.ring {
                now + RING_INTERVAL.0 + (RING_INTERVAL.1 - RING_INTERVAL.0) * rand01(&mut uf.rng)
            } else {
                now + wake_cooldown(speed, &mut uf.rng)
            };
        }
        self.units.retain(|_, u| u.active);
        for slot in &mut self.pool {
            if slot.as_ref().is_some_and(|r| now - r.born >= r.lifetime) {
                *slot = None
            }
        }
    }
    pub(crate) fn frame(
        &self,
        textures: &SurfaceTextures,
        origin: Vec3,
        eye: Vec3,
        forward: Vec3,
        now: f32,
    ) -> FxFrame {
        let mut groups: BTreeMap<(usize, bool), Vec<&Record>> = BTreeMap::new();
        for r in self.pool.iter().flatten() {
            groups.entry((r.chunk, r.ring)).or_default().push(r)
        }
        let forward = forward.normalize_or(Vec3::NEG_Z);
        let mut out = FxFrame::default();
        for ((_, ring), records) in groups {
            let mut vertices = vec![];
            let mut centroid = Vec3::ZERO;
            for r in records {
                let size = record_size(r.size0, r.growth, r.born, now);
                let alpha = record_alpha(r.peak, r.lifetime, r.born, now);
                for &v in r.patch.iter().flat_map(|part| &part.vertices) {
                    let w = menilla_assets::myth_to_wow(v);
                    let pos = v - origin;
                    centroid += pos;
                    vertices.push(FxVertex {
                        position: pos.to_array(),
                        uv: foam_uv(r.center, r.heading, size, [w[0], w[1]]),
                        color: [1., 1., 1., alpha],
                    })
                }
            }
            if vertices.is_empty() {
                continue;
            }
            centroid /= vertices.len() as f32;
            out.batches.push(batch(
                vertices,
                if ring { textures.ring } else { textures.wake },
                FxBlend::Add,
                8,
                -(centroid - eye).dot(forward) - 1.0e4,
            ));
        }
        out.batches.sort_by(|a, b| {
            a.owner_sort_key
                .unwrap()
                .total_cmp(&b.owner_sort_key.unwrap())
        });
        out
    }
    pub(crate) fn diagnostics(&self) -> Value {
        let (rings, wakes) = self
            .pool
            .iter()
            .flatten()
            .fold((0, 0), |(rings, wakes), record| {
                (
                    rings + usize::from(record.ring),
                    wakes + usize::from(!record.ring),
                )
            });
        json!({
            "live": rings + wakes, "rings": rings, "wakes": wakes,
            "emitted": self.emitted, "units": self.units.len(),
            "capacity": [SELF_SLOTS, POOL_SIZE - SELF_SLOTS],
            "cold_index_cells": self.index.cells.len(),
        })
    }
}
fn root_seed(root: NodeHandle) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut h);
    h.finish() as u32
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ripple_toggle_blocks_new_records_but_existing_pool_keeps_aging() {
        use menilla_assets::source_liquid::LiquidSource;
        let chunks = vec![WaterChunkInfo::new(
            LiquidSource::AdtChunk,
            benilla_formats::LiquidKind::Still,
            [2, 2],
            vec![[0., 0., 1.], [4., 0., 1.], [0., 4., 1.], [4., 4., 1.]],
            vec![true],
        )];
        let mut scene = Scene::new();
        let root = scene.create_node();
        let unit = || SurfaceUnit {
            root,
            local: true,
            position: Vec3::new(-1., 0.5, -1.),
            yaw: 0.,
            scale: 1.,
            height: 2.,
            movement_flags: Some(0),
        };
        let mut foam = WaterFoam::new(&chunks);
        foam.sync(&chunks, [unit()], 0., 0., 1);
        assert_eq!(foam.pool.iter().flatten().count(), 1);
        foam.sync(&chunks, [unit()], 0.5, 0.5, 0);
        assert_eq!(foam.emitted, 1);
        assert_eq!(foam.pool.iter().flatten().count(), 1);
        foam.sync(&chunks, [unit()], 2., 1.5, 0);
        assert_eq!(foam.pool.iter().flatten().count(), 0);
        foam.sync(&chunks, [unit()], 3., 1., 1);
        assert_eq!(foam.emitted, 2);
    }
    #[test]
    fn residency_reindexes_foam_and_removes_only_released_wet_patches() {
        use menilla_assets::source_liquid::LiquidSource;

        let chunk = |x: f32| {
            WaterChunkInfo::new(
                LiquidSource::AdtChunk,
                benilla_formats::LiquidKind::Still,
                [2, 2],
                vec![[x, 0., 1.], [x + 4., 0., 1.], [x, 4., 1.], [x + 4., 4., 1.]],
                vec![true],
            )
        };
        let original = [chunk(-4.), chunk(0.)];
        let mut foam = WaterFoam::new(&original);
        let mut scene = Scene::new();
        let unit = SurfaceUnit {
            root: scene.create_node(),
            local: true,
            position: menilla_assets::wow_to_myth([-0.2, 2., 0.1]),
            yaw: 0.,
            scale: 1.,
            height: 2.,
            movement_flags: Some(0),
        };
        foam.sync(&original, [unit], 0., 0., 1);
        assert_eq!(foam.pool[0].as_ref().unwrap().patch.len(), 2);

        foam.rebind(&[chunk(0.), chunk(-4.)], &[Some(1), Some(0)]);
        assert_eq!(foam.pool[0].as_ref().unwrap().chunk, 1);
        foam.rebind(&[chunk(-4.)], &[None, Some(0)]);
        let remaining = &foam.pool[0].as_ref().unwrap().patch;
        assert_eq!(remaining.len(), 1);
        assert!(
            remaining[0]
                .vertices
                .iter()
                .all(|p| menilla_assets::myth_to_wow(*p)[0] <= 0.)
        );
        foam.rebind(&[chunk(40.)], &[None]);
        assert!(foam.pool[0].is_none());
    }

    #[test]
    fn partitions_rotate_without_eviction_between_mover_and_peers() {
        let (mut a, mut b) = (0, 0);
        for i in 0..70 {
            assert_eq!(alloc_slot(&mut a, 0, 32), i % 32);
            assert_eq!(alloc_slot(&mut b, 32, 96), 32 + i % 96)
        }
    }
}
