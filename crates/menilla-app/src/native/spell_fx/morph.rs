//! Pending-morph presentation latch (`0x5ff0c0` → `0x60ad67`).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_world::effects::client::Owner;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct MorphLatch {
    spells: BTreeMap<Owner, u32>,
    swaps: BTreeSet<Owner>,
    previous: BTreeSet<Owner>,
    arms: u64,
    consumed: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Replay {
    pub owner: Owner,
    pub spell: u32,
}
impl MorphLatch {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn arm(&mut self, owner: Owner, spell: u32) {
        self.arms += 1;
        self.spells.insert(owner, spell);
    }
    pub fn swapped(&mut self, owner: Owner) {
        self.swaps.insert(owner);
    }
    pub fn release(&mut self, guid: u64, allocation: Option<u64>) {
        let keep =
            |owner: &Owner| owner.guid != guid || allocation.is_some_and(|a| a != owner.allocation);
        self.spells.retain(|owner, _| keep(owner));
        self.swaps.retain(keep);
        self.previous.retain(keep);
    }
    /// Called once before the native actor driver, after all this frame's
    /// packets have armed their slots. Only the prior visuals pass emits swaps.
    pub fn advance(&mut self, live: &BTreeSet<Owner>) -> Vec<Replay> {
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
    const OWNER: Owner = Owner {
        guid: 1,
        allocation: 2,
    };
    fn live() -> BTreeSet<Owner> {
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
        assert!(latch
            .advance(&BTreeSet::from([Owner {
                allocation: 3,
                ..OWNER
            }]))
            .is_empty());
    }
}
