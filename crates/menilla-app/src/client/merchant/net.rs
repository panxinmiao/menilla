//! Pinned631 merchant packets and buyback notification places.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_protocol::SessionEvent;
use menilla_session::world::{ObjectNotice, ObjectWorld};
#[derive(Clone, Debug)]
pub(crate) enum Notice {
    Open {
        vendor: u64,
        items: Vec<VendorItem>,
    },
    Show,
    Update,
    Line(&'static str),
    Unlock(u64),
    /// The original quest-log purchase-progress leg, before MERCHANT_UPDATE.
    Bought {
        entry: u32,
        count: u32,
    },
}
pub(crate) struct Placed {
    pub(crate) range: u16,
    pub(crate) object: bool,
    pub(crate) notice: Notice,
}
impl MerchantOpen {
    pub(crate) fn event(&mut self, event: &SessionEvent) -> Option<Vec<Notice>> {
        let mut out = Vec::new();
        match event {
            SessionEvent::VendorInventory { vendor, items } => out.push(Notice::Open {
                vendor: *vendor,
                items: items.clone(),
            }),
            SessionEvent::VendorBuyResult {
                vendor,
                slot,
                new_count,
                purchase_count,
            } => {
                self.settle_world_reset();
                if self.listed != Some(*vendor) {
                    return Some(out);
                }
                if let Some(entry) = self.update_stock(*slot, *new_count) {
                    out.push(Notice::Bought {
                        entry,
                        count: *purchase_count,
                    });
                }
                if self.vendor == Some(*vendor) {
                    out.push(Notice::Update);
                }
            }
            SessionEvent::VendorBuyFailed {
                vendor,
                item_entry,
                reason,
            } => {
                self.settle_world_reset();
                if *reason == buy_result::ITEM_ALREADY_SOLD && self.listed == Some(*vendor) {
                    let rows = self.sold_out(*item_entry);
                    if self.vendor == Some(*vendor) {
                        out.extend((0..rows).map(|_| Notice::Update));
                    }
                }
                if let Some(key) = buy_error_key(*reason) {
                    out.push(Notice::Line(key));
                }
            }
            SessionEvent::VendorSellFailed {
                item_guid, reason, ..
            } => {
                if *reason != 0 {
                    if let Some(key) = sell_error_key(*reason) {
                        out.push(Notice::Line(key));
                    }
                    if *item_guid != 0 {
                        out.push(Notice::Unlock(*item_guid));
                    }
                }
            }
            SessionEvent::Disconnected { .. } => self.clear_session(),
            _ => return None,
        }
        Some(out)
    }
}
/// 0x4fac8d watches PLAYER_SECTION+0x1038 for 0x60 bytes: the price/timestamp rows,
/// not the separately located twelve item guids. It fires with no merchant open too.
pub(crate) fn field_notice(n: &ObjectNotice, objects: &ObjectWorld) -> Option<Placed> {
    let (guid, kind, index, notify) = match n {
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
    if kind != benilla_protocol::messages::ObjectType::Player
        || objects.active_player() != Some(guid)
    {
        return None;
    }
    let first = notify.first_changed_visit(1226..1250)?;
    (first == index).then_some(Placed {
        range: 1226,
        object: true,
        notice: Notice::Update,
    })
}
