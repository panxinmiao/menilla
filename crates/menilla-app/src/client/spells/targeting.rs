//! Source targeting word and unit arm. No cached friendly/hostile snapshot.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::CastCommit;
use benilla_formats::SpellDisplay;
use benilla_protocol::{
    messages::{CorpseTarget, ObjectType, UseItemTarget},
    ObjectFields,
};
#[derive(Default)]
pub(crate) struct SpellTargeting(Option<Targeting>);
#[derive(Clone, Copy, Debug)]
struct Targeting {
    spell: u32,
    commit: CastCommit,
    word: u16,
    in_slot: bool,
    shown: bool,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct StandingWord(Option<Targeting>);
impl SpellTargeting {
    pub(crate) fn take_word(&mut self) -> StandingWord {
        StandingWord(self.0.take())
    }
    pub(crate) fn restore_word(&mut self, word: StandingWord) {
        self.0 = word.0;
    }
    pub(crate) fn active(&self) -> bool {
        self.0.is_some()
    }
    pub(crate) fn spell(&self) -> Option<u32> {
        self.0.as_ref().map(|t| t.spell)
    }
    pub(crate) fn in_slot(&self) -> Option<u32> {
        self.0.as_ref().filter(|t| t.in_slot).map(|t| t.spell)
    }
    pub(crate) fn in_slot_item(&self) -> Option<u64> {
        self.0
            .as_ref()
            .filter(|t| t.in_slot)
            .and_then(|t| t.commit.item_guid())
    }
    pub(crate) fn wants_item(&self) -> bool {
        self.pending()
            .is_some_and(|(_, _, word)| word & 0x4010 != 0)
    }
    pub(crate) fn wants_location(&self) -> bool {
        self.pending()
            .is_some_and(|(_, _, word)| word & 0x0060 != 0)
    }
    /// BindLocation tests SOURCE before DEST. No stock spell requires both.
    pub(crate) fn location(&self, point: [f32; 3]) -> Option<UseItemTarget> {
        let (_, _, word) = self.pending()?;
        if word & 0x0020 != 0 {
            Some(UseItemTarget::Source(point))
        } else if word & 0x0040 != 0 {
            Some(UseItemTarget::Dest(point))
        } else {
            None
        }
    }
    pub(crate) fn wants_unit(&self) -> bool {
        self.pending()
            .is_some_and(|(_, _, word)| word & 0x878e != 0)
    }
    pub(crate) fn shown(&self) -> bool {
        self.0.as_ref().is_some_and(|t| t.shown)
    }
    pub(crate) fn caster(&self) -> Option<u64> {
        self.0.and_then(|target| target.commit.unit_caster())
    }
    pub(crate) fn pending(&self) -> Option<(u32, CastCommit, u16)> {
        self.0.as_ref().map(|t| (t.spell, t.commit, t.word))
    }
    pub(crate) fn arm_word(&mut self, spell: u32, commit: CastCommit, word: u16) {
        self.0 = (word != 0).then_some(Targeting {
            spell,
            commit,
            word,
            in_slot: false,
            shown: false,
        });
    }
    pub(crate) fn enter_as(&mut self, spell: u32, commit: CastCommit, word: u16, in_slot: bool) {
        self.0 = Some(Targeting {
            spell,
            commit,
            word,
            in_slot,
            shown: true,
        });
    }
    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }
    pub(crate) fn hide(&mut self) {
        if let Some(t) = &mut self.0 {
            t.shown = false;
        }
    }
    pub(crate) fn narrow(&mut self, word: u16) {
        if let Some(t) = &mut self.0 {
            t.word = word;
        }
    }
    pub(crate) fn hold_slot(&mut self) {
        if let Some(t) = &mut self.0 {
            t.in_slot = true;
        }
    }
    pub(super) fn leave_slot(&mut self) {
        if let Some(t) = &mut self.0 {
            t.in_slot = false;
        }
    }
    pub(crate) fn picks_self(&self, catalog: Option<&benilla_formats::SpellCatalog>) -> bool {
        self.pending().is_some_and(|(id, _, word)| {
            word & 0x850e != 0
                && !catalog
                    .and_then(|c| c.get(id))
                    .is_some_and(|d| d.excludes_caster())
        })
    }
}
/// The standalone corpse arms in 0x6e5b40. Player bodies that have not
/// released are ordinary unit targets.
pub(crate) fn corpse_bind(
    word: u16,
    corpse: &ObjectFields,
    friendly: bool,
) -> Option<CorpseTarget> {
    if corpse.corpse_is_bones() {
        return None;
    }
    if word & 0x8000 != 0 && friendly {
        Some(CorpseTarget::Ally)
    } else if word & 0x0200 != 0 && !friendly {
        Some(CorpseTarget::Enemy)
    } else {
        None
    }
}

pub(crate) fn cast_target_mask(def: &SpellDisplay) -> u16 {
    let mut word = def.targets as u16;
    match def.implicit_target_a1 {
        1 => word &= !0x400,
        5 => word &= !0x8000,
        6 | 53 => word |= 0x80,
        21 | 45 => word |= 0x100,
        23 => word |= 0x800,
        25 | 63 => word |= 2,
        26 => word |= 0x4000,
        35 => word |= 8,
        57 | 61 => word |= 4,
        _ => {}
    }
    word
}
/// Canonical audience answers the source relation/group/creature-type questions
/// at each bind. These facts are borrowed for one step and never stored.
pub(crate) struct UnitBindFacts<'a> {
    pub fields: Option<&'a ObjectFields>,
    pub creature_type: u32,
    pub is_caster: bool,
    pub in_party: bool,
    pub in_group: bool,
    pub assistable: bool,
    pub attackable: bool,
}
pub(crate) fn unit_bind(
    def: Option<&SpellDisplay>,
    word: u16,
    f: &UnitBindFacts<'_>,
) -> Option<u16> {
    if let Some(d) = def {
        if f.is_caster && d.excludes_caster() {
            return None;
        }
        if let Some(fields) = f.fields {
            if fields.unit_flags() & 0x10000 != 0 || !d.admits_creature_type(f.creature_type) {
                return None;
            }
            let alive = fields.unit_health().is_none_or(|health| health as i32 > 0);
            if alive {
                if word & 0x400 != 0 {
                    return None;
                }
            } else if !(fields.unit_dynflag_dead() || word & 0x8600 != 0 || d.allows_dead_target())
            {
                return None;
            }
        }
    }
    let dead = f
        .fields
        .is_some_and(|s| s.unit_health().is_some_and(|health| health as i32 <= 0));
    let player = f
        .fields
        .is_some_and(|s| s.object_type() == Some(ObjectType::Player));
    let pet = f.fields.is_some_and(|s| s.unit_pet_number() != 0);
    let bind = |bit: u16| Some(word & !(if dead { bit | 0x400 } else { bit }));
    if word & 8 != 0 && f.in_party && f.assistable {
        return bind(8);
    }
    if word & 4 != 0 && f.in_group && f.assistable {
        return bind(4);
    }
    if word & 0x100 != 0 && f.assistable {
        return bind(0x100);
    }
    if word & 0x80 != 0 && f.attackable {
        return bind(0x80);
    }
    if word & 2 != 0 && f.fields.is_none_or(|s| s.unit_flags() & 0x100 == 0) {
        return Some(word & !(if dead { 2 | 0x8600 } else { 2 }));
    }
    if word & 0x8000 != 0 && dead && (player || pet) {
        return f.assistable.then_some(word & !0x8000);
    }
    if word & 0x200 != 0 && dead && player && !f.assistable {
        return Some(word & !0x200);
    }
    None
}
