//! DynamicObject type-9 shard emitter and anchor lifecycle.
//! Pinned benilla `entities/dest_fx.rs`: Initialize snapshots SpellEffectLevel;
//! births use the owner's private xorshift64* stream and uniform radius disc.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use myth::math::Vec3;
use std::collections::{BTreeMap, BTreeSet};

/// Source record value, before the video callback's separate [0,2] clamp.
pub fn spell_effect_scale(level: i32) -> f32 {
    match level {
        0 => 0.33,
        1 => 0.66,
        _ => 1.,
    }
}

pub struct OwnerChanges<K> {
    pub begun: Vec<K>,
    pub ended: Vec<K>,
}
pub struct Owners<K> {
    live: BTreeSet<K>,
}
impl<K> Default for Owners<K> {
    fn default() -> Self {
        Self {
            live: BTreeSet::new(),
        }
    }
}
impl<K: Ord + Clone> Owners<K> {
    pub fn clear(&mut self) {
        self.live.clear();
    }
    pub fn forget_where(&mut self, mut removed: impl FnMut(&K) -> bool) -> Vec<K> {
        let out = self.live.iter().filter(|k| removed(k)).cloned().collect();
        self.live.retain(|k| !removed(k));
        out
    }
    /// One common begin/destroy election for actual host anchor identities.
    pub fn sync(&mut self, owners: impl IntoIterator<Item = K>) -> OwnerChanges<K> {
        let next: BTreeSet<K> = owners.into_iter().collect();
        let begun = next.difference(&self.live).cloned().collect();
        let ended = self.live.difference(&next).cloned().collect();
        self.live = next;
        OwnerChanges { begun, ended }
    }
}

struct Emitter<M> {
    model: M,
    radius: f32,
    rate: f32,
    accum: f32,
    rng: u64,
}
pub struct ShardBirth<M> {
    pub model: M,
    pub position: Vec3,
}
pub struct DynamicObjects<K, M> {
    emitters: BTreeMap<K, Emitter<M>>,
    emitted: u64,
}
impl<K, M> Default for DynamicObjects<K, M> {
    fn default() -> Self {
        Self {
            emitters: BTreeMap::new(),
            emitted: 0,
        }
    }
}
impl<K: Ord, M: Clone> DynamicObjects<K, M> {
    pub fn clear(&mut self) {
        self.emitters.clear();
        self.emitted = 0;
    }
    /// Existing anchors retain Initialize's radius/rate/quality snapshot.
    pub fn begin(&mut self, owner: K, seed: u64, model: M, radius: f32, rate: f32, level: i32) {
        self.emitters.entry(owner).or_insert_with(|| Emitter {
            model,
            radius,
            rate: rate * spell_effect_scale(level),
            accum: 0.,
            rng: 0x9e3779b97f4a7c15 ^ seed,
        });
    }
    pub fn retain(&mut self, mut live: impl FnMut(&K) -> bool) {
        self.emitters.retain(|k, _| live(k));
    }
    /// Shards survive anchor destruction in the host's existing one-shot model
    /// lane. This method only advances the emitter; no gameplay RNG or clock.
    pub fn step(&mut self, owner: &K, center: Vec3, dt: f32) -> Vec<ShardBirth<M>> {
        let Some(em) = self.emitters.get_mut(owner) else {
            return Vec::new();
        };
        em.accum += em.rate * dt;
        let mut out = Vec::new();
        while em.accum >= 1. {
            em.accum -= 1.;
            let mut next = || {
                em.rng ^= em.rng >> 12;
                em.rng ^= em.rng << 25;
                em.rng ^= em.rng >> 27;
                em.rng.wrapping_mul(0x2545F4914F6CDD1D)
            };
            let u1 = (next() >> 40) as f32 / (1u64 << 24) as f32;
            let u2 = (next() >> 40) as f32 / (1u64 << 24) as f32;
            let r = em.radius * u1.sqrt();
            let theta = u2 * std::f32::consts::TAU;
            out.push(ShardBirth {
                model: em.model.clone(),
                position: center + Vec3::new(r * theta.cos(), 0., r * theta.sin()),
            });
            self.emitted += 1;
        }
        out
    }
    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"live_emitters":self.emitters.len(),"emitted":self.emitted,"runtime":"source DynamicObject type9"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quality_is_snapshotted_at_initialize_and_owners_have_independent_streams() {
        let mut a = DynamicObjects::default();
        let mut b = DynamicObjects::default();
        a.begin(1, 123, 4, 7., 10., 0);
        b.begin(1, 123, 4, 7., 10., 0);
        a.begin(1, 123, 4, 7., 10., 2); // existing emitter retains 0.33
        a.begin(2, 456, 5, 8., 10., 2);
        assert_eq!(a.step(&2, Vec3::ZERO, 1.).len(), 10);
        let x = a.step(&1, Vec3::Y, 1.);
        let y = b.step(&1, Vec3::Y, 1.);
        assert_eq!(x.len(), 3);
        assert_eq!(x.len(), y.len());
        assert!(x
            .iter()
            .zip(y)
            .all(|(x, y)| x.position == y.position && x.position.y == 1. && x.model == 4));
        a.retain(|id| *id == 2);
        assert!(a.step(&1, Vec3::ZERO, 100.).is_empty());
        let mut owners = Owners::default();
        assert_eq!(owners.sync([1, 2]).begun, vec![1, 2]);
        let changes = owners.sync([2, 3]);
        assert_eq!(changes.begun, vec![3]);
        assert_eq!(changes.ended, vec![1]);
    }
}
