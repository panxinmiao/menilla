//! Stock combat chat for swings and direct spells. Source: pinned Benilla
//! combat_log/chat.rs, combat_log/chat/spell.rs and ui_chat/combat.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{
    messages::{AttackerState, ObjectType, SpellDamageLog, SpellHealLog},
    SessionEvent,
};
use benilla_ui::{
    script::{ScriptValue, UiScript},
    strings::{fill_exact, Arg},
};

use super::{feed::ChatEvent, ClientCatalogs, NativeSession, SharedState};
use crate::client::{query_cache::Ask, relations::LiveRelations};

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
    word: Word,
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
            word: Word::bare(word),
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
            word,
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
            word: Word::with(word, spell),
        })
    }

    fn damage(
        spell: &'a benilla_formats::SpellDisplay,
        hit: SpellDamageLog,
        split_from_me: bool,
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
                word: Word::with("SPLIT_DAMAGE", hit.damage),
            });
        }
        if hit.periodic {
            return None;
        }
        if hit.damage == 0 {
            let mut line = if hit.absorb != 0 {
                Self {
                    family: "SPELLLOGABSORB",
                    word: Word::with("SPELL_ABSORBED", name),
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
            word,
            trailers: Trailers {
                absorb: hit.absorb,
                resist: hit.resist,
                blocked: hit.blocked,
                hit_info: 0,
            },
        })
    }

    fn heal(spell: &'a str, hit: SpellHealLog) -> Self {
        Self {
            family: if hit.critical { "HEALEDCRIT" } else { "HEALED" },
            report: Report::SpellBuff,
            spell: Some(spell),
            amount: Some(hit.amount),
            school: None,
            trailers: Trailers::default(),
            word: Word::pair(
                if hit.critical { "HEAL_CRIT" } else { "HEAL" },
                "",
                hit.amount,
            ),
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

impl PacketFacts<'_> {
    fn spell(&self, id: u32) -> Option<&benilla_formats::SpellDisplay> {
        self.catalogs
            .spells
            .as_ref()?
            .catalog
            .get(id)
            .filter(|spell| spell.attributes & 0x180 == 0 && !spell.name.is_empty())
    }

    fn in_range(&self, guid: u64, class: UnitClass) -> bool {
        let range = class.display_range(self.state);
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

    fn compose(
        &self,
        source: u64,
        target: u64,
        mut line: Line<'_>,
    ) -> Option<(ChatEvent, Option<Word>)> {
        let live = self.state.relations(self.catalogs);
        let a = classify(self.state, &live, source);
        let b = classify(self.state, &live, target);
        if (a == UnitClass::Unknown && b == UnitClass::Unknown)
            || self.state.objects.object(target).is_none()
            || !(self.in_range(source, a) || self.in_range(target, b))
        {
            return None;
        }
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
        let mut args = Vec::with_capacity(5);
        if !a_me {
            args.push(Arg::S(&attacker));
        }
        if let Some(spell) = line.spell {
            args.push(Arg::S(spell));
        }
        if !b_me {
            args.push(Arg::S(&victim));
        }
        if let Some(amount) = line.amount {
            args.push(Arg::D(i64::from(amount)));
        }
        if line.family.ends_with("SCHOOL") {
            args.push(Arg::S(school.as_deref()?));
        }
        let mut text = fill_exact(&template, &args)?;
        line.trailers.append(self.script, &mut text);
        if matches!(line.word.key, "HEAL" | "HEAL_CRIT") {
            line.word.data = Some(attacker);
        }
        Some((
            ChatEvent {
                name: chat_event(a, b, line.report),
                text,
                ..Default::default()
            },
            b_me.then_some(line.word),
        ))
    }
}

impl NativeSession {
    pub(super) fn observe_combat_chat(&mut self, event: &SessionEvent) {
        let Some(ui) = self
            .world_ui
            .as_ref()
            .filter(|_| self.arrived && !self.interface_covered)
        else {
            return;
        };
        let lines = {
            let state = self.shared.borrow();
            let ctx = PacketFacts {
                state: &state,
                catalogs: &self.catalogs,
                script: &ui.script,
            };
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
                        ctx.spell(hit.spell_id)
                            .and_then(|spell| Line::damage(spell, *hit, split_from_me)),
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
                _ => {}
            }
            lines
        };
        for (line, word) in lines {
            self.fire_chat_lines(vec![line]);
            if let (Some(word), Some(ui)) = (word, &mut self.world_ui) {
                ui.script.hosted(&mut ui.host, |script| word.fire(script));
            }
        }
    }
}

#[cfg(test)]
mod tests;
