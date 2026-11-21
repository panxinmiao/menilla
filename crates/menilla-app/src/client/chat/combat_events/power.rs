//! Power gain, drain and leech formatters (pinned Benilla combat_log/chat/spell.rs).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_formats::SpellDisplay;
use benilla_protocol::messages::{
    power_display_scale, ExecuteLog, OwnerFallback, PeriodicAuraLog, PeriodicTick, SpellEnergizeLog,
};
use benilla_ui::strings::Arg;

use super::{chat_event, spell_report, Emission, PacketFacts, Report, UnitClass, Word};

const HAPPINESS: u32 = 4;

/// The client narrows the multiplier threshold to 2^-22 ([0x8029d4]).
const LEECH_EPSILON: f32 = 1.0 / 4_194_304.0;

#[derive(Clone, Copy)]
struct Power {
    kind: u32,
    raw: u32,
}

impl Power {
    fn shown(self) -> i64 {
        i64::from(self.raw / power_display_scale(self.kind))
    }

    /// The five-entry noun table at 0x85645c. Happiness has a noun but no floating word.
    fn noun_key(self) -> Option<&'static str> {
        [
            "MANA_POINTS",
            "RAGE_POINTS",
            "FOCUS_POINTS",
            "ENERGY_POINTS",
            "HAPPINESS_POINTS",
        ]
        .get(self.kind as usize)
        .copied()
    }

    fn word(self, amount: i64) -> Option<Word> {
        let key = ["MANA", "RAGE", "FOCUS", "ENERGY"]
            .get(self.kind as usize)
            .copied()?;
        Some(Word::with(key, amount))
    }

    /// The packet's aura-64 arm divides before calling the shared drain formatter,
    /// which performs its own divide. This affects non-mana leech amounts.
    fn periodic_leech(self) -> Self {
        Self {
            raw: self.raw / power_display_scale(self.kind),
            ..self
        }
    }
}

fn person(class: UnitClass) -> &'static str {
    if class == UnitClass::Me {
        "SELF"
    } else {
        "OTHER"
    }
}

/// 0x627a8f..0x627ac9 narrows the product to f32, doubles it, biases toward zero
/// by half a unit on the product's sign, converts half-to-even, and shifts once.
fn rounded_product(amount: u32, multiplier: f32) -> i32 {
    let product = (f64::from(amount) * f64::from(multiplier)) as f32;
    let biased = f64::from(product).mul_add(2.0, if product < 0.0 { 0.5 } else { -0.5 });
    (biased.round_ties_even() as i32) >> 1
}

impl PacketFacts<'_> {
    pub(super) fn spell_energize(&self, log: &SpellEnergizeLog) -> Option<Emission> {
        let spell = self.spell(log.spell_id)?;
        self.power_gain(
            log.caster,
            log.target,
            spell,
            Power {
                kind: log.power,
                raw: log.amount,
            },
            false,
        )
    }

    /// The aura packet already applied its CVar and held-target gate. Its power legs
    /// never emit UNIT_COMBAT; leech can still raise the target's floating word.
    pub(super) fn periodic_power(
        &self,
        log: &PeriodicAuraLog,
        tick: &PeriodicTick,
        spell: &SpellDisplay,
    ) -> Option<Emission> {
        match *tick {
            PeriodicTick::Energize { power, amount } => self.power_gain(
                log.caster,
                log.target,
                spell,
                Power {
                    kind: power,
                    raw: amount,
                },
                true,
            ),
            PeriodicTick::ManaLeech {
                power,
                amount,
                multiplier,
            } => self.power_drain(
                log.caster,
                log.target,
                spell,
                Power {
                    kind: power,
                    raw: amount,
                }
                .periodic_leech(),
                multiplier,
                true,
            ),
            _ => None,
        }
    }

    pub(super) fn execute_power_drain(
        &self,
        caster: u64,
        spell_id: u32,
        row: &ExecuteLog,
    ) -> Option<Emission> {
        let ExecuteLog::PowerDrain {
            target,
            amount,
            power,
            multiplier,
        } = *row
        else {
            return None;
        };
        self.power_drain(
            caster,
            target,
            self.spell(spell_id)?,
            Power {
                kind: power,
                raw: amount,
            },
            multiplier,
            false,
        )
    }

    fn power_gain(
        &self,
        caster: u64,
        target: u64,
        spell: &SpellDisplay,
        power: Power,
        periodic: bool,
    ) -> Option<Emission> {
        let (a, b) = self.pair(caster, target)?;
        let noun = self.script.global_text(power.noun_key()?);
        if noun.is_empty() {
            return None;
        }
        let amount = power.shown();
        let source = (a != UnitClass::Me).then(|| self.name(caster));
        let recipient = (b != UnitClass::Me).then(|| self.name(target));
        let args: Vec<_> = [
            recipient.as_deref().map(Arg::S),
            Some(Arg::D(amount)),
            Some(Arg::S(&noun)),
            source.as_deref().map(Arg::S),
            Some(Arg::S(&spell.name)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let event = if periodic {
            chat_event(a, a, Report::PeriodicBuff)
        } else {
            chat_event(a, b, Report::SpellBuff)
        };
        let word = if !periodic && b == UnitClass::Me {
            power.word(amount)
        } else {
            None
        };
        let key = format!("POWERGAIN{}{}", person(a), person(b));
        self.formatted(event, &key, &args, word)
    }

    fn power_drain(
        &self,
        caster: u64,
        target: u64,
        spell: &SpellDisplay,
        power: Power,
        multiplier: f32,
        periodic: bool,
    ) -> Option<Emission> {
        // The special owner/pet sentence gets the first chance at a happiness drain.
        // If it cannot emit, the generic formatter takes the happiness noun.
        if power.kind == HAPPINESS {
            if let Some(line) = self.happiness_drain(target, power.shown()) {
                return Some(line);
            }
        }
        let (a, b) = self.pair(caster, target)?;
        let noun = self.script.global_text(power.noun_key()?);
        let amount = power.shown();
        if noun.is_empty() || amount == 0 {
            return None;
        }
        let source = (a != UnitClass::Me).then(|| self.name(caster));
        let recipient = (b != UnitClass::Me).then(|| self.name(target));
        let subject = source.as_deref().map(Arg::S);
        let mut args: Vec<_> = [
            subject,
            Some(Arg::S(&spell.name)),
            Some(Arg::D(amount)),
            Some(Arg::S(&noun)),
            recipient.as_deref().map(Arg::S),
        ]
        .into_iter()
        .flatten()
        .collect();
        let family = if multiplier.abs() >= LEECH_EPSILON {
            let gain = i64::from(rounded_product(power.raw, multiplier))
                / i64::from(power_display_scale(power.kind));
            args.extend(subject);
            args.push(Arg::D(gain));
            args.push(Arg::S(&noun));
            "SPELLPOWERLEECH"
        } else {
            "SPELLPOWERDRAIN"
        };
        // For periodic power records the caster's class picks the row, not the recipient's.
        let event = if periodic {
            let report = if spell.is_harmful() {
                Report::PeriodicDamage
            } else {
                Report::PeriodicBuff
            };
            chat_event(a, a, report)
        } else {
            chat_event(a, b, spell_report(spell))
        };
        let word = if b == UnitClass::Me {
            power.word(-amount)
        } else {
            None
        };
        let key = format!("{family}{}{}", person(a), person(b));
        self.formatted(event, &key, &args, word)
    }

    fn happiness_drain(&self, pet: u64, amount: i64) -> Option<Emission> {
        let fields = &self.state.objects.object(pet)?.fields;
        let owner = fields.unit_owner(OwnerFallback::CreatedBy)?;
        let (owner_class, _) = self.pair(owner, pet)?;
        let pet_name = self.name(pet);
        let owner_name = (owner_class != UnitClass::Me).then(|| self.name(owner));
        let args: Vec<_> = [
            owner_name.as_deref().map(Arg::S),
            Some(Arg::S(&pet_name)),
            Some(Arg::D(amount)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let key = format!("SPELLHAPPINESSDRAIN{}", person(owner_class));
        self.formatted("CHAT_MSG_COMBAT_MISC_INFO", &key, &args, None)
    }
}

#[cfg(test)]
mod tests;
