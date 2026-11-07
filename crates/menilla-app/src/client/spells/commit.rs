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
    pub(crate) fn not_ready_reason(self) -> u8 {
        if self.is_item() {
            0x28
        } else {
            0x3c
        }
    }
}

/// Source one-targets-block opcode builder, shared by spell and actual item records.
pub(crate) fn packet_for(
    spell_id: u32,
    commit: CastCommit,
    target: benilla_protocol::messages::UseItemTarget,
) -> menilla_session::ClientCommand {
    use benilla_protocol::messages::UseItemTarget as T;
    use menilla_session::ClientCommand as C;
    match commit {
        CastCommit::Item {
            bag_index,
            slot,
            spell_index,
            ..
        } => C::UseItem {
            bag_index,
            slot,
            spell_index,
            target,
        },
        CastCommit::Pet { caster } => C::PetCastSpell {
            caster_guid: caster,
            spell_id,
            target,
        },
        CastCommit::Spell => match target {
            T::SelfImplicit => C::CastSpell {
                spell_id,
                target: None,
            },
            T::Unit(guid) => C::CastSpell {
                spell_id,
                target: Some(guid),
            },
            T::Object(go_guid) => C::CastSpellGameObject { spell_id, go_guid },
            T::Item(item_guid) => C::CastSpellItem {
                spell_id,
                item_guid,
            },
            T::TradeItem(slot) => C::CastSpellTradeItem { spell_id, slot },
            T::Source(src) => C::CastSpellAtSource { spell_id, src },
            T::Dest(dest) => C::CastSpellAtDest { spell_id, dest },
            T::Corpse(target, corpse_guid) => C::CastSpellCorpse {
                spell_id,
                target,
                corpse_guid,
            },
            target @ T::Held(_) => C::CastSpellTargets { spell_id, target },
        },
    }
}
