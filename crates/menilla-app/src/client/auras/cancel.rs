//! Source Spell_C::CancelAura (0x6e7040), split at its synchronous signal point.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::SpellCatalog;
use crossbeam_channel::Sender;
use menilla_session::{world::ObjectWorld, ClientCommand};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CancelPlayer {
    pub guid: u64,
    pub allocation: u64,
    pub farsight: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CancelEffect {
    EndPrecast {
        player: CancelPlayer,
        spell_id: u32,
        tail: bool,
    },
    StopSpellKits {
        player: CancelPlayer,
        spell_id: u32,
    },
    FarSightUnbound {
        player: CancelPlayer,
        spell_id: u32,
    },
    SendFailed {
        spell_id: u32,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CancelGate {
    Pass { spirit_healer_event: bool },
    Blocked,
    UnboundFarSight,
}
pub(crate) struct AuraCancel<'a> {
    pub objects: &'a ObjectWorld,
    pub catalog: Option<&'a SpellCatalog>,
    pub commands: &'a Sender<ClientCommand>,
}
impl AuraCancel<'_> {
    fn player(&self) -> Option<CancelPlayer> {
        let guid = self.objects.active_player()?;
        let record = self.objects.object(guid)?;
        Some(CancelPlayer {
            guid,
            allocation: record.allocation,
            farsight: record.fields.player_farsight(),
        })
    }
    /// Queue these actual unit edits in this order. They apply at the pass end,
    /// as in the source; a missing cast/kit consumer must retain each typed debt.
    pub(crate) fn end_on_player(&self, spell_id: u32, mut emit: impl FnMut(CancelEffect)) {
        if let Some(player) = self.player() {
            emit(CancelEffect::EndPrecast {
                player,
                spell_id,
                tail: true,
            });
            emit(CancelEffect::StopSpellKits { player, spell_id });
        }
    }
    /// `update` must call the real shared UpdateFarSight owner and return its
    /// answer. Unknown is not a guessed false answer and cannot authorize send.
    pub(crate) fn passes_far_sight(
        &self,
        spell_id: u32,
        mut update: impl FnMut(CancelPlayer) -> Option<bool>,
        mut emit: impl FnMut(CancelEffect),
    ) -> CancelGate {
        let ex = self
            .catalog
            .and_then(|c| c.get(spell_id))
            .map_or(0, |d| d.attributes_ex);
        if ex & 0x2000 != 0 && ex & 0x4 == 0 {
            let Some(player) = self.player() else {
                return CancelGate::Blocked;
            };
            match update(player) {
                Some(true) => return CancelGate::Blocked,
                Some(false) => {}
                None => {
                    emit(CancelEffect::FarSightUnbound { player, spell_id });
                    return CancelGate::UnboundFarSight;
                }
            }
        }
        CancelGate::Pass {
            spirit_healer_event: spell_id == 2584,
        }
    }
    /// After a passed gate, fire AREA_SPIRIT_HEALER_OUT_OF_RANGE when owed,
    /// run the host's source signal point, and only then invoke this send.
    pub(crate) fn send(&self, spell_id: u32, mut emit: impl FnMut(CancelEffect)) {
        if self
            .commands
            .send(ClientCommand::CancelAura { spell_id })
            .is_err()
        {
            emit(CancelEffect::SendFailed { spell_id });
        }
    }
}
