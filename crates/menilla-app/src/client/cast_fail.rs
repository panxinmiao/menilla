//! Pinned631 pure failure formatter; caller lends real catalogs/cache/global strings.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Cast-failure text, resolved in the three layers of the reference's handler `0x6e1a00`:
//!
//! 1. The wire reason names a `SPELL_FAILED_*` GlobalStrings key ([`CAST_FAIL_KEYS`]); a spell
//!    that teaches the pet reads the key's `_PET` variant first ([`trains_pet`]).
//! 2. An argument arm (`0x6e1d8e`) fills the text's `%s`: the DBC arms in [`FailArgs::fill`],
//!    the item and subclass arms (`0x78`, `0x5c`, `0x19`-`0x1b`, `0x31`) in the drain.
//! 3. A per-reason errorId goes to `CGGameUI::DisplayError` (`0x496720`), which formats the id's
//!    string with the text (`0x4967e9`): the default `0x2c` and most overrides are a bare `"%s"`,
//!    the rest their own line. The player's chain ([`player_error_key`]) needs the spell's record;
//!    the pet's handler `0x6e8eb0` has its own ids ([`Caster`]).
//!
//! The combat log (`0x62c360`) reads the text before the errorId formats it
//! ([`CastFailLine::arg_text`]). The `0x2f` and `0x30` arm (`0x6e1e3d`) fills nothing.
//! `0x84` and `0x90` are unreachable in 1.12: the server never sends them, and their only client
//! raise sites (`0x49614e`, `0x496128`) need the prospecting effect `0x7f`, which no shipped
//! spell has.

use std::collections::HashMap;

use benilla_formats::{
    AreaTableCatalog, ShapeshiftForm, SpellDisplay, SpellFocusCatalog, SpellMechanicCatalog,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Caster {
    Player,
    Pet,
}

/// Wire reason to its `SPELL_FAILED_*` GlobalStrings key: the reference's table `0x6e23e0`, in
/// vmangos `SpellCastResult` order (`SpellDefines.h:350`).
pub(crate) const CAST_FAIL_KEYS: [&str; 146] = [
    "SPELL_FAILED_AFFECTING_COMBAT",             // 0x00
    "SPELL_FAILED_ALREADY_AT_FULL_HEALTH",       // 0x01
    "SPELL_FAILED_ALREADY_AT_FULL_POWER",        // 0x02
    "SPELL_FAILED_ALREADY_BEING_TAMED",          // 0x03
    "SPELL_FAILED_ALREADY_HAVE_CHARM",           // 0x04
    "SPELL_FAILED_ALREADY_HAVE_SUMMON",          // 0x05
    "SPELL_FAILED_ALREADY_OPEN",                 // 0x06
    "SPELL_FAILED_AURA_BOUNCED",                 // 0x07
    "SPELL_FAILED_AUTOTRACK_INTERRUPTED",        // 0x08
    "SPELL_FAILED_BAD_IMPLICIT_TARGETS",         // 0x09
    "SPELL_FAILED_BAD_TARGETS",                  // 0x0a
    "SPELL_FAILED_CANT_BE_CHARMED",              // 0x0b
    "SPELL_FAILED_CANT_BE_DISENCHANTED",         // 0x0c
    "SPELL_FAILED_CANT_BE_PROSPECTED",           // 0x0d
    "SPELL_FAILED_CANT_CAST_ON_TAPPED",          // 0x0e
    "SPELL_FAILED_CANT_DUEL_WHILE_INVISIBLE",    // 0x0f
    "SPELL_FAILED_CANT_DUEL_WHILE_STEALTHED",    // 0x10
    "SPELL_FAILED_CANT_STEALTH",                 // 0x11
    "SPELL_FAILED_CASTER_AURASTATE",             // 0x12
    "SPELL_FAILED_CASTER_DEAD",                  // 0x13
    "SPELL_FAILED_CHARMED",                      // 0x14
    "SPELL_FAILED_CHEST_IN_USE",                 // 0x15
    "SPELL_FAILED_CONFUSED",                     // 0x16
    "SPELL_FAILED_DONT_REPORT",                  // 0x17
    "SPELL_FAILED_EQUIPPED_ITEM",                // 0x18
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS",          // 0x19
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS_MAINHAND", // 0x1a
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS_OFFHAND",  // 0x1b
    "SPELL_FAILED_ERROR",                        // 0x1c
    "SPELL_FAILED_FIZZLE",                       // 0x1d
    "SPELL_FAILED_FLEEING",                      // 0x1e
    "SPELL_FAILED_FOOD_LOWLEVEL",                // 0x1f
    "SPELL_FAILED_HIGHLEVEL",                    // 0x20
    "SPELL_FAILED_HUNGER_SATIATED",              // 0x21
    "SPELL_FAILED_IMMUNE",                       // 0x22
    "SPELL_FAILED_INTERRUPTED",                  // 0x23
    "SPELL_FAILED_INTERRUPTED_COMBAT",           // 0x24
    "SPELL_FAILED_ITEM_ALREADY_ENCHANTED",       // 0x25
    "SPELL_FAILED_ITEM_GONE",                    // 0x26
    "SPELL_FAILED_ITEM_NOT_FOUND",               // 0x27
    "SPELL_FAILED_ITEM_NOT_READY",               // 0x28
    "SPELL_FAILED_LEVEL_REQUIREMENT",            // 0x29
    "SPELL_FAILED_LINE_OF_SIGHT",                // 0x2a
    "SPELL_FAILED_LOWLEVEL",                     // 0x2b
    "SPELL_FAILED_LOW_CASTLEVEL",                // 0x2c
    "SPELL_FAILED_MAINHAND_EMPTY",               // 0x2d
    "SPELL_FAILED_MOVING",                       // 0x2e
    "SPELL_FAILED_NEED_AMMO",                    // 0x2f
    "SPELL_FAILED_NEED_AMMO_POUCH",              // 0x30
    "SPELL_FAILED_NEED_EXOTIC_AMMO",             // 0x31
    "SPELL_FAILED_NOPATH",                       // 0x32
    "SPELL_FAILED_NOT_BEHIND",                   // 0x33
    "SPELL_FAILED_NOT_FISHABLE",                 // 0x34
    "SPELL_FAILED_NOT_HERE",                     // 0x35
    "SPELL_FAILED_NOT_INFRONT",                  // 0x36
    "SPELL_FAILED_NOT_IN_CONTROL",               // 0x37
    "SPELL_FAILED_NOT_KNOWN",                    // 0x38
    "SPELL_FAILED_NOT_MOUNTED",                  // 0x39
    "SPELL_FAILED_NOT_ON_TAXI",                  // 0x3a
    "SPELL_FAILED_NOT_ON_TRANSPORT",             // 0x3b
    "SPELL_FAILED_NOT_READY",                    // 0x3c
    "SPELL_FAILED_NOT_SHAPESHIFT",               // 0x3d
    "SPELL_FAILED_NOT_STANDING",                 // 0x3e
    "SPELL_FAILED_NOT_TRADEABLE",                // 0x3f
    "SPELL_FAILED_NOT_TRADING",                  // 0x40
    "SPELL_FAILED_NOT_UNSHEATHED",               // 0x41
    "SPELL_FAILED_NOT_WHILE_GHOST",              // 0x42
    "SPELL_FAILED_NO_AMMO",                      // 0x43
    "SPELL_FAILED_NO_CHARGES_REMAIN",            // 0x44
    "SPELL_FAILED_NO_CHAMPION",                  // 0x45
    "SPELL_FAILED_NO_COMBO_POINTS",              // 0x46
    "SPELL_FAILED_NO_DUELING",                   // 0x47
    "SPELL_FAILED_NO_ENDURANCE",                 // 0x48
    "SPELL_FAILED_NO_FISH",                      // 0x49
    "SPELL_FAILED_NO_ITEMS_WHILE_SHAPESHIFTED",  // 0x4a
    "SPELL_FAILED_NO_MOUNTS_ALLOWED",            // 0x4b
    "SPELL_FAILED_NO_PET",                       // 0x4c
    "SPELL_FAILED_NO_POWER",                     // 0x4d
    "SPELL_FAILED_NOTHING_TO_DISPEL",            // 0x4e
    "SPELL_FAILED_NOTHING_TO_STEAL",             // 0x4f
    "SPELL_FAILED_ONLY_ABOVEWATER",              // 0x50
    "SPELL_FAILED_ONLY_DAYTIME",                 // 0x51
    "SPELL_FAILED_ONLY_INDOORS",                 // 0x52
    "SPELL_FAILED_ONLY_MOUNTED",                 // 0x53
    "SPELL_FAILED_ONLY_NIGHTTIME",               // 0x54
    "SPELL_FAILED_ONLY_OUTDOORS",                // 0x55
    "SPELL_FAILED_ONLY_SHAPESHIFT",              // 0x56
    "SPELL_FAILED_ONLY_STEALTHED",               // 0x57
    "SPELL_FAILED_ONLY_UNDERWATER",              // 0x58
    "SPELL_FAILED_OUT_OF_RANGE",                 // 0x59
    "SPELL_FAILED_PACIFIED",                     // 0x5a
    "SPELL_FAILED_POSSESSED",                    // 0x5b
    "SPELL_FAILED_REAGENTS",                     // 0x5c
    "SPELL_FAILED_REQUIRES_AREA",                // 0x5d
    "SPELL_FAILED_REQUIRES_SPELL_FOCUS",         // 0x5e
    "SPELL_FAILED_ROOTED",                       // 0x5f
    "SPELL_FAILED_SILENCED",                     // 0x60
    "SPELL_FAILED_SPELL_IN_PROGRESS",            // 0x61
    "SPELL_FAILED_SPELL_LEARNED",                // 0x62
    "SPELL_FAILED_SPELL_UNAVAILABLE",            // 0x63
    "SPELL_FAILED_STUNNED",                      // 0x64
    "SPELL_FAILED_TARGETS_DEAD",                 // 0x65
    "SPELL_FAILED_TARGET_AFFECTING_COMBAT",      // 0x66
    "SPELL_FAILED_TARGET_AURASTATE",             // 0x67
    "SPELL_FAILED_TARGET_DUELING",               // 0x68
    "SPELL_FAILED_TARGET_ENEMY",                 // 0x69
    "SPELL_FAILED_TARGET_ENRAGED",               // 0x6a
    "SPELL_FAILED_TARGET_FRIENDLY",              // 0x6b
    "SPELL_FAILED_TARGET_IN_COMBAT",             // 0x6c
    "SPELL_FAILED_TARGET_IS_PLAYER",             // 0x6d
    "SPELL_FAILED_TARGET_NOT_DEAD",              // 0x6e
    "SPELL_FAILED_TARGET_NOT_IN_PARTY",          // 0x6f
    "SPELL_FAILED_TARGET_NOT_LOOTED",            // 0x70
    "SPELL_FAILED_TARGET_NOT_PLAYER",            // 0x71
    "SPELL_FAILED_TARGET_NO_POCKETS",            // 0x72
    "SPELL_FAILED_TARGET_NO_WEAPONS",            // 0x73
    "SPELL_FAILED_TARGET_UNSKINNABLE",           // 0x74
    "SPELL_FAILED_THIRST_SATIATED",              // 0x75
    "SPELL_FAILED_TOO_CLOSE",                    // 0x76
    "SPELL_FAILED_TOO_MANY_OF_ITEM",             // 0x77
    "SPELL_FAILED_TOTEMS",                       // 0x78
    "SPELL_FAILED_TRAINING_POINTS",              // 0x79
    "SPELL_FAILED_TRY_AGAIN",                    // 0x7a
    "SPELL_FAILED_UNIT_NOT_BEHIND",              // 0x7b
    "SPELL_FAILED_UNIT_NOT_INFRONT",             // 0x7c
    "SPELL_FAILED_WRONG_PET_FOOD",               // 0x7d
    "SPELL_FAILED_NOT_WHILE_FATIGUED",           // 0x7e
    "SPELL_FAILED_TARGET_NOT_IN_INSTANCE",       // 0x7f
    "SPELL_FAILED_NOT_WHILE_TRADING",            // 0x80
    "SPELL_FAILED_TARGET_NOT_IN_RAID",           // 0x81
    "SPELL_FAILED_DISENCHANT_WHILE_LOOTING",     // 0x82
    "SPELL_FAILED_PROSPECT_WHILE_LOOTING",       // 0x83
    "SPELL_FAILED_PROSPECT_NEED_MORE",           // 0x84
    "SPELL_FAILED_TARGET_FREEFORALL",            // 0x85
    "SPELL_FAILED_NO_EDIBLE_CORPSES",            // 0x86
    "SPELL_FAILED_ONLY_BATTLEGROUNDS",           // 0x87
    "SPELL_FAILED_TARGET_NOT_GHOST",             // 0x88
    "SPELL_FAILED_TOO_MANY_SKILLS",              // 0x89
    "SPELL_FAILED_TRANSFORM_UNUSABLE",           // 0x8a
    "SPELL_FAILED_WRONG_WEATHER",                // 0x8b
    "SPELL_FAILED_DAMAGE_IMMUNE",                // 0x8c
    "SPELL_FAILED_PREVENTED_BY_MECHANIC",        // 0x8d
    "SPELL_FAILED_PLAY_TIME",                    // 0x8e
    "SPELL_FAILED_REPUTATION",                   // 0x8f
    "SPELL_FAILED_MIN_SKILL",                    // 0x90
    "SPELL_FAILED_UNKNOWN",                      // 0x91
];

/// A spell's power type (`SpellRec+0x7c`) to its NO_POWER key (the reference's table `0x8118dc`);
/// health is -2.
fn no_power_key(power_type: u32) -> &'static str {
    match power_type {
        1 => "ERR_OUT_OF_RAGE",
        2 => "ERR_OUT_OF_FOCUS",
        3 => "ERR_OUT_OF_ENERGY",
        4 => "ERR_NOT_HAPPY_ENOUGH",
        0xFFFFFFFE => "ERR_OUT_OF_HEALTH",
        _ => "ERR_OUT_OF_MANA",
    }
}

/// The power nouns `0x02` names by the player's power byte, the table `0x6e213a`-`0x6e2156` builds.
const POWER_NOUNS: [&str; 5] = ["MANA", "RAGE", "FOCUS", "ENERGY", "HAPPINESS"];

/// The spell categories (`SpellRec+0x8`) the `0x28` and `0x3c` cooldown picks test.
fn is_potion(d: &SpellDisplay) -> bool {
    matches!(d.category, 4 | 9)
}
fn is_food(d: &SpellDisplay) -> bool {
    matches!(d.category, 0xA | 0xB)
}

/// `((SpellRec+0x18 & 0x10) | 0x300) >> 4`: 0x31 for an ability (`Attributes & 0x10`), else 0x30.
fn cooldown_key(spell: Option<&SpellDisplay>) -> &'static str {
    if spell.is_some_and(|d| d.attributes & 0x10 != 0) {
        "ERR_ABILITY_COOLDOWN"
    } else {
        "ERR_SPELL_COOLDOWN"
    }
}

/// The `_PET` flag `[ebp-0x10]` (`0x6e1b1b`-`0x6e1b3c`): the first effect (`+0xf4`) teaches the
/// pet, `LEARN_PET_SPELL` 0x39, or `LEARN_SPELL` 0x24 at implicit target 5 (`+0x148`), the pet.
fn trains_pet(d: &SpellDisplay) -> bool {
    match d.effects[0] {
        0x39 => true,
        0x24 => d.effect_implicit_target_a[0] == 5,
        _ => false,
    }
}

/// The player's errorId chain `0x6e1aab`-`0x6e1c5f`, in its order, by the key of the id each arm
/// stores; `None` keeps the default `0x2c`. `0x4d` picks its id in its argument arm.
fn player_error_key(reason: u8, d: &SpellDisplay) -> Option<&'static str> {
    Some(match reason {
        // `0x6e1ab7`: food 0x2f, potion 0x2e, else ability or spell.
        0x3C if is_food(d) => "ERR_FOOD_COOLDOWN",
        0x3C if is_potion(d) => "ERR_POTION_COOLDOWN",
        0x3C => cooldown_key(Some(d)),
        // `0x6e1b4d`: potion 0x2e, else 0x2d.
        0x28 if is_potion(d) => "ERR_POTION_COOLDOWN",
        0x28 => "ERR_ITEM_COOLDOWN",
        0x78 => "ERR_SPELL_FAILED_TOTEMS",        // 0xd1 @0x6e1b71
        0x5C => "ERR_SPELL_FAILED_REAGENTS",      // 0xd2 @0x6e1b7f
        0x18 => "ERR_SPELL_FAILED_EQUIPPED_ITEM", // 0xd4 @0x6e1b8d
        0x19..=0x1B => "ERR_SPELL_FAILED_EQUIPPED_ITEM_CLASS_S", // 0xd5 @0x6e1c58
        0x09 => "ERR_GENERIC_NO_TARGET",          // 0xb8 @0x6e1bb6
        0x59 => "ERR_SPELL_OUT_OF_RANGE",         // 0x131 @0x6e1bc7
        0x2F => "ERR_NOAMMO_S",                   // 0x133 @0x6e1bd8
        0x56 => "ERR_SPELL_FAILED_SHAPESHIFT_FORM_S", // 0xd6 @0x6e1be9
        // `0x6e1bfa`: a spell that targets items (`Targets & 0x10`, `+0x34`), else `0x2c`.
        0x0A if d.targets & 0x10 != 0 => "ERR_INVALID_ITEM_TARGET", // 0x13c @0x6e1c04
        0x41 => "ERR_SPELL_FAILED_NOTUNSHEATHED",                   // 0x140 @0x6e1c15
        0x01 => "ERR_SPELL_FAILED_ALREADY_AT_FULL_HEALTH",          // 0x18e @0x6e1c26
        0x02 => "ERR_SPELL_FAILED_ALREADY_AT_FULL_POWER_S",         // 0x18f @0x6e1c37
        0x8E => "ERR_PLAY_TIME_EXCEEDED",                           // 0x1bf @0x6e1c4c
        _ => return None,
    })
}

/// The pet's errorIds (`0x6e8eb0`): reasons above `0x8d` take the default arm, the rest the index
/// table `0x6e93d0`. Six are the `ERR_PET_SPELL_*` rows only this handler raises; `0x4d` picks its
/// id in its argument arm. The pet sends `0x01`, `0x02`, `0x09`, `0x18`, `0x28`, `0x41` and `0x8e`
/// to its generic arm, so it never says those lines; `0x17` goes there too and shows nothing only
/// because 1.12 ships no `SPELL_FAILED_DONT_REPORT`.
fn pet_error_key(reason: u8, spell: Option<&SpellDisplay>) -> Option<&'static str> {
    Some(match reason {
        0x00 => "ERR_PET_SPELL_AFFECTING_COMBAT", // 0x14c @0x6e8fab
        0x13 => "ERR_PET_SPELL_DEAD",             // 0x150 @0x6e9017
        0x32 => "ERR_PET_SPELL_NOPATH",           // 0x151 @0x6e9032
        0x33 => "ERR_PET_SPELL_NOT_BEHIND",       // 0x14e @0x6e8fe1
        0x59 => "ERR_PET_SPELL_OUT_OF_RANGE",     // 0x14d @0x6e8fc6
        0x5F => "ERR_PET_SPELL_ROOTED",           // 0x14b @0x6e8f4f
        0x65 => "ERR_PET_SPELL_TARGETS_DEAD",     // 0x14f @0x6e8ffc
        // `0x6e8f2a`: ability or spell only; unlike the player's `0x6e1ab7`, no food or potion leg.
        0x3C => cooldown_key(spell),
        0x56 => "ERR_SPELL_FAILED_SHAPESHIFT_FORM_S", // 0xd6 @0x6e92be
        _ => return None,
    })
}

/// The argument arms' inputs: the wire's argument word ([`super::CastFail::arg`]) and the DBC
/// name tables; an arm whose table is missing declines.
#[derive(Default, Clone, Copy)]
pub(super) struct FailArgs<'a> {
    pub(super) arg: Option<u32>,
    /// `SpellFocusObject.dbc` (`0xc0d800`), for `0x5e`.
    pub(super) focus: Option<&'a SpellFocusCatalog>,
    /// `AreaTable.dbc` (`0xc0e048`), for `0x5d`.
    pub(super) areas: Option<&'a AreaTableCatalog>,
    /// `SpellMechanic.dbc` (`0xc0d7c4`), for `0x8d`.
    pub(super) mechanics: Option<&'a SpellMechanicCatalog>,
    /// `SpellShapeshiftForm.dbc` (`0xc0d76c`), for `0x56`, keyed by form id.
    pub(super) forms: Option<&'a HashMap<u32, ShapeshiftForm>>,
    /// The name a world arm found ([`super::cast_lines`]): the subclass for `0x19`-`0x1b`
    /// (`0x6e1db7`), the projectile for `0x31` (`0x6e1e54`), the item for `0x5c` and `0x78`
    /// (`0x6e1e7f`).
    pub(super) found: Option<&'a str>,
    /// The item-cache callback `0x6e29b0`, which formats the plain key, never the `_PET` one.
    pub(super) redisplay: bool,
    /// The active player's power type, `UNIT_FIELD_BYTES_0` byte 3, for `0x02`; `None` with no
    /// player.
    pub(super) power: Option<u8>,
}

/// What an argument arm produced, and when nothing, which exit the reference takes: every player
/// arm but `0x56` declines to the shared default `0x6e21d8`, which still displays the template,
/// while `0x56` spends `edi` as its loop counter and exits to the epilogue `0x6e224f`, past the
/// display, the log and the cast abort `0x6e4940`. Every pet arm declines past its display.
pub(super) enum Fill {
    /// The name for the template's `%s`.
    Filled(String),
    /// Declined; the reference displays the unfilled template (`0x6e21d8`).
    Template,
    /// Declined; the reference displays nothing (`0x6e224f`).
    Nothing,
}

impl FailArgs<'_> {
    /// The `%s` fill for the arms this module owns; `replace` matches the reference's printf
    /// because each template has one `%s`. `0x5e` (`0x6e1f62`) and `0x5d` (`0x6e1fad`) read the
    /// wire's argument word, never `Spell.dbc`, and name a `SpellFocusObject` or `AreaTable` row.
    /// Deviation: the player's `0x5e` with no word falls back to the spell's own
    /// `RequiresSpellFocus`, which the reference never reads here, because it is the id vmangos
    /// sends (`Spell.cpp:4426`). `0x5d` has no such stand-in: vmangos takes its area from its own
    /// `spell_area` table (`Spell.cpp:4429`), which `Spell.dbc` does not carry. The pet's arm keeps
    /// the reference's read: a short packet, which vmangos's always is (`Packets/Pet.cpp:127`),
    /// leaves the word 0 (`0x6e9161`), and with no row 0 in `SpellFocusObject.dbc` the line is
    /// silent (`0x6e9385`).
    fn fill(&self, caster: Caster, reason: u8, spell: Option<&SpellDisplay>) -> Fill {
        let named = |name: Option<&str>| match (name, caster) {
            (Some(name), _) => Fill::Filled(name.to_string()),
            (None, Caster::Player) => Fill::Template,
            // The pet's id arms leave at `0x6e9385` on a bad id or a missing row, its subclass
            // arm at `0x6e90d2`: no line.
            (None, Caster::Pet) => Fill::Nothing,
        };
        match reason {
            // `0x8d` (`0x6e2190`), "Can't do that while stunned": the word is the local
            // crowd-control ladder's mechanic id, not the wire's.
            0x8D => named(self.arg.and_then(|id| self.mechanics?.name(id))),
            0x5D => named(self.arg.and_then(|id| self.areas?.name(id))),
            0x5E => {
                let word = self.arg.unwrap_or(0);
                let id = match caster {
                    Caster::Player if word == 0 => spell.map_or(0, |d| d.requires_spell_focus),
                    _ => word,
                };
                named(self.focus.and_then(|f| f.name(id)))
            }
            0x56 => self.shapeshift_forms(caster, spell),
            // The world arms; the pet's table has the subclass arm alone (`0x6e904d`).
            0x19..=0x1B => named(self.found),
            0x31 | 0x5C | 0x78 if caster == Caster::Player => named(self.found),
            _ => Fill::Template,
        }
    }

    /// `0x56` ONLY_SHAPESHIFT (`0x6e1ff8`), "Must be in Cat Form": no wire word, but the spell's
    /// own `Stances` mask (`SpellRec+0x2c`), each set bit `b` naming the DBC's row `b`, which in
    /// 1.12's file is form id `b+1`. Empty names are skipped (1.12 ships fourteen) and the rest
    /// joined with `", "` (`0x84480c`). It never tests `StancesNot`, nor the permissive
    /// `AttributesEx2` bit `0x80000` the tooltip honours (`0x52f115`). No spell, no DBC or no
    /// name is [`Fill::Nothing`].
    fn shapeshift_forms(&self, caster: Caster, spell: Option<&SpellDisplay>) -> Fill {
        let (Some(forms), Some(stances)) = (self.forms, spell.map(|d| d.stances)) else {
            return Fill::Nothing;
        };
        let mut named = (0..u32::BITS)
            .filter(|b| stances & (1 << b) != 0)
            .filter_map(|b| forms.get(&(b + 1)))
            .map(|f| f.name.as_str())
            .filter(|n| !n.is_empty());
        match caster {
            // The pet's arm (`0x6e921a`) reads the same rows but leaves the loop at the first
            // name (`0x6e9282`); it never joins.
            Caster::Pet => named.next().map(str::to_string),
            Caster::Player => {
                let all: Vec<&str> = named.collect();
                (!all.is_empty()).then(|| all.join(", "))
            }
        }
        .map_or(Fill::Nothing, Fill::Filled)
    }
}

/// The default errorId `0x2c`, whose string is 1.12's bare `"%s"`, formatted through its key as
/// every id is; this id's record decides the surface.
pub(super) const PASSTHROUGH: &str = "ERR_SPELL_FAILED_S";

/// One resolved cast-failure line: the text, and the errorId's key, whose catalog record picks
/// the surface (`DisplayError` reads its kind) and the voice; `ERR_SPELL_FAILED_NOTUNSHEATHED` is
/// the one yellow override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CastFailLine {
    pub key: &'static str,
    pub text: String,
    /// The text the errorId formats, which the combat log (`0x62c360`) reads too (`edi` at
    /// `0x6e21e2`): the first-layer string (`0x6e1d77`), or what an arm wrote over it
    /// (`0x6e21d2`); empty means the log reads the displayed text ([`Self::logged`]).
    pub arg_text: String,
}

impl CastFailLine {
    /// A line on the default errorId, both buffers holding the same text, as after a filled arm.
    pub(super) fn passthrough(text: String) -> Self {
        Self {
            key: PASSTHROUGH,
            arg_text: text.clone(),
            text,
        }
    }

    /// What the combat log prints (`0x6e21e2`): the argText buffer, or when it is empty the
    /// last-error cell `0xb4da40`, which holds the displayed text (`0x496802`).
    pub(super) fn logged(&self) -> &str {
        if self.arg_text.is_empty() {
            &self.text
        } else {
            &self.arg_text
        }
    }
}

/// The line for a failed cast, `None` where the reference leaves before `DisplayError` and the
/// log; `get` is the VM's GlobalStrings lookup. An empty [`CastFailLine::text`] shows nothing and
/// still logs. Deviation: a reason past the table prints its hex code, because that way an unknown
/// reason is visible.
pub(super) fn cast_fail_text(
    caster: Caster,
    reason: u8,
    spell: Option<&SpellDisplay>,
    args: FailArgs<'_>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<CastFailLine> {
    let get_text = |key: &str| get(key).filter(|s| !s.is_empty());
    let player = caster == Caster::Player;
    // DONT_REPORT jumps past DisplayError (`0x6e1cfa`).
    if player && reason == 0x17 {
        return None;
    }
    let Some(&key) = CAST_FAIL_KEYS.get(usize::from(reason)) else {
        return Some(CastFailLine::passthrough(format!(
            "Spell failed ({reason:#04x})"
        )));
    };
    // The errorId `[ebp-0x8]`, `0x2c` until an arm stores one (`0x6e1a45`). With no record the
    // player's chain and its `_PET` flag are skipped (`0x6e1a7c`), and the pet's handler leaves
    // (`0x6e8f04`).
    let (mut error, pet_text) = match (caster, spell) {
        // The item-cache callback `0x6e29b0` picks its id off the reason alone, `0xd2` for `0x5c`
        // and `0xd1` for `0x78`, reading no spell record (`0x6e29fe`-`0x6e2a0d`).
        (Caster::Player, _) if args.redisplay => (
            match reason {
                0x5C => Some("ERR_SPELL_FAILED_REAGENTS"),
                0x78 => Some("ERR_SPELL_FAILED_TOTEMS"),
                _ => None,
            },
            false,
        ),
        (Caster::Player, Some(d)) => (
            player_error_key(reason, d),
            !args.redisplay && trains_pet(d),
        ),
        (Caster::Player, None) => (None, false),
        (Caster::Pet, None) => return None,
        (Caster::Pet, Some(_)) => (pet_error_key(reason, spell), false),
    };
    // The first layer `[ebp-0x488]`: `<key>_PET` when flagged and not empty (`0x6e1d54`), else the
    // key's own string; empty when 1.12 ships no such key.
    let first = pet_text
        .then(|| get_text(&format!("{key}_PET")))
        .flatten()
        .or_else(|| get_text(key))
        .unwrap_or_default();
    // The argument arms (`0x6e1d8e`).
    let text = match reason {
        // `0x6e211f`: the noun of the active player's own power (`[[player+0x110]+0x7b]`) alone,
        // leaving past the display and the log on a byte of 5 or more (`0x6e2131`) or an empty
        // noun (`0x6e2176`).
        0x02 if player => get_text(POWER_NOUNS.get(usize::from(args.power?))?)?,
        // `0x6e20eb`, and the pet's `0x6e8f6a`: health takes `0x123`, the rest the five ids of
        // `0x8118dc` (the pet's `0x8118f0` holds the same), with an empty text (`0x6e20fd`).
        0x4D => {
            error = Some(no_power_key(spell.map_or(0, |d| d.power_type)));
            String::new()
        }
        _ => match args.fill(caster, reason, spell) {
            Fill::Filled(name) => first.replace("%s", &name),
            Fill::Template => strip_tokens(&first),
            // The epilogue `0x6e224f` skips the log too.
            Fill::Nothing => return None,
        },
    };
    // `DisplayError` formats the id's string, its key's live global (`0x4967d7`), with the text
    // (`0x4967e9`); an absent or empty one shows nothing (`0x4945b0`), and the log still reads the
    // text (`0x6e21e2`).
    let key = error.unwrap_or(PASSTHROUGH);
    let shown = get_text(key)
        .map(|format| format.replace("%s", &text))
        .unwrap_or_default();
    Some(CastFailLine {
        key,
        text: shown,
        arg_text: text,
    })
}

/// Whether the reporter `0x6e1a00` reaches its slot pop `0x6e2201`/`0x6e2218` for a player
/// failure, the one thing the handler `0x6e7330` reads back from it (`0x6e7408`). It leaves
/// through the epilogue `0x6e224f` before the pop in exactly these cases:
/// - reason `0x17` (`0x6e1ce4`, `0x6e1cfa`), every spell;
/// - `0x56` with no spell, no form or no name (`0x6e1ffd`, `0x6e2016`, `0x6e20c6`), the same
///   [`Fill::Nothing`] the display takes;
/// - `0x5c` and `0x78` when the item cache has no record for the first word (`0x6e1eab`; the
///   miss asks, and the callback `0x6e29b0` redisplays without touching the cast).
///
/// `0x02` leaves at `0x6e212b`, `0x6e2134`, `0x6e216d` and `0x6e2176` for a power byte past 4 or
/// an empty noun; a 1.12 player's power type is 0 to 4 and `MANA` to `HAPPINESS` all ship, so it
/// never leaves. `0x84` leaves on a miss of its second word (`0x6e1efc`), which no 1.12 server
/// sends (module note). Every other path, an empty or absent text included, runs on to the pop.
///
/// `item_cached` is the item cache's record test for an entry, asking the server on a miss as
/// `GetRecord` does.
pub(crate) fn report_reaches_pop(
    reason: u8,
    arg: Option<u32>,
    spell: Option<&SpellDisplay>,
    forms: Option<&HashMap<u32, ShapeshiftForm>>,
    item_cached: impl FnOnce(u32) -> bool,
) -> bool {
    match reason {
        0x17 => false,
        0x56 => {
            let args = FailArgs {
                forms,
                ..Default::default()
            };
            !matches!(args.fill(Caster::Player, reason, spell), Fill::Nothing)
        }
        0x5c | 0x78 => arg.is_some_and(item_cached),
        _ => true,
    }
}

/// Deviation: a declined arm's template loses its tokens ("Missing reagent: %s" reads "Missing
/// reagent") where the reference shows the literal `%s`, because a raw token reads as broken.
/// Applied to both buffers.
fn strip_tokens(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    text.replace("%s", "")
        .replace("%d", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches([' ', ':', '.', '(', ')'])
        .to_string()
}

#[cfg(test)]
mod native_tests {
    use super::*;
    #[test]
    fn power_and_range_refusals_use_catalog_surface_and_live_localized_text() {
        let mut spell = SpellDisplay::default();
        spell.power_type = 3;
        let globals = |key: &str| {
            Some(
                match key {
                    "ERR_OUT_OF_ENERGY" => "energy gone",
                    "ERR_SPELL_FAILED_S" => "%s",
                    "SPELL_FAILED_OUT_OF_RANGE" | "ERR_SPELL_OUT_OF_RANGE" => "out of range",
                    _ => "",
                }
                .to_string(),
            )
        };
        let energy = cast_fail_text(
            Caster::Player,
            0x4d,
            Some(&spell),
            FailArgs::default(),
            &globals,
        )
        .unwrap();
        assert_eq!(
            (energy.key, energy.text.as_str()),
            ("ERR_OUT_OF_ENERGY", "energy gone")
        );
        let range = cast_fail_text(
            Caster::Player,
            0x59,
            Some(&spell),
            FailArgs::default(),
            &globals,
        )
        .unwrap();
        assert_eq!(range.text, "out of range");
        assert!(!report_reaches_pop(0x17, None, Some(&spell), None, |_| {
            true
        }));
        assert!(!report_reaches_pop(
            0x5c,
            Some(9),
            Some(&spell),
            None,
            |_| false
        ));
        assert!(report_reaches_pop(
            0x5c,
            Some(9),
            Some(&spell),
            None,
            |id| id == 9
        ));
    }
}
