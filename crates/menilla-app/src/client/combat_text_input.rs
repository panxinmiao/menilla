//! Pinned631 combat_log/text and combat_text emitters, over canonical records.
//! These are confirmed presentation receipts, never damage state or timers.
use super::{NativeSession, actions::Spells, combat_fx_input::MeleeReceipt, cvars::Cvars};
use benilla_protocol::{SessionEvent, messages::PeriodicTick};
use menilla_session::world::ObjectWorld;
use menilla_world::{
    effects::client::Owner,
    presentation::combat_text::{
        DamageSource, DamageTextGates, TextBody,
        law::{damage_color, melee_styled, melee_text, miss_word, spell_text},
    },
};

#[derive(Clone, Debug)]
pub(crate) struct CombatTextReceipt {
    pub target: Owner,
    pub text: TextBody,
    pub category: u8,
    pub color: Option<u32>,
}

/// The source Roster-load tail reads this once; no VM or font owner is copied.
pub(super) fn source_font(script: &benilla_ui::script::UiScript) -> Option<String> {
    script
        .lua()
        .globals()
        .get::<Option<String>>("DAMAGE_TEXT_FONT")
        .ok()
        .flatten()
        .filter(|font| !font.is_empty())
}

fn owner(objects: &ObjectWorld, guid: u64) -> Option<Owner> {
    let r = objects.object(guid).filter(|r| r.is_unit())?;
    Some(Owner {
        guid,
        allocation: r.allocation,
    })
}
fn gated_anchor(objects: &ObjectWorld, guid: u64) -> Option<Owner> {
    (objects.self_guid() != Some(guid))
        .then(|| owner(objects, guid))
        .flatten()
}
fn source_class(objects: &ObjectWorld, guid: u64) -> Option<DamageSource> {
    let me = objects.self_guid()?;
    if me == guid {
        return Some(DamageSource::Player);
    }
    let fields = &objects.object(guid)?.fields;
    (fields.unit_summoned_by() == Some(me) || fields.unit_created_by() == Some(me))
        .then_some(DamageSource::Pet)
}
fn gates(cvars: &Cvars) -> DamageTextGates {
    let flag = |key| {
        cvars
            .get(key)
            .is_none_or(|v| benilla_ui::script::s_str_to_int(v) != 0)
    };
    DamageTextGates {
        combat_damage: flag("CombatDamage"),
        pet_melee: flag("PetMeleeDamage"),
        pet_spell: flag("PetSpellDamage"),
    }
}
fn feedback_spell(spells: Option<&Spells>, id: u32) -> Option<&benilla_formats::SpellDisplay> {
    spells?
        .catalog
        .get(id)
        .filter(|d| d.attributes & 0x100 == 0)
}
fn receipt(
    objects: &ObjectWorld,
    guid: u64,
    body: Option<(u8, TextBody)>,
    color: Option<Option<u32>>,
) -> Option<CombatTextReceipt> {
    let (category, text) = body?;
    Some(CombatTextReceipt {
        target: gated_anchor(objects, guid)?,
        text,
        category,
        color: color?,
    })
}
fn miss(
    objects: &ObjectWorld,
    caster: u64,
    target: u64,
    id: u32,
    code: u8,
    spells: Option<&Spells>,
    gates: DamageTextGates,
) -> Option<CombatTextReceipt> {
    let display = feedback_spell(spells, id)?;
    let color = damage_color(
        gates,
        source_class(objects, caster)?,
        melee_styled(Some(display)),
    );
    receipt(
        objects,
        target,
        miss_word(code).map(|(key, c)| (c, TextBody::Word(key))),
        color,
    )
}

impl CombatTextReceipt {
    /// Call once at the original packet's combat-log position, after its object
    /// updates. Source ownership, CVar gates and target allocation are captured
    /// here; the ordinary float pass snapshots the posed head later this frame.
    pub(crate) fn capture_packet(
        event: &SessionEvent,
        objects: &ObjectWorld,
        spells: Option<&Spells>,
        cvars: &Cvars,
    ) -> Vec<Self> {
        let gates = gates(cvars);
        let mut out = Vec::new();
        match event {
            SessionEvent::SpellDamageLog(s) => {
                if s.hit_info & 8 == 0 {
                    if let (Some(d), Some(source)) = (
                        feedback_spell(spells, s.spell_id),
                        source_class(objects, s.attacker),
                    ) {
                        out.extend(receipt(
                            objects,
                            s.target,
                            spell_text(
                                s.damage,
                                s.absorb,
                                s.resist,
                                s.blocked,
                                s.hit_info & 2 != 0,
                            ),
                            damage_color(gates, source, melee_styled(Some(d))),
                        ));
                    }
                }
            }
            SessionEvent::PeriodicAuraLog(s) if super::combat::periodic_spells(cvars) => {
                if let (Some(d), Some(source)) = (
                    feedback_spell(spells, s.spell_id),
                    source_class(objects, s.caster),
                ) {
                    let color = damage_color(gates, source, melee_styled(Some(d)));
                    for tick in &s.ticks {
                        if let PeriodicTick::Damage {
                            amount,
                            absorb,
                            resist,
                            ..
                        } = *tick
                        {
                            out.extend(receipt(
                                objects,
                                s.target,
                                spell_text(amount, absorb, resist, 0, false),
                                color,
                            ));
                        }
                    }
                }
            }
            SessionEvent::DamageShield(s) if s.damage != 0 => {
                if let Some(source) = source_class(objects, s.victim) {
                    out.extend(receipt(
                        objects,
                        s.attacker,
                        Some((0, TextBody::Literal(s.damage.to_string()))),
                        damage_color(gates, source, true),
                    ));
                }
            }
            SessionEvent::SpellLogMiss(s) if !s.extended => {
                for &(target, code) in &s.misses {
                    out.extend(miss(
                        objects, s.caster, target, s.spell_id, code, spells, gates,
                    ));
                }
            }
            SessionEvent::SpellGo {
                caster,
                item_caster,
                unit_caster,
                spell_id,
                misses,
                ..
            } => {
                // The first guid is chosen only if held as unit or GameObject;
                // reflect's second outcome always names the packet's second guid.
                let first = item_caster.unwrap_or(*caster);
                let held = objects.object(first).is_some_and(|r| {
                    r.is_unit()
                        || r.fields.object_type()
                            == Some(benilla_protocol::messages::ObjectType::GameObject)
                });
                let caster = if held { first } else { *unit_caster };
                if spells
                    .and_then(|s| s.catalog.get(*spell_id))
                    .is_some_and(|d| d.speed == 0.)
                {
                    for m in misses {
                        out.extend(miss(
                            objects, caster, m.target, *spell_id, m.info, spells, gates,
                        ));
                        if m.info == 11 && m.reflect_result != 0 {
                            out.extend(miss(
                                objects,
                                caster,
                                *unit_caster,
                                *spell_id,
                                m.reflect_result,
                                spells,
                                gates,
                            ));
                        }
                    }
                }
            }
            SessionEvent::XpGain(x) => {
                let victim_held = owner(objects, x.victim).is_some();
                if x.victim != objects.self_guid().unwrap_or(0)
                    && !(x.kill && victim_held && x.total == 0)
                {
                    if let Some(target) = objects.self_guid().and_then(|g| owner(objects, g)) {
                        out.push(Self {
                            target,
                            text: TextBody::Literal(format!("XP: {}", x.total)),
                            category: 4,
                            color: None,
                        });
                    }
                }
            }
            _ => {}
        }
        out
    }
}

impl NativeSession {
    pub(crate) fn melee_floating_text(&self, r: &MeleeReceipt) -> Option<CombatTextReceipt> {
        if !r.swing.displayed() {
            return None;
        }
        let s = self.shared.borrow();
        let attacker = owner(&s.objects, r.swing.attacker)?;
        let target = owner(&s.objects, r.swing.victim)?;
        if Some(attacker) != r.attacker.map(|owner| owner.logical())
            || Some(target) != r.victim.map(|owner| owner.logical())
        {
            return None;
        }
        receipt(
            &s.objects,
            r.swing.victim,
            melee_text(r.swing.hit_info, r.swing.victim_state, r.swing.damage),
            damage_color(
                gates(&s.cvars),
                source_class(&s.objects, r.swing.attacker)?,
                true,
            ),
        )
    }
    pub(crate) fn melee_entity_floating_text(
        &self,
        target: Owner,
        source: DamageSource,
        target_is_self: bool,
        swing: &benilla_protocol::messages::AttackerState,
    ) -> Option<CombatTextReceipt> {
        if target_is_self || !swing.displayed() {
            return None;
        }
        let s = self.shared.borrow();
        let (category, text) = melee_text(swing.hit_info, swing.victim_state, swing.damage)?;
        let color = damage_color(gates(&s.cvars), source, true)?;
        Some(CombatTextReceipt {
            target,
            text,
            category,
            color,
        })
    }
    pub(crate) fn missile_floating_text(
        &self,
        caster: Owner,
        target: Owner,
        spell: u32,
        code: u8,
    ) -> Option<CombatTextReceipt> {
        let s = self.shared.borrow();
        if owner(&s.objects, caster.guid) != Some(caster)
            || owner(&s.objects, target.guid) != Some(target)
        {
            return None;
        }
        miss(
            &s.objects,
            caster.guid,
            target.guid,
            spell,
            code,
            self.catalogs.spells.as_ref(),
            gates(&s.cvars),
        )
    }
    /// Source missile miss readers already captured actual Entity ownership.
    /// Their class is sampled from that Entity's retained ObjectStore, without
    /// doing a new GuidIndex lookup against a reactivated logical object.
    pub(crate) fn missile_entity_floating_text(
        &self,
        target: Owner,
        source: DamageSource,
        target_is_self: bool,
        spell: u32,
        code: u8,
    ) -> Option<CombatTextReceipt> {
        if target_is_self {
            return None;
        }
        let display = feedback_spell(self.catalogs.spells.as_ref(), spell)?;
        let s = self.shared.borrow();
        let color = damage_color(gates(&s.cvars), source, melee_styled(Some(display)))?;
        let (key, category) = miss_word(code)?;
        Some(CombatTextReceipt {
            target,
            text: TextBody::Word(key),
            category,
            color,
        })
    }
    /// Only actual canonical facts. Missing body models use the source feet
    /// fallback; no future frame is allowed to resolve an old allocation.
    pub(crate) fn floating_text_target(&self, owner: Owner) -> Option<[f32; 3]> {
        let s = self.shared.borrow();
        let r = s
            .objects
            .object(owner.guid)
            .filter(|r| r.is_unit() && r.allocation == owner.allocation)?;
        Some(r.pose()?.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{
        EntityKind, ObjectFields,
        messages::{
            DamageShield, PeriodicAuraLog, SpellDamageLog, SpellGoMiss, SpellLogMiss, XpGain,
        },
    };

    fn create(objects: &mut ObjectWorld, guid: u64, owner: u64) {
        objects
            .apply(&SessionEvent::ObjectCreate {
                guid,
                kind: if guid == 1 {
                    EntityKind::Player
                } else {
                    EntityKind::Unit
                },
                display_id: None,
                position: [0.; 3],
                orientation: 0.,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[
                    (2, if guid == 1 { 25 } else { 9 }),
                    (12, owner as u32),
                    (13, (owner >> 32) as u32),
                    (22, 100),
                ])
                .into_created(if guid == 1 {
                    benilla_protocol::messages::ObjectType::Player
                } else {
                    benilla_protocol::messages::ObjectType::Unit
                }),
            })
            .unwrap();
        objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    }
    fn setup() -> (ObjectWorld, Spells, Cvars) {
        let mut objects = ObjectWorld::default();
        objects.begin(1);
        for (guid, owner) in [(1, 0), (2, 0), (3, 1), (4, 0)] {
            create(&mut objects, guid, owner);
        }
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    133,
                    benilla_formats::SpellDisplay {
                        speed: 24.,
                        ..Default::default()
                    },
                ),
                (
                    75,
                    benilla_formats::SpellDisplay {
                        attributes_ex3: 0x8000,
                        ..Default::default()
                    },
                ),
                (
                    10,
                    benilla_formats::SpellDisplay {
                        attributes: 0x100,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        (objects, spells, Cvars::default())
    }
    fn spell(attacker: u64, id: u32, target: u64) -> SessionEvent {
        SessionEvent::SpellDamageLog(SpellDamageLog {
            attacker,
            target,
            spell_id: id,
            damage: 53,
            school: 2,
            absorb: 0,
            resist: 0,
            blocked: 0,
            hit_info: 2,
            periodic: false,
        })
    }
    #[test]
    fn packet_numbers_follow_source_class_record_cvars_and_real_target_allocation() {
        let (mut objects, spells, mut cvars) = setup();
        fn capture(
            e: &SessionEvent,
            o: &ObjectWorld,
            c: &Cvars,
            spells: &Spells,
        ) -> Vec<CombatTextReceipt> {
            CombatTextReceipt::capture_packet(e, o, Some(spells), c)
        }
        let r = capture(&spell(1, 133, 2), &objects, &cvars, &spells).remove(0);
        assert_eq!(
            (r.category, r.text, r.color),
            (2, TextBody::Literal("53".into()), Some(0xffffde00))
        );
        assert_eq!(
            capture(&spell(3, 75, 2), &objects, &cvars, &spells)[0].color,
            Some(0xffff8400)
        );
        assert!(capture(&spell(4, 133, 2), &objects, &cvars, &spells).is_empty());
        assert!(capture(&spell(1, 133, 1), &objects, &cvars, &spells).is_empty());
        assert!(capture(&spell(1, 10, 2), &objects, &cvars, &spells).is_empty());
        assert!(capture(&spell(1, 999, 2), &objects, &cvars, &spells).is_empty());
        let mut split = spell(1, 133, 2);
        if let SessionEvent::SpellDamageLog(s) = &mut split {
            s.hit_info |= 8;
        }
        assert!(capture(&split, &objects, &cvars, &spells).is_empty());
        let old = r.target;
        objects.apply(&SessionEvent::ObjectDestroyed(2)).unwrap();
        create(&mut objects, 2, 0);
        assert_ne!(
            capture(&spell(1, 133, 2), &objects, &cvars, &spells)[0].target,
            old
        );
        cvars.set("CombatDamage", "0");
        assert!(capture(&spell(1, 133, 2), &objects, &cvars, &spells).is_empty());
    }
    #[test]
    fn periodic_only_damage_and_shield_inverted_roles_keep_exact_emitter_laws() {
        let (objects, spells, mut cvars) = setup();
        let event = SessionEvent::PeriodicAuraLog(PeriodicAuraLog {
            caster: 1,
            target: 2,
            spell_id: 133,
            ticks: vec![
                PeriodicTick::Heal { amount: 7 },
                PeriodicTick::Damage {
                    amount: 0,
                    school: 1,
                    absorb: 4,
                    resist: 9,
                },
                PeriodicTick::Damage {
                    amount: 11,
                    school: 1,
                    absorb: 0,
                    resist: 0,
                },
                PeriodicTick::Energize {
                    power: 0,
                    amount: 5,
                },
            ],
        });
        let rows = CombatTextReceipt::capture_packet(&event, &objects, Some(&spells), &cvars);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].category, &rows[0].text),
            (1, &TextBody::Word("ABSORB"))
        );
        assert_eq!(
            (rows[1].category, &rows[1].text),
            (0, &TextBody::Literal("11".into()))
        );
        cvars.set("CombatLogPeriodicSpells", "0");
        assert!(CombatTextReceipt::capture_packet(&event, &objects, Some(&spells), &cvars).is_empty());
        let mut periodic_hit = spell(1, 133, 2);
        if let SessionEvent::SpellDamageLog(hit) = &mut periodic_hit {
            hit.periodic = true;
        }
        assert_eq!(CombatTextReceipt::capture_packet(&periodic_hit, &objects, Some(&spells), &cvars).len(), 1);

        let rows = CombatTextReceipt::capture_packet(
            &SessionEvent::DamageShield(DamageShield {
                victim: 3,
                attacker: 2,
                damage: 9,
                school: 3,
            }),
            &objects,
            Some(&spells),
            &cvars,
        );
        assert_eq!((rows[0].target.guid, rows[0].color), (2, Some(0xffff8400)));
    }
    #[test]
    fn miss_receipts_defer_travel_and_extended_hooks_while_xp_skips_damage_gates() {
        let (objects, spells, mut cvars) = setup();
        let go = |spell_id| SessionEvent::SpellGo {
            caster: 1,
            unit_caster: 1,
            item_caster: None,
            spell_id,
            cast_flags: 0,
            hits: vec![],
            misses: vec![SpellGoMiss {
                target: 2,
                info: 2,
                reflect_result: 0,
            }],
            target: Some(2),
            go_target: None,
            target_mask: 2,
            source: None,
            dest: None,
            ammo_display_id: None,
        };
        assert!(
            CombatTextReceipt::capture_packet(&go(133), &objects, Some(&spells), &cvars).is_empty()
        );
        let rows = CombatTextReceipt::capture_packet(&go(75), &objects, Some(&spells), &cvars);
        assert_eq!(
            (rows[0].text.clone(), rows[0].color),
            (TextBody::Word("RESIST"), None)
        );
        let hook = SessionEvent::SpellLogMiss(SpellLogMiss {
            caster: 1,
            spell_id: 133,
            extended: true,
            misses: vec![(2, 2)],
        });
        assert!(
            CombatTextReceipt::capture_packet(&hook, &objects, Some(&spells), &cvars).is_empty()
        );
        cvars.set("CombatDamage", "0");
        let xp = |victim, total, kill| {
            SessionEvent::XpGain(XpGain {
                victim,
                total,
                kill,
                base: total,
                group: 1.,
            })
        };
        let rows = CombatTextReceipt::capture_packet(&xp(2, 8, true), &objects, None, &cvars);
        assert_eq!(
            (rows[0].target.guid, rows[0].category, rows[0].text.clone()),
            (1, 4, TextBody::Literal("XP: 8".into()))
        );
        assert!(
            CombatTextReceipt::capture_packet(&xp(1, 8, true), &objects, None, &cvars).is_empty()
        );
        assert!(
            CombatTextReceipt::capture_packet(&xp(2, 0, true), &objects, None, &cvars).is_empty()
        );
        assert_eq!(
            CombatTextReceipt::capture_packet(&xp(0, 0, false), &objects, None, &cvars).len(),
            1
        );
    }
}
