use super::*;
use crate::client::NativeSession;
use benilla_protocol::messages::ObjectType;
use crate::client::{combat_watch::VitalNotice, relation_host::FieldNotice, tutorial};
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
        let mut placed = Vec::new();
        let flipped = old ^ new;
        if flipped & 0x10 != 0 {
            placed.push((
                (index, false),
                FieldNotice::Death(Notice::GhostEdge(new & 0x10 != 0)),
            ));
        }
        // Resting follows the ghost arm of the same active-player watch (0x5eead0).
        if flipped & 0x20 != 0 {
            if new & 0x20 != 0 {
                placed.push((
                    (index, false),
                    FieldNotice::Vital(VitalNotice::Tutorial(tutorial::id::RESTING)),
                ));
            }
            placed.push((
                (index, false),
                FieldNotice::Vital(VitalNotice::Global("PLAYER_UPDATE_RESTING")),
            ));
        }
        placed
    }
}
