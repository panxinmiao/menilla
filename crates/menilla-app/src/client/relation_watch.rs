//! Pinned631 field_watch relationship notifications, at original notify visits.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! This extracts the reaction/name/colour subsequence, not the unrelated
//! posture, aura, combat, gossip, ghost or action-bar owners of those watchers.
use benilla_protocol::{messages::ObjectType, OwnerFallback};
use menilla_session::world::{ObjectNotice, ObjectWorld};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelationNotice {
    Colour(u64),
    Gate(u64),
    Tooltip(u64),
    /// Type watch: fan out to current unit tokens without the bridge gate.
    Signal {
        guid: u64,
        event: &'static str,
    },
    /// Object bridge: additionally requires script.unit_has_field_watchers.
    Bridge {
        guid: u64,
        event: &'static str,
    },
    Tutorial(u32),
    PetAttack(bool),
    PetNameTimestamp(u64),
    TaxiLanded,
}

/// Source RefreshReaction: self/summon/charm, then the active player's sorted
/// held-unit sweep, excluding units whose charmer-else-summoner is that player.
/// Do not deduplicate: duplicate references and separate watcher arms stay so.
pub(crate) fn refresh(objects: &ObjectWorld, guid: u64) -> Vec<RelationNotice> {
    let Some(object) = objects.object(guid) else {
        return Vec::new();
    };
    let mut guids = vec![guid];
    guids.extend(
        [object.fields.unit_summon(), object.fields.unit_charm()]
            .into_iter()
            .flatten(),
    );
    if objects.self_guid() == Some(guid) {
        let mut others: Vec<_> = objects
            .objects()
            .filter(|&(other, record)| {
                record.is_unit()
                    && other != guid
                    && record.fields.unit_owner(OwnerFallback::SummonedBy) != Some(guid)
            })
            .map(|(other, _)| other)
            .collect();
        others.sort_unstable();
        guids.extend(others);
    }
    guids
        .into_iter()
        .filter(|&guid| guid != 0)
        .flat_map(|guid| {
            [
                RelationNotice::Colour(guid),
                RelationNotice::Signal {
                    guid,
                    event: "UNIT_FACTION",
                },
            ]
        })
        .collect()
}
fn name_update(out: &mut Vec<RelationNotice>, guid: u64) {
    if guid != 0 {
        out.extend([
            RelationNotice::Tooltip(guid),
            RelationNotice::Gate(guid),
            RelationNotice::Signal {
                guid,
                event: "UNIT_NAME_UPDATE",
            },
        ]);
    }
}

/// Call in the ordered ObjectNotice loop before its generic object consumer.
/// Enqueue these notices in this order into the same packet lane as name and
/// reputation notifications; fire before the next packet. FieldVisit carries an
/// unchanged visited anchor of a changed multiword range, never a value change.
pub(crate) fn notice(notice: &ObjectNotice, objects: &ObjectWorld) -> Vec<RelationNotice> {
    let (guid, kind, index, bridged, notify) = match notice {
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
        _ => return Vec::new(),
    };
    if !matches!(kind, ObjectType::Unit | ObjectType::Player) || objects.object(guid).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let fired = |range| notify.first_changed_visit(range) == Some(index);
    // Type OWNERS (CHARMEDBY+SUMMONEDBY), PERSUADED, faction. The name gate
    // belongs to OWNERS only; their first visited field can itself be unchanged.
    if fired(10..14) {
        out.push(RelationNotice::Gate(guid));
        out.extend(refresh(objects, guid));
    }
    if fired(18..20) {
        out.extend(refresh(objects, guid));
    }
    if fired(35..36) {
        out.extend(refresh(objects, guid));
    }
    if index == 46 {
        if let Some((old, new)) = notify.edge(index) {
            let flipped = old ^ new;
            if objects.self_guid() == Some(guid) && old & !new & 0x0010_0000 != 0 {
                out.push(RelationNotice::TaxiLanded);
            }
            if flipped & 0x4080 != 0 {
                out.extend(refresh(objects, guid));
            }
            if flipped & 0x1000 != 0 {
                out.extend(refresh(objects, guid));
                if objects.self_guid() == Some(guid) && new & 0x1000 != 0 {
                    out.push(RelationNotice::Tutorial(super::tutorial::id::PVP_COMBAT));
                }
            }
            if flipped & 0x800 != 0 && objects.active_player().is_some_and(|me| {
                objects.object(guid).is_some_and(|object| {
                    object.fields.unit_owner(OwnerFallback::SummonedBy) == Some(me)
                })
            }) {
                out.push(RelationNotice::PetAttack(new & 0x800 != 0));
            }
            // The skinnable edge refreshes the shown unit before the type's aura signal.
            if flipped & 0x0400_0000 != 0 {
                out.push(RelationNotice::Tooltip(guid));
            }
        }
    }
    if index == 140 && notify.edge(index).is_some() {
        out.push(RelationNotice::PetNameTimestamp(guid));
    }
    if index == 143
        && notify
            .edge(index)
            .is_some_and(|(old, new)| (old ^ new) & 0x4 != 0)
    {
        out.push(RelationNotice::Signal {
            guid,
            event: "UNIT_FACTION",
        });
    }
    // Type watches precede the object's bridge at their source field place.
    if bridged && notify.edge(index).is_some() {
        let event = match index {
            35 => Some("UNIT_FACTION"),
            46 => Some("UNIT_FLAGS"),
            143 => Some("UNIT_DYNAMIC_FLAGS"),
            _ => None,
        };
        if let Some(event) = event {
            out.push(RelationNotice::Bridge { guid, event });
        }
    }
    if kind == ObjectType::Player {
        if fired(6..8) || fired(8..10) {
            out.push(RelationNotice::Signal { guid, event: "UNIT_PET" });
        }
        // The object bridge watches the entire public visible equipment block once.
        let first = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR;
        if bridged && fired(first..first + 19 * 12) {
            out.push(RelationNotice::Bridge { guid, event: "UNIT_INVENTORY_CHANGED" });
        }
        if index == 190 {
            if let Some((old, new)) = notify.edge(index) {
                if (old ^ new) & 0x180 != 0 {
                    out.extend(refresh(objects, guid));
                }
                out.push(RelationNotice::Signal {
                    guid,
                    event: "PLAYER_FLAGS_CHANGED",
                });
            }
        }
        if index == 195 {
            if let Some((old, new)) = notify.edge(index) {
                if (old ^ new) & 0x00ff_0000 != 0 {
                    name_update(&mut out, guid);
                }
                if (old ^ new) & 0xff00_0000 != 0 {
                    name_update(&mut out, guid);
                    out.extend(refresh(objects, guid));
                }
            }
        }
        if fired(196..197) {
            out.extend(refresh(objects, guid));
        }
        // This own watch is not the unit field-event bridge: reactivation only
        // removes FieldNotice::Unit, not its reaction's Plate/Signal notices.
        if objects.self_guid() == Some(guid) && fired(10..12) {
            out.extend(refresh(objects, guid));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
    const ME: u64 = 7;
    const PET: u64 = 8;
    const OTHER: u64 = 9;
    const FAR: u64 = 10;
    fn create(objects: &mut ObjectWorld, guid: u64, kind: EntityKind, fields: &[(u16, u32)]) {
        let mut values = vec![
            (2, if kind == EntityKind::Player { 0x19 } else { 9 }),
            (22, 100),
            (28, 100),
        ];
        values.extend_from_slice(fields);
        objects.apply(&SessionEvent::ObjectCreate {
            guid,
            kind,
            display_id: None,
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&values).into_created(if kind == EntityKind::Player {
                ObjectType::Player
            } else {
                ObjectType::Unit
            }),
        });
    }
    fn world() -> ObjectWorld {
        let mut objects = ObjectWorld::default();
        objects.begin(ME);
        create(
            &mut objects,
            ME,
            EntityKind::Player,
            &[(8, PET as u32), (9, 0)],
        );
        create(
            &mut objects,
            PET,
            EntityKind::Unit,
            &[(12, ME as u32), (13, 0)],
        );
        create(&mut objects, OTHER, EntityKind::Unit, &[]);
        create(&mut objects, FAR, EntityKind::Player, &[]);
        objects.apply(&SessionEvent::ObjectUpdateEnd);
        objects
    }
    fn change(
        objects: &mut ObjectWorld,
        guid: u64,
        fields: &[(u16, u32)],
    ) -> (Vec<ObjectNotice>, Vec<RelationNotice>) {
        objects.apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(fields),
        });
        let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let out = notices.iter().flat_map(|n| notice(n, objects)).collect();
        (notices, out)
    }
    fn pair(guid: u64) -> [RelationNotice; 2] {
        [
            RelationNotice::Colour(guid),
            RelationNotice::Signal {
                guid,
                event: "UNIT_FACTION",
            },
        ]
    }
    #[test]
    fn faction_refresh_colours_before_each_signal_and_player_sweeps_skip_owned_pet() {
        let mut objects = world();
        let (_, out) = change(&mut objects, ME, &[(35, 2)]);
        let expected: Vec<_> = [ME, PET, OTHER, FAR]
            .into_iter()
            .flat_map(pair)
            .chain([RelationNotice::Bridge {
                guid: ME,
                event: "UNIT_FACTION",
            }])
            .collect();
        assert_eq!(out, expected);
        let (_, out) = change(&mut objects, OTHER, &[(35, 3)]);
        assert_eq!(
            out,
            pair(OTHER)
                .into_iter()
                .chain([RelationNotice::Bridge {
                    guid: OTHER,
                    event: "UNIT_FACTION"
                }])
                .collect::<Vec<_>>()
        );
    }
    #[test]
    fn both_unit_flag_arms_remain_two_refreshes_before_tutorial_and_bridge() {
        let mut objects = world();
        let (_, out) = change(&mut objects, ME, &[(46, 0x5080)]);
        let refresh: Vec<_> = [ME, PET, OTHER, FAR].into_iter().flat_map(pair).collect();
        let mut expected = refresh.clone();
        expected.extend(refresh);
        expected.push(RelationNotice::Tutorial(
            super::super::tutorial::id::PVP_COMBAT,
        ));
        expected.push(RelationNotice::Bridge {
            guid: ME,
            event: "UNIT_FLAGS",
        });
        assert_eq!(out, expected);
    }
    #[test]
    fn multiword_owner_runs_once_at_unchanged_first_visited_word() {
        let mut objects = world();
        let (notices, out) = change(&mut objects, OTHER, &[(10, 0), (11, 1)]);
        assert!(matches!(
            notices.first(),
            Some(ObjectNotice::FieldVisit { index: 10, .. })
        ));
        assert_eq!(
            out,
            [
                RelationNotice::Gate(OTHER),
                RelationNotice::Colour(OTHER),
                RelationNotice::Signal {
                    guid: OTHER,
                    event: "UNIT_FACTION"
                }
            ]
        );
        assert!(notices
            .iter()
            .filter(|n| matches!(n, ObjectNotice::Field { index: 11, .. }))
            .all(|n| notice(n, &objects).is_empty()));
    }
    #[test]
    fn original_low_word_block_compares_last_summoner_copy_and_persuaded_has_no_name_gate() {
        let mut objects = world();
        objects.apply(&SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[(10, 0)]),
        });
        objects.apply(&SessionEvent::ObjectValues {
            guid: OTHER,
            fields: ObjectFields::from_pairs(&[(13, 1)]),
        });
        let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let out: Vec<_> = notices.iter().flat_map(|n| notice(n, &objects)).collect();
        assert!(matches!(
            notices.first(),
            Some(ObjectNotice::FieldVisit { index: 10, .. })
        ));
        let one = [
            RelationNotice::Gate(OTHER),
            RelationNotice::Colour(OTHER),
            RelationNotice::Signal {
                guid: OTHER,
                event: "UNIT_FACTION",
            },
        ];
        assert_eq!(out, [one.clone(), one].concat());
        let (_, out) = change(&mut objects, OTHER, &[(18, 0), (19, 1)]);
        assert_eq!(out, pair(OTHER));
    }
    #[test]
    fn own_charmed_by_object_watch_is_separate_and_survives_a_removed_unit_bridge() {
        let mut objects = world();
        let (_, out) = change(&mut objects, ME, &[(10, 0), (11, 1)]);
        assert_eq!(
            out.iter()
                .filter(|n| matches!(n, RelationNotice::Colour(ME)))
                .count(),
            2
        );
        assert!(objects.hold(ME));
        objects.apply(&SessionEvent::ObjectDestroyed(ME));
        assert_eq!(objects.unhold(ME), [ObjectNotice::Released(ME)]);
        let (notices, out) = change(&mut objects, ME, &[(10, 0), (11, 2)]);
        assert!(notices
            .iter()
            .any(|n| matches!(n, ObjectNotice::Field { bridged: false, .. })));
        assert_eq!(
            out.iter()
                .filter(|n| matches!(n, RelationNotice::Colour(ME)))
                .count(),
            2,
            "the own reaction watch is distinct from the temporarily removed Unit bridge"
        );
        objects.apply(&SessionEvent::ObjectsRemoved(vec![OTHER]));
        let (_, out) = change(&mut objects, OTHER, &[(35, 7)]);
        assert_eq!(out, pair(OTHER));
    }
    #[test]
    fn player_flags_bytes_and_duel_watch_order_preserves_name_before_reaction() {
        let mut objects = world();
        let (_, out) = change(
            &mut objects,
            FAR,
            &[(190, 0x100), (195, 0x0101_0000), (196, 1)],
        );
        let mut expected = pair(FAR).to_vec();
        expected.push(RelationNotice::Signal {
            guid: FAR,
            event: "PLAYER_FLAGS_CHANGED",
        });
        name_update(&mut expected, FAR);
        name_update(&mut expected, FAR);
        expected.extend(pair(FAR));
        expected.extend(pair(FAR));
        assert_eq!(out, expected);
        let (_, out) = change(&mut objects, FAR, &[(190, 0x102)]);
        assert_eq!(
            out,
            [RelationNotice::Signal {
                guid: FAR,
                event: "PLAYER_FLAGS_CHANGED"
            }]
        );
    }
    #[test]
    fn tap_flag_signals_without_recolour_and_equal_rewrite_is_quiet() {
        let mut objects = world();
        let (_, out) = change(&mut objects, OTHER, &[(143, 4)]);
        assert_eq!(
            out,
            [
                RelationNotice::Signal {
                    guid: OTHER,
                    event: "UNIT_FACTION"
                },
                RelationNotice::Bridge {
                    guid: OTHER,
                    event: "UNIT_DYNAMIC_FLAGS"
                }
            ]
        );
        let (_, out) = change(&mut objects, OTHER, &[(143, 4)]);
        assert!(out.is_empty());
    }
}
