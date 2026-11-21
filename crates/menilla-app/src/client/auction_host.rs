//! NPC auction session over the stock AuctionUI and authoritative packet rows.
//! Ported from pinned Benilla ui_auction. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    casting_inventory::{count_of, InventoryLanded, InventoryScope, InventoryWait},
    host::{self, SharedState},
    inventory::{self, items::RollCatalogs},
    query_cache::Ask,
    ClientCatalogs, ClientHost,
};
use benilla_protocol::messages::{auction_filter, AuctionListEntry};
use benilla_ui::{
    auction_sort::AuctionSortStack,
    script::{
        cancel_fee, live::LiveAsk, AuctionCall, AuctionCanQuery, AuctionCategory,
        AuctionDepositRate, AuctionHighBidder, AuctionItemRow, AuctionListState, AuctionRowBid,
        AuctionRowQuery, AuctionState, AuctionSubCategory, BidVerdict, RecordAsk, ScriptCall,
        UiScript, BIDDER, LIST, OWNER,
    },
};
use menilla_session::ClientCommand;

mod net;
pub(super) use net::handles;
#[cfg(test)]
mod tests;

const QUERY_THROTTLE_SECS: f64 = 5.0;
const OUTBID_ROOM: usize = 8;

#[derive(Default)]
struct Page {
    id: u32,
    rows: Vec<AuctionListEntry>,
    total: u32,
    at: u32,
    pending: usize,
}

pub(super) struct AuctionOpen {
    pub(super) auctioneer: Option<u64>,
    house_id: u32,
    lists: [Page; 3],
    next_page: u32,
    query_until: Option<f64>,
    refresh: [bool; 3],
    offsets: [u32; 3],
    sorts: [AuctionSortStack; 3],
    outbid: Vec<(u32, u32)>,
    outbid_room: usize,
    last_bid: u32,
    waiting_names: Vec<(u64, usize)>,
    waiting_messages: Vec<(u32, &'static str)>,
}

impl Default for AuctionOpen {
    fn default() -> Self {
        Self {
            auctioneer: None,
            house_id: 0,
            lists: Default::default(),
            next_page: 0,
            query_until: None,
            refresh: [false; 3],
            offsets: [0; 3],
            sorts: AuctionSortStack::seeded_all(),
            outbid: Vec::new(),
            outbid_room: OUTBID_ROOM,
            last_bid: 0,
            waiting_names: Vec::new(),
            waiting_messages: Vec::new(),
        }
    }
}

impl AuctionOpen {
    fn clear(&mut self) {
        self.auctioneer = None;
        self.house_id = 0;
        self.refresh = [false; 3];
    }

    pub(super) fn free_callbacks(&mut self) {
        self.waiting_names.clear();
        self.waiting_messages.clear();
    }

    fn empty_lists(&mut self, clear_pending: bool) {
        for page in &mut self.lists {
            self.next_page = self.next_page.wrapping_add(1);
            page.id = self.next_page;
            page.rows.clear();
            page.total = 0;
            if clear_pending {
                page.pending = 0;
            }
        }
    }

    fn open(&mut self, guid: u64, house_id: u32) {
        self.auctioneer = Some(guid);
        self.house_id = house_id;
        self.offsets = [0; 3];
        self.refresh[OWNER] = true;
        self.refresh[BIDDER] = true;
        self.query_until = None;
        self.empty_lists(false);
    }

    pub(super) fn reset_world(&mut self) {
        self.clear();
        self.query_until = None;
        self.empty_lists(true);
    }

    fn can_query(&self, now: f64) -> bool {
        self.query_until.is_none_or(|until| now >= until)
    }

    fn listing(&mut self, list: usize, offset: u32) -> Option<ClientCommand> {
        if !self.refresh[list] {
            return None;
        }
        let auctioneer = self.auctioneer.unwrap_or(0);
        self.refresh[list] = false;
        self.offsets[list] = offset;
        if list == OWNER {
            return Some(ClientCommand::AuctionListOwnerItems {
                auctioneer,
                list_from: offset,
            });
        }
        let auction_ids = self
            .outbid
            .iter()
            .filter(|(house, _)| *house == self.house_id)
            .map(|(_, auction_id)| *auction_id)
            .collect();
        if let Some(first) = self
            .outbid
            .iter()
            .position(|(house, _)| *house == self.house_id)
        {
            self.outbid.remove(first);
        }
        Some(ClientCommand::AuctionListBidderItems {
            auctioneer,
            list_from: offset,
            auction_ids,
        })
    }

    /// The reference's full-array growth drops the pair that triggered it.
    fn remember_outbid(&mut self, house: u32, auction: u32) {
        if self.outbid.len() >= self.outbid_room {
            self.outbid_room = self.outbid_room.saturating_mul(2);
        } else {
            self.outbid.push((house, auction));
        }
    }
}

fn deposit(s: &SharedState, c: &ClientCatalogs) -> u32 {
    c.auction_houses
        .as_ref()
        .and_then(|h| h.deposit_percent(s.auction.house_id))
        .unwrap_or(0)
}

fn bid_fields(s: &SharedState, list: usize, e: &AuctionListEntry, at: u32) -> AuctionRowBid {
    let me = s.objects.active_player();
    let own_bid = me == Some(e.bidder_guid);
    let named_bidder = if list == OWNER && me == Some(e.owner_guid) {
        e.bidder_guid
    } else {
        0
    };
    let high_bidder = if named_bidder != 0 {
        s.names
            .resolve_player(named_bidder, Ask::Read)
            .map_or(AuctionHighBidder::Nil, |name| {
                AuctionHighBidder::Name(name.to_owned())
            })
    } else if own_bid && !(list == OWNER && me == Some(e.owner_guid)) {
        AuctionHighBidder::Player
    } else {
        AuctionHighBidder::Nil
    };
    AuctionRowBid {
        min_increment: e.min_increment,
        bid_amount: e.current_bid,
        deadline: at.wrapping_add(e.time_left_ms),
        bidder_rank: if own_bid {
            2
        } else {
            u8::from(e.bidder_guid != 0)
        },
        high_bidder,
        named_bidder,
    }
}

fn row(
    s: &SharedState,
    c: &ClientCatalogs,
    list: usize,
    e: &AuctionListEntry,
    at: u32,
) -> AuctionItemRow {
    let item = s.casting_items.held(e.item_entry);
    let bid = bid_fields(s, list, e, at);
    let roll = e.random_property_id as u32;
    let properties = RollCatalogs {
        props: c.inventory.random.as_ref(),
        enchants: c.inventory.enchants.as_ref(),
        suffix_template: s.inventory.suffix_template.as_deref(),
    };
    let name = item.map(|t| properties.name(&t.name, roll));
    let link = name.as_ref().map(|n| {
        inventory::item_link_full(
            e.item_entry,
            e.perm_enchant,
            roll,
            e.suffix_factor,
            n,
            item.map_or(0, |t| t.quality),
        )
    });
    AuctionItemRow {
        auction_id: e.auction_id,
        item_id: e.item_entry,
        random_property_id: roll,
        charges: e.spell_charges,
        name,
        texture: item.and_then(|t| {
            c.item_displays
                .as_ref()?
                .get(t.display_info_id)?
                .icon
                .clone()
        }),
        count: e.count,
        quality: item.map(|t| t.quality),
        level: item.map_or(0, |t| t.required_level),
        min_bid: e.start_bid,
        min_increment: bid.min_increment,
        buyout_price: e.buyout,
        bid_amount: bid.bid_amount,
        high_bidder: bid.high_bidder,
        owner: s
            .names
            .resolve_player(e.owner_guid, Ask::Read)
            .map(str::to_owned),
        deadline: bid.deadline,
        bidder_rank: bid.bidder_rank,
        base_name: item.map(|t| t.name.clone()),
        link,
        owner_guid: e.owner_guid,
        named_bidder: bid.named_bidder,
    }
}

fn list_state(s: &SharedState, c: &ClientCatalogs, list: usize) -> AuctionListState {
    let page = &s.auction.lists[list];
    AuctionListState {
        total: page.total,
        sort: s.auction.sorts[list],
        page: page.id,
        pending: page.pending != 0,
        removed: Default::default(),
        rows: page
            .rows
            .iter()
            .map(|e| row(s, c, list, e, page.at))
            .collect(),
    }
}

fn categories(c: &ClientCatalogs) -> Vec<AuctionCategory> {
    // The item class table at reference 0x807060, in menu order.
    const CLASSES: [(u32, bool); 10] = [
        (2, true),
        (4, true),
        (1, true),
        (0, false),
        (7, false),
        (6, true),
        (11, true),
        (9, true),
        (5, false),
        (15, false),
    ];
    let (Some(classes), Some(subclasses)) = (&c.inventory.classes, &c.item_sub_classes) else {
        return Vec::new();
    };
    CLASSES
        .into_iter()
        .filter_map(|(class_id, has_subclass_filter)| {
            let name = classes.name(class_id)?.to_owned();
            let subclasses = subclasses
                .subclasses_of(class_id)
                .into_iter()
                .filter(|&sub| subclasses.display_flags(class_id, sub) & 0x2 == 0)
                .filter_map(|sub| {
                    Some(AuctionSubCategory {
                        sub_id: sub,
                        name: subclasses.name(class_id, sub)?.to_owned(),
                        has_inv_types: subclasses.flags(class_id, sub) & 0x200 != 0,
                    })
                })
                .collect();
            Some(AuctionCategory {
                class_id,
                name,
                has_subclass_filter,
                subclasses,
            })
        })
        .collect()
}

impl ClientHost {
    pub(super) fn seed_auction_vm(&self, script: &mut UiScript) {
        script.set_auction_item_classes(categories(&self.catalogs));
        self.seed_auction_lists(script);
    }

    fn seed_auction_lists(&self, script: &mut UiScript) {
        let state = {
            let s = self.shared.borrow();
            AuctionState {
                lists: std::array::from_fn(|list| list_state(&s, &self.catalogs, list)),
                deposit_percent: deposit(&s, &self.catalogs),
            }
        };
        script.set_auction(state);
    }

    pub(super) fn auction_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &AuctionRowQuery| {
            let s = self.shared.borrow();
            let page = s.auction.lists.get(q.list).filter(|p| p.id == q.page)?;
            let entry = page
                .rows
                .iter()
                .find(|entry| entry.auction_id == q.auction_id)?;
            Some(row(&s, &self.catalogs, q.list, entry, page.at))
        }) || ask.answer(|_: &AuctionCanQuery| {
            let s = self.shared.borrow();
            Some(s.auction.can_query(s.world_elapsed))
        }) || ask
            .answer(|_: &AuctionDepositRate| Some(deposit(&self.shared.borrow(), &self.catalogs)))
    }

    pub(super) fn auction_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let call = match call {
            ScriptCall::Auction(call) => call,
            ScriptCall::RecordAsk(RecordAsk::AuctionName { guid, list }) => {
                let mut s = self.shared.borrow_mut();
                if *list < 3
                    && *guid != 0
                    && s.names
                        .resolve_player(*guid, Ask::Event(&s.commands))
                        .is_none()
                    && !s.auction.waiting_names.contains(&(*guid, *list))
                {
                    s.auction.waiting_names.push((*guid, *list));
                }
                return true;
            }
            ScriptCall::RecordAsk(RecordAsk::AuctionSellItem(guid)) => {
                let s = self.shared.borrow();
                if let Some(entry) = s
                    .objects
                    .object(*guid)
                    .and_then(|o| o.fields.object_entry())
                {
                    if s.casting_items
                        .template(entry, *guid, Ask::Event(&s.commands))
                        .is_none()
                    {
                        s.casting_items.wait_for(entry, InventoryWait::AuctionSell);
                    }
                }
                return true;
            }
            _ => return false,
        };
        match call {
            AuctionCall::Close => self.auction_close(Some(script)),
            AuctionCall::Sort { list, column } => {
                if let Some(stack) = self.shared.borrow_mut().auction.sorts.get_mut(*list) {
                    stack.promote(*column);
                }
            }
            call => self.auction_send(script, call),
        }
        true
    }

    fn auction_send(&mut self, script: &mut UiScript, call: &AuctionCall) {
        let (error, clear) = self.auction_wire(call);
        if let Some(key) = error {
            host::display_key(script, &self.shared, key);
            script.signal_point(self);
        }
        if clear {
            script.clear_auction_sell_item();
            self.inventory_sync_locks(script);
            script.signal_point(self);
        }
    }

    fn auction_wire(&self, call: &AuctionCall) -> (Option<&'static str>, bool) {
        let mut s = self.shared.borrow_mut();
        let Some(auctioneer) = s.auction.auctioneer else {
            return (None, false);
        };
        let mut clear = false;
        let player = s
            .objects
            .active_player()
            .and_then(|guid| s.objects.object(guid));
        let command = match call {
            AuctionCall::Query(q) if s.auction.can_query(s.world_elapsed) => {
                s.auction.query_until = Some(s.world_elapsed + QUERY_THROTTLE_SECS);
                Some(ClientCommand::AuctionListItems {
                    auctioneer,
                    list_from: q.list_from,
                    searched_name: q.name.clone(),
                    level_min: q.min_level,
                    level_max: q.max_level,
                    slot_id: q.inv_type.unwrap_or(auction_filter::ANY),
                    main_category: q.class.unwrap_or(auction_filter::ANY),
                    sub_category: q.sub_class.unwrap_or(auction_filter::ANY),
                    quality: q.quality,
                    usable: q.usable,
                })
            }
            AuctionCall::OwnerList { offset } => s.auction.listing(OWNER, *offset),
            AuctionCall::BidderList { offset } => s.auction.listing(BIDDER, *offset),
            AuctionCall::Start(Ok(req)) => {
                clear = true;
                Some(ClientCommand::AuctionSellItem {
                    auctioneer,
                    item_guid: req.item_guid,
                    bid: req.min_bid,
                    buyout: req.buyout,
                    etime_minutes: req.duration,
                })
            }
            AuctionCall::Start(Err(key)) => return (Some(key), false),
            AuctionCall::Cancel { auction_id, bid } => {
                if *bid != 0
                    && player
                        .is_none_or(|p| p.fields.player_money().unwrap_or(0) < cancel_fee(*bid))
                {
                    return (Some("ERR_NOT_ENOUGH_MONEY"), false);
                }
                Some(ClientCommand::AuctionRemoveItem {
                    auctioneer,
                    auction_id: *auction_id,
                })
            }
            AuctionCall::Bid(bid) => {
                let Some(player) = player else {
                    return (None, false);
                };
                let money = player.fields.player_money().unwrap_or(0);
                match bid.verdict(money, || {
                    let max = s.casting_items.held(bid.item_id)?.max_count as i32;
                    let carried = count_of(
                        &player.fields,
                        &s.objects,
                        bid.item_id,
                        InventoryScope::QUEST_ITEMS,
                    );
                    Some((max, carried as i32))
                }) {
                    BidVerdict::Send(price) => {
                        s.auction.last_bid = price;
                        Some(ClientCommand::AuctionPlaceBid {
                            auctioneer,
                            auction_id: bid.auction_id,
                            price,
                        })
                    }
                    BidVerdict::Refuse(key) => return (Some(key), false),
                    BidVerdict::Drop => None,
                }
            }
            _ => None,
        };
        if let Some(command) = command {
            let _ = s.commands.send(command);
        }
        (None, clear)
    }

    pub(super) fn auction_close(&mut self, script: Option<&mut UiScript>) {
        let auctioneer = self.shared.borrow().auction.auctioneer;
        let Some(auctioneer) = auctioneer else { return };
        if let Some(script) = script {
            script.fire_event("AUCTION_HOUSE_CLOSED", vec![]);
            script.signal_point(self);
            let current = self.shared.borrow().auction.auctioneer;
            if current == Some(auctioneer)
                && self.release_interaction_here(script, auctioneer, true)
            {
                self.auction_close(Some(script));
            }
            let mut s = self.shared.borrow_mut();
            if s.auction.auctioneer == Some(auctioneer) {
                s.auction.clear();
            }
            drop(s);
            script.close_auction_session();
            script.clear_auction_sell_item();
            self.inventory_sync_locks(script);
            script.signal_point(self);
        } else {
            self.release_interaction_without_vm(auctioneer, true);
            self.shared.borrow_mut().auction.clear();
        }
    }

    pub(super) fn auction_world_enter(&mut self, script: &mut UiScript) {
        self.shared.borrow_mut().auction.reset_world();
        script.clear_auction_sell_item();
        self.seed_auction_lists(script);
        script.clear_auction_selections();
        self.inventory_sync_locks(script);
        script.signal_point(self);
    }

    fn auction_list_tail(&mut self, script: &mut UiScript, list: usize) {
        let (state, sorts) = {
            let s = self.shared.borrow();
            (list_state(&s, &self.catalogs, list), s.auction.sorts)
        };
        let pending = state.pending;
        script.set_auction_list(list, state, sorts);
        if !pending {
            script.sort_auction_list(list);
            script.signal_point(self);
        }
    }

    pub(super) fn auction_name_landed(&mut self, script: &mut UiScript, guid: u64) {
        let waits = {
            let mut s = self.shared.borrow_mut();
            let mut waits = Vec::new();
            s.auction.waiting_names.retain(|&(waiting, list)| {
                if waiting == guid {
                    waits.push(list);
                    false
                } else {
                    true
                }
            });
            waits
        };
        for list in waits {
            self.auction_update(script, list);
        }
    }

    fn auction_update(&mut self, script: &mut UiScript, list: usize) {
        let name = match list {
            LIST => "AUCTION_ITEM_LIST_UPDATE",
            OWNER => "AUCTION_OWNED_LIST_UPDATE",
            _ => "AUCTION_BIDDER_LIST_UPDATE",
        };
        script.fire_event(name, vec![]);
        script.signal_point(self);
    }

    pub(super) fn auction_item_landed(&mut self, script: &mut UiScript, answer: InventoryLanded) {
        match answer.callback {
            InventoryWait::AuctionPage(list) => {
                let done = {
                    let mut s = self.shared.borrow_mut();
                    let page = &mut s.auction.lists[list];
                    page.pending = page.pending.saturating_sub(1);
                    page.pending == 0
                };
                if done {
                    self.auction_list_tail(script, list);
                }
            }
            InventoryWait::AuctionSell if answer.known => {
                script.fire_event("NEW_AUCTION_UPDATE", vec![]);
                script.signal_point(self);
            }
            InventoryWait::AuctionMessage => {
                let key = {
                    let mut s = self.shared.borrow_mut();
                    s.auction
                        .waiting_messages
                        .iter()
                        .position(|(entry, _)| *entry == answer.entry)
                        .map(|index| s.auction.waiting_messages.remove(index).1)
                };
                if let Some(key) = key.filter(|_| answer.known) {
                    self.auction_notification_line(Some(script), key, answer.entry);
                }
            }
            _ => {}
        }
    }
}
