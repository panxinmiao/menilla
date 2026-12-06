//! Stock combat chat for swings, direct spells and periodic effects. Source: pinned Benilla
//! combat_log/chat.rs, combat_log/chat/spell.rs and ui_chat/combat.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{
    messages::{
        AttackerState, ObjectType, PeriodicAuraLog, PeriodicTick, SpellDamageLog, SpellHealLog,
    },
    SessionEvent,
};
use benilla_ui::{
    script::{ScriptValue, UiScript},
    strings::{fill_exact, Arg},
};

use super::{feed::ChatEvent, ClientCatalogs, NativeSession, SharedState};
use crate::client::{
    combat, query_cache::Ask, relations::LiveRelations, spells::level::skill_line_value,
};

mod outcomes;
mod power;
pub(in crate::client) mod records;
pub(in crate::client) mod watch;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitClass {
    Me,
    MyPet,
    Party,
    PartyPet,
    FriendlyPlayer,
    FriendlyPet,
    HostilePlayer,
    HostilePet,
    Creature,
    Unknown,
}

fn classify(state: &SharedState, live: &LiveRelations<'_>, guid: u64) -> UnitClass {
    use UnitClass::*;
    let Some(me) = live.me() else { return Unknown };
    let Some(object) = state.objects.object(guid) else {
        return Unknown;
    };
    let creator = object.fields.gameobject_created_by();
    let from_object = object.fields.object_type() == Some(ObjectType::GameObject);
    let Some(unit) = live.unit(if from_object {
        creator.unwrap_or(0)
    } else {
        guid
    }) else {
        return Unknown;
    };
    if unit.guid == me.guid {
        return if from_object { MyPet } else { Me };
    }
    let relation = live.get();
    let hostile = || relation.can_attack(&unit, &me) && relation.can_attack(&me, &unit);
    if unit.is_player {
        return match (hostile(), relation.in_party(unit.guid), from_object) {
            (true, _, false) => HostilePlayer,
            (true, _, true) => HostilePet,
            (false, true, false) => Party,
            (false, true, true) => PartyPet,
            (false, false, false) => FriendlyPlayer,
            (false, false, true) => FriendlyPet,
        };
    }
    let owner = if unit.charmed_by != 0 {
        unit.charmed_by
    } else {
        unit.created_by
    };
    if owner == 0 {
        Creature
    } else if owner == me.guid {
        MyPet
    } else if relation.in_party(owner) {
        PartyPet
    } else {
        match live.unit(owner) {
            Some(owner) if owner.is_player && hostile() => HostilePet,
            Some(owner) if owner.is_player => FriendlyPet,
            _ => Creature,
        }
    }
}

impl UnitClass {
    fn display_range(self, state: &SharedState) -> f32 {
        use UnitClass::*;
        let key = match self {
            Me | MyPet => return 100_000.,
            Unknown => return 0.,
            Party => "CombatLogRangeParty",
            PartyPet => "CombatLogRangePartyPet",
            FriendlyPlayer => "CombatLogRangeFriendlyPlayers",
            FriendlyPet => "CombatLogRangeFriendlyPlayersPets",
            HostilePlayer => "CombatLogRangeHostilePlayers",
            HostilePet => "CombatLogRangeHostilePlayersPets",
            Creature => "CombatLogRangeCreature",
        };
        state
            .cvars
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or(if self == Creature { 30. } else { 50. })
    }
}

#[derive(Clone, Copy)]
enum Report {
    Hit,
    Miss,
    SpellDamage,
    SpellBuff,
    SpellLogMiss,
    PeriodicDamage,
    PeriodicBuff,
}

fn chat_event(source: UnitClass, target: UnitClass, report: Report) -> &'static str {
    use UnitClass::*;
    if let Report::SpellLogMiss = report {
        return if matches!(source, Me | MyPet) {
            "CHAT_MSG_SPELL_DAMAGESHIELDS_ON_SELF"
        } else {
            "CHAT_MSG_SPELL_DAMAGESHIELDS_ON_OTHERS"
        };
    }
    if matches!(report, Report::PeriodicDamage | Report::PeriodicBuff) {
        macro_rules! periodic_row {
            ($kind:literal) => {
                [
                    concat!("CHAT_MSG_SPELL_PERIODIC_", $kind, "_DAMAGE"),
                    concat!("CHAT_MSG_SPELL_PERIODIC_", $kind, "_BUFFS"),
                ]
            };
        }
        let row = match target {
            Me | MyPet => periodic_row!("SELF"),
            Party | PartyPet => periodic_row!("PARTY"),
            FriendlyPlayer | FriendlyPet => periodic_row!("FRIENDLYPLAYER"),
            HostilePlayer | HostilePet => periodic_row!("HOSTILEPLAYER"),
            Creature | Unknown => periodic_row!("CREATURE"),
        };
        return if matches!(report, Report::PeriodicBuff) {
            row[1]
        } else {
            row[0]
        };
    }
    // The melee and spell selectors share the endpoint matrix (0x626be0, 0x627820).
    let mine = matches!(target, Me | MyPet | Party | PartyPet);
    let row = match source {
        Me => 0,
        MyPet => 1,
        Party | FriendlyPlayer if mine => 4,
        Party | PartyPet => 2,
        FriendlyPlayer | FriendlyPet => 3,
        HostilePlayer | HostilePet => 4,
        Creature | Unknown => match target {
            Me | MyPet => 5,
            Party | PartyPet => 6,
            _ => 7,
        },
    };
    macro_rules! row {
        ($kind:literal) => {
            [
                concat!("CHAT_MSG_COMBAT_", $kind, "_HITS"),
                concat!("CHAT_MSG_COMBAT_", $kind, "_MISSES"),
                concat!("CHAT_MSG_SPELL_", $kind, "_DAMAGE"),
                concat!("CHAT_MSG_SPELL_", $kind, "_BUFF"),
            ]
        };
    }
    const MATRIX: [[&str; 4]; 8] = [
        row!("SELF"),
        row!("PET"),
        row!("PARTY"),
        row!("FRIENDLYPLAYER"),
        row!("HOSTILEPLAYER"),
        row!("CREATURE_VS_SELF"),
        row!("CREATURE_VS_PARTY"),
        row!("CREATURE_VS_CREATURE"),
    ];
    MATRIX[row][report as usize]
}

#[derive(Default)]
struct Trailers {
    absorb: u32,
    resist: i32,
    blocked: u32,
    hit_info: u32,
}

impl Trailers {
    fn append(self, script: &UiScript, line: &mut String) {
        let mut push = |key, args: &[Arg<'_>]| {
            if let Some(part) = fill_exact(&script.global_text(key), args) {
                line.push_str(&part);
            }
        };
        if self.hit_info & 0x4000 != 0 {
            push("GLANCING_TRAILER", &[]);
        }
        if self.hit_info & 0x8000 != 0 {
            push("CRUSHING_TRAILER", &[]);
        }
        if self.resist > 0 {
            push("RESIST_TRAILER", &[Arg::D(i64::from(self.resist))]);
        } else if self.resist < 0 {
            push("VULNERABLE_TRAILER", &[Arg::D(-i64::from(self.resist))]);
        }
        if self.blocked != 0 {
            push("BLOCK_TRAILER", &[Arg::D(i64::from(self.blocked))]);
        }
        if self.absorb != 0 {
            push("ABSORB_TRAILER", &[Arg::D(i64::from(self.absorb))]);
        }
    }
}

struct Word {
    key: &'static str,
    data: Option<String>,
    extra: Option<String>,
}

impl Word {
    fn bare(key: &'static str) -> Self {
        Self {
            key,
            data: None,
            extra: None,
        }
    }
    fn with(key: &'static str, n: impl ToString) -> Self {
        Self {
            data: Some(n.to_string()),
            ..Self::bare(key)
        }
    }
    fn pair(key: &'static str, n: impl ToString, extra: impl ToString) -> Self {
        Self {
            extra: Some(extra.to_string()),
            ..Self::with(key, n)
        }
    }
    fn fire(self, script: &mut UiScript) {
        let arg = |text: Option<String>| text.map_or(ScriptValue::Nil, ScriptValue::Str);
        script.fire_event(
            "COMBAT_TEXT_UPDATE",
            vec![
                ScriptValue::Str(self.key.into()),
                arg(self.data),
                arg(self.extra),
            ],
        );
    }
}

/// The four-way source templates consume an optional attacker name, spell, optional target
/// name, amount, and, for the SCHOOL variants, the localized school noun.
struct Line<'a> {
    family: &'static str,
    report: Report,
    spell: Option<&'a str>,
    amount: Option<u32>,
    school: Option<u8>,
    trailers: Trailers,
    word: Option<Word>,
}

impl<'a> Line<'a> {
    fn melee(mut hit: AttackerState, target_held: bool) -> Option<Self> {
        hit.mark_full_block(target_held);
        if !hit.displayed() {
            return None;
        }
        let miss = |family, word| Self {
            family,
            report: Report::Miss,
            spell: None,
            amount: None,
            school: (hit.school != 0).then(|| u8::try_from(hit.school).unwrap_or(u8::MAX)),
            trailers: Trailers::default(),
            word: Some(Word::bare(word)),
        };
        if hit.hit_info & 0x10 != 0 {
            return Some(miss("MISSED", "MISS"));
        }
        if hit.victim_state == 5 {
            return Some(miss("VSBLOCK", "BLOCK"));
        }
        if hit.damage == 0 {
            if hit.hit_info & 0x20 != 0 {
                return Some(miss("VSABSORB", "ABSORB"));
            }
            if hit.hit_info & 0x40 != 0 {
                return Some(miss("VSRESIST", "RESIST"));
            }
        }
        if hit.victim_state != 1 || hit.damage == 0 {
            return match hit.victim_state {
                2 => Some(miss("VSDODGE", "DODGE")),
                3 => Some(miss("VSPARRY", "PARRY")),
                6 => Some(miss("VSEVADE", "EVADE")),
                7 => Some(miss("VSIMMUNE", "IMMUNE")),
                8 => Some(miss("VSDEFLECT", "DEFLECT")),
                _ => None,
            };
        }
        let crit = hit.hit_info & 0x80 != 0;
        let family = match (crit, hit.school != 0) {
            (false, false) => "COMBATHIT",
            (true, false) => "COMBATHITCRIT",
            (false, true) => "COMBATHITSCHOOL",
            (true, true) => "COMBATHITCRITSCHOOL",
        };
        let word = if hit.resist > 0 {
            Word::pair("RESIST", hit.damage, hit.resist)
        } else if hit.blocked != 0 {
            Word::pair("BLOCK", hit.damage, hit.blocked)
        } else if hit.absorb != 0 {
            Word::pair("ABSORB", hit.damage, hit.absorb)
        } else {
            Word::with(if crit { "DAMAGE_CRIT" } else { "DAMAGE" }, hit.damage)
        };
        Some(Self {
            family,
            report: Report::Hit,
            amount: Some(hit.damage),
            word: Some(word),
            trailers: Trailers {
                absorb: hit.absorb,
                resist: hit.resist,
                blocked: hit.blocked,
                hit_info: hit.hit_info,
            },
            ..miss("", "")
        })
    }

    fn spell_miss(spell: &'a str, reason: u8, report: Report) -> Option<Self> {
        let (family, word) = match reason {
            0 => return None,
            2 => ("SPELLRESIST", "SPELL_RESISTED"),
            3 => ("SPELLDODGED", "SPELL_DODGED"),
            4 => ("SPELLPARRIED", "SPELL_PARRIED"),
            5 => ("SPELLBLOCKED", "SPELL_BLOCKED"),
            6 => ("SPELLEVADED", "SPELL_EVADED"),
            7 | 8 => ("SPELLIMMUNE", "SPELL_IMMUNE"),
            9 => ("SPELLDEFLECTED", "SPELL_DEFLECTED"),
            11 => ("SPELLREFLECT", "SPELL_REFLECTED"),
            _ => ("SPELLMISS", "SPELL_MISSED"),
        };
        Some(Self {
            family,
            report,
            spell: Some(spell),
            amount: None,
            school: None,
            trailers: Trailers::default(),
            word: Some(Word::with(word, spell)),
        })
    }

    fn damage(
        spell: &'a benilla_formats::SpellDisplay,
        hit: SpellDamageLog,
        split_from_me: bool,
        periodic_enabled: bool,
    ) -> Option<Self> {
        let name = spell.name.as_str();
        if hit.hit_info & 0x8 != 0 {
            return Some(Self {
                family: "SPELLSPLITDAMAGE",
                report: if split_from_me {
                    Report::SpellBuff
                } else {
                    Report::SpellDamage
                },
                spell: Some(name),
                amount: Some(hit.damage),
                school: None,
                trailers: Trailers::default(),
                word: Some(Word::with("SPLIT_DAMAGE", hit.damage)),
            });
        }
        if hit.periodic {
            return periodic_enabled
                .then(|| {
                    Self::periodic_damage(name, hit.damage, hit.school, hit.absorb, hit.resist)
                })
                .flatten();
        }
        if hit.damage == 0 {
            let mut line = if hit.absorb != 0 {
                Self {
                    family: "SPELLLOGABSORB",
                    word: Some(Word::with("SPELL_ABSORBED", name)),
                    ..Self::spell_miss(name, 1, Report::SpellDamage)?
                }
            } else if hit.blocked != 0 {
                Self::spell_miss(name, 5, spell_report(spell))?
            } else if hit.resist != 0 {
                Self::spell_miss(name, 2, Report::SpellDamage)?
            } else {
                return None;
            };
            line.school = Some(hit.school);
            return Some(line);
        }
        let family = match (hit.hit_info & 2 != 0, hit.school != 0) {
            (false, false) => "SPELLLOG",
            (true, false) => "SPELLLOGCRIT",
            (false, true) => "SPELLLOGSCHOOL",
            (true, true) => "SPELLLOGCRITSCHOOL",
        };
        let word = if hit.resist > 0 {
            Word::pair("SPELL_RESISTED", hit.damage, hit.resist)
        } else if hit.blocked != 0 {
            Word::with("SPELL_BLOCKED", hit.blocked)
        } else if hit.absorb != 0 {
            Word::pair("SPELL_ABSORBED", hit.damage, hit.absorb)
        } else {
            Word::with("SPELL_DAMAGE", hit.damage)
        };
        Some(Self {
            family,
            report: Report::SpellDamage,
            spell: Some(name),
            amount: Some(hit.damage),
            school: Some(hit.school),
            word: Some(word),
            trailers: Trailers {
                absorb: hit.absorb,
                resist: hit.resist,
                blocked: hit.blocked,
                hit_info: 0,
            },
        })
    }

    fn periodic_damage(
        spell: &'a str,
        damage: u32,
        school: u8,
        absorb: u32,
        resist: i32,
    ) -> Option<Self> {
        if damage == 0 {
            let mut line = if absorb != 0 {
                Self {
                    family: "SPELLLOGABSORB",
                    word: Some(Word::with("SPELL_ABSORBED", spell)),
                    ..Self::spell_miss(spell, 1, Report::PeriodicDamage)?
                }
            } else if resist != 0 {
                Self::spell_miss(spell, 2, Report::PeriodicDamage)?
            } else {
                return None;
            };
            line.school = Some(school);
            return Some(line);
        }
        let word = if resist > 0 {
            Word::pair("RESIST", damage, resist)
        } else if absorb != 0 {
            Word::pair("ABSORB", damage, absorb)
        } else {
            Word::with("DAMAGE", damage)
        };
        Some(Self {
            family: "PERIODICAURADAMAGE",
            report: Report::PeriodicDamage,
            spell: Some(spell),
            amount: Some(damage),
            school: Some(school),
            trailers: Trailers {
                absorb,
                resist,
                ..Trailers::default()
            },
            word: Some(word),
        })
    }

    fn periodic_heal(spell: &'a str, amount: u32, worded: bool) -> Self {
        Self {
            family: "PERIODICAURAHEAL",
            report: Report::PeriodicBuff,
            spell: Some(spell),
            amount: Some(amount),
            school: None,
            trailers: Trailers::default(),
            word: worded.then(|| Word::pair("PERIODIC_HEAL", "", amount)),
        }
    }

    fn heal(spell: &'a str, hit: SpellHealLog) -> Self {
        Self {
            family: if hit.critical { "HEALEDCRIT" } else { "HEALED" },
            report: Report::SpellBuff,
            spell: Some(spell),
            amount: Some(hit.amount),
            school: None,
            trailers: Trailers::default(),
            word: Some(Word::pair(
                if hit.critical { "HEAL_CRIT" } else { "HEAL" },
                "",
                hit.amount,
            )),
        }
    }
}

fn spell_report(spell: &benilla_formats::SpellDisplay) -> Report {
    if spell.is_harmful() {
        Report::SpellDamage
    } else {
        Report::SpellBuff
    }
}

struct PacketFacts<'a> {
    state: &'a SharedState,
    catalogs: &'a ClientCatalogs,
    script: &'a UiScript,
}

enum Emission {
    Line(ChatEvent, Option<Word>),
    Feedback(combat::UnitCombat),
    Flash(u64),
    Info(String),
    ActionSpellSlots(u32),
}

fn short_periodic_heal(row: Option<&benilla_formats::SpellDuration>, level: u32) -> bool {
    row.is_some_and(|row| {
        let scaled = (level as i32)
            .wrapping_mul(row.per_level_ms)
            .wrapping_add(row.base_ms);
        scaled.min(row.max_ms) <= 30_000
    })
}

impl PacketFacts<'_> {
    fn class(&self, guid: u64) -> UnitClass {
        classify(self.state, &self.state.relations(self.catalogs), guid)
    }

    fn pair(&self, source: u64, target: u64) -> Option<(UnitClass, UnitClass)> {
        let live = self.state.relations(self.catalogs);
        let a = classify(self.state, &live, source);
        let b = classify(self.state, &live, target);
        (self.state.objects.object(target).is_some()
            && (a != UnitClass::Unknown || b != UnitClass::Unknown)
            && (self.in_range(source, a) || self.in_range(target, b)))
        .then_some((a, b))
    }

    fn formatted(
        &self,
        event: &'static str,
        key: &str,
        args: &[Arg<'_>],
        word: Option<Word>,
    ) -> Option<Emission> {
        let template = self.script.global_text(key);
        if template.is_empty() {
            return None;
        }
        let text = fill_exact(&template, args)?;
        Some(Emission::Line(
            ChatEvent {
                name: event,
                text,
                ..Default::default()
            },
            word,
        ))
    }

    fn held_unit(&self, guid: u64) -> bool {
        self.state
            .objects
            .object(guid)
            .is_some_and(|object| object.is_unit())
    }

    fn feedback_spell(&self, id: u32) -> bool {
        self.catalogs
            .spells
            .as_ref()
            .and_then(|spells| spells.catalog.get(id))
            .is_some_and(|spell| spell.attributes & 0x100 == 0)
    }

    fn periodic_heal_worded(&self, spell: &benilla_formats::SpellDisplay) -> bool {
        let me = self
            .state
            .objects
            .active_player()
            .and_then(|guid| self.state.objects.object(guid))
            .map(|record| &record.fields);
        let (race, class) = me.map_or((0, 0), |fields| {
            (
                fields.unit_race().unwrap_or(0),
                fields.unit_class().unwrap_or(0),
            )
        });
        let skill = self
            .catalogs
            .skill_lines
            .as_ref()
            .and_then(|lines| lines.spell_to_line(spell.id, race, class))
            .map_or(0, |line| skill_line_value(me, line));
        let row = self
            .catalogs
            .spells
            .as_ref()
            .and_then(|spells| spells.durations.get(spell.duration_index));
        short_periodic_heal(row, spell.skill_level(skill))
    }

    // The aura packet gates all presentation up front. Damage and heal send
    // the portrait feedback before their chat line, even for DO_NOT_DISPLAY.
    fn periodic_aura(&self, log: &PeriodicAuraLog) -> Vec<Emission> {
        let mut out = Vec::new();
        if !combat::periodic_spells(&self.state.cvars) || !self.held_unit(log.target) {
            return out;
        }
        let feedback = self.feedback_spell(log.spell_id);
        let spell = self.spell(log.spell_id);
        let worded = spell.is_some_and(|spell| self.periodic_heal_worded(spell));
        for tick in &log.ticks {
            let line = match *tick {
                PeriodicTick::Damage {
                    amount,
                    school,
                    absorb,
                    resist,
                } => {
                    if feedback {
                        let flags = u32::from(absorb != 0) * 0x20 + u32::from(resist != 0) * 0x40;
                        out.push(Emission::Feedback(combat::UnitCombat {
                            guid: log.target,
                            action: "WOUND",
                            flags: combat::descriptor(amount, flags),
                            amount,
                            school,
                        }));
                    }
                    let school = u8::try_from(school).unwrap_or(u8::MAX);
                    spell.and_then(|d| {
                        Line::periodic_damage(&d.name, amount, school, absorb, resist)
                    })
                }
                PeriodicTick::Heal { amount } => {
                    if feedback {
                        out.push(Emission::Feedback(combat::UnitCombat {
                            guid: log.target,
                            action: "HEAL",
                            flags: "",
                            amount,
                            school: 0,
                        }));
                    }
                    spell.map(|d| Line::periodic_heal(&d.name, amount, worded))
                }
                // Benilla has distinct power-gain and power-drain formatters.
                PeriodicTick::Energize { .. } | PeriodicTick::ManaLeech { .. } => {
                    out.extend(spell.and_then(|spell| self.periodic_power(log, tick, spell)));
                    continue;
                }
            };
            out.extend(line.and_then(|line| self.compose(log.caster, log.target, line)));
        }
        out
    }

    fn spell(&self, id: u32) -> Option<&benilla_formats::SpellDisplay> {
        self.catalogs
            .spells
            .as_ref()?
            .catalog
            .get(id)
            .filter(|spell| spell.attributes & 0x180 == 0 && !spell.name.is_empty())
    }

    fn in_range(&self, guid: u64, class: UnitClass) -> bool {
        self.in_display_radius(guid, class.display_range(self.state))
    }

    fn in_display_radius(&self, guid: u64, range: f32) -> bool {
        if range >= 100_000. {
            return true;
        }
        if range <= 0. {
            return false;
        }
        let objects = &self.state.objects;
        let position = |guid| objects.object(guid)?.pose().map(|pose| pose.position);
        let me = objects.active_player().and_then(position);
        match (me, position(guid)) {
            (Some(a), Some(b)) => {
                a.into_iter()
                    .zip(b)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f32>()
                    < range * range
            }
            _ => true,
        }
    }

    fn name(&self, guid: u64) -> String {
        let state = self.state;
        let held = state.objects.object(guid);
        let name = match held.map(|object| &object.fields) {
            Some(fields) if fields.object_type() == Some(ObjectType::GameObject) => state
                .gameobjects
                .of(fields)
                .map(|template| template.name.as_str()),
            Some(fields) if fields.is_item() => fields
                .object_entry()
                .and_then(|entry| state.casting_items.template(entry, 0, Ask::Read))
                .map(|item| item.name.as_str()),
            _ => state
                .names
                .resolve(&state.objects, guid, Ask::Event(&state.commands)),
        };
        name.filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if held.is_some_and(|object| object.is_unit()) {
                    self.script.unknown_object_text()
                } else {
                    let name = self.script.global_text("UNKNOWNOBJECT");
                    if name.is_empty() {
                        "UKNOWNOBJECT".to_owned()
                    } else {
                        name
                    }
                }
            })
    }

    fn compose(&self, source: u64, target: u64, mut line: Line<'_>) -> Option<Emission> {
        let (a, b) = self.pair(source, target)?;
        let a_me = a == UnitClass::Me;
        let b_me = b == UnitClass::Me;
        let key = format!(
            "{}{}{}",
            line.family,
            if a_me { "SELF" } else { "OTHER" },
            if b_me { "SELF" } else { "OTHER" }
        );
        let template = self.script.global_text(&key);
        if template.is_empty() {
            return None;
        }
        let attacker = self.name(source);
        let victim = self.name(target);
        let school = match line.school {
            Some(school) => {
                let word = self
                    .script
                    .global_text(&format!("SPELL_SCHOOL{school}_CAP"));
                if word.is_empty() {
                    return None;
                }
                Some(word)
            }
            None => None,
        };
        let subject = (!a_me).then_some(Arg::S(attacker.as_str()));
        let object = (!b_me).then_some(Arg::S(victim.as_str()));
        let spell = line.spell.map(Arg::S);
        let amount = line.amount.map(|amount| Arg::D(i64::from(amount)));
        let fields = match line.family {
            "PERIODICAURADAMAGE" => [
                object,
                amount,
                school.as_deref().map(Arg::S),
                subject,
                spell,
            ],
            "PERIODICAURAHEAL" => [object, amount, subject, spell, None],
            _ => [
                subject,
                spell,
                object,
                amount,
                if line.family.ends_with("SCHOOL") {
                    school.as_deref().map(Arg::S)
                } else {
                    None
                },
            ],
        };
        let args: Vec<_> = fields.into_iter().flatten().collect();
        let mut text = fill_exact(&template, &args)?;
        line.trailers.append(self.script, &mut text);
        let word = if b_me {
            line.word.take().map(|mut word| {
                if matches!(word.key, "HEAL" | "HEAL_CRIT" | "PERIODIC_HEAL") {
                    word.data = Some(attacker);
                }
                word
            })
        } else {
            None
        };
        Some(Emission::Line(
            ChatEvent {
                name: chat_event(a, b, line.report),
                text,
                ..Default::default()
            },
            word,
        ))
    }
}

impl NativeSession {
    fn capture_combat(
        &self,
        compose: impl FnOnce(PacketFacts<'_>) -> Vec<Emission>,
    ) -> Vec<Emission> {
        if !self.arrived || self.interface_covered {
            return Vec::new();
        }
        self.compose_in_world_vm(compose)
    }

    fn compose_in_world_vm(
        &self,
        compose: impl FnOnce(PacketFacts<'_>) -> Vec<Emission>,
    ) -> Vec<Emission> {
        let Some(ui) = self.world_ui.as_ref() else {
            return Vec::new();
        };
        let state = self.shared.borrow();
        compose(PacketFacts {
            state: &state,
            catalogs: &self.catalogs,
            script: &ui.script,
        })
    }

    pub(super) fn observe_combat_chat(&mut self, event: &SessionEvent) {
        if let SessionEvent::XpGain(xp) = event {
            let state = self.shared.borrow();
            if xp.kill && state.objects.self_guid() != Some(xp.victim) {
                if let Some(victim) = state
                    .objects
                    .object(xp.victim)
                    .filter(|victim| victim.is_unit())
                {
                    self.chat_feed
                        .xp_awarded
                        .insert(xp.victim, victim.allocation);
                }
            }
        }
        if let SessionEvent::AttackerState(hit) = event {
            let landed = {
                let state = self.shared.borrow();
                let mut swing = *hit;
                swing.mark_full_block(
                    state.objects.object(swing.victim).is_some_and(|o| o.is_unit()),
                );
                state.objects.self_guid() == Some(swing.attacker) && swing.victim_state == 1
            };
            if let Some(ui) = self.world_ui.as_mut().filter(|_| landed) {
                // The swing log's own tutorial step (0x629b1a), before emitting its feedback.
                ui.script.hosted(&mut ui.host, |script| {
                    crate::client::host::trigger_tutorial(
                        script,
                        &self.shared,
                        crate::client::tutorial::id::SPELLS_AND_ABILITIES,
                    );
                });
            }
        }
        let emissions = self.capture_combat(|ctx| {
            if let SessionEvent::PeriodicAuraLog(log) = event {
                return ctx.periodic_aura(log);
            }
            let state = ctx.state;
            let mut lines = Vec::new();
            let mut push = |source, target, line: Option<Line<'_>>| {
                if let Some(result) = line.and_then(|line| ctx.compose(source, target, line)) {
                    lines.push(result);
                }
            };
            match event {
                SessionEvent::AttackerState(hit) => {
                    let held = state
                        .objects
                        .object(hit.victim)
                        .is_some_and(|object| object.is_unit());
                    push(hit.attacker, hit.victim, Line::melee(*hit, held));
                }
                SessionEvent::SpellDamageLog(hit) => {
                    let me = state.objects.active_player();
                    let split_from_me = me == Some(hit.attacker) && me != Some(hit.target);
                    push(
                        hit.attacker,
                        hit.target,
                        ctx.spell(hit.spell_id).and_then(|spell| {
                            Line::damage(
                                spell,
                                *hit,
                                split_from_me,
                                combat::periodic_spells(&state.cvars),
                            )
                        }),
                    );
                }
                SessionEvent::SpellHealLog(hit) => {
                    push(
                        hit.healer,
                        hit.target,
                        ctx.spell(hit.spell_id)
                            .map(|spell| Line::heal(&spell.name, *hit)),
                    );
                }
                SessionEvent::SpellLogMiss(miss) if !miss.extended => {
                    if let Some(spell) = ctx.spell(miss.spell_id) {
                        for &(guid, reason) in &miss.misses {
                            push(
                                miss.caster,
                                guid,
                                Line::spell_miss(&spell.name, reason, Report::SpellLogMiss),
                            );
                        }
                    }
                }
                SessionEvent::SpellGo {
                    caster,
                    item_caster,
                    unit_caster,
                    spell_id,
                    misses,
                    ..
                } if !misses.is_empty() => {
                    // Travelling spell misses belong to missile arrival, outside the packet path.
                    if let Some(spell) = ctx.spell(*spell_id).filter(|spell| spell.speed == 0.) {
                        let first = item_caster.unwrap_or(*caster);
                        let caster = state
                            .objects
                            .object(first)
                            .filter(|object| {
                                object.is_unit()
                                    || object.fields.object_type() == Some(ObjectType::GameObject)
                            })
                            .map_or(*unit_caster, |_| first);
                        for miss in misses {
                            let report = spell_report(spell);
                            push(
                                caster,
                                miss.target,
                                Line::spell_miss(&spell.name, miss.info, report),
                            );
                            if miss.info == 11 {
                                push(
                                    caster,
                                    *unit_caster,
                                    Line::spell_miss(&spell.name, miss.reflect_result, report),
                                );
                            }
                        }
                    }
                }
                SessionEvent::SpellEnergizeLog(log) => lines.extend(ctx.spell_energize(log)),
                SessionEvent::ProcResist(log) => lines.extend(ctx.record_outcome(log, false)),
                SessionEvent::SpellOrDamageImmune(log) => {
                    lines.extend(ctx.record_outcome(log, true))
                }
                SessionEvent::SpellDispelLog(log) => lines.extend(ctx.record_dispel(log)),
                SessionEvent::DispelFailed(log) => lines.extend(ctx.record_dispel_failed(log)),
                SessionEvent::EnchantmentLog(log) => lines.extend(ctx.record_enchantment(*log)),
                SessionEvent::SpellLogExecute(log) => {
                    use benilla_protocol::messages::ExecuteLog;
                    if matches!(log.effects.as_slice(), [(3, rows)] if rows.is_empty()) {
                        lines.extend(ctx.record_cast(log.caster, log.spell_id, None));
                    }
                    for (effect, rows) in &log.effects {
                        for row in rows {
                            lines.extend(match row {
                                ExecuteLog::PowerDrain { .. } => {
                                    ctx.execute_power_drain(log.caster, log.spell_id, row)
                                }
                                _ => {
                                    ctx.record_execute_row(log.caster, log.spell_id, *effect, *row)
                                }
                            });
                        }
                    }
                }
                _ => lines.extend(ctx.extra_packet(event)),
            }
            lines
        });
        self.emit_combat(emissions);
    }

    /// Projectile feedback comes from the missile's actual arrival, unlike a
    /// speed-zero cast whose miss is delivered at SPELL_GO packet dispatch.
    pub(crate) fn emit_missile_miss(&mut self, caster: u64, target: u64, spell_id: u32, code: u8) {
        let emissions = self.capture_combat(|ctx| {
            let mut out = Vec::new();
            if ctx.held_unit(target) {
                if ctx.feedback_spell(spell_id) {
                    out.extend(combat::spell_miss_feedback(target, code).map(Emission::Feedback));
                }
                out.extend(ctx.spell(spell_id).and_then(|spell| {
                    let line = Line::spell_miss(&spell.name, code, spell_report(spell))?;
                    ctx.compose(caster, target, line)
                }));
            }
            out
        });
        self.emit_combat(emissions);
    }

    fn emit_combat(&mut self, emissions: Vec<Emission>) {
        for emission in emissions {
            match emission {
                Emission::Line(line, word) => {
                    self.fire_chat_lines(vec![line]);
                    if let (Some(word), Some(ui)) = (word, &mut self.world_ui) {
                        ui.script.hosted(&mut ui.host, |script| word.fire(script));
                    }
                }
                Emission::Feedback(feedback) => {
                    if let Some(ui) = &mut self.world_ui {
                        ui.script
                            .hosted(&mut ui.host, |script| combat::fire(script, feedback));
                    }
                }
                Emission::Flash(guid) => {
                    if let Some(ui) = &mut self.world_ui {
                        ui.script.flash_nameplate(guid);
                    }
                }
                Emission::ActionSpellSlots(spell) => {
                    if let Some(ui) = &mut self.world_ui {
                        ui.script
                            .host_out(|script| ui.host.notify_aura_spell_slots(script, spell));
                    }
                }
                Emission::Info(text) => {
                    if let Some(ui) = &mut self.world_ui {
                        ui.script.hosted(&mut ui.host, |script| {
                            script.fire_event("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)])
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
