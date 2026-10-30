//! Source interior prop light folds and probe table, without an ECS or GPU queue.
//! Pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! terrain_stream/spawn/prop_light.rs and lighting/prop_probes.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! The host supplies already classified/committed MODD words and world MOLR lights.
//! The host calls slot replacement for both component replacement and despawn.
//! source_light_gpu retains its published rows for Myth material storage.
use glam::{Vec3, Vec4};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

/// A WMO prop's lighting, its MOLR lights already in world space for the spawn-time fold.
pub enum PropLight {
    Exterior,
    Interior {
        /// The ambient word, `cap96(MODD.colour)` (0–1 RGB).
        ambient: [f32; 3],
        /// The diffuse word, `floor112(MODD.colour)`, committed on the fixed interior axis.
        diffuse: [f32; 3],
        /// The owning group's MOLR omni lights.
        lights: Vec<PropLobeLight>,
    },
}

impl PropLight {
    /// The lighting lane for the mouseover inspector: `sky-lit`, or the interior words it commits.
    pub fn inspector_label(&self) -> String {
        let hex = |c: &[f32; 3]| hex_word(*c);
        match self {
            PropLight::Exterior => "sky-lit".into(),
            PropLight::Interior {
                ambient,
                diffuse,
                lights,
            } => format!(
                "interior amb {} dif {} · {} MOLR",
                hex(ambient),
                hex(diffuse),
                lights.len()
            ),
        }
    }
}

/// A committed light word (0–1 RGB) as `#rrggbb`, the one form every prop inspector prints.
pub fn hex_word(c: [f32; 3]) -> String {
    let b = c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
    format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2])
}

/// One MOLR light as the interior folds read it: world position and colour × intensity.
pub struct PropLobeLight {
    pub pos: Vec3,
    pub color_i: [f32; 3],
    pub atten_start: f32,
    pub atten_end: f32,
}

/// The fixed-function light at world up that every lit particle of a model in a WMO room takes. A
/// particle batch (TYPE 4, `0x70d8b0`) goes through `0x70ca50`, which binds no vertex program, so
/// `0x70baf0` takes the device-light commit `0x71c730`: `max(N·L, 0)` over the room's committed
/// words, not [`fold_interior_probe`]'s SH lobe. Slot 0 is the committed diffuse (`0x71c2f0`
/// rebuilds `1.25·P − 0.25·DC`, and one directional has `P == DC`), with `N·L` 0.9 on the fixed
/// axis; slots 1..3 are the ≤3 nearest MOLT points, diffuse only, under `1/(0.7d + 0.03d²)`.
/// Unclamped: GL clamps the lit colour, the product, which the particle sim does.
pub fn interior_light_up(
    ambient: [f32; 3],
    diffuse: [f32; 3],
    ref_point: Vec3,
    lights: &[PropLobeLight],
) -> [f32; 3] {
    // Toward-light, Bevy space: the axis the SH fold puts the diffuse word on.
    let axis = Vec3::new(-0.30822, 0.9, -0.30822).normalize();
    let mut lit = Vec3::from_array(ambient) + Vec3::from_array(diffuse) * axis.y.max(0.0);
    // The ≤3 nearest: the reference's 4-entry max-heap by squared distance (`0x71bf90`) minus
    // slot 0. Membership is the light's disk window, as in the SH fold; the reference's is
    // `0x6a7ac0`'s radius test against the proxy's WMO instances.
    let mut near: Vec<(f32, &PropLobeLight)> = lights
        .iter()
        .map(|l| ((l.pos - ref_point).length(), l))
        .filter(|(d, l)| *d < l.atten_end)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (dist, l) in near.into_iter().take(3) {
        let up_dot = (l.pos.y - ref_point.y) / dist.max(1e-4);
        if up_dot <= 0.0 {
            continue;
        }
        let atten = 0.7 * dist + 0.03 * dist * dist;
        if atten > 0.0 {
            lit += Vec3::from_array(l.color_i) * (up_dot / atten);
        }
    }
    lit.to_array()
}

/// An interior light as its 7-row SH probe, each MOLR lobe windowed by its distance from
/// `ref_point` (`0x69e1c0`: full inside `attenStart`, none past `attenEnd`, linear between).
pub fn fold_interior_probe(
    ambient: [f32; 3],
    diffuse: [f32; 3],
    ref_point: Vec3,
    lights: &[PropLobeLight],
) -> [Vec4; 7] {
    // Toward-light, Bevy space: wow (0.30822, 0.30822, 0.9) → (−y, z, −x).
    let mut lobes: Vec<(Vec3, [f32; 3])> = vec![(Vec3::new(-0.30822, 0.9, -0.30822), diffuse)];
    for l in lights {
        let dv = l.pos - ref_point;
        let dist = dv.length();
        let gain = if dist <= l.atten_start {
            1.0
        } else if dist >= l.atten_end || l.atten_end <= l.atten_start {
            0.0
        } else {
            1.0 - (dist - l.atten_start) / (l.atten_end - l.atten_start)
        };
        if gain > 0.0 {
            lobes.push((dv / dist.max(1e-4), l.color_i.map(|c| c * gain)));
        }
    }
    crate::model_lighting::prop_probe_coeffs(ambient, &lobes)
}

/// Capacity of the probe table, mirrored by `wow_model.wgsl`'s `prop_probes` array (keep in sync):
/// a city WMO streams in thousands of lit interior props at once.
pub const MAX_PROP_PROBES: usize = 8192;

/// A probe's rows, bit for bit: identical props fold to identical bits and share a slot.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ProbeKey([[u32; 4]; 7]);

impl ProbeKey {
    fn of(coeffs: &[Vec4; 7]) -> Self {
        Self(coeffs.map(|v| v.to_array().map(f32::to_bits)))
    }
}

/// The main-world slot table: a slab whose freed slots recycle first, with identical probes sharing
/// a refcounted slot (without it a login scene's prop WMOs overflow the table). The rows sit behind
/// an `Arc`: the render extract is a pointer bump, and `make_mut` copies when a change races it.
pub struct PropProbes {
    rows: Arc<Vec<[[f32; 4]; 7]>>,
    free: Vec<u16>,
    high: usize,
    /// Probe bits to live slot, for as long as the slot's refcount lasts.
    by_key: HashMap<ProbeKey, u16>,
    /// Per slot `(refcount, key)`, `None` when free; a `None` key marks an owned, unshared slot.
    slots: Vec<Option<(u32, Option<ProbeKey>)>>,
    /// Bumped on every write; the render-world upload watches it.
    generation: u64,
    /// Peak distinct occupancy, logged by the spawner on overflow.
    peak: usize,
    /// Slots written since the last publish, `[lo, hi)`: the upload writes only this span.
    dirty: Option<(usize, usize)>,
}

impl Default for PropProbes {
    fn default() -> Self {
        Self {
            rows: Arc::new(vec![[[0.0; 4]; 7]; MAX_PROP_PROBES]),
            free: Vec::new(),
            high: 0,
            by_key: HashMap::new(),
            slots: vec![None; MAX_PROP_PROBES],
            generation: 0,
            peak: 0,
            dirty: None,
        }
    }
}

impl PropProbes {
    /// Claims a slot, sharing a live identical probe's; `None` when the table is full of distinct
    /// probes, and the caller then lights the prop as exterior.
    pub fn alloc(&mut self, coeffs: [Vec4; 7]) -> Option<u16> {
        let key = ProbeKey::of(&coeffs);
        if let Some(&slot) = self.by_key.get(&key) {
            if let Some(Some((refs, _))) = self.slots.get_mut(slot as usize) {
                *refs += 1;
                return Some(slot);
            }
        }
        let slot = self.take_free_slot()?;
        Arc::make_mut(&mut self.rows)[slot as usize] = coeffs.map(|v| v.to_array());
        self.by_key.insert(key.clone(), slot);
        self.slots[slot as usize] = Some((1, Some(key)));
        self.touch(slot);
        self.peak = self.peak.max(self.high - self.free.len());
        Some(slot)
    }

    /// Claims an owned slot for a moving entity's probe, never shared, since two units in one room
    /// ramp independently; the holder rewrites it with [`Self::update_owned`].
    pub fn alloc_owned(&mut self, coeffs: [Vec4; 7]) -> Option<u16> {
        let slot = self.take_free_slot()?;
        Arc::make_mut(&mut self.rows)[slot as usize] = coeffs.map(|v| v.to_array());
        self.slots[slot as usize] = Some((1, None));
        self.touch(slot);
        self.peak = self.peak.max(self.high - self.free.len());
        Some(slot)
    }

    /// Rewrites an owned slot in place. A shared or free slot is refused with a warning: a holder
    /// pointing at one is stale, and a silent no-op would leave it black.
    pub fn update_owned(&mut self, slot: u16, coeffs: [Vec4; 7]) {
        if !matches!(self.slots.get(slot as usize), Some(Some((_, None)))) {
            warn_stale_owned_slot_once(slot);
            return;
        }
        Arc::make_mut(&mut self.rows)[slot as usize] = coeffs.map(|v| v.to_array());
        self.touch(slot);
    }

    fn touch(&mut self, slot: u16) {
        let s = slot as usize;
        self.dirty = Some(match self.dirty {
            Some((lo, hi)) => (lo.min(s), hi.max(s + 1)),
            None => (s, s + 1),
        });
        self.generation += 1;
    }

    fn take_free_slot(&mut self) -> Option<u16> {
        match self.free.pop() {
            Some(s) => Some(s),
            None if self.high < MAX_PROP_PROBES => {
                self.high += 1;
                Some((self.high - 1) as u16)
            }
            None => None,
        }
    }

    /// Live and peak distinct occupancy.
    pub fn occupancy(&self) -> (usize, usize) {
        (self.high - self.free.len(), self.peak)
    }

    /// Drops one reference, freeing at zero; besides the [`PropProbeSlot`] hook, the interior
    /// classifier calls it for a slot whose anchor was despawned before its component landed.
    pub fn release(&mut self, slot: u16) {
        let Some(entry) = self.slots.get_mut(slot as usize) else {
            return;
        };
        let Some((refs, _)) = entry else {
            return;
        };
        *refs -= 1;
        if *refs > 0 {
            return;
        }
        let Some((_, key)) = entry.take() else {
            return;
        };
        if let Some(key) = key {
            self.by_key.remove(&key);
        }
        // Zeroed, so a stale `MeshTag` in a frame of despawn skew reads black.
        Arc::make_mut(&mut self.rows)[slot as usize] = [[0.0; 4]; 7];
        self.touch(slot);
        self.free.push(slot);
    }
}

/// The immutable upload snapshot of the source probe table, an `Arc` bump per publish.
#[derive(Clone)]
pub struct PropProbeExtract {
    rows: Arc<Vec<[[f32; 4]; 7]>>,
    high: usize,
    generation: u64,
    /// The rows this generation changed, `[lo, hi)`; `None` means everything up to `high`.
    dirty: Option<(usize, usize)>,
}

impl Default for PropProbeExtract {
    fn default() -> Self {
        Self {
            rows: Arc::new(Vec::new()),
            high: 0,
            // Not `PropProbes`' initial 0, so the first publish sends even an empty table.
            generation: u64::MAX,
            dirty: None,
        }
    }
}

/// Host, after slot owners: publishes the source table when it changed.
pub fn publish_prop_probes(probes: &mut PropProbes, out: &mut PropProbeExtract) {
    if out.generation != probes.generation {
        // After a skipped generation the whole allocated span goes, not just the last change.
        let consecutive = out.generation.wrapping_add(1) == probes.generation
            || out
                .dirty
                .is_some_and(|_| out.generation != u64::MAX && probes.generation > out.generation);
        let dirty = probes.dirty.take();
        out.dirty = if consecutive { dirty } else { None };
        out.rows = Arc::clone(&probes.rows);
        out.high = probes.high;
        out.generation = probes.generation;
    }
}

// Backend replacement for Bevy's warn_once!: rejected stale writes still do not
// alter rows, dirty state, generation or allocation.
fn warn_stale_owned_slot_once(slot: u16) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        log::warn!("update_owned({slot}) on a non-owned slot — the holder's slot is stale");
    }
}

impl PropProbes {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn allocated_span(&self) -> usize {
        self.high
    }
    pub fn dirty_span(&self) -> Option<(usize, usize)> {
        self.dirty
    }
}
impl PropProbeExtract {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn allocated_span(&self) -> usize {
        self.high
    }
    pub fn dirty_span(&self) -> Option<(usize, usize)> {
        self.dirty
    }
    pub fn rows(&self) -> &[[[f32; 4]; 7]] {
        &self.rows
    }
    /// Immutable extraction owner; binding adapters need not copy 8192 probes.
    pub fn shared_rows(&self) -> Arc<Vec<[[f32; 4]; 7]>> {
        Arc::clone(&self.rows)
    }
}

/// Exact upload span selected by the source render uploader. Byte offset is
/// relative to the probe region, whose absolute shared-buffer offset is the
/// host's responsibility. No queue write or GPU completion is claimed here.
pub struct ProbeUpload<'a> {
    pub first_slot: usize,
    pub rows: &'a [[[f32; 4]; 7]],
}
impl ProbeUpload<'_> {
    pub fn relative_byte_offset(&self) -> u64 {
        (self.first_slot * std::mem::size_of::<[[f32; 4]; 7]>()) as u64
    }
}

/// Port of upload_prop_probes after its queue/buffer/data availability gate.
/// Call only when the host has a valid destination buffer, so a missing GPU
/// resource does not consume a generation which still needs to be uploaded.
pub fn prepare_prop_probe_upload<'a>(
    data: &'a PropProbeExtract,
    last: &mut Option<u64>,
) -> Option<ProbeUpload<'a>> {
    if *last == Some(data.generation) {
        return None;
    }
    let high = data.high.min(data.rows.len());
    let (lo, hi) = match (data.dirty, *last) {
        (Some((lo, hi)), Some(seen)) if seen.wrapping_add(1) == data.generation => {
            (lo.min(high), hi.min(high))
        }
        _ => (0, high),
    };
    *last = Some(data.generation);
    let rows = &data.rows[lo..hi];
    (!rows.is_empty()).then_some(ProbeUpload {
        first_slot: lo,
        rows,
    })
}

/// Backend-neutral counterpart of the source outgoing-component hook. Each
/// successful alloc/alloc_owned reference must have exactly one holder. This
/// type is not Clone/Copy: copying the u16 is not an ownership operation.
#[derive(Debug, PartialEq, Eq)]
pub struct PropProbeSlot(pub u16);
impl PropProbeSlot {
    /// Replaces/removes the holder, releasing the outgoing reference exactly as
    /// the source on_replace hook does (also used on despawn). No hidden table
    /// or RAII global is introduced. The host must invoke it at both sites.
    pub fn replace(holder: &mut Option<Self>, replacement: Option<Self>, table: &mut PropProbes) {
        if let Some(outgoing) = holder.take() {
            table.release(outgoing.0);
        }
        *holder = replacement;
    }
}
#[cfg(test)]
mod fold_tests {
    use super::*;

    /// The reference's interior leg (`0x6a7300` → `0x71bce0`/`0x71bc70` → `0x71c2f0` →
    /// `0x71c730`) on a (70, 60, 50) floor sample: `sample/255 · (2.4·0.9 + 1.0)` per channel.
    #[test]
    fn the_committed_interior_light_at_world_up_is_the_reference_worked_case() {
        let sample = [70.0f32, 60.0, 50.0].map(|c| c / 255.0);
        let ambient = sample; // cap96 does not fire at max 70
        let diffuse = sample.map(|c| c * 2.4); // floor168 boosts 70 -> 168 uniformly
        let got = interior_light_up(ambient, diffuse, Vec3::ZERO, &[]);
        for (k, s) in sample.into_iter().enumerate() {
            let want = s * 3.16;
            assert!(
                (got[k] - want).abs() < 1e-5,
                "ch{k}: got {} want {want}",
                got[k]
            );
        }
    }

    /// With N world up, `max(N·L, 0)` has no wrap-around, unlike the SH lobe.
    #[test]
    fn a_room_light_below_the_emitter_contributes_nothing() {
        let lamp = |y: f32| PropLobeLight {
            pos: Vec3::new(0.0, y, 0.0),
            color_i: [1.0, 1.0, 1.0],
            atten_start: 0.0,
            atten_end: 100.0,
        };
        let dark = [0.0; 3];
        let below = interior_light_up(dark, dark, Vec3::ZERO, &[lamp(-5.0)]);
        assert_eq!(below, [0.0; 3], "a light under the floor lights nothing");
        let above = interior_light_up(dark, dark, Vec3::ZERO, &[lamp(5.0)]);
        // N·L = 1 straight overhead; GL attenuation 1/(0.7·5 + 0.03·25) = 1/4.25.
        for ch in above {
            assert!((ch - 1.0 / 4.25).abs() < 1e-5, "got {ch}");
        }
    }
}
