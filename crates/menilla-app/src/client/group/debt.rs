//! Typed source callbacks. Returning a debt does not implement its consumer.
use super::{GroupSignal, GroupStamp, GroupView};
use benilla_ui::script::TokenChange;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupDebt {
    pub at: GroupStamp,
    pub effect: GroupEffect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupEffect {
    Signal {
        signal: GroupSignal,
        view: GroupView,
    },
    TokenFlags {
        guid: u64,
        change: TokenChange,
    },
    ColourInParty {
        guid: u64,
        party: [u64; 4],
    },
    Deselect {
        guid: u64,
    },
    Field(GroupFieldNotice),
    InviteAcceptSound,
    QuestReask,
    /// A released roster member still needs its real committed-zone snapshot.
    /// The host can call snapshot_member before delivering subsequent effects.
    SnapshotMember {
        guid: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateCall {
    Gate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupFieldNotice {
    Signal { guid: u64, id: u16 },
    TokenFlags { guid: u64, change: TokenChange },
    TooltipUnit { guid: u64 },
    Plate { guid: u64, call: PlateCall },
    PortraitMark { guid: u64 },
}

/// The exact source numeric event ids, including power-type arithmetic.
pub(crate) mod field_id {
    pub const UNIT_PET: u16 = 0;
    pub const UNIT_HEALTH: u16 = 16;
    pub const POWER: u16 = 17;
    pub const UNIT_MAXHEALTH: u16 = 22;
    pub const MAX_POWER: u16 = 23;
    pub const UNIT_LEVEL: u16 = 28;
    pub const UNIT_FACTION: u16 = 29;
    pub const UNIT_DISPLAYPOWER: u16 = 30;
    pub const UNIT_AURA: u16 = 41;
    pub const UNIT_NAME_UPDATE: u16 = 183;
}
