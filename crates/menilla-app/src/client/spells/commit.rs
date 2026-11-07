//! Adapted pinned631 spell globals. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CastCommit {
    /// `CMSG_CAST_SPELL` (0x12e).
    Spell,
    /// `CMSG_USE_ITEM` (0xab): the item's wire position and spell ordinal, plus a caller-bound
    /// GameObject.
    Item {
        bag_index: u8,
        slot: u8,
        /// The item's template entry: the not-ready rung queries the `(use_spell, entry)` record.
        entry: u32,
        /// The item object's guid, which the in-flight slot keeps beside its spell (`0xcecab0`,
        /// stored at `0x6e4b00`); `None` for a use with no live instance.
        guid: Option<u64>,
        spell_index: u8,
        /// `CGItem::Use`'s own target argument, set only for a key in a lock; it bypasses the
        /// binder, as TryCast's target resolve (`6e4ef4`) takes the pair it was passed.
        on_object: Option<u64>,
    },
    /// `CMSG_PET_CAST_SPELL` (0x1f0): the record's caster (`+0x08`) is a unit other than the
    /// active player (`0x6e5808` asks `0x5fa6d0`), as for the pet bar's client-targeted and
    /// possessed presses (`0x4bd385`); its guid leads the body (`0x6e582d`).
    Pet { caster: u64 },
}

impl CastCommit {
    /// Whether this commit carries an item: what every forked rung reads.
    pub(crate) fn is_item(self) -> bool {
        matches!(self, CastCommit::Item { .. })
    }

    /// The used item's guid, which the attempt's push keeps in the in-flight slot (`0x6e4b00`).
    pub(crate) fn item_guid(self) -> Option<u64> {
        match self {
            CastCommit::Item { guid, .. } => guid,
            CastCommit::Spell | CastCommit::Pet { .. } => None,
        }
    }

    /// The caster when it is not the active player ([`CastCommit::Pet`]).
    pub(crate) fn unit_caster(self) -> Option<u64> {
        match self {
            CastCommit::Pet { caster } => Some(caster),
            CastCommit::Spell | CastCommit::Item { .. } => None,
        }
    }

    /// The local not-ready reason for this commit (`0x6094f0`'s forked first rung).
    fn not_ready_reason(self) -> u8 {
        if self.is_item() {
            0x28
        } else {
            0x3c
        }
    }
}
