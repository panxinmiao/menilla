//! Pinned631 party/raid records and their packet-owned obligations.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! GroupState owns the source roster, records and callback tickets. GroupRoster
//! is the source relation projection, never a replacement membership set.
mod cells;
mod debt;
mod line;
mod net;
pub(super) mod records;
mod roster;
mod state;
#[cfg(test)]
mod tests;

pub use cells::RosterCells;
pub(crate) use cells::{Cells, RaidRow};
pub use debt::{GroupDebt, GroupEffect, GroupFieldNotice};
pub use line::{GroupArg, GroupLine};
pub(crate) use records::{
    party_record, roster_aura_slots_in, seat_member_record, seat_pet_record, GroupAsOf,
};
pub(crate) use roster::GroupRoster;
pub use state::GroupSignal;
pub(crate) use state::{GroupState, RosterRelease};

pub(crate) const GROUPTYPE_RAID: u8 = 1;
pub(crate) const GROUP_MEMBER_SUBGROUP: u8 = 0x07;
pub type GroupStamp = u64;

/// Immutable source read view at one signal's place, not writable world state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupView {
    pub(crate) cells: RosterCells,
    pub(crate) records:
        std::collections::HashMap<u64, benilla_protocol::messages::PartyMemberStatsInfo>,
}

impl GroupView {
    pub(crate) fn as_of(&self) -> GroupAsOf<'_> {
        GroupAsOf {
            cells: self.cells.cells(),
            records: &self.records,
        }
    }
}

// These positions order this producer's effects. The packet host retains their
// position among other packet handlers when dispatching the returned debt.
pub(super) fn stamp() -> GroupStamp {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
