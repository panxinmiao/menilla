//! Pinned631 merchant packet senders. The server alone changes money/items/durability.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::inventory;
use super::*;
use benilla_protocol::messages::BAG_PLAYER_INVENTORY;
use benilla_ui::script::MerchantCall;
use menilla_session::ClientCommand;
pub(crate) enum Step {
    None,
    Send(ClientCommand),
    RepairAll,
}
pub(crate) fn step(
    open: &MerchantOpen,
    player: Option<(u64, &ObjectFields)>,
    call: MerchantCall,
) -> Step {
    let command = match call {
        MerchantCall::Buy { row, quantity } => {
            let (Some(vendor), Some(_)) = (open.vendor, player) else {
                return Step::None;
            };
            let Some(item) = open.row_at(row).filter(|it| it.slot != 0) else {
                return Step::None;
            };
            ClientCommand::BuyItem {
                vendor,
                entry: item.entry,
                count: quantity.clamp(1, u32::from(u8::MAX)) as u8,
            }
        }
        // PickupMerchantItem never tests the current vendor cell for this arm.
        MerchantCall::Sell { item_guid, count } => ClientCommand::SellItem {
            vendor: open.vendor.unwrap_or(0),
            item_guid,
            count,
        },
        MerchantCall::Buyback(index) => {
            let (Some(vendor), Some((_, me))) = (open.vendor, player) else {
                return Step::None;
            };
            let order = buyback_order(me);
            let Some(&idx) = index.checked_sub(1).and_then(|i| order.get(i as usize)) else {
                return Step::None;
            };
            ClientCommand::BuybackItem {
                vendor,
                slot: BUYBACK_SLOT_FIRST + u32::from(idx),
            }
        }
        MerchantCall::RepairAll => {
            if open.vendor.is_some() && player.is_some() {
                return Step::RepairAll;
            } else {
                return Step::None;
            }
        }
        MerchantCall::BuyIntoBag { bag_guid, entry } => {
            let (Some(vendor), Some((guid, _))) = (open.vendor, player) else {
                return Step::None;
            };
            ClientCommand::BuyItemInSlot {
                vendor,
                entry,
                bag_guid: bag_guid.unwrap_or(guid),
                bag_slot: 0xff,
                count: 1,
            }
        }
        MerchantCall::BuyInSlot { bag, slot, entry } => {
            let (Some(vendor), Some((guid, me))) = (open.vendor, player) else {
                return Step::None;
            };
            let Some((bag_index, bag_slot)) = inventory::wire_pos(bag, slot) else {
                return Step::None;
            };
            let bag_guid = if bag_index == BAG_PLAYER_INVENTORY {
                Some(guid)
            } else if let Some(bank_bag) = bag_index.checked_sub(inventory::BANK_BAG_SLOT_FIRST) {
                me.player_bank_bag_slot(bank_bag).filter(|g| *g != 0)
            } else {
                me.player_inv_slot(bag_index).filter(|g| *g != 0)
            };
            let Some(bag_guid) = bag_guid else {
                return Step::None;
            };
            ClientCommand::BuyItemInSlot {
                vendor,
                entry,
                bag_guid,
                bag_slot,
                count: 1,
            }
        }
        MerchantCall::Close => return Step::None,
    };
    Step::Send(command)
}
