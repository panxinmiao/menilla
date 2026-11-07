//! Source aura watcher/bridge places inside one original object notify block.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::ObjectType;
use menilla_session::world::{ObjectNotice, ObjectWorld};
pub(crate) const AURA_WATCH_SPAN: usize = 54;

/// This range copy is callback data, never a second writable descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuraWatch {
    pub guid: u64,
    pub allocation: u64,
    pub old: [u32; AURA_WATCH_SPAN],
    pub new: [u32; AURA_WATCH_SPAN],
    pub health: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AuraNotice {
    /// Type signal when false; the unit field-event bridge when true.
    Unit {
        guid: u64,
        bridge: bool,
    },
    PlayerRebuild,
    /// Combat log, aura-state kits/CharProcs and removal effects need this real
    /// callback. An unbound consumer must keep the typed debt, not discard it.
    Watch(AuraWatch),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuraFieldNotice {
    pub range_start: u16,
    pub object_watch: bool,
    pub notice: AuraNotice,
}

/// Merge by (the current visit, range_start, object_watch), stable at equal
/// places. At flags46 insert the type aura signal after reaction type notices
/// and before the object UNIT_FLAGS bridge. Consume before the next packet.
pub(crate) fn field_notices(notice: &ObjectNotice, objects: &ObjectWorld) -> Vec<AuraFieldNotice> {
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
    if !matches!(kind, ObjectType::Unit | ObjectType::Player) {
        return Vec::new();
    }
    let Some(record) = objects.object(guid) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if index == 46
        && notify
            .edge(index)
            .is_some_and(|(old, new)| (old ^ new) & 0x0800_0000 != 0)
    {
        out.push(AuraFieldNotice {
            range_start: 46,
            object_watch: false,
            notice: AuraNotice::Unit {
                guid,
                bridge: false,
            },
        });
    }
    if notify.first_changed_visit(47..101) == Some(index) {
        let mut new = [0; AURA_WATCH_SPAN];
        for (field, value) in record.fields.raw_fields() {
            if (47..101).contains(&field) {
                new[usize::from(field - 47)] = value;
            }
        }
        let mut old = new;
        let mut any = false;
        for field in 47..101 {
            if notify.first_changed_visit(field..field + 1) == Some(field) {
                if let Some((copy, _)) = notify.edge(field) {
                    old[usize::from(field - 47)] = copy;
                    any = true;
                }
            }
        }
        if any {
            out.push(AuraFieldNotice {
                range_start: 47,
                object_watch: false,
                notice: AuraNotice::Watch(AuraWatch {
                    guid,
                    allocation: record.allocation,
                    old,
                    new,
                    health: record.fields.unit_health().unwrap_or(0),
                }),
            });
        }
        if bridged {
            out.push(AuraFieldNotice {
                range_start: 47,
                object_watch: true,
                notice: AuraNotice::Unit { guid, bridge: true },
            });
        }
    }
    // OnPlayerAurasChanged is an own object watch, not the field-event bridge;
    // source reactivation removes only FieldNotice::Unit, not this callback.
    if kind == ObjectType::Player
        && objects.self_guid() == Some(guid)
        && notify.first_changed_visit(47..125) == Some(index)
    {
        out.push(AuraFieldNotice {
            range_start: 47,
            object_watch: true,
            notice: AuraNotice::PlayerRebuild,
        });
    }
    if bridged && notify.first_changed_visit(113..125) == Some(index) {
        out.push(AuraFieldNotice {
            range_start: 113,
            object_watch: true,
            notice: AuraNotice::Unit { guid, bridge: true },
        });
    }
    out.sort_by_key(|n| (n.range_start, n.object_watch));
    out
}
