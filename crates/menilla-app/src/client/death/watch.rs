use super::*;
use crate::client::NativeSession;
use benilla_protocol::messages::ObjectType;
use menilla_session::world::ObjectNotice;

impl NativeSession {
    /// Append after PLAYER_FLAGS_CHANGED/reaction at the same type-watch place.
    pub(in crate::client) fn death_object_notice(
        &mut self,
        notice: &ObjectNotice,
    ) -> Vec<((u16, bool), crate::client::relation_host::FieldNotice)> {
        let (guid, index, notify) = match notice {
            ObjectNotice::Field {
                guid,
                kind: ObjectType::Player,
                index,
                notify,
                ..
            }
            | ObjectNotice::FieldVisit {
                guid,
                kind: ObjectType::Player,
                index,
                notify,
                ..
            } => (*guid, *index, notify),
            _ => return vec![],
        };
        if index != 190 || self.shared.borrow().objects.active_player() != Some(guid) {
            return vec![];
        }
        let Some((old, new)) = notify.edge(index) else {
            return vec![];
        };
        if (old ^ new) & 0x10 == 0 {
            return vec![];
        }
        vec![(
            (190, false),
            crate::client::relation_host::FieldNotice::Death(Notice::GhostEdge(new & 0x10 != 0)),
        )]
    }
}
