//! Pinned entities/chain_beam.rs state and rendering, over host-owned unit keys.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::kernel::chain::{advance_scroll, advect, push_strand, subdivide};
use benilla_formats::{ChainEffect, ChainProc};
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame},
    source_attachments::Endpoint,
};
use myth::prelude::Vec3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct ChainBinding {
    pub effect: ChainEffect,
    pub proc: ChainProc,
    pub texture: usize,
    pub dest_tag: Option<u16>,
}

pub struct ChainPlay<K> {
    pub spell_id: u32,
    pub caster: K,
    /// Confirmed source order. No spatial target selection occurs here.
    pub targets: Vec<K>,
    pub binding: ChainBinding,
    pub seed: u32,
}

struct Bolt<K> {
    target: K,
    from: Option<Vec3>,
    to: Option<Vec3>,
    start: f32,
    end: f32,
    strands: Vec<Vec<Vec3>>,
}
struct Beam<K> {
    spell_id: u32,
    caster: K,
    binding: ChainBinding,
    bolts: Vec<Bolt<K>>,
    expiry: f32,
    phase: f32,
    rng: u32,
    sampled_step: u64,
}

/// No spells, skills, hit clocks, target lookup or guessed channel duration.
pub struct ChainRuntime<K> {
    beams: Vec<Beam<K>>,
    age: f32,
    step: u64,
    scratch: Vec<Vec3>,
}
impl<K> Default for ChainRuntime<K> {
    fn default() -> Self {
        Self {
            beams: Vec::new(),
            age: 0.,
            step: 0,
            scratch: Vec::new(),
        }
    }
}
impl<K: Copy + Eq> ChainRuntime<K> {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn len(&self) -> usize {
        self.beams.len()
    }
    pub fn is_empty(&self) -> bool {
        self.beams.is_empty()
    }
    pub fn drop_oldest(&mut self) {
        if !self.beams.is_empty() {
            self.beams.remove(0);
        }
    }
    pub fn advance(&mut self, dt: f32) {
        let dt = if dt.is_finite() {
            dt.clamp(0., 0.1)
        } else {
            0.
        };
        self.age += dt;
        if dt > 0. {
            self.step = self.step.wrapping_add(1);
        }
        self.beams
            .retain(|b| b.binding.proc.flag || self.age < b.expiry);
        for beam in &mut self.beams {
            beam.phase = advance_scroll(beam.phase, dt, beam.binding.effect.scroll_period_s).0;
        }
    }
    pub fn play(&mut self, play: ChainPlay<K>) {
        self.play_backdated(play, 0.);
    }
    /// A late BLP publication must not restart the source beam's life/scroll.
    pub fn play_backdated(&mut self, play: ChainPlay<K>, elapsed: f32) {
        let targets = play.targets;
        if play.spell_id == 0 || play.binding.proc.beams == 0 || targets.is_empty() {
            return;
        }
        if play.binding.proc.flag {
            self.stop(play.caster, play.spell_id);
        }
        let life = play.binding.effect.bolt_life_ms as f32 / 1000.;
        let stagger = play.binding.effect.bolt_stagger_ms.min(u16::MAX as u32) as f32 / 1000.;
        let bolts: Vec<_> = targets
            .into_iter()
            .enumerate()
            .map(|(i, target)| {
                let start = self.age - elapsed + i as f32 * stagger;
                Bolt {
                    target,
                    from: None,
                    to: None,
                    start,
                    end: start + life,
                    strands: vec![Vec::new(); play.binding.proc.beams as usize],
                }
            })
            .collect();
        self.beams.push(Beam {
            spell_id: play.spell_id,
            caster: play.caster,
            expiry: self.age - elapsed + bolts.len() as f32 * life,
            bolts,
            phase: advance_scroll(0., elapsed, play.binding.effect.scroll_period_s).0,
            binding: play.binding,
            rng: play.seed,
            sampled_step: u64::MAX,
        });
    }
    /// The source Hold reap reaches flagged beams only, before the next plays.
    pub fn stop(&mut self, caster: K, spell_id: u32) {
        self.beams.retain(|beam| {
            !(beam.binding.proc.flag && beam.caster == caster && beam.spell_id == spell_id)
        });
    }
    pub fn retain_channels(&mut self, mut active: impl FnMut(K, u32, K) -> bool) {
        self.beams.retain(|beam| {
            !beam.binding.proc.flag
                || beam
                    .bolts
                    .iter()
                    .any(|bolt| active(beam.caster, beam.spell_id, bolt.target))
        });
    }
    pub fn sample_endpoints(&mut self, endpoints: &dyn Fn(K, Endpoint) -> Option<Vec3>) {
        // A departed caster destroys its beam. A departed intermediate only
        // hides the two adjacent hops, never reconnects its neighbours.
        self.beams
            .retain(|beam| endpoints(beam.caster, Endpoint::Base).is_some());
        for beam in &mut self.beams {
            let mut previous = None;
            for bolt in &mut beam.bolts {
                bolt.from = previous.map_or_else(
                    || endpoints(beam.caster, Endpoint::ChainCaster),
                    |key| endpoints(key, Endpoint::ChainTarget(beam.binding.dest_tag)),
                );
                bolt.to = endpoints(bolt.target, Endpoint::ChainTarget(beam.binding.dest_tag));
                previous = Some(bolt.target);
            }
        }
    }
    pub fn frame(&mut self, eye: Vec3, target: Vec3) -> FxFrame {
        let mut frame = FxFrame::default();
        let forward = (target - eye).normalize_or(Vec3::NEG_Z);
        for beam in &mut self.beams {
            let mut batch = FxBatch {
                texture: beam.binding.texture,
                blend: FxBlend::Add,
                wrap_u: true,
                wrap_v: true,
                ..FxBatch::default()
            };
            let scroll = advance_scroll(beam.phase, 0., beam.binding.effect.scroll_period_s).1;
            for bolt in &mut beam.bolts {
                if !beam.binding.proc.flag && !(bolt.start <= self.age && self.age < bolt.end) {
                    bolt.strands.iter_mut().for_each(Vec::clear);
                    continue;
                }
                let (Some(a), Some(b)) = (bolt.from, bolt.to) else {
                    bolt.strands.iter_mut().for_each(Vec::clear);
                    continue;
                };
                for points in &mut bolt.strands {
                    if points.is_empty() || beam.sampled_step != self.step {
                        subdivide(a, b, &beam.binding.effect, &mut beam.rng, &mut self.scratch);
                        advect(points, &self.scratch);
                    } else if points.len() > 1 {
                        points[0] = a;
                        let last = points.len() - 1;
                        points[last] = b;
                    }
                    push_strand(
                        &mut batch,
                        points,
                        beam.binding.effect.half_width,
                        scroll,
                        forward,
                    );
                }
            }
            beam.sampled_step = self.step;
            if !batch.indices.is_empty() {
                frame.batches.push(batch);
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests;
