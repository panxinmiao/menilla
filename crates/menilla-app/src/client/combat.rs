//! Pinned631 attack validator and combat feedback over canonical packet facts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::{ObjectFields, SessionEvent};

/// ui_action/errors.rs::attack_actor_blocked in its source priority.
pub(crate) fn actor_refusal(
    fields: Option<&ObjectFields>,
    self_guid: Option<u64>,
) -> Option<&'static str> {
    let fields = fields?;
    if fields.is_dead_or_ghost() {
        return Some("ERR_ATTACK_DEAD");
    }
    if fields
        .unit_charmed_by()
        .is_some_and(|guid| Some(guid) != self_guid)
    {
        return Some("ERR_ATTACK_CHARMED");
    }
    for (bit, key) in [
        (0x0004_0000, "ERR_ATTACK_STUNNED"),
        (0x0002_0000, "ERR_ATTACK_PACIFIED"),
        (0x0080_0000, "ERR_ATTACK_FLEEING"),
        (0x0040_0000, "ERR_ATTACK_CONFUSED"),
    ] {
        if fields.unit_flags() & bit != 0 {
            return Some(key);
        }
    }
    (fields.unit_mount_display_id() > 0).then_some("ERR_ATTACK_MOUNTED")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnitCombat {
    pub guid: u64,
    pub action: &'static str,
    pub flags: &'static str,
    pub amount: u32,
    pub school: u32,
}

/// Source combat_log/feedback::wound_descriptor, including the signed amount.
pub(super) fn descriptor(amount: u32, flags: u32) -> &'static str {
    let table = if amount as i32 > 0 {
        [
            (0x80, "CRITICAL"),
            (0x4000, "GLANCING"),
            (0x8000, "CRUSHING"),
        ]
    } else {
        [(0x20, "ABSORB"), (0x800, "BLOCK"), (0x40, "RESIST")]
    };
    table
        .into_iter()
        .find(|&(bit, _)| flags & bit != 0)
        .map_or("", |(_, s)| s)
}

pub(super) fn periodic_spells(cvars: &super::cvars::Cvars) -> bool {
    cvars.flag("CombatLogPeriodicSpells").unwrap_or(true)
}

/// Missile arrival forwards the original spell miss code to the portrait.
pub(super) fn spell_miss_feedback(target: u64, code: u8) -> Option<UnitCombat> {
    let action = *[
        "NONE", "MISS", "RESIST", "DODGE", "PARRY", "BLOCK", "EVADE", "IMMUNE", "IMMUNE",
        "DEFLECT", "ABSORB", "REFLECT",
    ]
    .get(usize::from(code))?;
    Some(UnitCombat {
        guid: target,
        action,
        flags: "",
        amount: 0,
        school: 0,
    })
}

/// Spell damage/heal feedback is immediate at its own packet. Melee feedback
/// belongs to the real swing impact and is not fabricated at receipt here.
pub(crate) fn spell_feedback(
    event: &SessionEvent,
    spells: Option<&benilla_formats::SpellCatalog>,
) -> Option<UnitCombat> {
    match event {
        SessionEvent::SpellDamageLog(hit) => {
            let d = spells?.get(hit.spell_id)?;
            if d.attributes & 0x100 != 0 {
                return None;
            }
            let flags = if hit.hit_info & 0x8 != 0 {
                0
            } else {
                u32::from(hit.hit_info & 0x2 != 0) * 0x80
                    | u32::from(hit.absorb != 0) * 0x20
                    | u32::from(hit.blocked != 0) * 0x800
                    | u32::from(hit.resist != 0) * 0x40
            };
            Some(UnitCombat {
                guid: hit.target,
                action: "WOUND",
                flags: descriptor(hit.damage, flags),
                amount: hit.damage,
                school: u32::from(hit.school),
            })
        }
        SessionEvent::SpellHealLog(heal) => Some(UnitCombat {
            guid: heal.target,
            action: "HEAL",
            flags: descriptor(heal.amount, if heal.critical { 0x80 } else { 0 }),
            amount: heal.amount,
            school: 0,
        }),
        _ => None,
    }
}

pub(crate) fn melee_feedback(
    hit: &benilla_protocol::messages::AttackerState,
) -> Option<UnitCombat> {
    let action = *[
        "MISS",
        "WOUND",
        "DODGE",
        "PARRY",
        "INTERRUPT",
        "BLOCK",
        "EVADE",
        "IMMUNE",
        "DEFLECT",
    ]
    .get(hit.victim_state as usize)?;
    Some(UnitCombat {
        guid: hit.victim,
        action,
        flags: descriptor(hit.damage, hit.hit_info),
        amount: hit.damage,
        school: hit.school,
    })
}
pub(crate) fn fire(script: &mut benilla_ui::script::UiScript, feedback: UnitCombat) {
    use benilla_ui::script::ScriptValue as V;
    for token in script.unit_tokens_of(feedback.guid) {
        script.fire_event(
            "UNIT_COMBAT",
            vec![
                V::Str(token),
                V::Str(feedback.action.into()),
                V::Str(feedback.flags.into()),
                V::Int(i64::from(feedback.amount)),
                V::Int(i64::from(feedback.school)),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attack_actor_gates_keep_dead_charm_flags_mount_priority() {
        let f = ObjectFields::from_pairs(&[(22, 0), (10, 7), (46, 0x40000), (133, 1)]);
        assert_eq!(actor_refusal(Some(&f), Some(1)), Some("ERR_ATTACK_DEAD"));
        let f = ObjectFields::from_pairs(&[(22, 1), (10, 7), (46, 0x40000), (133, 1)]);
        assert_eq!(actor_refusal(Some(&f), Some(1)), Some("ERR_ATTACK_CHARMED"));
        assert_eq!(actor_refusal(Some(&f), Some(7)), Some("ERR_ATTACK_STUNNED"));
        assert_eq!(actor_refusal(None, None), None);
    }
    #[test]
    fn wound_words_keep_signed_amount_and_first_matching_bit() {
        assert_eq!(descriptor(0, 0x860), "ABSORB");
        assert_eq!(descriptor(1, 0xc080), "CRITICAL");
        assert_eq!(descriptor(u32::MAX, 0x80), "");
    }
}
