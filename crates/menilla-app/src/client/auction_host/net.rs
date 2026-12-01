//! Auction protocol handlers in the session's packet-time UI lane.
//! Ported from pinned Benilla ui_auction/net.rs. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    bid_fields, deposit, Ask, ClientHost, InventoryWait, Page, UiScript, BIDDER, LIST, OWNER,
};
use benilla_protocol::{
    messages::{auction_action, auction_error, AuctionCommandTail, AuctionListEntry},
    SessionEvent,
};
use benilla_ui::script::AuctionRowBid;
use menilla_session::ClientCommand;

pub(in crate::client) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::AuctionHello { .. }
            | SessionEvent::AuctionCommandResult { .. }
            | SessionEvent::AuctionListResult { .. }
            | SessionEvent::AuctionOwnerListResult { .. }
            | SessionEvent::AuctionBidderListResult { .. }
            | SessionEvent::AuctionBidderNotification(_)
            | SessionEvent::AuctionOwnerNotification(_)
            | SessionEvent::AuctionRemovedNotification { .. }
    )
}

struct BidPatch {
    bid: u32,
    increment: Option<u32>,
    bidder: u64,
    floor_at: Option<u32>,
}

impl ClientHost {
    pub(in crate::client) fn auction_packet(
        &mut self,
        mut script: Option<&mut UiScript>,
        event: SessionEvent,
    ) {
        match event {
            SessionEvent::AuctionHello {
                auctioneer,
                house_id,
            } => {
                self.auction_open(script, auctioneer, house_id);
            }
            SessionEvent::AuctionListResult {
                auctions,
                total_count,
            } => {
                self.auction_page(script, LIST, auctions, total_count);
            }
            SessionEvent::AuctionOwnerListResult {
                auctions,
                total_count,
            } => {
                self.auction_page(script, OWNER, auctions, total_count);
            }
            SessionEvent::AuctionBidderListResult {
                auctions,
                total_count,
            } => {
                self.auction_page(script, BIDDER, auctions, total_count);
            }
            SessionEvent::AuctionCommandResult {
                auction_id,
                action,
                error,
                tail,
            } => {
                self.auction_result(script, auction_id, action, error, tail);
            }
            SessionEvent::AuctionBidderNotification(event) => {
                if event.bid_or_zero == 0 {
                    self.auction_notification_line(
                        script.as_deref_mut(),
                        "ERR_AUCTION_WON_S",
                        event.item_entry,
                    );
                    self.auction_remove(script, event.auction_id);
                    return;
                }
                self.auction_notification_line(
                    script.as_deref_mut(),
                    "ERR_AUCTION_OUTBID_S",
                    event.item_entry,
                );
                let open = {
                    let mut s = self.shared.borrow_mut();
                    s.auction.remember_outbid(event.house_id, event.auction_id);
                    s.auction.house_id == event.house_id
                };
                if open {
                    let now = self.auction_clock(script.as_deref());
                    self.auction_patch(
                        script,
                        &[BIDDER, LIST],
                        event.auction_id,
                        BidPatch {
                            bid: event.bid_or_zero,
                            increment: Some(event.out_bid),
                            bidder: event.bidder_guid,
                            floor_at: Some(now),
                        },
                    );
                }
            }
            SessionEvent::AuctionOwnerNotification(event) => {
                if event.bidder_guid == 0 {
                    let key = if event.bid != 0 {
                        "ERR_AUCTION_SOLD_S"
                    } else {
                        "ERR_AUCTION_EXPIRED_S"
                    };
                    self.auction_notification_line(script.as_deref_mut(), key, event.item_entry);
                    self.auction_remove(script, event.auction_id);
                    return;
                }
                if self.shared.borrow().auction.auctioneer.is_some() {
                    let now = self.auction_clock(script.as_deref());
                    self.auction_patch(
                        script,
                        &[OWNER, LIST],
                        event.auction_id,
                        BidPatch {
                            bid: event.bid,
                            increment: Some(event.out_bid),
                            bidder: event.bidder_guid,
                            floor_at: Some(now),
                        },
                    );
                }
            }
            SessionEvent::AuctionRemovedNotification {
                auction_id,
                item_entry,
                ..
            } => {
                self.auction_notification_line(
                    script.as_deref_mut(),
                    "ERR_AUCTION_REMOVED_S",
                    item_entry,
                );
                self.auction_remove(script, auction_id);
            }
            _ => {}
        }
    }

    fn auction_clock(&self, script: Option<&UiScript>) -> u32 {
        script.map_or_else(
            || benilla_ui::script::auction_tick_ms(self.shared.borrow().world_elapsed),
            UiScript::auction_tick_ms,
        )
    }

    fn auction_open(&mut self, script: Option<&mut UiScript>, guid: u64, house_id: u32) {
        if let Some(script) = script {
            self.register_interaction_here(script, guid);
            self.shared.borrow_mut().auction.open(guid, house_id);
            self.seed_auction_lists(script);
            script.open_auction_session(deposit(&self.shared.borrow(), &self.catalogs));
            script.clear_auction_sell_item();
            self.inventory_sync_locks(script);
            script.signal_point(self);
            script.fire_event("AUCTION_HOUSE_SHOW", vec![]);
            script.signal_point(self);
        } else {
            self.register_interaction_without_vm(guid);
            self.shared.borrow_mut().auction.open(guid, house_id);
        }
    }

    fn auction_page(
        &mut self,
        script: Option<&mut UiScript>,
        list: usize,
        rows: Vec<AuctionListEntry>,
        total: u32,
    ) {
        let at = self.auction_clock(script.as_deref());
        {
            let mut s = self.shared.borrow_mut();
            let callback = InventoryWait::AuctionPage(list);
            // 0x4cc812 cancels waits for the rows still on the page being
            // replaced. A fresh greeting emptied the rows but kept their callbacks.
            let previous = &s.auction.lists[list];
            if previous.pending != 0 {
                for row in &previous.rows {
                    s.casting_items.cancel_wait(row.item_entry, callback);
                }
            }
            let mut pending = 0;
            for entry in &rows {
                if entry.item_entry != 0
                    && s.casting_items
                        .template(entry.item_entry, 0, Ask::Event(&s.commands))
                        .is_none()
                {
                    s.casting_items.wait_for(entry.item_entry, callback);
                    pending += 1;
                }
            }
            let a = &mut s.auction;
            if list != LIST && rows.len() as u32 != total {
                a.refresh[list] = true;
            }
            a.next_page = a.next_page.wrapping_add(1);
            a.lists[list] = Page {
                id: a.next_page,
                total: total.max(rows.len() as u32),
                rows,
                at,
                pending,
            };
        }
        if let Some(script) = script {
            self.auction_list_tail(script, list);
        }
    }

    fn auction_result(
        &mut self,
        mut script: Option<&mut UiScript>,
        auction_id: u32,
        action: u32,
        error: u32,
        tail: AuctionCommandTail,
    ) {
        match error {
            auction_error::OK => match action {
                auction_action::STARTED => {
                    self.auction_line(script, "ERR_AUCTION_STARTED");
                    self.auction_refresh(OWNER);
                }
                auction_action::REMOVED => {
                    self.auction_line(script.as_deref_mut(), "ERR_AUCTION_REMOVED");
                    self.auction_remove(script, auction_id);
                }
                auction_action::BID_PLACED => {
                    let increment = match tail {
                        AuctionCommandTail::BidPlaced { new_min_outbid } => Some(new_min_outbid),
                        _ => None,
                    };
                    self.auction_line(script.as_deref_mut(), "ERR_AUCTION_BID_PLACED");
                    {
                        let mut s = self.shared.borrow_mut();
                        let outbid = &mut s.auction.outbid;
                        if let Some(index) = outbid.iter().position(|&(_, id)| id == auction_id) {
                            outbid.remove(index);
                        }
                    }
                    self.auction_refresh(BIDDER);
                    let now = self.auction_clock(script.as_deref());
                    let patch = {
                        let s = self.shared.borrow();
                        s.auction.auctioneer.map(|_| BidPatch {
                            bid: s.auction.last_bid,
                            increment,
                            bidder: s.objects.active_player().unwrap_or(0),
                            floor_at: Some(now),
                        })
                    };
                    if let Some(patch) = patch {
                        self.auction_patch(script, &[LIST], auction_id, patch);
                    }
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::Emote { emote: 3 });
                }
                _ => {}
            },
            auction_error::HIGHER_BID => {
                let opened = self.shared.borrow().auction.auctioneer.is_some();
                if let (
                    true,
                    AuctionCommandTail::HigherBid {
                        new_bidder_guid,
                        new_bid,
                        new_min_outbid,
                    },
                ) = (opened, tail)
                {
                    self.auction_patch(
                        script.as_deref_mut(),
                        &[LIST, BIDDER],
                        auction_id,
                        BidPatch {
                            bid: new_bid,
                            increment: Some(new_min_outbid),
                            bidder: new_bidder_guid,
                            floor_at: None,
                        },
                    );
                }
                self.auction_line(script, "ERR_AUCTION_HIGHER_BID");
            }
            error => {
                let key = match error {
                    auction_error::INVENTORY => {
                        let result = match tail {
                            AuctionCommandTail::Inventory { result } => result,
                            _ => 0x28,
                        };
                        crate::client::inventory::equip_error::inventory_result_key(result)
                    }
                    auction_error::NOT_ENOUGH_MONEY => Some("ERR_NOT_ENOUGH_MONEY"),
                    auction_error::ITEM_NOT_FOUND => Some("ERR_ITEM_NOT_FOUND"),
                    auction_error::BID_INCREMENT => Some("ERR_AUCTION_BID_INCREMENT"),
                    auction_error::BID_OWN => Some("ERR_AUCTION_BID_OWN"),
                    auction_error::RESTRICTED_ACCOUNT => Some("ERR_RESTRICTED_ACCOUNT"),
                    _ => Some("ERR_AUCTION_DATABASE_ERROR"),
                };
                if let Some(key) = key {
                    self.auction_line(script, key);
                }
            }
        }
    }

    fn auction_refresh(&self, list: usize) {
        let mut s = self.shared.borrow_mut();
        let a = &mut s.auction;
        a.refresh[list] = true;
        if let Some(command) = a.listing(list, a.offsets[list]) {
            let _ = s.commands.send(command);
        }
    }

    fn auction_line(&mut self, script: Option<&mut UiScript>, key: &'static str) {
        if let Some(script) = script {
            crate::client::host::display_key(script, &self.shared, key);
            script.signal_point(self);
        }
    }

    pub(super) fn auction_notification_line(
        &mut self,
        script: Option<&mut UiScript>,
        key: &'static str,
        entry: u32,
    ) {
        let item_name = {
            let mut s = self.shared.borrow_mut();
            if let Some(item) = s.casting_items.template(entry, 0, Ask::Event(&s.commands)) {
                item.name.clone()
            } else {
                if entry != 0 {
                    s.casting_items
                        .wait_for(entry, InventoryWait::AuctionMessage);
                    s.auction.waiting_messages.push((entry, key));
                }
                return;
            }
        };
        if let Some(script) = script {
            let format = script.global_text(key);
            if !format.is_empty() {
                let text =
                    benilla_ui::strings::fill(&format, &[benilla_ui::strings::Arg::S(&item_name)]);
                crate::client::chat::system_line(script, &self.shared, text);
                script.signal_point(self);
            }
        }
    }

    fn auction_remove(&mut self, script: Option<&mut UiScript>, auction_id: u32) {
        let pages = {
            let mut s = self.shared.borrow_mut();
            std::array::from_fn(|index| {
                let page = &mut s.auction.lists[index];
                let row = page.rows.iter().position(|r| r.auction_id == auction_id)?;
                page.rows.remove(row);
                Some(page.id)
            })
        };
        if let Some(script) = script {
            script.remove_auction_from(auction_id, pages);
            script.signal_point(self);
        }
    }

    fn auction_patch(
        &mut self,
        mut script: Option<&mut UiScript>,
        lists: &[usize],
        auction_id: u32,
        patch: BidPatch,
    ) {
        let rows: Vec<(usize, u32, AuctionRowBid)> = {
            let mut s = self.shared.borrow_mut();
            lists
                .iter()
                .filter_map(|&list| {
                    let page = &mut s.auction.lists[list];
                    let e = page.rows.iter_mut().find(|e| e.auction_id == auction_id)?;
                    e.current_bid = patch.bid;
                    if let Some(increment) = patch.increment {
                        e.min_increment = increment;
                    }
                    e.bidder_guid = patch.bidder;
                    if let Some(now) = patch.floor_at {
                        let floor = now.wrapping_add(90_000);
                        if page.at.wrapping_add(e.time_left_ms) <= floor {
                            e.time_left_ms = floor.wrapping_sub(page.at);
                        }
                    }
                    let page = &s.auction.lists[list];
                    let e = page.rows.iter().find(|e| e.auction_id == auction_id)?;
                    Some((list, page.id, bid_fields(&s, list, e, page.at)))
                })
                .collect()
        };
        for (list, page, bid) in rows {
            if let Some(script) = script.as_deref_mut() {
                script.patch_auction_row(list, page, auction_id, bid);
                script.signal_point(self);
            }
        }
    }
}
