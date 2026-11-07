//! Source unit-field visual receipts; no mutable descriptor or render state.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::{field::FIELD_UNIT_LEVEL, messages::ObjectType};
use menilla_session::world::{ObjectNotice, ObjectWorld};
use menilla_world::effects::client::Owner;

#[derive(Clone, Debug)]
pub(crate) struct LevelReceipt {
    pub(crate) owner: Owner,
    pub(crate) at: u64,
}

/// Pinned arm_level_up_fx: every actual level-field delta on a streamed unit,
/// including a decrease. Creation and SMSG_LEVELUP_INFO are not this producer.
pub(crate) fn level_notice(notice: &ObjectNotice, objects: &ObjectWorld) -> Option<LevelReceipt> {
    let (guid, kind, index, notify) = match notice {
        ObjectNotice::Field {
            guid,
            kind,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            kind,
            index,
            notify,
            ..
        } => (*guid, *kind, *index, notify),
        _ => return None,
    };
    if index != FIELD_UNIT_LEVEL || !matches!(kind, ObjectType::Unit | ObjectType::Player) {
        return None;
    }
    let (old, new) = notify.edge(FIELD_UNIT_LEVEL)?;
    if old == new {
        return None;
    }
    let record = objects.object(guid).filter(|record| record.is_unit())?;
    Some(LevelReceipt {
        owner: Owner {
            guid,
            allocation: record.allocation,
        },
        at: super::group::stamp(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
    const UNIT: u64 = 7;
    fn create(
        objects: &mut ObjectWorld,
        kind: EntityKind,
        object_type: ObjectType,
    ) -> Vec<ObjectNotice> {
        let mut notices = objects
            .apply(&SessionEvent::ObjectCreate {
                guid: UNIT,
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
                fields: ObjectFields::from_pairs(&[(2, 9), (34, 10)]).into_created(object_type),
            })
            .unwrap_or_default();
        notices.extend(
            objects
                .apply(&SessionEvent::ObjectUpdateEnd)
                .unwrap_or_default(),
        );
        notices
    }
    fn level(objects: &mut ObjectWorld, value: u32) -> Vec<LevelReceipt> {
        objects.apply(&SessionEvent::ObjectValues {
            guid: UNIT,
            fields: ObjectFields::from_pairs(&[(34, value)]),
        });
        objects
            .apply(&SessionEvent::ObjectUpdateEnd)
            .unwrap_or_default()
            .iter()
            .filter_map(|notice| level_notice(notice, objects))
            .collect()
    }
    #[test]
    fn a_real_level_delta_dings_both_directions_but_stream_in_and_unchanged_do_not() {
        let mut objects = ObjectWorld::default();
        let notices = create(&mut objects, EntityKind::Unit, ObjectType::Unit);
        assert!(notices
            .iter()
            .all(|notice| level_notice(notice, &objects).is_none()));
        let owner = objects.object(UNIT).unwrap().allocation;
        for value in [11, 8] {
            let receipts = level(&mut objects, value);
            assert_eq!(receipts.len(), 1);
            assert_eq!(
                receipts[0].owner,
                Owner {
                    guid: UNIT,
                    allocation: owner
                }
            );
        }
        assert!(level(&mut objects, 8).is_empty());
    }
    #[test]
    fn receipt_keeps_the_original_allocation_and_nonunits_never_ding() {
        let mut objects = ObjectWorld::default();
        create(&mut objects, EntityKind::Unit, ObjectType::Unit);
        let receipt = level(&mut objects, 11).pop().unwrap();
        objects.apply(&SessionEvent::ObjectDestroyed(UNIT));
        create(&mut objects, EntityKind::Unit, ObjectType::Unit);
        assert_ne!(
            receipt.owner.allocation,
            objects.object(UNIT).unwrap().allocation
        );
        objects.clear();
        create(&mut objects, EntityKind::GameObject, ObjectType::GameObject);
        assert!(level(&mut objects, 11).is_empty());
    }
}
