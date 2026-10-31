//! Fixed benilla camera_shake.rs evaluator; host supplies the existing clock and followed-body facts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use myth::prelude::Vec3;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, f32::consts::TAU};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraShake {
    pub id: u32,
    pub shake_type: u32,
    pub direction: u32,
    /// Source inches, converted once by the evaluator with 1/36.
    pub amplitude: f32,
    pub frequency: f32,
    pub duration: f32,
    /// Time pre-roll in seconds, never a phase angle.
    pub phase: f32,
    pub coefficient: f32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShakeData {
    pub presets: BTreeMap<u32, CameraShake>,
    pub groups: BTreeMap<u32, [u32; 3]>,
}
impl ShakeData {
    /// Loading thread/Worker only. Original formats/catalog remain unchanged.
    pub fn load(chain: &mut benilla_formats::Chain) -> Result<Self> {
        Ok(Self::from_catalog(&benilla_formats::load_camera_shakes(
            chain,
        )?))
    }
    pub fn from_catalog(table: &benilla_formats::CameraShakeCatalog) -> Self {
        Self {
            presets: table
                .iter()
                .map(|row| {
                    (
                        row.id,
                        CameraShake {
                            id: row.id,
                            shake_type: row.shake_type,
                            direction: row.direction,
                            amplitude: row.amplitude,
                            frequency: row.frequency,
                            duration: row.duration,
                            phase: row.phase,
                            coefficient: row.coefficient,
                        },
                    )
                })
                .collect(),
            groups: table
                .groups()
                .map(|group| (group.id, group.slots))
                .collect(),
        }
    }
}

/// Beyond 80 yd a record contributes nothing but is not retired (`0x5116e9`).
const CULL_DISTANCE_SQ: f32 = 6400.0;
/// Inside 9 yd a shake plays at full authored strength.
const FULL_DISTANCE_SQ: f32 = 81.0;
/// Beyond 9 yd the amplitude falls by 0.7 per 9 yd.
const FALLOFF_BASE: f32 = 0.7;
const FALLOFF_SPAN: f32 = 9.0;
/// `CameraShakes.Amplitude` is in inches; the client scales it at spawn (`0x511d78`).
const INCHES_TO_YARDS: f32 = 1.0 / 36.0;

/// One live shake.
struct LiveShake {
    row: CameraShake,
    /// World position, snapshotted at spawn: a shake outlives the unit that spawned it.
    pos: Vec3,
    /// App-clock seconds at spawn.
    start: f32,
}

/// The live shake set.
#[derive(Default)]
pub struct CameraShakes {
    live: Vec<LiveShake>,
}

impl CameraShakes {
    /// Enqueue a shake at a world point.
    pub(super) fn add(&mut self, row: CameraShake, pos: Vec3, now: f32) {
        self.live.push(LiveShake {
            row,
            pos,
            start: now,
        });
    }

    /// Enqueue a `SpellEffectCameraShakes` group (`0x6ecb40`): its three slots in order, zeros
    /// skipped, a preset the table lacks dropped (`0x511d40`'s bounds check). A slot repeated
    /// (group 4 is `15 · 14 · 15`) enqueues twice and the copy loses the tie-break.
    pub fn add_group(&mut self, group: u32, table: &ShakeData, pos: Vec3, now: f32) {
        let Some(slots) = table.groups.get(&group) else {
            return;
        };
        for row in slots
            .iter()
            .copied()
            .filter(|&id| id != 0)
            .filter_map(|id| table.presets.get(&id))
        {
            self.add(*row, pos, now);
        }
    }

    pub fn clear(&mut self) {
        self.live.clear();
    }
    pub fn len(&self) -> usize {
        self.live.len()
    }
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    /// Retire what has expired and compose this frame's offset. A suspended frame (`0x50ea87`,
    /// `0x50ea8b` → `0x50eb01`) yields zero and expires nothing, so a shake resumes afterwards.
    pub fn evaluate(&mut self, eye: Vec3, facing_yaw: f32, now: f32, suspended: bool) -> Vec3 {
        if suspended {
            return Vec3::ZERO;
        }
        // Distance decides contribution, never lifetime.
        self.live.retain(|s| s.elapsed(now) < s.row.duration);

        // One (compare key, signed value) slot per axis; walked oldest first with a strict
        // compare, so a tie keeps the older record, as the reference does.
        let mut slots: [Option<(f32, f32)>; 3] = [None; 3];
        for s in &self.live {
            let Some((key, value)) = s.sample(eye, now) else {
                continue;
            };
            let axis = s.row.direction as usize;
            let Some(slot) = slots.get_mut(axis) else {
                continue; // direction ≥ 3 writes nothing
            };
            if slot.is_none_or(|(best, _)| key > best) {
                *slot = Some((key, value));
            }
        }

        // Axes 0/1 are the followed unit's forward/left, 2 is world up; our yaw about +Y is the
        // WoW facing.
        let (sin, cos) = facing_yaw.sin_cos();
        let forward = Vec3::new(-sin, 0.0, -cos);
        let left = Vec3::new(-cos, 0.0, sin);
        let value = |i: usize| slots[i].map_or(0.0, |(_, v)| v);
        forward * value(0) + left * value(1) + Vec3::Y * value(2)
    }
}

impl LiveShake {
    /// Seconds into the shake, `phase` included, so the real life is `duration − phase`.
    fn elapsed(&self, now: f32) -> f32 {
        (now - self.start) + self.row.phase
    }

    /// This record's `(compare key, signed offset)` at `eye`; the key is the distance-attenuated
    /// amplitude, which the reference compares at `0x5118a5`.
    fn sample(&self, eye: Vec3, now: f32) -> Option<(f32, f32)> {
        let d2 = eye.distance_squared(self.pos);
        if d2 > CULL_DISTANCE_SQ {
            return None;
        }
        let mut amp = self.row.amplitude * INCHES_TO_YARDS;
        if d2 > FULL_DISTANCE_SQ {
            amp *= FALLOFF_BASE.powf((d2.sqrt() - FALLOFF_SPAN) / FALLOFF_SPAN);
        }
        let t = self.elapsed(now);
        let mut value = amp * (TAU * self.row.frequency * t).sin();
        // `shake_type == 1` exactly: base-e decay, `coefficient` in 1/s.
        if self.row.shake_type == 1 {
            value *= (-self.row.coefficient * t).exp();
        }
        Some((amp, value))
    }
}

#[cfg(test)]
#[path = "source_camera_shake_tests.rs"]
mod tests;
