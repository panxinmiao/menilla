//! Source field watches for skill rows and character points.
use benilla_protocol::{field::FIELD_PLAYER_SKILL_INFO_1_1, messages::PLAYER_SKILL_SLOTS};
use benilla_ui::{
    script::{
        origin::{within, Origin},
        ScriptValue, UiScript,
    },
    strings::{fill, Arg},
};
use menilla_session::world::{ObjectNotice, ObjectWorld};

use crate::client::{chat, relation_host, ClientHost};

/// The private player words PLAYER_CHARACTER_POINTS1 and PLAYER_CHARACTER_POINTS2.
pub(super) const TALENT_POINTS: u16 = 1102;
pub(super) const PROFESSION_POINTS: u16 = TALENT_POINTS + 1;

pub(in crate::client) enum FieldNotice {
    Points { talent: i32, profession: i32 },
    CombatSkill,
    SkillValue { skill_id: u16, old: u16, shown: u32 },
    ProfessionRows,
    SkillRows,
}

/// Each watch runs at the original notify block's position, reading its last-write copy.
pub(in crate::client) fn field_notices(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
) -> Option<((u16, bool), Vec<relation_host::FieldNotice>)> {
    use relation_host::FieldNotice::{Progression, TrainerPass};
    let (guid, index, notify) = match notice {
        ObjectNotice::Field {
            guid,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            index,
            notify,
            ..
        } => (*guid, *index, notify),
        _ => return None,
    };
    if objects.active_player() != Some(guid) {
        return None;
    }
    let counters = TALENT_POINTS..PROFESSION_POINTS + 1;
    if counters.contains(&index) {
        if notify.first_changed_visit(counters)? != index {
            return None;
        }
        let delta = |i| {
            notify
                .edge(i)
                .map_or(0, |(old, new)| new.wrapping_sub(old) as i32)
        };
        return Some((
            (TALENT_POINTS, true),
            vec![Progression(FieldNotice::Points {
                talent: delta(TALENT_POINTS),
                profession: delta(PROFESSION_POINTS),
            })],
        ));
    }
    let offset = index.checked_sub(FIELD_PLAYER_SKILL_INFO_1_1)?;
    if offset >= u16::from(PLAYER_SKILL_SLOTS) * 3 {
        return None;
    }
    let (old, new) = notify.edge(index)?;
    let low_changed = old as u16 != new as u16;
    let high_changed = old >> 16 != new >> 16;
    let mut notices = Vec::new();
    match offset % 3 {
        1 => {
            if low_changed {
                let slot = objects.object(guid)?.fields.player_skill((offset / 3) as u8);
                let shown = slot.filter(|s| s.value != 0).map_or(0, |s| {
                    u32::from(s.value) + u32::from(s.perm_bonus as u16)
                });
                if shown != u32::from(old as u16) {
                    notices.push(Progression(FieldNotice::CombatSkill));
                    notices.push(Progression(FieldNotice::SkillValue {
                        skill_id: slot.map_or(0, |s| s.skill_id),
                        old: old as u16,
                        shown,
                    }));
                }
                notices.push(TrainerPass);
                notices.push(Progression(FieldNotice::ProfessionRows));
            }
            if high_changed {
                notices.push(TrainerPass);
                notices.push(Progression(FieldNotice::ProfessionRows));
                notices.push(Progression(FieldNotice::SkillRows));
            }
        }
        2 => {
            if high_changed {
                notices.push(TrainerPass);
                notices.push(Progression(FieldNotice::ProfessionRows));
                notices.push(Progression(FieldNotice::SkillRows));
            }
            if low_changed {
                notices.push(Progression(FieldNotice::CombatSkill));
                notices.push(Progression(FieldNotice::SkillRows));
            }
        }
        _ => {}
    }
    Some(((index, true), notices))
}

impl ClientHost {
    pub(in crate::client) fn progression_field_here(
        &mut self,
        script: &mut UiScript,
        n: FieldNotice,
    ) {
        within(Origin::Allowed("field_watch::call"), || match n {
            FieldNotice::CombatSkill => {
                // 0x5ed990 runs before the skill list rebuild.
                for event in ["UNIT_ATTACK", "UNIT_DEFENSE", "UNIT_RANGED_ATTACK_POWER"] {
                    script.fire_event(event, vec![ScriptValue::Str("player".into())]);
                    script.signal_point(self);
                }
            }
            FieldNotice::Points { talent, profession } => {
                script.fire_event(
                    "CHARACTER_POINTS_CHANGED",
                    vec![
                        ScriptValue::Int(i64::from(talent)),
                        ScriptValue::Int(i64::from(profession)),
                    ],
                );
                script.signal_point(self);
            }
            FieldNotice::SkillValue {
                skill_id,
                old,
                shown,
            } => {
                self.rebuild_skill_rows(script);
                if let Some(line) = self.skill_advance_line(script, skill_id, old, shown) {
                    chat::skill_line(script, &self.shared, line);
                    script.signal_point(self);
                }
            }
            FieldNotice::ProfessionRows => self.rebuild_professions(script, true, false, false),
            FieldNotice::SkillRows => self.rebuild_skill_rows(script),
        });
    }

    fn skill_advance_line(
        &self,
        script: &UiScript,
        skill_id: u16,
        old: u16,
        shown: u32,
    ) -> Option<String> {
        let catalog = self.catalogs.skill_lines.as_ref()?;
        let id = u32::from(skill_id);
        let name = &catalog.line(id)?.name;
        let (race, class) = {
            let s = self.shared.borrow();
            super::player(&s)
                .map(|f| (f.unit_race().unwrap_or(0), f.unit_class().unwrap_or(0)))
                .unwrap_or_default()
        };
        if !catalog.announces_skill_ups(id, race, class) {
            return None;
        }
        let (key, args) = if old == 0 {
            ("ERR_SKILL_GAINED_S", vec![Arg::S(name)])
        } else if shown > 0 {
            (
                "ERR_SKILL_UP_SI",
                vec![Arg::S(name), Arg::D(i64::from(shown))],
            )
        } else {
            return None;
        };
        let template = script.global_text(key);
        (!template.is_empty()).then(|| fill(&template, &args))
    }
}
