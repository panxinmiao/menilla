//! Pinned631 field_watch health, power and action usability subsequences.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::ObjectType;
use menilla_session::world::{ObjectNotice, ObjectWorld};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VitalNotice {
    HealthColour {
        guid: u64,
    },
    HealthFlash {
        guid: u64,
    },
    Died {
        guid: u64,
    },
    Revived,
    Usable,
    Signal {
        guid: u64,
        event: &'static str,
        bridge: bool,
    },
    Global(&'static str),
    Player(&'static str),
    RestState(u8),
    Tutorial(u32),
    InputTick { guid: u64 },
    AutoMoveStop {
        guid: u64,
    },
    Shapeshift,
}
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub range: u16,
    pub object: bool,
    pub notice: VitalNotice,
}
fn power(n: u8, max: bool) -> Option<&'static str> {
    if max {
        [
            "UNIT_MAXMANA",
            "UNIT_MAXRAGE",
            "UNIT_MAXFOCUS",
            "UNIT_MAXENERGY",
            "UNIT_MAXHAPPINESS",
        ]
        .get(n as usize)
        .copied()
    } else {
        [
            "UNIT_MANA",
            "UNIT_RAGE",
            "UNIT_FOCUS",
            "UNIT_ENERGY",
            "UNIT_HAPPINESS",
        ]
        .get(n as usize)
        .copied()
    }
}
pub(crate) fn notice(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
    selected: Option<u64>,
) -> Vec<Placed> {
    let (guid, kind, index, bridged, block) = match notice {
        ObjectNotice::Field {
            guid,
            kind,
            index,
            bridged,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            kind,
            index,
            bridged,
            notify,
        } => (*guid, *kind, *index, *bridged, notify),
        _ => return vec![],
    };
    if !matches!(kind, ObjectType::Unit | ObjectType::Player) {
        return vec![];
    }
    let Some(record) = objects.object(guid) else {
        return vec![];
    };
    let own = objects.active_player() == Some(guid);
    let mut out = Vec::new();
    let mut push = |range, object, notice| {
        out.push(Placed {
            range,
            object,
            notice,
        })
    };
    if index == 22 {
        if let Some((old, new)) = block.edge(index) {
            push(22, false, VitalNotice::HealthColour { guid });
            if old as i32 > new as i32 {
                push(22, false, VitalNotice::HealthFlash { guid });
            }
            if old as i32 > 0 && new as i32 <= 0 {
                push(22, false, VitalNotice::Died { guid });
            }
            if own && old as i32 <= 0 && new as i32 > 0 {
                push(22, false, VitalNotice::Revived);
            }
            if own {
                push(22, false, VitalNotice::Usable);
            }
        }
    }
    if own && block.first_changed_visit(23..28) == Some(index) {
        push(23, false, VitalNotice::Usable);
    }
    if (own || selected == Some(guid)) && index == 125 && block.edge(index).is_some() {
        push(125, false, VitalNotice::Usable);
    }
    if index == 46 && own {
        if let Some((old, new)) = block.edge(index) {
            let flipped = old ^ new;
            if flipped & 0x40000 != 0 {
                push(46, false, VitalNotice::InputTick { guid });
            }
            if flipped & 0x01c2_0000 != 0 {
                push(46, false, VitalNotice::Usable);
            }
            if flipped & 0x80000 != 0 {
                push(46, false, VitalNotice::Usable);
                push(
                    46,
                    false,
                    VitalNotice::Global(if new & 0x80000 != 0 {
                        "PLAYER_REGEN_DISABLED"
                    } else {
                        "PLAYER_REGEN_ENABLED"
                    }),
                );
            }
        }
    }
    if index == benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS
        && block
            .edge(index)
            .is_some_and(|(old, new)| old & 1 == 0 && new & 1 != 0)
    {
        // The lootable edge is the first arm at this watch (0x600482).
        push(index, false, VitalNotice::Tutorial(super::tutorial::id::LOOTING));
    }
    if index == 143
        && block
            .edge(index)
            .is_some_and(|(old, new)| (old ^ new) & 0x20 != 0)
    {
        push(
            143,
            false,
            VitalNotice::Signal {
                guid,
                event: "UNIT_HEALTH",
                bridge: false,
            },
        );
        if let Some(event) = power(record.fields.unit_power_type(), false) {
            push(
                143,
                false,
                VitalNotice::Signal {
                    guid,
                    event,
                    bridge: false,
                },
            );
        }
        if record.fields.unit_dynamic_flags() & 0x20 != 0 {
            push(143, false, VitalNotice::AutoMoveStop { guid });
        }
    }
    if own && index == 34 && block.edge(index).is_some() {
        push(34, false, VitalNotice::Global("SPELLS_CHANGED"));
    }
    if own
        && index == 138
        && block
            .edge(index)
            .is_some_and(|(old, new)| (old ^ new) & 0x00ff_0000 != 0)
    {
        push(138, true, VitalNotice::Usable);
        push(138, true, VitalNotice::Shapeshift);
    }
    if own
        && index == 1222
        && block
            .edge(index)
            .is_some_and(|(old, new)| (old ^ new) & 0xff00 != 0)
    {
        push(1222, true, VitalNotice::Usable);
        push(1222, true, VitalNotice::Global("PLAYER_COMBO_POINTS"));
    }
    if own && kind == ObjectType::Player {
        // 0x5dee30 watches all 12 visible words of each weapon, once per slot.
        let main_hand = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 15 * 12;
        if (main_hand..main_hand + 3 * 12).contains(&index) {
            let weapon = (index - main_hand) / 12;
            let base = main_hand + weapon * 12;
            if block.first_changed_visit(base..base + 12) == Some(index) {
                let event = if weapon == 2 {
                    "UNIT_RANGED_ATTACK_POWER"
                } else {
                    "UNIT_ATTACK"
                };
                push(base, false, VitalNotice::Player(event));
                if weapon != 1 {
                    push(base, false, VitalNotice::Global("SPELLS_CHANGED"));
                }
            }
        }
        // 0x5dd8a0's active-player mirror watches the two XP words independently.
        if let Some((old, new)) = block.edge(index) {
            match index {
                716 | 717 => push(index, true, VitalNotice::Player("PLAYER_XP_UPDATE")),
                1175 => push(index, true, VitalNotice::Player("UPDATE_EXHAUSTION")),
                // 0x5de4e0 watches only byte 3 of PLAYER_BYTES_2.
                194 if (old ^ new) & 0xff00_0000 != 0 => {
                    push(index, true, VitalNotice::RestState((new >> 24) as u8));
                }
                _ => {}
            }
        }
    }
    if bridged {
        let event = match index {
            22 => Some("UNIT_HEALTH"),
            23..=27 => power((index - 23) as u8, false),
            28 => Some("UNIT_MAXHEALTH"),
            29..=33 => power((index - 29) as u8, true),
            34 => Some("UNIT_LEVEL"),
            36 => Some("UNIT_DISPLAYPOWER"),
            _ => None,
        };
        if let Some(event) = event.filter(|_| block.edge(index).is_some()) {
            push(
                index,
                true,
                VitalNotice::Signal {
                    guid,
                    event,
                    bridge: true,
                },
            );
        }
        for start in [173, 180] {
            if block.first_changed_visit(start..start + 7) == Some(index) {
                push(
                    start,
                    true,
                    VitalNotice::Signal {
                        guid,
                        event: "UNIT_MANA",
                        bridge: true,
                    },
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
    #[test]
    fn health_death_is_before_usable_and_its_bridge_while_item_layouts_are_not_units() {
        let mut objects = ObjectWorld::default();
        objects.begin(7);
        objects.apply(&SessionEvent::ObjectCreate {
            guid: 7,
            kind: EntityKind::Player,
            display_id: None,
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x19), (22, 100)])
                .into_created(ObjectType::Player),
        });
        objects.apply(&SessionEvent::ObjectUpdateEnd);
        objects.arrive(7);
        objects.apply(&SessionEvent::ObjectValues {
            guid: 7,
            fields: ObjectFields::from_pairs(&[(22, 0)]),
        });
        let notes = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let all: Vec<_> = notes
            .iter()
            .flat_map(|n| notice(n, &objects, Some(7)))
            .map(|n| n.notice)
            .collect();
        assert_eq!(
            all,
            vec![
                VitalNotice::HealthColour { guid: 7 },
                VitalNotice::HealthFlash { guid: 7 },
                VitalNotice::Died { guid: 7 },
                VitalNotice::Usable,
                VitalNotice::Signal {
                    guid: 7,
                    event: "UNIT_HEALTH",
                    bridge: true
                }
            ]
        );
    }
}
