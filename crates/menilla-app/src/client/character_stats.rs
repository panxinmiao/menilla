//! Borrowed character combat reads from pinned631 ui_char::StatsObject.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Each getter reads the canonical descriptor, held equipment and shared item cache.
use super::{casting_inventory::CastingInventory as Items, query_cache::Ask};
use benilla_protocol::{
    messages::{ItemInfo, PLAYER_SKILL_SLOTS},
    ObjectFields,
};
use benilla_ui::script::{weapon_subclass_skill, CombatRead, SKILL_DEFENSE, SKILL_UNARMED};
const SLOT_MAIN_HAND: u8 = 15;
const SLOT_OFF_HAND: u8 = 16;
const SLOT_RANGED: u8 = 17;
const ITEM_CLASS_WEAPON: u32 = 2;
const SUBCLASS_WAND: u32 = 19;
/// The weapon-skill line for a worn item's record: vmangos's subclass table (`Item.cpp:700`) for
/// a weapon, Unarmed (162) for anything else, an empty slot, or a record in flight.
fn weapon_skill_id(record: Option<&ItemInfo>) -> u32 {
    record
        .filter(|t| t.class == ITEM_CLASS_WEAPON)
        .and_then(|t| weapon_subclass_skill(t.subclass))
        .unwrap_or(SKILL_UNARMED)
}

/// A skill's `(value + permanent bonus, temporary bonus)`, split as the reference's `0x5ea460`
/// splits it; value 0 skips the permanent add (`0x5ea4b4`). Signed: a malus can exceed the value.
fn skill_pair(store: &ObjectFields, skill_id: u32) -> (i32, i32) {
    for i in 0..PLAYER_SKILL_SLOTS {
        if let Some(s) = store.player_skill(i) {
            if u32::from(s.skill_id) == skill_id {
                let value = i32::from(s.value);
                let base = if value == 0 {
                    0
                } else {
                    value + i32::from(s.perm_bonus)
                };
                return (base, i32::from(s.temp_bonus));
            }
        }
    }
    (0, 0)
}

/// The active player's own half of its combat stats: its worn weapons, each slot's item resolved
/// by `entry` and its record only read, as the getter that asks reads it (`0x518f19`, `0x4c99c2`),
/// so the getters that read no weapon look none up.
pub(crate) struct Worn<'a> {
    /// The active player's store, whose seats name the items.
    store: &'a ObjectFields,
    /// An item's entry by guid, `None` for no object.
    entry: &'a dyn Fn(u64) -> Option<u32>,
    items: &'a Items,
}

impl<'a> Worn<'a> {
    /// The weapons `store`, the active player's, wears, each item looked up through `entry`.
    pub(crate) fn new(
        store: &'a ObjectFields,
        entry: &'a dyn Fn(u64) -> Option<u32>,
        items: &'a Items,
    ) -> Self {
        Worn {
            store,
            entry,
            items,
        }
    }

    /// The record of the item in 0-based `slot0`; `None` for an empty slot, an item not held or a
    /// record in flight.
    fn record(&self, slot0: u8) -> Option<&'a ItemInfo> {
        let guid = self.store.player_inv_slot(slot0)?;
        (self.entry)(guid).and_then(|e| self.items.template(e, 0, Ask::Read))
    }
}

/// A unit's combat stats as the stat getters read them ([`CombatRead`]): each field derived off
/// its descriptor as it is asked for, the active player's with its [`Worn`] weapons and its skill
/// and avoidance fields; any other unit's leave those at their defaults. A unit view's build takes
/// every field from here ([`unit_combat_stats`]), so the live read and the view are one
/// derivation.
pub(crate) struct StatsObject<'a> {
    store: &'a ObjectFields,
    own: Option<Worn<'a>>,
    /// [`Self::ranged_school`], once looked up: `UnitRangedDamage` reads three fields at it.
    school: std::cell::OnceCell<u8>,
}

impl<'a> StatsObject<'a> {
    /// Any unit's: its descriptor alone.
    pub(crate) fn unit(store: &'a ObjectFields) -> Self {
        StatsObject {
            store,
            own: None,
            school: Default::default(),
        }
    }

    /// The active player's, wearing `worn`.
    pub(crate) fn player(store: &'a ObjectFields, worn: Worn<'a>) -> Self {
        StatsObject {
            store,
            own: Some(worn),
            school: Default::default(),
        }
    }

    fn f(&self) -> &ObjectFields {
        &self.store
    }

    /// `UnitRangedDamage`'s school (`0x5189e1`-`0x518a45`): the ranged-slot item's record, read
    /// without asking, and its first damage line whose minimum is above 0, else school 0. The
    /// template keeps only lines whose maximum is above 0, which drops no well-formed such line.
    fn ranged_school(&self) -> u8 {
        *self.school.get_or_init(|| {
            self.own
                .as_ref()
                .and_then(|w| w.record(SLOT_RANGED))
                .and_then(|t| t.damages.iter().find(|d| d.min > 0.0))
                .map_or(0, |d| u8::try_from(d.school).unwrap_or(u8::MAX))
        })
    }

    /// The active player's avoidance chance `read` names; 0 for any other unit.
    fn own_chance(&self, read: impl FnOnce(&ObjectFields) -> Option<f32>) -> f32 {
        self.own
            .as_ref()
            .and_then(|_| read(self.f()))
            .unwrap_or(0.0)
    }

    /// The active player's pair for `skill_id`; `(0, 0)` for any other unit.
    fn own_skill(&self, skill_id: impl FnOnce(&Worn<'_>) -> Option<u32>) -> (i32, i32) {
        self.own
            .as_ref()
            .and_then(skill_id)
            .map_or((0, 0), |id| skill_pair(self.store, id))
    }
}

impl CombatRead for StatsObject<'_> {
    fn stats(&self, i: usize) -> i32 {
        self.f().unit_stat(i as u8).unwrap_or(0) as i32
    }
    // The buff-split arrays are integers on the wire, not floats.
    fn stat_pos(&self, i: usize) -> i32 {
        self.f().player_posstat(i as u8).unwrap_or(0)
    }
    fn stat_neg(&self, i: usize) -> i32 {
        self.f().player_negstat(i as u8).unwrap_or(0)
    }
    fn resistances(&self, i: usize) -> i32 {
        self.f().unit_resistance(i as u8).unwrap_or(0)
    }
    fn resistance_pos(&self, i: usize) -> i32 {
        self.f().player_resistance_buff_pos(i as u8).unwrap_or(0)
    }
    fn resistance_neg(&self, i: usize) -> i32 {
        self.f().player_resistance_buff_neg(i as u8).unwrap_or(0)
    }
    fn min_damage(&self) -> f32 {
        self.f().unit_min_damage().unwrap_or(0.0)
    }
    fn max_damage(&self) -> f32 {
        self.f().unit_max_damage().unwrap_or(0.0)
    }
    fn min_offhand_damage(&self) -> f32 {
        self.f().unit_min_offhand_damage().unwrap_or(0.0)
    }
    fn max_offhand_damage(&self) -> f32 {
        self.f().unit_max_offhand_damage().unwrap_or(0.0)
    }
    fn physical_bonus_pos(&self) -> i32 {
        self.f().player_mod_damage_done_pos(0).unwrap_or(0)
    }
    fn physical_bonus_neg(&self) -> i32 {
        self.f().player_mod_damage_done_neg(0).unwrap_or(0)
    }
    fn damage_percent(&self) -> f32 {
        self.f().player_mod_damage_done_pct(0).unwrap_or(1.0)
    }
    // The three at the ranged school (`0x518a77`, `0x518ac0`, `0x518b0e`).
    fn ranged_bonus_pos(&self) -> i32 {
        self.f()
            .player_mod_damage_done_pos(self.ranged_school())
            .unwrap_or(0)
    }
    fn ranged_bonus_neg(&self) -> i32 {
        self.f()
            .player_mod_damage_done_neg(self.ranged_school())
            .unwrap_or(0)
    }
    fn ranged_percent(&self) -> f32 {
        self.f()
            .player_mod_damage_done_pct(self.ranged_school())
            .unwrap_or(1.0)
    }
    // As the fields stand, 0 when unsent (`0x518ea0`).
    fn main_attack_time_ms(&self) -> u32 {
        self.f().unit_base_attack_time(0).unwrap_or(0)
    }
    fn offhand_attack_time_ms(&self) -> u32 {
        self.f().unit_base_attack_time(1).unwrap_or(0)
    }
    // The off hand counts only as a weapon (a shield does not swing); false until the record
    // lands.
    fn has_offhand(&self) -> bool {
        self.own
            .as_ref()
            .and_then(|w| w.record(SLOT_OFF_HAND))
            .is_some_and(|t| t.class == ITEM_CLASS_WEAPON)
    }
    fn attack_power(&self) -> i32 {
        self.f().unit_attack_power().unwrap_or(0)
    }
    fn attack_power_pos(&self) -> i32 {
        i32::from(self.f().unit_attack_power_mods().0)
    }
    fn attack_power_neg(&self) -> i32 {
        i32::from(self.f().unit_attack_power_mods().1)
    }
    fn attack_power_multiplier(&self) -> f32 {
        self.f().unit_attack_power_multiplier().unwrap_or(0.0)
    }
    fn ranged_attack_power(&self) -> i32 {
        self.f().unit_ranged_attack_power().unwrap_or(0)
    }
    fn ranged_attack_power_pos(&self) -> i32 {
        i32::from(self.f().unit_ranged_attack_power_mods().0)
    }
    fn ranged_attack_power_neg(&self) -> i32 {
        i32::from(self.f().unit_ranged_attack_power_mods().1)
    }
    fn ranged_attack_power_multiplier(&self) -> f32 {
        self.f()
            .unit_ranged_attack_power_multiplier()
            .unwrap_or(0.0)
    }
    fn ranged_attack_time_ms(&self) -> u32 {
        self.f().unit_ranged_attack_time().unwrap_or(0)
    }
    fn ranged_min_damage(&self) -> f32 {
        self.f().unit_min_ranged_damage().unwrap_or(0.0)
    }
    fn ranged_max_damage(&self) -> f32 {
        self.f().unit_max_ranged_damage().unwrap_or(0.0)
    }
    fn main_weapon_skill(&self) -> (i32, i32) {
        self.own_skill(|w| Some(weapon_skill_id(w.record(SLOT_MAIN_HAND))))
    }
    // `UnitAttackBothHands`'s second pair; a shield or an empty off hand reads Unarmed.
    fn offhand_weapon_skill(&self) -> (i32, i32) {
        self.own_skill(|w| Some(weapon_skill_id(w.record(SLOT_OFF_HAND))))
    }
    fn ranged_weapon_skill(&self) -> (i32, i32) {
        self.own_skill(|w| {
            w.record(SLOT_RANGED)
                .filter(|t| t.class == ITEM_CLASS_WEAPON)
                .and_then(|t| weapon_subclass_skill(t.subclass))
        })
    }
    // `UnitDefense`'s pair. The 1.12 player sheet has no Defense row: its `SKILL_LINES_CHANGED`
    // arm (`PaperDollFrame.lua:70-72`) redraws only the Attack row.
    fn defense_skill(&self) -> (i32, i32) {
        self.own_skill(|_| Some(SKILL_DEFENSE))
    }
    fn has_wand(&self) -> bool {
        self.own
            .as_ref()
            .and_then(|w| w.record(SLOT_RANGED))
            .is_some_and(|t| t.class == ITEM_CLASS_WEAPON && t.subclass == SUBCLASS_WAND)
    }
    // `GetDodgeChance`/`GetParryChance`/`GetBlockChance`: player fields, already percentages.
    fn dodge_percent(&self) -> f32 {
        self.own_chance(ObjectFields::player_dodge_percentage)
    }
    fn parry_percent(&self) -> f32 {
        self.own_chance(ObjectFields::player_parry_percentage)
    }
    fn block_percent(&self) -> f32 {
        self.own_chance(ObjectFields::player_block_percentage)
    }
}
