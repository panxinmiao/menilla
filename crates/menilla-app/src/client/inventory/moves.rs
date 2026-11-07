//! Pinned631 item move senders; only the server changes descriptor seats.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::wire_pos;
use benilla_protocol::messages::BAG_PLAYER_INVENTORY;
use menilla_session::ClientCommand;
pub(crate) fn send_auto_equip(
    commands: &crossbeam_channel::Sender<ClientCommand>,
    bag_index: u8,
    slot: u8,
    ammo: Option<u32>,
) {
    if let Some(entry) = ammo {
        log::debug!("ui_items: set ammo entry {entry} (wire {bag_index}/{slot})");
        let _ = commands.send(ClientCommand::SetAmmo { entry });
    } else {
        log::debug!("ui_items: autoequip wire {bag_index}/{slot}");
        let _ = commands.send(ClientCommand::AutoEquipItem { bag_index, slot });
    }
}

pub(crate) fn send_container_move(
    commands: &crossbeam_channel::Sender<ClientCommand>,
    mv: benilla_ui::script::ContainerMove,
) {
    let (Some(src), Some(dst)) = (
        wire_pos(mv.src_bag, mv.src_slot),
        wire_pos(mv.dst_bag, mv.dst_slot),
    ) else {
        log::debug!("ui_items: container move {mv:?} out of range — ignored");
        return;
    };
    match mv.count {
        None => {
            let (src_wire_bag, src_slot) = src;
            let (dst_wire_bag, dst_slot) = dst;
            if src_wire_bag == BAG_PLAYER_INVENTORY && dst_wire_bag == BAG_PLAYER_INVENTORY {
                log::debug!(
                    "ui_items: swap backpack lua {}→{} (wire 255 slot {src_slot}↔{dst_slot})",
                    mv.src_slot,
                    mv.dst_slot
                );
                let _ = commands.send(ClientCommand::SwapInvItem { src_slot, dst_slot });
            } else {
                log::debug!(
                    "ui_items: swap whole-space lua {}/{}→{}/{} (wire {src_wire_bag}/{src_slot}→{dst_wire_bag}/{dst_slot})",
                    mv.src_bag, mv.src_slot, mv.dst_bag, mv.dst_slot
                );
                let _ = commands.send(ClientCommand::SwapItem {
                    dst_bag: dst_wire_bag,
                    dst_slot,
                    src_bag: src_wire_bag,
                    src_slot,
                });
            }
        }
        Some(n) => {
            let (src_bag, src_slot) = src;
            let (dst_bag, dst_slot) = dst;
            let count = n.min(u32::from(u8::MAX)) as u8;
            log::debug!(
                "ui_items: split lua {}/{}→{}/{} × {count} (wire {src_bag}/{src_slot}→{dst_bag}/{dst_slot})",
                mv.src_bag, mv.src_slot, mv.dst_bag, mv.dst_slot
            );
            let _ = commands.send(ClientCommand::SplitItem {
                src_bag,
                src_slot,
                dst_bag,
                dst_slot,
                count,
            });
        }
    }
}
