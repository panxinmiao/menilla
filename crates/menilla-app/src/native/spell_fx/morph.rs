//! Pending-morph presentation latch (`0x5ff0c0` → `0x60ad67`).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
#[cfg(test)]
use menilla_world::effects::client::Owner;
use menilla_world::effects::client::RenderOwner;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct MorphLatch {
    spells: BTreeMap<RenderOwner, u32>,
    swaps: BTreeSet<RenderOwner>,
    previous: BTreeSet<RenderOwner>,
    arms: u64,
    consumed: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Replay {
    pub owner: RenderOwner,
    pub spell: u32,
}
impl MorphLatch {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn arm(&mut self, owner: RenderOwner, spell: u32) {
        self.arms += 1;
        self.spells.insert(owner, spell);
    }
    pub fn swapped(&mut self, owner: RenderOwner) {
        self.swaps.insert(owner);
    }
    #[cfg(test)]
    fn release(&mut self, guid: u64, allocation: Option<u64>) {
        let keep = |owner: &RenderOwner| {
            owner.guid != guid || allocation.is_some_and(|a| a != owner.allocation)
        };
        self.spells.retain(|owner, _| keep(owner));
        self.swaps.retain(keep);
        self.previous.retain(keep);
    }
    /// Called once before the native actor driver, after all this frame's
    /// packets have armed their slots. Only the prior visuals pass emits swaps.
    pub fn advance(&mut self, live: &BTreeSet<RenderOwner>) -> Vec<Replay> {
        self.spells.retain(|owner, _| live.contains(owner));
        let ready = std::mem::take(&mut self.previous);
        let mut replay = Vec::new();
        for owner in ready {
            if let Some(spell) = self.spells.remove(&owner) {
                self.consumed += 1;
                replay.push(Replay { owner, spell });
            }
        }
        self.previous = std::mem::take(&mut self.swaps);
        replay
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"armed":self.spells.len(),"swaps_this_frame":self.swaps.len(),
            "swaps_previous_frame":self.previous.len(),"arm_edges":self.arms,"consumed":self.consumed})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: RenderOwner = (Owner {
        guid: 1,
        allocation: 2,
    })
    .unbound();
    fn live() -> BTreeSet<RenderOwner> {
        BTreeSet::from([OWNER])
    }
    #[test]
    fn replay_waits_for_the_previous_swap_and_uses_the_latest_aura_edge() {
        let mut latch = MorphLatch::default();
        latch.arm(OWNER, 10);
        latch.swapped(OWNER);
        latch.swapped(OWNER); // same-frame rebuilds coalesce like refresh_live_display.
        assert!(latch.advance(&live()).is_empty());
        latch.arm(OWNER, 11); // next frame's wire precedes replay of the old swap.
        assert_eq!(
            latch.advance(&live()),
            [Replay {
                owner: OWNER,
                spell: 11
            }]
        );
        assert!(
            latch.advance(&live()).is_empty(),
            "consumed once, independent of kit resolution"
        );
    }
    #[test]
    fn continuous_rebuilds_consume_the_latest_arm_once_at_the_previous_swap() {
        let mut latch = MorphLatch::default();
        latch.arm(OWNER, 10);
        latch.swapped(OWNER);
        assert!(latch.advance(&live()).is_empty());
        latch.arm(OWNER, 11);
        latch.swapped(OWNER);
        assert_eq!(
            latch.advance(&live()),
            [Replay {
                owner: OWNER,
                spell: 11
            }]
        );
        assert!(latch.advance(&live()).is_empty());
    }
    #[test]
    fn actual_retained_entity_keeps_prior_swap_and_bodyless_records_rebuild_consumes_once() {
        let mut scene = myth::prelude::Scene::new();
        let logical = Owner {
            guid: 7,
            allocation: 11,
        };
        let old = logical.at_entity(scene.create_node());
        let new = logical.at_entity(scene.create_node());
        let mut latch = MorphLatch::default();
        // refresh_live_display's unattached branch emits DisplaySwapped even
        // when neither before nor after has a body or published model.
        latch.arm(old, 118);
        latch.swapped(old);
        assert!(latch.advance(&BTreeSet::from([old])).is_empty());
        // A packet release removed Guid while old still has ObjectStore; a new
        // actual Entity may reuse exactly the same canonical allocation.
        latch.arm(new, 100);
        assert_eq!(
            latch.advance(&BTreeSet::from([old, new])),
            [Replay {
                owner: old,
                spell: 118
            }]
        );
        assert!(latch.advance(&BTreeSet::from([old, new])).is_empty());
        latch.swapped(new);
        assert!(latch.advance(&BTreeSet::from([new])).is_empty());
        assert_eq!(
            latch.advance(&BTreeSet::from([new])),
            [Replay {
                owner: new,
                spell: 100
            }]
        );
    }
    #[test]
    fn release_cut_and_reused_guid_cannot_replay_an_old_allocation() {
        for release in [true, false] {
            let mut latch = MorphLatch::default();
            latch.arm(OWNER, 10);
            latch.swapped(OWNER);
            latch.advance(&live());
            if release {
                latch.release(OWNER.guid, Some(OWNER.allocation));
            } else {
                latch.clear();
            }
            assert!(latch.advance(&live()).is_empty());
        }
        let mut latch = MorphLatch::default();
        latch.arm(OWNER, 10);
        latch.swapped(OWNER);
        latch.advance(&live());
        assert!(
            latch
                .advance(&BTreeSet::from([(Owner {
                    allocation: 3,
                    ..OWNER.logical()
                })
                .unbound()]))
                .is_empty()
        );
    }
}
