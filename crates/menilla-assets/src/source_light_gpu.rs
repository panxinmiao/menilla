//! Myth publication of pinned benilla light rows and source probe lifetimes.
//!
//! Row math/selection remains model_lighting and source_prop_light. The backend
//! splits the original blob into two bindings: 21+512 frequently published rows
//! and 8192*7 persistent probe rows. No source index or row meaning changes.
//! Myth currently uploads a complete changed probe buffer, not the source's
//! partial dirty span. It never republishes that buffer merely for a new frame.
use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, ensure};
use glam::Vec3;
use myth::resources::SharedBuffer;
use parking_lot::Mutex;

use crate::{
    model_lighting::{
        LIGHT_HEADER_ROWS, MAX_POINT_LIGHTS, ModelLightHeader, PackedPointLight, Probe,
        WorldPointLight, pack_point_lights,
    },
    source_prop_light::{PropProbeExtract, PropProbeSlot, PropProbes, publish_prop_probes},
};

pub const SOURCE_FRAME_ROWS: usize = LIGHT_HEADER_ROWS + 2 * MAX_POINT_LIGHTS;

/// One exact distance fade per placed model. All its material batches use the
/// same component in the world frame, after the fixed light records.
#[derive(Debug, Default)]
pub struct PlacementAlphas(Arc<Mutex<AlphaRows>>);

#[derive(Debug, Default)]
struct AlphaRows {
    rows: Vec<[f32; 4]>,
    next: usize,
    free: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct PlacementAlphaSlot(Arc<AlphaLease>);

#[derive(Debug)]
struct AlphaLease {
    table: Arc<Mutex<AlphaRows>>,
    index: usize,
}

impl PlacementAlphas {
    pub fn allocate(&self) -> PlacementAlphaSlot {
        let mut table = self.0.lock();
        let index = table.free.pop().unwrap_or_else(|| {
            let next = table.next;
            table.next += 1;
            if next % 4 == 0 {
                table.rows.push([1.; 4]);
            }
            next
        });
        table.rows[index / 4][index % 4] = 1.;
        PlacementAlphaSlot(Arc::new(AlphaLease {
            table: self.0.clone(),
            index,
        }))
    }
}

impl PlacementAlphaSlot {
    pub fn set(&self, alpha: f32) {
        let mut table = self.0.table.lock();
        table.rows[self.0.index / 4][self.0.index % 4] = alpha;
    }

    pub(crate) fn value(&self) -> f32 {
        self.0.table.lock().rows[self.0.index / 4][self.0.index % 4]
    }

    pub(crate) fn component(&self) -> u32 {
        u32::try_from(SOURCE_FRAME_ROWS * 4 + self.0.index).expect("placement table exceeds u32")
    }

    pub(crate) fn belongs_to(&self, table: &PlacementAlphas) -> bool {
        Arc::ptr_eq(&self.0.table, &table.0)
    }

    pub(crate) fn same_slot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Drop for AlphaLease {
    fn drop(&mut self) {
        self.table.lock().free.push(self.index);
    }
}

/// One world/view publication domain; materials clone this handle, not its bytes.
/// Publish before render preparation and keep it fixed across that frame's views.
#[derive(Debug)]
pub struct SourceLightBindings {
    pub frame: SharedBuffer,
    pub probes: SharedBuffer,
    pub placement_alphas: PlacementAlphas,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLightPublication {
    pub point_count: usize,
    pub live_probe_slots: usize,
    pub peak_probe_slots: usize,
    pub probe_generation: u64,
    pub probe_buffer_published: bool,
    /// Source dirty range; diagnostic only, not a claim of partial GPU upload.
    pub source_dirty_span: Option<(usize, usize)>,
}

struct Holder {
    slot: Option<PropProbeSlot>,
    owned: bool,
}

pub struct SourceLightPublisher {
    bindings: Arc<SourceLightBindings>,
    probes: PropProbes,
    extracted: PropProbeExtract,
    holders: HashMap<String, Holder>,
    last_probe_generation: u64,
}

impl Default for SourceLightPublisher {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceLightPublisher {
    pub fn new() -> Self {
        let mut probes = PropProbes::default();
        let mut extracted = PropProbeExtract::default();
        publish_prop_probes(&mut probes, &mut extracted);
        let bindings = Arc::new(SourceLightBindings {
            frame: SharedBuffer::new(
                Arc::new(vec![[0.0f32; 4]; SOURCE_FRAME_ROWS]),
                Some("source light frame"),
            ),
            probes: SharedBuffer::new(extracted.shared_rows(), Some("source light probes")),
            placement_alphas: PlacementAlphas::default(),
        });
        Self {
            bindings,
            probes,
            extracted,
            holders: HashMap::new(),
            last_probe_generation: 0,
        }
    }

    pub fn bindings(&self) -> Arc<SourceLightBindings> {
        Arc::clone(&self.bindings)
    }

    /// Narrow access for the source EntityLightState's non-cloneable seat
    /// owner. It must release its seat through this same table on despawn and
    /// must not register that seat again under a publisher holder key.
    /// GPU extraction/publication remains solely in publish_frame.
    pub fn with_probes<R>(&mut self, f: impl FnOnce(&mut PropProbes) -> R) -> R {
        f(&mut self.probes)
    }

    /// Each actual placement gets its own holder, even if its source MODD index
    /// occurs twice in overlapping selected/default sets. Equal values share a
    /// source refcounted slot; they do not share lifetime identity.
    pub fn replace_static_probe(&mut self, key: &str, probe: Probe) -> Option<u16> {
        let new = self.probes.alloc(probe).or_else(|| {
            // At capacity, dropping the outgoing reference can free the seat we need.
            let previous = self.holders.get_mut(key)?.slot.take()?;
            self.probes.release(previous.0);
            self.probes.alloc(probe)
        });
        self.replace_holder(key, new.map(PropProbeSlot), false)
    }

    /// Moving units own a distinct mutable slot. Never convert a shared prop's
    /// slot into an owned slot or update somebody else's reference in place.
    pub fn update_owned_probe(&mut self, key: &str, probe: Probe) -> Option<u16> {
        if let Some(holder) = self.holders.get(key).filter(|holder| holder.owned) {
            if let Some(slot) = &holder.slot {
                self.probes.update_owned(slot.0, probe);
                return Some(slot.0);
            }
        }
        let new = self.probes.alloc_owned(probe).map(PropProbeSlot);
        self.replace_holder(key, new, true)
    }

    fn replace_holder(
        &mut self,
        key: &str,
        new: Option<PropProbeSlot>,
        owned: bool,
    ) -> Option<u16> {
        let holder = self
            .holders
            .entry(key.to_owned())
            .or_insert(Holder { slot: None, owned });
        PropProbeSlot::replace(&mut holder.slot, new, &mut self.probes);
        holder.owned = owned;
        holder.slot.as_ref().map(|s| s.0)
    }

    pub fn probe_slot(&self, key: &str) -> Option<u16> {
        self.holders.get(key)?.slot.as_ref().map(|s| s.0)
    }

    /// Call on node removal, replacement, map unload and actor law reclamation.
    pub fn remove_probe(&mut self, key: &str) -> bool {
        let Some(mut holder) = self.holders.remove(key) else {
            return false;
        };
        PropProbeSlot::replace(&mut holder.slot, None, &mut self.probes);
        true
    }

    pub fn clear_probes(&mut self) {
        for (_, mut holder) in self.holders.drain() {
            PropProbeSlot::replace(&mut holder.slot, None, &mut self.probes);
        }
    }

    /// Absolute source render axes for camera and light positions. The shader
    /// restores the same absolute space from model local world + source_origin.
    /// Missing camera/environment is not an empty valid light frame: the host
    /// must disable its source consumers instead of calling with guessed data.
    pub fn publish_frame(
        &mut self,
        header: &ModelLightHeader,
        camera: Vec3,
        lights: &[WorldPointLight],
    ) -> Result<SourceLightPublication> {
        let mut header = *header;
        self.publish_frame_with_points(&mut header, camera, lights)
            .map(|(publication, _)| publication)
    }

    /// Also return the exact admitted and sorted rows for CPU-lit effect geometry.
    pub fn publish_frame_with_points(
        &mut self,
        header: &mut ModelLightHeader,
        camera: Vec3,
        lights: &[WorldPointLight],
    ) -> Result<(SourceLightPublication, Vec<PackedPointLight>)> {
        ensure!(
            camera.is_finite() && header.rows.iter().flatten().all(|x| x.is_finite()),
            "nonfinite source frame"
        );
        ensure!(
            lights.iter().all(|l| l.position.is_finite()
                && l.color.iter().all(|x| x.is_finite())
                && l.intensity.is_finite()
                && l.range.is_finite()),
            "nonfinite source point light"
        );
        let points = pack_point_lights(header, camera, lights);
        let publication = self.publish_prepacked_frame(header, &points)?;
        Ok((publication, points))
    }

    /// Publish an already committed source view table. Glue panes commit their
    /// authored points directly (raw colour, 1e6 range), without the world's
    /// camera-distance admission pass. This shares the same probe ownership and
    /// GPU publication as world frames; callers retain the source row contract.
    pub fn publish_prepacked_frame(
        &mut self,
        header: &ModelLightHeader,
        points: &[PackedPointLight],
    ) -> Result<SourceLightPublication> {
        ensure!(
            header.rows.iter().flatten().all(|x| x.is_finite())
                && points
                    .iter()
                    .flat_map(|p| p.rows.iter().flatten())
                    .all(|x| x.is_finite()),
            "nonfinite committed source frame"
        );
        ensure!(
            points.len() <= MAX_POINT_LIGHTS,
            "source point table overflow"
        );
        let mut header = *header;
        header.rows[20][0] = points.len() as f32;
        let alphas = self.bindings.placement_alphas.0.lock();
        let mut rows = Vec::with_capacity(SOURCE_FRAME_ROWS + alphas.rows.len());
        rows.resize(SOURCE_FRAME_ROWS, [0.0f32; 4]);
        rows.extend_from_slice(&alphas.rows);
        drop(alphas);
        rows[..LIGHT_HEADER_ROWS].copy_from_slice(&header.rows);
        for (i, light) in points.iter().enumerate() {
            rows[LIGHT_HEADER_ROWS + 2 * i..LIGHT_HEADER_ROWS + 2 * i + 2]
                .copy_from_slice(&light.rows);
        }
        publish_prop_probes(&mut self.probes, &mut self.extracted);
        let changed = self.last_probe_generation != self.extracted.generation();
        if changed {
            ensure!(
                self.extracted
                    .rows()
                    .iter()
                    .flatten()
                    .flatten()
                    .all(|x| x.is_finite()),
                "nonfinite source probe"
            );
            self.bindings.probes.publish(self.extracted.shared_rows());
            self.last_probe_generation = self.extracted.generation();
        }
        self.bindings.frame.publish(Arc::new(rows));
        let (live, peak) = self.probes.occupancy();
        Ok(SourceLightPublication {
            point_count: points.len(),
            live_probe_slots: live,
            peak_probe_slots: peak,
            probe_generation: self.extracted.generation(),
            probe_buffer_published: changed,
            source_dirty_span: self.extracted.dirty_span(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_prop_light::MAX_PROP_PROBES;
    use glam::Vec4;

    #[test]
    fn full_static_probe_table_reuses_only_an_exclusive_outgoing_slot() {
        let mut lights = SourceLightPublisher::new();
        let unique = lights
            .replace_static_probe("unique", [Vec4::ZERO; 7])
            .unwrap();
        let shared_probe = [Vec4::ONE; 7];
        let shared = lights
            .replace_static_probe("shared-a", shared_probe)
            .unwrap();
        assert_eq!(
            lights.replace_static_probe("shared-b", shared_probe),
            Some(shared)
        );
        lights.with_probes(|table| {
            for _ in 2..MAX_PROP_PROBES {
                table.alloc_owned([Vec4::ZERO; 7]).unwrap();
            }
        });

        let replacement = [Vec4::splat(2.0); 7];
        assert_eq!(lights.replace_static_probe("new", replacement), None);
        assert_eq!(
            lights.replace_static_probe("unique", replacement),
            Some(unique)
        );
        assert_eq!(
            lights.replace_static_probe("new", replacement),
            Some(unique)
        );
        assert_eq!(
            lights.replace_static_probe("shared-a", [Vec4::splat(3.0); 7]),
            None
        );
        assert_eq!(lights.probe_slot("shared-a"), None);
        assert_eq!(lights.probe_slot("shared-b"), Some(shared));
        assert_eq!(
            lights.with_probes(|table| table.occupancy().0),
            MAX_PROP_PROBES
        );
    }
}
