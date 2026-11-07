//! The weapon swing trail: `SpellVisualKit` CharProc type 8, the ribbon a melee ability smears
//! behind its blade, and the whole visual of 16 of the 27 trail kits a live spell reaches.
//!
//! The proc latches two words on the unit and the unit's next animation fires them:
//!
//! ```text
//! 0x60d80a  the type-8 dispatcher arm      unit+0xd1c = ftol(ParamZero) | (ftol(ParamThree) << 24)
//!                                          unit+0xd20 = ftol(ParamTwo)          -- ms
//! 0x5fe48e  CGUnit::PlayAnimation, the      if (unit+0xd20 != 0) 0x60e550(&colour, duration)
//!           fields' only reader             unit+0xd20 = 0                       -- one-shot
//! 0x60e550  fan out to CGUnit+0xd34[0..1]   one WTOBJECT per weapon hand
//! 0x6c6750  arm a SWING on that object      re-arming a live one resets its ring, never stacks
//! 0x6c67f0  the weapon model's per-frame cb sample $WTB/$WTT -> 0x6c6560
//! 0x6c6560  append / fade / draw / die      the arithmetic transcribed in [`Swing::step`]
//! ```
//!
//! Lighting is on (`0x6c6847`) over a vertex format with no normal (format 7, position and
//! colour), which leaves:
//!
//! ```text
//! out = (Σ enabled lights' Ambient) × authoredColour
//! ```
//!
//! The vertex colour is the material (`0x5a1e30` sources diffuse and ambient from `COLOR1`). The
//! normal array is disabled (`0x592a60`, `0x59c100`), so by the D3D9 lighting model, inferred
//! rather than traced, the diffuse half contributes nothing. `D3DRS_AMBIENT` has no writers and
//! stays 0, and the trail is a type-5 render record, for which `0x70c190` commits emissive 0
//! (`SetState(2, 0)` at `0x70ca30`). The lights are the wearer's (`[item+0x3b8] =
//! [wearer+0x3b8]`, `0x718960`): the day/night ambient outdoors (`0x69e770`), the light node's
//! ramped word indoors (`0x69e4c0`). The ambient folds into the vertex colours on the CPU.
//!
//! The reference has no transport ride frame for a trail (`0x6c67f0` stores world positions, so a
//! swing on a moving deck smears), no sheath gate and no handedness test (`0x608d60`); creatures
//! trail too.

use super::{FxBatch, FxBlend, FxFrame, FxVertex};
use crate::runtime::source_equipment::EquippedProp;
use benilla_formats::TrailProc;
use myth::{math::Vec3, prelude::NodeHandle};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
};

/// The ring's slot count (`0x6c677c`; write mask `and eax,0x7f` at `0x6c64a4`): two samples a
/// frame, so 64 frames of blade.
const RING_SLOTS: u32 = 0x80;

/// The reader's modulus, not [`RING_SLOTS`]: `0x6c64e5` reads `i % 127` where the writer stored
/// at `i & 127`, a shipped mismatch ([`Swing::read`]).
const READ_MODULUS: u32 = 0x7f;

/// `0x811278`: `0x3b5a740e`, the nearest f32 to 1/300, the per-millisecond fade coefficient.
const FADE_PER_MS: f32 = 0.0033333334;

/// A weapon prop whose model authors both `$WTB` and `$WTT`: the reference's `WTOBJECT` (pool
/// `0xce86d8`), one per hand. A model missing either marker gets none (`0x6c67f0`'s `0x7130e0`).
struct WeaponTrail {
    /// `$WTT`, the blade tip, in the prop root's frame.
    top: Vec3,
    /// `$WTB`, the blade base.
    bottom: Vec3,
    /// The live `SWING`, boxed so an idle weapon costs a pointer, not the ring.
    swing: Option<Box<Swing>>,
}

impl WeaponTrail {
    /// The component a spawned weapon prop takes, given its model's baked anchors.
    fn new(top: Vec3, bottom: Vec3) -> Self {
        Self {
            top,
            bottom,
            swing: None,
        }
    }

    /// Arm this hand (`0x6c6750`): a live swing resets its ring in place (`0x6c675f`), so a second
    /// proc restarts the trail rather than stacking one.
    fn arm(&mut self, trail: TrailProc, now_ms: u32) {
        let [r, g, b] = trail.rgb();
        let swing = self.swing.get_or_insert_with(|| {
            Box::new(Swing {
                ring: [Vec3::ZERO; RING_SLOTS as usize],
                head: 0,
                tail: 0,
                rgb: [f32::from(r), f32::from(g), f32::from(b)],
                alpha: 0,
                duration_ms: 0,
                start_ms: 0,
                last_ms: 0,
            })
        });
        swing.head = 0;
        swing.tail = 0;
        swing.rgb = [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ];
        swing.alpha = trail.alpha();
        swing.duration_ms = trail.duration_ms;
        swing.start_ms = now_ms;
        swing.last_ms = now_ms;
    }
}

/// The reference's `SWING` record (pool `0xce86ec`): the ring of blade samples, the packed colour
/// at `+0x608` (byte 3 the live alpha) and the clocks that fade it.
struct Swing {
    /// `+0x08`: written at `head & 0x7f`, read at `i % 127`.
    ring: [Vec3; RING_SLOTS as usize],
    /// `+0x00`: the monotonic write cursor, never masked itself.
    head: u32,
    /// `+0x04`: the oldest sample still retained.
    tail: u32,
    /// The colour, `0..=1` per channel; only the alpha ramps.
    rgb: [f32; 3],
    /// The live alpha byte (`+0x60b`), which also sets the fade rate, the retained segment count
    /// and the end test.
    alpha: u8,
    /// `+0x60c`: how long the ring appends; the fade outlasts it.
    duration_ms: u32,
    /// `+0x610`.
    start_ms: u32,
    /// `+0x614`: the previous evaluation's time; the step takes the delta against it, not the
    /// elapsed time (`0x6c65c1`).
    last_ms: u32,
}

/// One evaluated frame of a swing: the strip to draw, or the verdict that it is over.
enum Step {
    /// `0x6c6560` returned 0: the caller frees the SWING.
    Ended,
    /// The retained samples, oldest first, as `(bottom, top, alpha 0..=1)`; the oldest pair is the
    /// most opaque.
    Strip(Vec<(Vec3, Vec3, f32)>),
}

impl Swing {
    /// `0x6c64a0`: store at `head & 0x7f`, advance the head, keep the floor within capacity.
    fn push(&mut self, p: Vec3) {
        self.ring[(self.head & (RING_SLOTS - 1)) as usize] = p;
        self.head += 1;
        // `if (tail < head - 0x80) tail = head - 0x80`; below capacity the floor stays put.
        self.tail = self.tail.max(self.head.saturating_sub(RING_SLOTS));
    }

    /// `0x6c6540(n)`: raise the floor so at most `n` samples remain, and report how many do.
    fn trim(&mut self, n: u32) -> u32 {
        self.tail = self.tail.max(self.head.saturating_sub(n));
        self.head - self.tail
    }

    /// Read counter `i` through the reader's `% 127`. Past 127 a read lands on the sample one
    /// counter later, swapping the ribbon's two edges; only a trail appending over 127 samples
    /// reaches it, such as Whirlwind's 10 s spin (kits 369, 370, 4213).
    fn read(&self, i: u32) -> Vec3 {
        self.ring[(i % READ_MODULUS) as usize]
    }

    /// `0x6c6560`, one frame: append while the duration holds, compute the fade step, end or trim,
    /// build the strip, then decay the alpha; the strip takes the pre-decay alpha (`0x6c669a`,
    /// then `0x6c669f`).
    fn step(&mut self, now_ms: u32, bottom: Vec3, top: Vec3) -> Step {
        // `6c657c`: an unsigned test, so appending stops the moment the duration is reached.
        let elapsed = now_ms.wrapping_sub(self.start_ms);
        if elapsed < self.duration_ms {
            self.push(bottom); // `$WTB` first (0x6c6587) …
            self.push(top); // … then `$WTT` (0x6c65a1)
        }
        let dt = now_ms.wrapping_sub(self.last_ms);
        self.last_ms = now_ms;
        let step = fade_step(dt, self.alpha);
        // `6c65fa`: one segment or fewer and the trail is over.
        let segments = u32::from(self.alpha) / step;
        if segments <= 1 {
            return Step::Ended;
        }
        let live = self.trim(2 * segments);
        if live == 0 {
            // `6c6620`: an empty ring ends the trail.
            return Step::Ended;
        }
        // `0x6c64d0`, tail to head: the alpha drops once per pair before that pair's colour is
        // stored, so the oldest pair is the opaque end and the weapon's ≈ 0. Do not invert it.
        let mut alpha = i32::from(self.alpha);
        let mut strip = Vec::with_capacity((live as usize).div_ceil(2));
        let mut i = self.tail;
        while i + 1 < self.head {
            alpha -= step as i32;
            strip.push((
                self.read(i),
                self.read(i + 1),
                (alpha.max(0) as f32) / 255.0,
            ));
            i += 2;
        }
        // `6c669f`: full strength for the first half of the duration, then the decay.
        if elapsed > self.duration_ms / 2 {
            self.alpha = self
                .alpha
                .saturating_sub(step.min(u32::from(u8::MAX)) as u8);
        }
        Step::Strip(strip)
    }
}

/// `fadeStep = max(1, ftol(dt_ms · (1/300) · alpha))` (`0x6c65c6`–`0x6c65f8`), the floor tested
/// on the low byte only (`cmp al,1`): 256, a ≈ 768 ms hitch at alpha 100, takes 1.
fn fade_step(dt_ms: u32, alpha: u8) -> u32 {
    // `fild`, `fmul [0x811278]`, `fimul`, `_ftol` at PC_53: f64 with an f32 constant, which
    // `dt · alpha / 300.0` is not.
    let raw = (f64::from(dt_ms) * f64::from(FADE_PER_MS) * f64::from(alpha)).trunc() as i64 as u32;
    if raw & 0xff >= 1 {
        raw
    } else {
        1
    }
}

/// Actual post-pose facts for a live unit. Hidden props still supply endpoints:
/// only equipment destruction/removal removes a blade from `props`.
pub struct UnitFrame<K> {
    pub owner: K,
    /// Source PlayAnimation starts only, excluding retimes and wound overlays.
    pub animation_start_serial: u64,
    pub props: Vec<EquippedProp>,
    pub visible: bool,
    /// Wearer's committed room ambient, otherwise its source outdoor ambient.
    /// These are gamma values, matching source lighting and the Fx HDR stream.
    pub ambient: [f32; 3],
}

type BladeKey = (NodeHandle, usize, u32);
fn blade_key(prop: &EquippedProp) -> BladeKey {
    (prop.root, prop.index, prop.display)
}

#[derive(Default)]
struct Unit {
    serial: u64,
    pending: Option<TrailProc>,
    weapons: HashMap<BladeKey, WeaponTrail>,
}

/// One latch per unit, one Swing per actual blade. Feed every live unit each
/// after-animation pass, even while idle, so historical starts cannot fire a
/// newly armed proc. The driver starts its serial at zero, like this baseline.
pub struct WeaponTrailRuntime<K> {
    units: HashMap<K, Unit>,
    deferred_starts: HashSet<K>,
    arms: u64,
    overwrites: u64,
    fires: u64,
    hands: u64,
    drawn: u64,
}
impl<K> Default for WeaponTrailRuntime<K> {
    fn default() -> Self {
        Self {
            units: HashMap::new(),
            deferred_starts: HashSet::new(),
            arms: 0,
            overwrites: 0,
            fires: 0,
            hands: 0,
            drawn: 0,
        }
    }
}
impl<K: Clone + Eq + Hash> WeaponTrailRuntime<K> {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// A replaced body/prop belongs to a new WTOBJECT lifetime, even if the
    /// application's logical actor key is reused.
    pub fn release(&mut self, owner: K) {
        self.units.remove(&owner);
        self.deferred_starts.remove(&owner);
    }

    /// Read the real old driver before the visuals phase destroys its props.
    /// A started animation consumes the latch even if no old blade can draw.
    pub fn before_body_rebuild(&mut self, owner: K, actual_start: Option<u64>) {
        let Some(serial) = actual_start else {
            self.release(owner);
            return;
        };
        if let Some(unit) = self.units.get_mut(&owner) {
            if serial != unit.serial {
                unit.serial = serial;
                if unit.pending.take().is_some() {
                    self.fires += 1;
                }
            }
        }
    }

    /// A display rebuild destroys old WTOBJECT rings, not the unconsumed
    /// per-unit latch. The newborn driver's first start belongs to next frame.
    pub fn body_rebuilt(&mut self, owner: K) {
        if let Some(unit) = self.units.get_mut(&owner) {
            unit.serial = 0;
            unit.weapons.clear();
            self.deferred_starts.insert(owner);
        }
    }

    pub fn needs_points(&self, owner: &K) -> bool {
        self.units
            .get(owner)
            .is_some_and(|u| u.pending.is_some() || u.weapons.values().any(|w| w.swing.is_some()))
    }
    /// Ordered KitPlay dispatch writes the latch before the source animation
    /// starts are observed. A second proc overwrites this same pending slot.
    pub fn arm(&mut self, owner: K, trail: TrailProc) {
        self.arms += 1;
        let unit = self.units.entry(owner).or_default();
        if unit.pending.replace(trail).is_some() {
            self.overwrites += 1;
        }
    }

    /// After real animation and attachment propagation: fire latches, then
    /// sample each current blade, age its exact source ring, and emit its strip.
    /// Clock milliseconds come from the host's source clock, with u32 wrap.
    pub fn after_animation(
        &mut self,
        now_ms: u32,
        frames: impl IntoIterator<Item = UnitFrame<K>>,
        eye: Vec3,
        target: Vec3,
    ) -> FxFrame {
        let mut live = HashSet::new();
        let mut frame = FxFrame::default();
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        for facts in frames {
            live.insert(facts.owner.clone());
            let deferred_start = self.deferred_starts.remove(&facts.owner);
            let unit = self.units.entry(facts.owner).or_default();
            // HeldAttached has two slots, not one trail for every model mesh.
            let mut occupied = [false; 2];
            let props = facts
                .props
                .into_iter()
                .filter(|p| {
                    let Some(slot) = occupied.get_mut(p.hand) else {
                        return false;
                    };
                    if *slot {
                        return false;
                    }
                    *slot = true;
                    true
                })
                .collect::<Vec<_>>();
            unit.weapons
                .retain(|key, _| props.iter().any(|p| blade_key(p) == *key));
            for prop in &props {
                let trail = unit
                    .weapons
                    .entry(blade_key(prop))
                    .or_insert_with(|| WeaponTrail::new(prop.top, prop.bottom));
                trail.top = prop.top;
                trail.bottom = prop.bottom;
            }
            if !deferred_start && facts.animation_start_serial != unit.serial {
                unit.serial = facts.animation_start_serial;
                // `0x5fe4b1` clears even when neither hand has a trail model.
                if let Some(proc) = unit.pending.take() {
                    self.fires += 1;
                    for prop in &props {
                        unit.weapons
                            .get_mut(&blade_key(prop))
                            .expect("current prop")
                            .arm(proc, now_ms);
                        self.hands += 1;
                    }
                }
            }
            let ambient = facts.ambient.map(|c| c.clamp(0., 1.));
            for prop in &props {
                let trail = unit
                    .weapons
                    .get_mut(&blade_key(prop))
                    .expect("current prop");
                let Some(swing) = &mut trail.swing else {
                    continue;
                };
                let rgb = swing.rgb;
                let Step::Strip(strip) = swing.step(now_ms, trail.bottom, trail.top) else {
                    trail.swing = None;
                    continue;
                };
                // Source visibility skips only drawing; hidden swings keep ageing.
                if !facts.visible || strip.len() < 2 {
                    continue;
                }
                let (bottom, top, _) = strip[strip.len() - 1];
                let anchor = (bottom + top) * 0.5;
                let mut batch = FxBatch {
                    owner_sort_key: Some(-(anchor - eye).dot(forward)),
                    texture: 0,
                    blend: FxBlend::Alpha,
                    depth_test: false,
                    depth_write: false,
                    two_sided: true,
                    // Ambient is already folded into gamma vertex COLOR1; no
                    // scene lighting/fog is applied by this effect program.
                    lighting: None,
                    ..FxBatch::default()
                };
                for w in strip.windows(2) {
                    let ((b0, t0, a0), (b1, t1, a1)) = (w[0], w[1]);
                    let start = batch.vertices.len() as u32;
                    for (point, alpha) in [(b0, a0), (b1, a1), (t1, a1), (t0, a0)] {
                        batch.vertices.push(FxVertex {
                            position: point.to_array(),
                            uv: [0.; 2],
                            color: [
                                rgb[0] * ambient[0],
                                rgb[1] * ambient[1],
                                rgb[2] * ambient[2],
                                alpha,
                            ],
                        });
                    }
                    batch.indices.extend([
                        start,
                        start + 1,
                        start + 2,
                        start,
                        start + 2,
                        start + 3,
                    ]);
                }
                self.drawn += 1;
                frame.batches.push(batch);
            }
        }
        self.units.retain(|owner, _| live.contains(owner));
        self.deferred_starts.retain(|owner| live.contains(owner));
        frame
    }

    pub fn stats(&self) -> Value {
        json!({"source":"benilla 03b99f4 weapon_trail SWING/TrailLatch", "units":self.units.len(),
            "pending":self.units.values().filter(|u|u.pending.is_some()).count(),
            "live_hands":self.units.values().flat_map(|u|u.weapons.values()).filter(|w|w.swing.is_some()).count(),
            "arms":self.arms,"pending_overwrites":self.overwrites,"fires":self.fires,"armed_hands":self.hands,"draws":self.drawn,
            "lighting":"gamma wearer ambient only; no body alpha/fog/depth", "ring_write_mask":127,"ring_read_modulus":127})
    }
}

#[cfg(test)]
mod tests;
