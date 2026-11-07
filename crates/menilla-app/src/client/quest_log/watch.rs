//! Source field_watch quest-slot, log-rebuild and bridge order.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::{quest_slot_state, ObjectType};
use menilla_session::world::{ObjectNotice, ObjectWorld};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    Bridge(u64),
    Accepted(u32),
    LfgTypes,
    Log,
}
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub(crate) range: u16,
    pub(crate) object: bool,
    pub(crate) notice: Notice,
}
pub(crate) fn notice(notice: &ObjectNotice, objects: &ObjectWorld) -> Vec<Placed> {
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
        _ => return Vec::new(),
    };
    if kind != ObjectType::Player {
        return Vec::new();
    }
    let Some(fields) = objects.object(guid).map(|o| &o.fields) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |notice| {
        out.push(Placed {
            range: 198,
            object: true,
            notice,
        })
    };
    if bridged && block.first_changed_visit(198..258) == Some(index) {
        push(Notice::Bridge(guid));
    }
    if objects.active_player() != Some(guid) {
        return out;
    }
    for slot in 0..20u16 {
        let id_field = 198 + 3 * slot;
        if block.first_changed_visit(id_field..id_field + 3) != Some(index) {
            continue;
        }
        if let Some(now) = fields.player_quest_log(slot as u8) {
            let was_id = block.edge(id_field).map_or(now.quest_id, |(old, _)| old);
            let was_state = block
                .edge(id_field + 1)
                .map_or(u32::from(now.state) << 24, |(old, _)| old)
                >> 24;
            let fail = now.state & quest_slot_state::FAIL != 0;
            let was_fail = was_state as u8 & quest_slot_state::FAIL != 0;
            if now.quest_id != 0 && (was_id == 0 || (was_id == now.quest_id && !fail && was_fail)) {
                push(Notice::Accepted(now.quest_id));
            }
        }
        push(Notice::LfgTypes);
    }
    if block.first_changed_visit(198..258) == Some(index) {
        push(Notice::Log);
    }
    out
}
