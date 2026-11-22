//! The original health, aura and pet field watchers in Benilla ui_chat/combat/watch.rs.
use benilla_protocol::{
    field::{FIELD_UNIT_AURAAPPLICATIONS, FIELD_UNIT_BYTES_1},
    messages::UNIT_AURA_SLOTS,
};
use menilla_session::world::{ObjectNotice, ObjectWorld};

use super::{
    outcomes::{death_event, person},
    *,
};
use crate::client::auras::{AuraWatch, AURA_WATCH_SPAN};

const SLOTS: usize = UNIT_AURA_SLOTS as usize;

pub(in crate::client) enum FieldLine {
    Stacks {
        guid: u64,
        word: usize,
        old: u32,
        new: u32,
    },
    Loyalty {
        guid: u64,
        gained: bool,
    },
}

pub(in crate::client) fn field_line(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
) -> Option<(u16, FieldLine)> {
    let ObjectNotice::Field {
        guid,
        kind,
        index,
        old,
        new,
        ..
    } = *notice
    else {
        return None;
    };
    if !matches!(kind, ObjectType::Unit | ObjectType::Player) || !objects.object(guid)?.is_unit() {
        return None;
    }
    if (FIELD_UNIT_AURAAPPLICATIONS..FIELD_UNIT_AURAAPPLICATIONS + SLOTS as u16 / 4)
        .contains(&index)
    {
        Some((
            index,
            FieldLine::Stacks {
                guid,
                word: usize::from(index - FIELD_UNIT_AURAAPPLICATIONS),
                old,
                new,
            },
        ))
    } else if index == FIELD_UNIT_BYTES_1 {
        let (before, level) = ((old >> 8) as u8, (new >> 8) as u8);
        (before != level && before != 0 && level != 0).then_some((
            index,
            FieldLine::Loyalty {
                guid,
                gained: level > before,
            },
        ))
    } else {
        None
    }
}

fn held(words: &[u32; AURA_WATCH_SPAN], slot: usize) -> Option<u32> {
    let flags = (words[SLOTS + slot / 8] >> ((slot % 8) * 4)) & 0xe;
    (words[slot] != 0 && flags != 0).then_some(words[slot])
}

fn fade_event(class: UnitClass) -> &'static str {
    use UnitClass::*;
    match class {
        Me | MyPet => "CHAT_MSG_SPELL_AURA_GONE_SELF",
        Party | PartyPet => "CHAT_MSG_SPELL_AURA_GONE_PARTY",
        _ => "CHAT_MSG_SPELL_AURA_GONE_OTHER",
    }
}

impl PacketFacts<'_> {
    fn aura_watch(&self, watch: &AuraWatch, show_lines: bool) -> Vec<Emission> {
        if !self
            .state
            .objects
            .object(watch.guid)
            .is_some_and(|obj| obj.allocation == watch.allocation)
        {
            return Vec::new();
        }
        let class = self.class(watch.guid);
        let mine = self.state.objects.self_guid() == Some(watch.guid);
        let show_lines = show_lines && self.in_range(watch.guid, class);
        if !show_lines && !mine {
            return Vec::new();
        }
        let name = show_lines.then(|| self.name(watch.guid));
        let mut out = Vec::new();
        for removing in [true, false] {
            let (before, after) = if removing {
                (&watch.new, &watch.old)
            } else {
                (&watch.old, &watch.new)
            };
            for slot in 0..SLOTS {
                let Some(id) = held(after, slot).filter(|&id| held(before, slot) != Some(id))
                else {
                    continue;
                };
                if removing && mine {
                    out.push(Emission::ActionSpellSlots(id));
                }
                if let Some(name) = name
                    .as_deref()
                    .filter(|_| !removing || watch.health as i32 > 0)
                {
                    out.extend(self.aura_line(class, name, id, slot < 32, removing));
                }
                if !removing && mine {
                    out.push(Emission::ActionSpellSlots(id));
                }
            }
        }
        out
    }

    fn aura_line(
        &self,
        class: UnitClass,
        name: &str,
        id: u32,
        helpful: bool,
        removing: bool,
    ) -> Option<Emission> {
        let spell = self.spell(id).filter(|spell| !spell.passive)?;
        let word = match (removing, helpful) {
            (true, true) => "AURA_END",
            (true, false) => "AURA_END_HARMFUL",
            (false, true) => "AURA_START",
            (false, false) => "AURA_START_HARMFUL",
        };
        let mine = class == UnitClass::Me;
        let word = mine.then(|| Word::with(word, &spell.name));
        if removing {
            let args = [Arg::S(&spell.name), Arg::S(name)];
            self.formatted(
                fade_event(class),
                &format!("AURAREMOVED{}", person(class)),
                if mine { &args[..1] } else { &args },
                word,
            )
        } else {
            let report = if helpful {
                Report::PeriodicBuff
            } else {
                Report::PeriodicDamage
            };
            let tone = if helpful { "HELPFUL" } else { "HARMFUL" };
            let args = [Arg::S(name), Arg::S(&spell.name)];
            self.formatted(
                chat_event(class, class, report),
                &format!("AURAADDED{}{tone}", person(class)),
                if mine { &args[1..] } else { &args },
                word,
            )
        }
    }

    fn field_combat(&self, field: FieldLine) -> Vec<Emission> {
        let (guid, word, old, new) = match field {
            FieldLine::Loyalty { guid, gained } => {
                return (self.class(guid) == UnitClass::MyPet)
                    .then(|| {
                        self.formatted(
                            "CHAT_MSG_COMBAT_MISC_INFO",
                            if gained {
                                "PET_LOYALTY_GAIN"
                            } else {
                                "PET_LOYALTY_LOSS"
                            },
                            &[],
                            None,
                        )
                    })
                    .flatten()
                    .into_iter()
                    .collect();
            }
            FieldLine::Stacks {
                guid,
                word,
                old,
                new,
            } => (guid, word, old, new),
        };
        let class = self.class(guid);
        if !self.in_range(guid, class) {
            return Vec::new();
        }
        let Some(object) = self.state.objects.object(guid) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (byte, id) in object
            .fields
            .unit_aura_ids()
            .skip(word * 4)
            .take(4)
            .enumerate()
        {
            let (before, count) = ((old >> (byte * 8)) as u8, (new >> (byte * 8)) as u8);
            if count <= before {
                continue;
            }
            let Some(spell) = self.spell(id).filter(|d| d.stack_amount as i32 > 1) else {
                continue;
            };
            let helpful = word * 4 + byte < 32;
            let report = if helpful {
                Report::PeriodicBuff
            } else {
                Report::PeriodicDamage
            };
            let tone = if helpful { "HELPFUL" } else { "HARMFUL" };
            let name = self.name(guid);
            let args = [
                Arg::S(&name),
                Arg::S(&spell.name),
                Arg::D(i64::from(count.wrapping_add(1))),
            ];
            out.extend(self.formatted(
                chat_event(class, class, report),
                &format!("AURAAPPLICATIONADDED{}{tone}", person(class)),
                if class == UnitClass::Me {
                    &args[1..]
                } else {
                    &args
                },
                None,
            ));
        }
        out
    }
}

impl NativeSession {
    pub(in crate::client) fn emit_death_line(&mut self, guid: u64) {
        let emissions = self.capture_combat(|ctx| {
            let emit = || {
                let object = ctx.state.objects.object(guid)?;
                if self.chat_feed.xp_awarded.get(&guid) == Some(&object.allocation) {
                    return None;
                }
                let range = ctx
                    .state
                    .cvars
                    .get("CombatDeathLogRange")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(60.);
                if !ctx.in_display_radius(guid, range) {
                    return None;
                }
                let class = ctx.class(guid);
                if class == UnitClass::Me {
                    return ctx.formatted(death_event(class), "UNITDIESSELF", &[], None);
                }
                let destroyed = object
                    .fields
                    .unit_created_by_spell()
                    .and_then(|id| ctx.catalogs.spells.as_ref()?.catalog.get(id))
                    .is_some_and(|d| {
                        [50, 74, 87, 88, 89, 90, 104, 105, 106, 107].contains(&d.effects[0])
                    });
                let name = ctx.name(guid);
                ctx.formatted(
                    death_event(class),
                    if destroyed {
                        "UNITDESTROYEDOTHER"
                    } else {
                        "UNITDIESOTHER"
                    },
                    &[Arg::S(&name)],
                    None,
                )
            };
            emit().into_iter().collect()
        });
        self.emit_combat(emissions);
    }

    pub(in crate::client) fn emit_aura_watch(&mut self, watch: &AuraWatch) {
        let show_lines = self.arrived && !self.interface_covered;
        let emissions = self.compose_in_world_vm(|ctx| ctx.aura_watch(watch, show_lines));
        self.emit_combat(emissions);
    }

    pub(in crate::client) fn emit_combat_field(&mut self, field: FieldLine) {
        let emissions = self.capture_combat(|ctx| ctx.field_combat(field));
        self.emit_combat(emissions);
    }
}
