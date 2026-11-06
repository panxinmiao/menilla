//! Source ui_unit::StoreObject and ui_char::StatsObject::unit descriptor derivations.
//! These borrow the canonical store at each Lua getter; they hold no frame snapshot.
//! Player equipment/skill/stat families are not claimed by this unit reader.
use benilla_protocol::{messages::ObjectType, ObjectFields};
use benilla_ui::script::{CombatRead, UnitCombatStats, UnitObjectRead};
pub(in crate::client) struct DescriptorRead<'a>(pub &'a ObjectFields);
struct DescriptorStats<'a>(&'a ObjectFields);
impl UnitObjectRead for DescriptorRead<'_> {
    // The UI getters: `UNIT_DYNFLAG_DEAD` (feign death) zeroes `UnitHealth` (`0x5174d0`) and
    // `UnitMana` (`0x517670`) but not the maxima, so its edge fires the reference's pair
    // (`0x6004c5`, `0x6004f0`); the power getters divide rage by 10 and happiness by 1000.
    fn health(&self) -> u32 {
        self.0.unit_shown_health().unwrap_or(0)
    }
    fn max_health(&self) -> u32 {
        self.0.unit_max_health().unwrap_or(0)
    }
    fn level(&self) -> u32 {
        self.0.unit_level().unwrap_or(0)
    }
    fn power_type(&self) -> u8 {
        self.0.unit_power_type()
    }
    fn power(&self) -> u32 {
        let f = &self.0;
        f.unit_shown_power(f.unit_power_type()).unwrap_or(0)
    }
    fn max_power(&self) -> u32 {
        let f = &self.0;
        f.unit_shown_max_power(f.unit_power_type()).unwrap_or(0)
    }
    /// `UnitIsDead` (`0x517ac0`): health ≤ 0 or the dead-looking flag.
    fn dead(&self) -> bool {
        self.0.unit_reads_dead()
    }
    /// `PLAYER_FLAGS` bit `0x10`; a ghost's health is 1, so `dead` is false for it.
    fn ghost(&self) -> bool {
        self.0.player_is_ghost()
    }
    /// `UnitIsCharmed` (`0x516cf0`): `UNIT_FIELD_CHARMEDBY != 0`.
    fn charmed(&self) -> bool {
        self.0.unit_charmed_by().is_some()
    }
    /// `UNIT_DYNAMIC_FLAGS` bits `0x4`/`0x8`; a unit with no descriptor reads `false`.
    fn tapped(&self) -> bool {
        self.0.unit_tapped()
    }
    fn tapped_by_player(&self) -> bool {
        self.0.unit_tapped_by_player()
    }
    /// `UnitIsPartyLeader`'s descriptor leg; a creature has no PLAYER block and reads absent.
    fn group_leader(&self) -> bool {
        self.0.player_is_group_leader()
    }
    /// The raw dword `PLAYER_FLAGS_CHANGED` fires on; 0 on a creature, as in the reference.
    fn player_flags(&self) -> u32 {
        self.0.player_flags()
    }
    fn flags(&self) -> u32 {
        self.0.unit_flags()
    }
    /// The whole dword: the reference's watch is a memcmp over it, not a bit test.
    fn dynamic_flags(&self) -> u32 {
        self.0.unit_dynamic_flags()
    }
    fn owner(&self) -> u64 {
        let f = &self.0;
        f.unit_summoned_by()
            .or_else(|| f.unit_charmed_by())
            .or_else(|| f.unit_created_by())
            .unwrap_or(0)
    }
    /// `UNIT_FIELD_FLAGS` PvP `0x1000` (vmangos `UnitDefines.h`).
    fn pvp(&self) -> bool {
        self.0.unit_flags() & 0x1000 != 0
    }
    /// `UNIT_FIELD_FLAGS` Skinnable `0x04000000` (vmangos `UnitDefines.h`).
    fn skinnable(&self) -> bool {
        self.0.unit_flags() & 0x0400_0000 != 0
    }
    /// `UnitPlayerControlled`: bit `0x8`, set by pets and charmed creatures as well as players.
    fn player_controlled(&self) -> bool {
        self.0.unit_flags() & 0x8 != 0
    }
    /// `UnitAffectingCombat` (`0x517e10`): bit 19, the one combat bit for every token.
    fn in_combat(&self) -> bool {
        self.0.unit_flags() & 0x0008_0000 != 0
    }
    /// The honor rank, `PLAYER_BYTES_3` byte 3 (0..=18), public for every player in view.
    fn pvp_rank(&self) -> u8 {
        self.0.player_pvp_rank().unwrap_or(0)
    }
    /// `PLAYER_BYTES_3` byte 2, the city-protector title (`PVP_MEDAL<n>`), unset by vmangos.
    fn pvp_medal(&self) -> u8 {
        self.0.player_pvp_medal().unwrap_or(0)
    }
    /// The quest-log window, off a player alone: `IsUnitOnQuest` looks the guid up with
    /// TYPEMASK_PLAYER (`0x4dfe97`) before it reads `[obj+0xe68]`.
    fn quest_log(&self) -> [[u32; 3]; 20] {
        if matches!(self.0.object_type(), Some(ObjectType::Player)) {
            self.0.player_quest_log_window()
        } else {
            Default::default()
        }
    }
    /// `PLAYER_GUILDID`, the cache key of `GetGuildInfo` (`0x4c93a9`).
    fn guild_id(&self) -> u32 {
        self.0.player_guild_id()
    }
    /// `PLAYER_BYTES_3` byte 1; a creature has no PLAYER block and reads 0.
    fn drunk(&self) -> u8 {
        self.0.player_drunk_byte().unwrap_or(0)
    }
    /// Gender byte 0 male, 1 female, on `UnitSex`'s scale: 2 male, 3 female, 0 unknown (nil).
    fn sex(&self) -> u8 {
        match self.0.unit_gender() {
            Some(0) => 2,
            Some(1) => 3,
            _ => 0,
        }
    }
    /// What the stat getters read of any unit but the active player (`0x515940`, then the
    /// object's fields).
    fn combat(&self) -> benilla_ui::script::UnitCombatStats {
        UnitCombatStats::read(&DescriptorStats(self.0))
    }
    /// The SUMMONEDBY the stat getters' summon gate compares (`0x519272`).
    fn summoned_by(&self) -> u64 {
        self.0.unit_summoned_by().unwrap_or(0)
    }
}

impl benilla_ui::script::SelfRead for DescriptorRead<'_> {
    fn money(&self) -> u64 {
        self.0.player_money().map_or(0, u64::from)
    }
    fn xp(&self) -> u32 {
        self.0.player_xp().unwrap_or(0)
    }
    fn next_level_xp(&self) -> u32 {
        self.0.player_next_level_xp().unwrap_or(0)
    }
    fn rest_state(&self) -> u8 {
        self.0.player_rest_state().unwrap_or(0)
    }
    fn rest_pool(&self) -> u32 {
        self.0.player_rest_state_experience().unwrap_or(0)
    }
    fn resting(&self) -> bool {
        self.0.player_flags() & 0x20 != 0
    }
    fn partial_play_time(&self) -> bool {
        self.0.player_flags() & 0x1000 != 0
    }
    fn no_play_time(&self) -> bool {
        self.0.player_flags() & 0x2000 != 0
    }
    fn shapeshift_form(&self) -> u8 {
        self.0.unit_shapeshift_form()
    }
    fn shows_helm(&self) -> bool {
        !self.0.player_hides_helm()
    }
    fn shows_cloak(&self) -> bool {
        !self.0.player_hides_cloak()
    }
    fn combo_points(&self) -> u8 {
        self.0.player_combo_points().unwrap_or(0)
    }
    fn combo_target(&self) -> u64 {
        self.0.player_combo_target()
    }
    fn action_bar_toggles(&self) -> u8 {
        self.0.player_action_bar_toggles().unwrap_or(0)
    }
    fn on_taxi(&self) -> bool {
        self.0.unit_flags() & 0x0010_0000 != 0
    }
}

impl CombatRead for DescriptorStats<'_> {
    fn stats(&self, i: usize) -> i32 {
        self.0.unit_stat(i as u8).unwrap_or(0) as i32
    }
    // The buff-split arrays are integers on the wire, not floats.
    fn stat_pos(&self, i: usize) -> i32 {
        self.0.player_posstat(i as u8).unwrap_or(0)
    }
    fn stat_neg(&self, i: usize) -> i32 {
        self.0.player_negstat(i as u8).unwrap_or(0)
    }
    fn resistances(&self, i: usize) -> i32 {
        self.0.unit_resistance(i as u8).unwrap_or(0)
    }
    fn resistance_pos(&self, i: usize) -> i32 {
        self.0.player_resistance_buff_pos(i as u8).unwrap_or(0)
    }
    fn resistance_neg(&self, i: usize) -> i32 {
        self.0.player_resistance_buff_neg(i as u8).unwrap_or(0)
    }
    fn min_damage(&self) -> f32 {
        self.0.unit_min_damage().unwrap_or(0.0)
    }
    fn max_damage(&self) -> f32 {
        self.0.unit_max_damage().unwrap_or(0.0)
    }
    fn min_offhand_damage(&self) -> f32 {
        self.0.unit_min_offhand_damage().unwrap_or(0.0)
    }
    fn max_offhand_damage(&self) -> f32 {
        self.0.unit_max_offhand_damage().unwrap_or(0.0)
    }
    fn physical_bonus_pos(&self) -> i32 {
        self.0.player_mod_damage_done_pos(0).unwrap_or(0)
    }
    fn physical_bonus_neg(&self) -> i32 {
        self.0.player_mod_damage_done_neg(0).unwrap_or(0)
    }
    fn damage_percent(&self) -> f32 {
        self.0.player_mod_damage_done_pct(0).unwrap_or(1.0)
    }
    // The three at the ranged school (`0x518a77`, `0x518ac0`, `0x518b0e`).
    fn ranged_bonus_pos(&self) -> i32 {
        self.0.player_mod_damage_done_pos(0).unwrap_or(0)
    }
    fn ranged_bonus_neg(&self) -> i32 {
        self.0.player_mod_damage_done_neg(0).unwrap_or(0)
    }
    fn ranged_percent(&self) -> f32 {
        self.0.player_mod_damage_done_pct(0).unwrap_or(1.0)
    }
    // As the fields stand, 0 when unsent (`0x518ea0`).
    fn main_attack_time_ms(&self) -> u32 {
        self.0.unit_base_attack_time(0).unwrap_or(0)
    }
    fn offhand_attack_time_ms(&self) -> u32 {
        self.0.unit_base_attack_time(1).unwrap_or(0)
    }
    // The off hand counts only as a weapon (a shield does not swing); false until the record
    // lands.
    fn has_offhand(&self) -> bool {
        false
    }
    fn attack_power(&self) -> i32 {
        self.0.unit_attack_power().unwrap_or(0)
    }
    fn attack_power_pos(&self) -> i32 {
        i32::from(self.0.unit_attack_power_mods().0)
    }
    fn attack_power_neg(&self) -> i32 {
        i32::from(self.0.unit_attack_power_mods().1)
    }
    fn attack_power_multiplier(&self) -> f32 {
        self.0.unit_attack_power_multiplier().unwrap_or(0.0)
    }
    fn ranged_attack_power(&self) -> i32 {
        self.0.unit_ranged_attack_power().unwrap_or(0)
    }
    fn ranged_attack_power_pos(&self) -> i32 {
        i32::from(self.0.unit_ranged_attack_power_mods().0)
    }
    fn ranged_attack_power_neg(&self) -> i32 {
        i32::from(self.0.unit_ranged_attack_power_mods().1)
    }
    fn ranged_attack_power_multiplier(&self) -> f32 {
        self.0.unit_ranged_attack_power_multiplier().unwrap_or(0.0)
    }
    fn ranged_attack_time_ms(&self) -> u32 {
        self.0.unit_ranged_attack_time().unwrap_or(0)
    }
    fn ranged_min_damage(&self) -> f32 {
        self.0.unit_min_ranged_damage().unwrap_or(0.0)
    }
    fn ranged_max_damage(&self) -> f32 {
        self.0.unit_max_ranged_damage().unwrap_or(0.0)
    }
    fn main_weapon_skill(&self) -> (i32, i32) {
        (0, 0)
    }
    // `UnitAttackBothHands`'s second pair; a shield or an empty off hand reads Unarmed.
    fn offhand_weapon_skill(&self) -> (i32, i32) {
        (0, 0)
    }
    fn ranged_weapon_skill(&self) -> (i32, i32) {
        (0, 0)
    }
    // `UnitDefense`'s pair. The 1.12 player sheet has no Defense row: its `SKILL_LINES_CHANGED`
    // arm (`PaperDollFrame.lua:70-72`) redraws only the Attack row.
    fn defense_skill(&self) -> (i32, i32) {
        (0, 0)
    }
    fn has_wand(&self) -> bool {
        false
    }
    // `GetDodgeChance`/`GetParryChance`/`GetBlockChance`: player fields, already percentages.
    fn dodge_percent(&self) -> f32 {
        0.0
    }
    fn parry_percent(&self) -> f32 {
        0.0
    }
    fn block_percent(&self) -> f32 {
        0.0
    }
}
