//! Pinned Benilla combat_log/chat.rs and ui_chat/feed.rs: packet-only outcomes.
use super::*;

pub(super) fn death_event(class: UnitClass) -> &'static str {
    if matches!(
        class,
        UnitClass::Me
            | UnitClass::MyPet
            | UnitClass::Party
            | UnitClass::PartyPet
            | UnitClass::FriendlyPlayer
            | UnitClass::FriendlyPet
    ) {
        "CHAT_MSG_COMBAT_FRIENDLY_DEATH"
    } else {
        "CHAT_MSG_COMBAT_HOSTILE_DEATH"
    }
}

pub(super) fn person(class: UnitClass) -> &'static str {
    if class == UnitClass::Me {
        "SELF"
    } else {
        "OTHER"
    }
}

const XP: &str = "CHAT_MSG_COMBAT_XP_GAIN";
const HONOR: &str = "CHAT_MSG_COMBAT_HONOR_GAIN";
const MISC: &str = "CHAT_MSG_COMBAT_MISC_INFO";

impl PacketFacts<'_> {
    pub(super) fn extra_packet(&self, event: &SessionEvent) -> Vec<Emission> {
        use SessionEvent::*;
        match event {
            DamageShield(s) => {
                let mut out: Vec<_> = self
                    .damage_shield(s.victim, s.attacker, s.damage, s.school)
                    .into_iter()
                    .collect();
                out.push(Emission::Feedback(combat::UnitCombat {
                    guid: s.attacker,
                    action: "WOUND",
                    flags: "",
                    amount: s.damage,
                    school: s.school,
                }));
                out
            }
            EnvironmentalDamageLog(e) => self.environment(e),
            PartyKillLog(k) => self.party_kill(k.killer, k.victim).into_iter().collect(),
            SpellInstaKillLog(k) => self
                .instant_kill(k.victim, k.spell_id)
                .into_iter()
                .collect(),
            DurabilityDamageDeath => self
                .formatted(MISC, "DURABILITYDAMAGE_DEATH", &[], None)
                .into_iter()
                .collect(),
            XpGain(x) => self.xp(x).into_iter().collect(),
            PvpCredit(credit) => self.honor(credit).into_iter().collect(),
            ExplorationXp(x) => self.explored(x.area_id, x.xp),
            _ => Vec::new(),
        }
    }

    fn damage_shield(
        &self,
        bearer: u64,
        struck: u64,
        damage: u32,
        school: u32,
    ) -> Option<Emission> {
        if damage == 0 {
            return None;
        }
        let (a, b) = self.pair(bearer, struck)?;
        let school_word = self
            .script
            .global_text(&format!("SPELL_SCHOOL{school}_CAP"));
        if school_word.is_empty() {
            return None;
        }
        let names = (self.name(bearer), self.name(struck));
        let key = format!("DAMAGESHIELD{}{}", person(a), person(b));
        let args: Vec<_> = [
            (a != UnitClass::Me).then_some(Arg::S(&names.0)),
            Some(Arg::D(i64::from(damage))),
            Some(Arg::S(&school_word)),
            (b != UnitClass::Me).then_some(Arg::S(&names.1)),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.formatted(
            chat_event(a, b, Report::SpellLogMiss),
            &key,
            &args,
            (b == UnitClass::Me).then(|| Word::with("DAMAGE_SHIELD", damage)),
        )
    }

    fn environment(&self, e: &benilla_protocol::messages::EnvironmentalDamageLog) -> Vec<Emission> {
        let mut out = Vec::new();
        if !self.held_unit(e.victim) || (e.damage == 0 && e.absorb == 0 && e.resist == 0) {
            return out;
        }
        let kinds = [
            ("FATIGUE", 0),
            ("DROWNING", 0),
            ("FALLING", 0),
            ("LAVA", 2),
            ("SLIME", 3),
            ("FIRE", 2),
        ];
        let Some(&(kind, school)) = kinds.get(usize::from(e.damage_type)) else {
            return out;
        };
        let class = self.class(e.victim);
        if self.in_range(e.victim, class) {
            out.push(Emission::Flash(e.victim));
            let name = self.name(e.victim);
            let key = format!("VSENVIRONMENTALDAMAGE_{kind}_{}", person(class));
            let amount = Arg::D(i64::from(e.damage));
            let other = [Arg::S(&name), amount];
            let me = class == UnitClass::Me;
            let word = me.then(|| {
                if e.resist > 0 {
                    Word::pair("RESIST", e.damage, e.resist)
                } else if e.absorb != 0 {
                    Word::pair("ABSORB", e.damage, e.absorb)
                } else {
                    Word::with("DAMAGE", e.damage)
                }
            });
            if let Some(Emission::Line(mut line, word)) = self.formatted(
                chat_event(class, class, Report::Hit),
                &key,
                if me { &other[1..] } else { &other },
                word,
            ) {
                Trailers {
                    absorb: e.absorb,
                    resist: e.resist,
                    ..Default::default()
                }
                .append(self.script, &mut line.text);
                out.push(Emission::Line(line, word));
            }
        }
        if self.state.objects.active_player() == Some(e.victim) {
            let marks = (u32::from(e.absorb != 0) * 0x20) | (u32::from(e.resist != 0) * 0x40);
            out.push(Emission::Feedback(combat::UnitCombat {
                guid: e.victim,
                action: "WOUND",
                flags: combat::descriptor(e.damage, marks),
                amount: e.damage,
                school,
            }));
        }
        out
    }

    fn party_kill(&self, killer: u64, victim: u64) -> Option<Emission> {
        self.state.objects.object(victim)?;
        // The sentence's first name is the victim, then the party killer if needed.
        let (a, b) = self.pair(killer, victim)?;
        let key = match a {
            UnitClass::Me => "SELFKILLOTHER",
            UnitClass::Party => "PARTYKILLOTHER",
            _ => return None,
        };
        let victim_name = self.name(victim);
        let killer_name = self.name(killer);
        let args = [Arg::S(&victim_name), Arg::S(&killer_name)];
        self.formatted(
            death_event(b),
            key,
            if a == UnitClass::Me {
                &args[..1]
            } else {
                &args
            },
            None,
        )
    }

    fn instant_kill(&self, victim: u64, spell: u32) -> Option<Emission> {
        if !self.held_unit(victim) {
            return None;
        }
        let (class, _) = self.pair(victim, victim)?;
        let spell = &self.spell(spell)?.name;
        let name = self.name(victim);
        let args = [Arg::S(&name), Arg::S(spell)];
        self.formatted(
            chat_event(class, class, Report::SpellDamage),
            &format!("INSTAKILL{}", person(class)),
            if class == UnitClass::Me {
                &args[1..]
            } else {
                &args
            },
            None,
        )
    }

    fn xp(&self, x: &benilla_protocol::messages::XpGain) -> Option<Emission> {
        if x.victim == self.state.objects.self_guid().unwrap_or(0) {
            return self.formatted(
                XP,
                "COMBATLOG_XPLOSS_FIRSTPERSON_UNNAMED",
                &[Arg::D(i64::from((x.total as i32).wrapping_neg()))],
                None,
            );
        }
        if !x.kill || !self.held_unit(x.victim) {
            return self.formatted(
                XP,
                "COMBATLOG_XPGAIN_FIRSTPERSON_UNNAMED",
                &[Arg::D(i64::from(x.total))],
                None,
            );
        }
        if x.total == 0 {
            return None;
        }
        let player = self
            .state
            .objects
            .object(self.state.objects.active_player()?)?;
        let rest = player.fields.player_rest_state().unwrap_or(0);
        let row = self
            .catalogs
            .exhaustion
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.0 == rest));
        let name = self.name(x.victim);
        let mut args = vec![Arg::S(&name), Arg::D(i64::from(x.total))];
        let bonus;
        let (key, xp) = if let Some((_, label, _)) = row.filter(|(_, _, factor)| {
            const EPSILON: f64 = 1. / 4_194_304.;
            factor.abs() >= EPSILON && (factor - 1.).abs() >= EPSILON
        }) {
            let key = match rest {
                1 => "COMBATLOG_XPGAIN_EXHAUSTION1",
                2 => "COMBATLOG_XPGAIN_EXHAUSTION2",
                4 => "COMBATLOG_XPGAIN_EXHAUSTION4",
                5 => "COMBATLOG_XPGAIN_EXHAUSTION5",
                _ => return None,
            };
            bonus = format!("{:+}", x.total.wrapping_sub(x.base) as i32);
            args.extend([Arg::S(&bonus), Arg::S(label)]);
            (key, x.base)
        } else {
            ("COMBATLOG_XPGAIN_FIRSTPERSON", x.total)
        };
        let xp = xp as i32;
        let split = benilla_ui::script::ftol(f64::from(xp) / f64::from(x.group));
        let suffix = match split.cmp(&xp) {
            std::cmp::Ordering::Equal => "",
            std::cmp::Ordering::Less => "_GROUP",
            std::cmp::Ordering::Greater => "_RAID",
        };
        if !suffix.is_empty() {
            args.push(Arg::D(i64::from(xp.wrapping_sub(split).wrapping_abs())));
        }
        self.formatted(XP, &format!("{key}{suffix}"), &args, None)
    }

    fn honor(&self, credit: &benilla_protocol::messages::PvpCredit) -> Option<Emission> {
        let player = self.state.objects.active_player()?;
        let female = self
            .state
            .objects
            .object(player)
            .is_some_and(|player| player.fields.unit_gender() == Some(1));
        let word = Some(Word::with("HONOR_GAINED", credit.honor));
        if credit.victim_guid == 0 {
            return self.formatted(
                HONOR,
                "COMBATLOG_HONORAWARD",
                &[Arg::D(i64::from(credit.honor))],
                word,
            );
        }
        let target = self
            .state
            .objects
            .object(credit.victim_guid)
            .filter(|obj| obj.is_unit())?;
        let name = self.name(credit.victim_guid);
        if credit.honor <= 0 {
            return self.formatted(HONOR, "COMBATLOG_DISHONORGAIN", &[Arg::S(&name)], word);
        }
        let group = self
            .catalogs
            .factions
            .template(target.fields.unit_faction_template()?)?
            .group_mask;
        let side = if group & 4 != 0 {
            0
        } else if group & 2 != 0 {
            1
        } else {
            return None;
        };
        let rank = self
            .script
            .pvp_rank_title(u8::try_from(credit.victim_rank).unwrap_or(0), side, female)
            .unwrap_or_default();
        self.formatted(
            HONOR,
            "COMBATLOG_HONORGAIN",
            &[
                Arg::S(&name),
                Arg::S(&rank),
                Arg::D(i64::from(credit.honor)),
            ],
            word,
        )
    }

    fn explored(&self, area: u32, xp: u32) -> Vec<Emission> {
        let Some(name) = self.catalogs.areas.name(area) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let key = self.script.global_text("ERR_ZONE_EXPLORED");
        if !key.is_empty() {
            out.extend(fill_exact(&key, &[Arg::S(name)]).map(Emission::Info));
        }
        if xp > 0 {
            out.extend(self.formatted(
                "CHAT_MSG_SYSTEM",
                "ERR_ZONE_EXPLORED_XP",
                &[Arg::S(name), Arg::D(i64::from(xp))],
                None,
            ));
        }
        out
    }
}

impl NativeSession {
    pub(in crate::client) fn emit_reputation_rank(&mut self, name: &str, rank: u8, female: bool) {
        let emissions = self.capture_combat(|ctx| {
            let label = benilla_ui::strings::standing_label(
                benilla_ui::strings::Strings::Vm(ctx.script.lua()),
                u32::from(rank.min(7)),
                female,
            );
            ctx.formatted(
                "CHAT_MSG_SYSTEM",
                "FACTION_STANDING_CHANGED",
                &[Arg::S(&label), Arg::S(name)],
                None,
            )
            .into_iter()
            .collect()
        });
        self.emit_combat(emissions);
    }

    pub(in crate::client) fn emit_reputation_delta(&mut self, name: &str, old: i32, standing: i32) {
        let delta = standing.wrapping_sub(old);
        let emissions = self.capture_combat(|ctx| {
            ctx.formatted(
                "CHAT_MSG_COMBAT_FACTION_CHANGE",
                if delta > 0 {
                    "FACTION_STANDING_INCREASED"
                } else {
                    "FACTION_STANDING_DECREASED"
                },
                &[Arg::S(name), Arg::D(i64::from(delta).abs())],
                Some(Word::pair("FACTION", name, delta)),
            )
            .into_iter()
            .collect()
        });
        self.emit_combat(emissions);
    }
}

#[cfg(test)]
mod tests;
