//! Real installed AuctionUI over memory transport and canonical bag/coinage fields.
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY as AUCTIONEER, ME},
    gameobjects::npc::flags::AUCTIONEER as AUCTION_FLAG,
    inventory_integration_tests::{info, item, put_guid, template, values},
    selection::ObjectRef,
};
use benilla_protocol::{
    guid,
    messages::{
        auction_action, auction_error, auction_filter, AuctionCommandTail, AuctionListEntry,
    },
    SessionEvent,
};
use menilla_session::ClientCommand;

const ENTRY: u32 = 9_420_000;
const CARRIED: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x4201;
const SELLER: u64 = 0x4321;

fn row(id: u32, owner: u64, bid: u32) -> AuctionListEntry {
    AuctionListEntry {
        auction_id: id,
        item_entry: ENTRY,
        perm_enchant: 0,
        random_property_id: 0,
        suffix_factor: 0,
        count: 2,
        spell_charges: 0,
        owner_guid: owner,
        start_bid: 100,
        min_increment: 0,
        buyout: 950,
        time_left_ms: 500_000,
        bidder_guid: if bid == 0 { 0 } else { SELLER },
        current_bid: bid,
    }
}

#[test]
#[ignore = "requires installed stock AuctionUI and MemoryNet"]
fn installed_auction_reopen_preserves_only_item_callbacks_outside_the_replaced_page() {
    let (mut session, h, mut t) = setup();
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: AUCTIONEER,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    let hello = || {
        send(
            &h,
            SessionEvent::AuctionHello {
                auctioneer: AUCTIONEER,
                house_id: 1,
            },
        )
    };
    let page = |entries: &[u32]| {
        send(
            &h,
            SessionEvent::AuctionListResult {
                auctions: entries
                    .iter()
                    .map(|&entry| AuctionListEntry {
                        item_entry: entry,
                        ..row(entry, ME, 0)
                    })
                    .collect(),
                total_count: entries.len() as u32,
            },
        )
    };
    hello();
    pump(&mut session, &mut t);
    lua::<()>(
        &mut session,
        r#"
        assert(AuctionFrame:IsVisible() and IsAddOnLoaded("Blizzard_AuctionUI"))
        auctionUpdates = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("AUCTION_ITEM_LIST_UPDATE")
        f:SetScript("OnEvent", function() auctionUpdates = auctionUpdates + 1 end)
    "#,
    );
    page(&[ENTRY]);
    page(&[ENTRY + 1]);
    template(&h, ENTRY, info(&session, "Superseded ring"));
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<u32>(&mut session, "return auctionUpdates"),
        0,
        "replacing a page cancels the template wait on the superseded row"
    );

    lua::<()>(&mut session, "HideUIPanel(AuctionFrame)");
    hello();
    pump(&mut session, &mut t);
    template(&h, ENTRY + 2, info(&session, "Cached ring"));
    page(&[ENTRY + 2, ENTRY + 3]);
    pump(&mut session, &mut t);
    assert_eq!(lua::<u32>(&mut session, "return auctionUpdates"), 0);
    template(&h, ENTRY + 1, info(&session, "Ring from the earlier visit"));
    pump(&mut session, &mut t);
    let after_old_reply = lua::<(u32, bool)>(
        &mut session,
        r#"
        return auctionUpdates, BrowseButton1Name:GetText() == "Cached ring" or BrowseButton2Name:GetText() == "Cached ring"
    "#,
    );
    assert_eq!(
        after_old_reply,
        (1, true),
        "the earlier visit's outstanding answer refreshes the reopened browse tab"
    );
    template(&h, ENTRY + 3, info(&session, "Fresh ring"));
    pump(&mut session, &mut t);
    assert_eq!(lua::<u32>(&mut session, "return auctionUpdates"), 2);
    assert!(lua::<bool>(
        &mut session,
        r#"
        return BrowseButton1Name:GetText() == "Fresh ring" or BrowseButton2Name:GetText() == "Fresh ring"
    "#
    ));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock AuctionUI and memory transport"]
fn installed_auction_search_bid_sell_cancel_and_range_close_follow_packet_order() {
    let (mut session, h, mut t) = setup();
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: AUCTIONEER,
            position: [1., 0., 0.],
            orientation: 0.,
        },
    );
    send(
        &h,
        values(AUCTIONEER, &[(35, faction), (147, AUCTION_FLAG)]),
    );
    send(&h, values(ME, &[(1176, 2_000)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);
    assert!(lua::<bool>(
        &mut session,
        "return not IsAddOnLoaded('Blizzard_AuctionUI')"
    ));
    lua::<()>(
        &mut session,
        r#"
        AH = {show=0, browse=0, close=0}
        local f=CreateFrame('Frame')
        f:RegisterEvent('AUCTION_HOUSE_SHOW')
        f:RegisterEvent('AUCTION_HOUSE_CLOSED')
        f:RegisterEvent('AUCTION_ITEM_LIST_UPDATE')
        f:SetScript('OnEvent', function()
          if event=='AUCTION_HOUSE_SHOW' then AH.show=AH.show+1 end
          if event=='AUCTION_HOUSE_CLOSED' then AH.close=AH.close+1 end
          if event=='AUCTION_ITEM_LIST_UPDATE' then AH.browse=AH.browse+1 end
        end)
    "#,
    );
    let target = ObjectRef::of(AUCTIONEER, session.objects().object(AUCTIONEER).unwrap());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .host_out(|script| ui.host.talk_ladder_here(script, target));
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionHello {
            auctioneer: AUCTIONEER
        }
    )));
    assert!(lua::<bool>(&mut session, "return AH.show == 0"));
    send(
        &h,
        SessionEvent::AuctionHello {
            auctioneer: AUCTIONEER,
            house_id: 1,
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local category = GetAuctionItemClasses()
        return AH.show==1 and IsAddOnLoaded('Blizzard_AuctionUI')
            and AuctionFrame:IsVisible()==1 and type(category)=='string' and category~=''
    "#
    ));

    lua::<()>(
        &mut session,
        r#"
        assert(CanSendAuctionQuery())
        QueryAuctionItems('cloth', 10, 20, nil, 1, nil, 1, 1, 2)
        assert(not CanSendAuctionQuery())
        QueryAuctionItems('throttled')
    "#,
    );
    let found: Vec<_> = h
        .commands
        .try_iter()
        .filter(|c| matches!(c, ClientCommand::AuctionListItems { .. }))
        .collect();
    assert!(matches!(&found[..], [ClientCommand::AuctionListItems {
        auctioneer: AUCTIONEER, searched_name, list_from: 50, level_min: 10, level_max: 20,
        main_category: 2, slot_id: auction_filter::ANY, quality: 2, usable: 1, ..
    }] if searched_name == "cloth"));

    send(
        &h,
        SessionEvent::AuctionListResult {
            auctions: vec![row(91, SELLER, 0)],
            total_count: 61,
        },
    );
    pump(&mut session, &mut t);
    let (loaded, total): (u32, u32) = lua(&mut session, "return GetNumAuctionItems('list')");
    assert_eq!((loaded, total), (1, 61));
    assert!(lua::<bool>(&mut session, "return AH.browse==0"));
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::ItemQuery { entry: ENTRY, .. })));
    let mut cloth = info(&session, "Test Auction Cloth");
    cloth.sell_price = 100;
    template(&h, ENTRY, cloth);
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        return AH.browse==1 and GetAuctionItemInfo('list',1)=='Test Auction Cloth'
    "#
    ));
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: SELLER })));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: SELLER,
            name: "TestSeller".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local _,_,_,_,_,_,_,_,_,_,_,seller = GetAuctionItemInfo('list',1)
        return AH.browse==2 and seller=='TestSeller'
    "#
    ));

    lua::<()>(&mut session, "PlaceAuctionBid('list',1,120)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionPlaceBid {
            auctioneer: AUCTIONEER,
            auction_id: 91,
            price: 120
        }
    )));
    assert_eq!(
        lua::<u32>(
            &mut session,
            "local _,_,_,_,_,_,_,_,_,bid=GetAuctionItemInfo('list',1) return bid"
        ),
        0
    );
    send(
        &h,
        SessionEvent::AuctionCommandResult {
            auction_id: 91,
            action: auction_action::BID_PLACED,
            error: auction_error::OK,
            tail: AuctionCommandTail::BidPlaced { new_min_outbid: 6 },
        },
    );
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<u32>(
            &mut session,
            "local _,_,_,_,_,_,_,_,_,bid=GetAuctionItemInfo('list',1) return bid"
        ),
        120
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(commands.iter().any(|c| matches!(
        c,
        ClientCommand::AuctionListBidderItems {
            auctioneer: AUCTIONEER,
            ..
        }
    )));
    assert!(commands
        .iter()
        .any(|c| matches!(c, ClientCommand::Emote { emote: 3 })));
    lua::<()>(&mut session, "PlaceAuctionBid('list',1,950)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionPlaceBid {
            auctioneer: AUCTIONEER,
            auction_id: 91,
            price: 950
        }
    )));
    assert_eq!(lua::<u32>(&mut session, "return GetMoney()"), 2_000);

    let mut seats = Vec::new();
    put_guid(&mut seats, 532, CARRIED);
    send(&h, item(CARRIED, ENTRY, 2, false, &[]));
    send(&h, values(ME, &seats));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);

    lua::<()>(
        &mut session,
        r#"
        AuctionFrameTab_OnClick(3)
        PickupContainerItem(0, 1)
        ClickAuctionSellItemButton()
        assert(GetAuctionSellItemInfo()=='Test Auction Cloth')
        assert(CalculateAuctionDeposit(120)>0)
        StartAuction(100,200,120)
        assert(not GetAuctionSellItemInfo())
    "#,
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionSellItem {
            auctioneer: AUCTIONEER,
            item_guid: CARRIED,
            bid: 100,
            buyout: 200,
            etime_minutes: 120
        }
    )));
    assert!(
        session.objects().object(CARRIED).is_some(),
        "waiting for server inventory update"
    );
    send(
        &h,
        SessionEvent::AuctionCommandResult {
            auction_id: 92,
            action: auction_action::STARTED,
            error: auction_error::OK,
            tail: AuctionCommandTail::Empty,
        },
    );
    pump(&mut session, &mut t);
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionListOwnerItems {
            auctioneer: AUCTIONEER,
            ..
        }
    )));
    send(
        &h,
        SessionEvent::AuctionOwnerListResult {
            auctions: vec![row(92, ME, 110)],
            total_count: 1,
        },
    );
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "CancelAuction(1)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::AuctionRemoveItem {
            auctioneer: AUCTIONEER,
            auction_id: 92
        }
    )));
    assert_eq!(
        lua::<u32>(&mut session, "return (GetNumAuctionItems('owner'))"),
        1
    );
    send(
        &h,
        SessionEvent::AuctionCommandResult {
            auction_id: 92,
            action: auction_action::REMOVED,
            error: auction_error::OK,
            tail: AuctionCommandTail::Empty,
        },
    );
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<u32>(&mut session, "return (GetNumAuctionItems('owner'))"),
        0
    );
    assert_eq!(lua::<u32>(&mut session, "return GetMoney()"), 2_000);

    send(
        &h,
        SessionEvent::ObjectMove {
            guid: AUCTIONEER,
            position: [30., 0., 0.],
            orientation: 0.,
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return AH.close>=1 and AuctionFrame:IsVisible()==nil and (GetNumAuctionItems('list'))==1"
    ));
    assert!(session.shared.borrow().auction.auctioneer.is_none());
    assert!(session.shared.borrow().interaction_guid.is_none());
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::AuctionRemoveItem { .. })));
}
