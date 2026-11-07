//! Adapted from pinned631. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_session::ClientCommand;
pub(crate) mod flags {
    pub const GOSSIP: u32 = 1;
    pub const QUESTGIVER: u32 = 2;
    pub const VENDOR: u32 = 4;
    pub const FLIGHTMASTER: u32 = 8;
    pub const TRAINER: u32 = 16;
    pub const SPIRITHEALER: u32 = 32;
    pub const SPIRITGUIDE: u32 = 64;
    pub const INNKEEPER: u32 = 128;
    pub const BANKER: u32 = 256;
    pub const PETITIONER: u32 = 512;
    pub const TABARDDESIGNER: u32 = 1024;
    pub const BATTLEMASTER: u32 = 2048;
    pub const AUCTIONEER: u32 = 4096;
    pub const STABLEMASTER: u32 = 8192;
}
/// The reference's NPC-service ladder, `0x5f0130`'s first-match-wins walk over `UNIT_NPC_FLAGS`,
/// low bit to high. The cursor classifier `0x482200` walks the same bits but projects them lossily
/// (Speak is bits 0, 1, 5, 6, 9, 10, 11 and 13; Buy is 8 and 12), so the send keys on the bit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ServiceArm {
    /// Bit 0: `0x5f02a4` → `0x5df4d0`.
    Gossip,
    /// Bit 1, and the target's cached questgiver status ∉ {0, 1} (`0x5f02c0` → `0x5df490`).
    Questgiver,
    /// Bit 2: `0x5f0317` → `0x5df5d0`.
    Vendor,
    /// Bit 3: `0x5f034e` → `0x5ed020`.
    FlightMaster,
    /// Bit 4: `0x5f0385` → `0x5df680`.
    Trainer,
    /// Bit 5: `0x5f03bc` → `0x5df730`. Ghost-gated, and sends nothing.
    SpiritHealer,
    /// Bit 6: `0x5f03f3` → `0x5df950`. Ghost-gated.
    SpiritGuide,
    /// Bit 7: `0x5f042a` → `0x5dfdc0`. Sends nothing.
    Innkeeper,
    /// Bit 8: `0x5f0461` → `0x5dffe0`.
    Banker,
    /// Bit 9: `0x5f04e3` → `0x5e0060`.
    Petitioner,
    /// Bit 10: `0x5f051a` → `0x5e00e0`.
    TabardDesigner,
    /// Bit 11: `0x5f0551` → `0x5e01a0`.
    Battlemaster,
    /// Bit 12: `0x5f0588` → `0x5e0220`.
    Auctioneer,
    /// Bit 13: `0x5f05bc` → `0x5e02a0`.
    StableMaster,
}

/// The ladder; `None` when no consulted bit is set (`0x5f05ca`). REPAIR (bit 14) has no arm, and
/// the reference's redundant `bits 9 AND 10` test reaches bit 9's handler, so it is omitted.
pub(crate) fn service_arm(npc_flags: u32, quest_status: Option<u32>) -> Option<ServiceArm> {
    use flags as f;
    let bit = |m: u32| npc_flags & m != 0;
    Some(if bit(f::GOSSIP) {
        ServiceArm::Gossip
    } else if bit(f::QUESTGIVER) && quest_status.is_some_and(|s| s != 0 && s != 1) {
        // The cursor ladder's own predicate (`0x482362`), shared so the two cannot disagree.
        ServiceArm::Questgiver
    } else if bit(f::VENDOR) {
        ServiceArm::Vendor
    } else if bit(f::FLIGHTMASTER) {
        ServiceArm::FlightMaster
    } else if bit(f::TRAINER) {
        ServiceArm::Trainer
    } else if bit(f::SPIRITHEALER) {
        ServiceArm::SpiritHealer
    } else if bit(f::SPIRITGUIDE) {
        ServiceArm::SpiritGuide
    } else if bit(f::INNKEEPER) {
        ServiceArm::Innkeeper
    } else if bit(f::BANKER) {
        ServiceArm::Banker
    } else if bit(f::PETITIONER) {
        ServiceArm::Petitioner
    } else if bit(f::TABARDDESIGNER) {
        ServiceArm::TabardDesigner
    } else if bit(f::BATTLEMASTER) {
        ServiceArm::Battlemaster
    } else if bit(f::AUCTIONEER) {
        ServiceArm::Auctioneer
    } else if bit(f::STABLEMASTER) {
        ServiceArm::StableMaster
    } else {
        return None;
    })
}

/// What a taken [`ServiceArm`] does.
pub(crate) enum ServiceAction {
    /// The arm's own opcode.
    Send(ClientCommand),
    /// The vendor arm's cursor fork (`0x5df5d7`): sell the held item, then clear the cursor.
    SellFromCursor(ClientCommand),
    /// Raise `CONFIRM_BINDER` locally and send nothing (`0x5dfdc0`).
    AskBinder,
    /// Raise `CONFIRM_XP_LOSS` locally and send nothing (`0x5df730`).
    AskSpiritHealer,
    /// Adopt this guide as the area's spirit healer; `0x5df950` → `0x4921c0` sends the query.
    AcquireSpiritGuide,
    /// `TalkToTrainer` (`0x5f0385` → `0x5df680`): the asked guid, the open trainer closed, then
    /// `CMSG_TRAINER_LIST`.
    TalkToTrainer,
    /// Nothing goes out; the payload says why, for the debug line.
    Silent(&'static str),
}

/// A taken arm → what benilla does. `cursor_sale` is the guid of a mode-1 item on the cursor, as
/// the reference's `GetCursorItem 0x494c60`. The spirit arms are ghost-gated (`0x5df74a`,
/// `0x5df962`: `PLAYER_FLAGS` bit 4), silent for the living. The tabard arm's shapeshift refusal
/// (`ERR_EMBLEMERROR_NOTABARDGEOSET`) and same-vendor no-op are not built.
pub(crate) fn service_action(
    arm: ServiceArm,
    guid: u64,
    ghost: bool,
    cursor_sale: Option<u64>,
) -> ServiceAction {
    match arm {
        ServiceArm::Gossip => ServiceAction::Send(ClientCommand::GossipHello { guid }),
        ServiceArm::Questgiver => ServiceAction::Send(ClientCommand::QuestgiverHello { npc: guid }),
        // A held item sells (`CMSG_SELL_ITEM 0x1a0`) instead of listing, with no merchant-window
        // test; the re-click gate stops it while this vendor's window is open.
        ServiceArm::Vendor => match cursor_sale {
            Some(item_guid) => ServiceAction::SellFromCursor(ClientCommand::SellItem {
                vendor: guid,
                item_guid,
                // Always 0 (`xor ecx,ecx` at `0x5df5ee`): the whole stack
                // (`ItemHandler.cpp:495`).
                count: 0,
            }),
            None => ServiceAction::Send(ClientCommand::ListInventory { guid }),
        },
        ServiceArm::FlightMaster => ServiceAction::Send(ClientCommand::TaxiQueryNodes { guid }),
        ServiceArm::Trainer => ServiceAction::TalkToTrainer,
        ServiceArm::SpiritHealer if ghost => ServiceAction::AskSpiritHealer,
        ServiceArm::SpiritHealer => ServiceAction::Silent("spirit healer, and we are alive"),
        // The query goes through the proximity poll's routine after a `(0,0)` cache bust, so a
        // click beside the current guide still re-asks for the wave.
        ServiceArm::SpiritGuide if ghost => ServiceAction::AcquireSpiritGuide,
        ServiceArm::SpiritGuide => ServiceAction::Silent("spirit guide, and we are alive"),
        ServiceArm::Innkeeper => ServiceAction::AskBinder,
        ServiceArm::Banker => ServiceAction::Send(ClientCommand::BankerActivate { guid }),
        ServiceArm::Petitioner => {
            ServiceAction::Send(ClientCommand::PetitionShowList { npc: guid })
        }
        ServiceArm::TabardDesigner => {
            ServiceAction::Send(ClientCommand::TabardVendorActivate { npc: guid })
        }
        ServiceArm::Battlemaster => {
            ServiceAction::Send(ClientCommand::BattlemasterHello { npc: guid })
        }
        ServiceArm::Auctioneer => {
            ServiceAction::Send(ClientCommand::AuctionHello { auctioneer: guid })
        }
        ServiceArm::StableMaster => {
            ServiceAction::Send(ClientCommand::ListStabledPets { npc: guid })
        }
    }
}

/// The source QuestGiver status cells only. Panel state remains its future owner.
#[derive(Default)]
pub(crate) struct QuestStatuses {
    statuses: std::collections::HashMap<u64, u32>,
    refused: std::collections::HashMap<u64, u32>,
    refused_count: u32,
    reask: u32,
}
impl QuestStatuses {
    pub(crate) fn statuses(&self) -> &std::collections::HashMap<u64, u32> {
        &self.statuses
    }
    pub(crate) fn bump_reask(&mut self) {
        self.reask = self.reask.wrapping_add(1);
    }
    pub(crate) fn reask_epoch(&self) -> u32 {
        self.reask
    }
    pub(crate) fn event(&mut self, event: &benilla_protocol::SessionEvent) -> bool {
        let benilla_protocol::SessionEvent::QuestGiverStatus { npc, status } = event else {
            return false;
        };
        if benilla_protocol::guid::is_player(*npc)
            || benilla_protocol::guid::is_creature_or_pet(*npc)
        {
            self.statuses.insert(*npc, *status);
        } else {
            self.refused.insert(*npc, *status);
            self.refused_count = self.refused_count.saturating_add(1);
        }
        true
    }
    pub(crate) fn status(&self, guid: u64) -> Option<u32> {
        self.statuses.get(&guid).copied()
    }
    pub(crate) fn clear_status(&mut self, guid: u64) {
        self.statuses.remove(&guid);
    }
    pub(crate) fn retain_statuses(&mut self, live: impl Fn(u64) -> bool) {
        self.statuses.retain(|&g, _| live(g));
        self.refused.retain(|&g, _| live(g));
    }
    pub(crate) fn clear_session(&mut self) {
        self.statuses.clear();
    }
}
