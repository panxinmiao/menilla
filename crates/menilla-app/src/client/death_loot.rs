//! Source arm_loot_fx's immutable notify inputs, at the real field place.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::{
    EntityKind,
    field::{FIELD_CORPSE_DYNAMIC_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH},
    messages::ObjectType,
};
use menilla_session::world::{ObjectBody, ObjectNotice, ObjectWorld};
use menilla_world::effects::client::Owner;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Edge {
    Arrived,
    Field {
        index: u16,
        old: u32,
        new: u32,
        at: u64,
    },
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Receipt {
    pub owner: Owner,
    pub kind: EntityKind,
    pub edge: Edge,
}
pub(crate) fn read(notice: &ObjectNotice, objects: &ObjectWorld) -> Option<Receipt> {
    let (guid, edge) = match notice {
        ObjectNotice::Allocated(guid) | ObjectNotice::Reactivated(guid) => (*guid, Edge::Arrived),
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
        } => {
            let relevant = match kind {
                ObjectType::Unit | ObjectType::Player => {
                    matches!(*index, FIELD_UNIT_HEALTH | FIELD_UNIT_DYNAMIC_FLAGS)
                }
                ObjectType::Corpse => *index == FIELD_CORPSE_DYNAMIC_FLAGS,
                _ => false,
            };
            if !relevant {
                return None;
            }
            let (old, new) = notify.edge(*index)?;
            if old == new {
                return None;
            }
            (
                *guid,
                Edge::Field {
                    index: *index,
                    old,
                    new,
                    at: super::group::stamp(),
                },
            )
        }
        _ => return None,
    };
    let record = objects.object(guid)?;
    let ObjectBody::World { kind, .. } = record.body else {
        return None;
    };
    if !matches!(
        kind,
        EntityKind::Unit | EntityKind::Player | EntityKind::Corpse
    ) {
        return None;
    }
    Some(Receipt {
        owner: Owner {
            guid,
            allocation: record.allocation,
        },
        kind,
        edge,
    })
}
