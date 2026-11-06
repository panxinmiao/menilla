//! Source relation projection of the party slots and held raid rows.
use super::GroupState;
/// The two tables `0x4e7f70` and `0x4baee0` read: the guids in the party slots and in the raid
/// roster, as the feed last published them.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct GroupRoster {
    /// The party slots `[0xbc6f48 + 8i]`, `i < 4` (`4e7f96`-`4e7fb0`); none once an opcode emptied
    /// them.
    pub(crate) party: Vec<u64>,
    /// The raid roster `[[0xb712a8 + 4i]]`, `i < [0xb713e0]` (`4baee0`), us included; none outside
    /// a raid.
    pub(crate) raid: Vec<u64>,
}

impl GroupRoster {
    /// `0x4e7f70`: a nonzero guid that is the active player's (`4e7f84`) or in a party slot.
    pub(crate) fn in_party(&self, me: Option<u64>, guid: u64) -> bool {
        guid != 0 && (me == Some(guid) || self.party.contains(&guid))
    }

    /// The party slots alone, as `partyN` reads them (`GroupState::party_slots`), none after a
    /// leave or a kick (`slots_emptied`, `0x4e84a0`).
    pub(crate) fn party_of(group: &GroupState) -> Self {
        Self {
            party: if group.slots_emptied {
                Vec::new()
            } else {
                group.party_slots().map(|m| m.guid).collect()
            },
            raid: Vec::new(),
        }
    }

    /// The two tables as `group` holds them: the party slots [`Self::party_of`] and the raid
    /// roster's rows `raidN` reads ([`raid_row_guids`]).
    pub(crate) fn of(group: &GroupState) -> Self {
        Self {
            raid: group.raid_rows().collect(),
            ..Self::party_of(group)
        }
    }

    /// The two tables as `cells` hold them, the roster as of a packet's place.
    pub(crate) fn of_cells(cells: super::Cells<'_>) -> Self {
        Self {
            party: cells.party_slots().map(|m| m.guid).collect(),
            raid: cells.raid_rows().collect(),
        }
    }

    /// `0x4918e0`: [`Self::in_party`], or a nonzero guid in the raid roster (`4918ee`).
    fn in_group(&self, me: Option<u64>, guid: u64) -> bool {
        self.in_party(me, guid) || guid != 0 && self.raid.contains(&guid)
    }
}
