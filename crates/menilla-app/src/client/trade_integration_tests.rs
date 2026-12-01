//! Unmodified FrameXML and deterministic peer/server records through NativeSession.
use super::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::{info, item, put_guid, template, values},
};
use benilla_protocol::{
    guid,
    messages::{ObjectType, TradeItem, TradeStatus, TradeStatusExtended},
    EntityKind, ObjectFields, SessionEvent,
};
use menilla_session::ClientCommand;

const PEER: u64 = ME + 1;
const CLOTH: u32 = 9_620_001;
const PEER_CLOTH: u32 = 9_620_002;
const STACK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x6201;

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); original PetFrame and MemoryNet"]
fn installed_backpack_food_feeds_the_pet_from_its_frame_and_world_model() {
    use super::{
        casting_integration_tests::world_click, selection_click::ClickPick, tests::send_active_pet,
    };
    const FEED_PET: u32 = 6991;
    const JERKY: u32 = 117;
    for frame in [true, false] {
        let (mut session, h, mut elapsed) = setup();
        let pet = send_active_pet(&session, &h, [1., 0., 0.], &[0]);
        let mut player = vec![(36, 0x0301)];
        put_guid(&mut player, 532, STACK);
        send(&h, values(ME, &player));
        template(&h, JERKY, info(&session, "Tough Jerky"));
        send(&h, item(STACK, JERKY, 2, false, &[]));
        send(&h, SessionEvent::SpellLearned { spell_id: FEED_PET });
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut session, &mut elapsed);
        assert_eq!(
            session.shared.borrow().action_state.learned.feed_pet,
            Some(FEED_PET)
        );
        assert!(lua::<bool>(
            &mut session,
            "PickupContainerItem(0,1); PetFrame_OnClick('LeftButton'); return CursorHasItem() == 1"
        ));
        assert!(!h
            .commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::CastSpellItem { .. })));

        let mut creator = Vec::new();
        put_guid(&mut creator, 14, ME);
        send(&h, values(pet, &creator));
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut session, &mut elapsed);
        h.commands.try_iter().for_each(drop);
        lua::<()>(
            &mut session,
            r#"
            local listener = CreateFrame("Frame")
            listener:RegisterEvent("CURRENT_SPELL_CAST_CHANGED")
            listener:SetScript("OnEvent", function()
                if FoodHeldAtCast == nil then FoodHeldAtCast = CursorHasItem() == 1 end
            end)
        "#,
        );
        if frame {
            lua::<()>(&mut session, "PetFrame_OnClick('LeftButton')");
        } else {
            let mut pick = ClickPick {
                unit_distance: 1.,
                ..Default::default()
            };
            pick.seat_unit(&session.shared.borrow(), pet);
            world_click(&mut session, pick);
        }
        let wire: Vec<_> = h.commands.try_iter().collect();
        let casts: Vec<_> = wire
            .iter()
            .filter_map(|c| match c {
                ClientCommand::CastSpellItem {
                    spell_id,
                    item_guid,
                } => Some((*spell_id, *item_guid)),
                _ => None,
            })
            .collect();
        assert_eq!(casts, [(FEED_PET, STACK)], "frame={frame}, wire={wire:?}");
        assert!(lua::<bool>(
            &mut session,
            "return FoodHeldAtCast and not CursorHasItem()"
        ));
        if !frame {
            assert!(lua::<bool>(
                &mut session,
                "return UnitIsUnit('target','pet') == 1"
            ));
        }
    }
}

fn peer(faction: u32) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid: PEER,
        kind: EntityKind::Player,
        display_id: None,
        position: [3.0, 0.0, 0.0],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 10),
            (35, faction),
            (36, 0x0801),
        ])
        .into_created(ObjectType::Player),
    }
}

fn status(h: &super::tests::Harness, status: TradeStatus) {
    send(h, SessionEvent::TradeStatus { status });
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_trade_peer_offer_accept_mutation_and_cancel_follow_wire_order() {
    let (mut session, h, mut t) = setup();
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(&h, peer(faction));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: PEER,
            name: "Tradeprobe".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    template(&h, CLOTH, info(&session, "Own Cloth"));
    send(&h, item(STACK, CLOTH, 2, false, &[]));
    let mut seats = vec![(1176, 2000)];
    put_guid(&mut seats, 532, STACK);
    send(&h, values(ME, &seats));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        SeenTrade = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({"TRADE_SHOW", "TRADE_TARGET_ITEM_CHANGED", "TRADE_UPDATE",
                             "TRADE_ACCEPT_UPDATE", "TRADE_REQUEST_CANCEL", "TRADE_CLOSED"}) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function()
            table.insert(SeenTrade, event .. ":" .. tostring(arg1) .. ":" .. tostring(arg2))
        end)
    "#,
    );

    send(&h, SessionEvent::IgnoreList { guids: vec![PEER] });
    status(&h, TradeStatus::BeginTrade { partner: PEER });
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::IgnoreTrade)));
    assert!(!lua::<bool>(
        &mut session,
        "return TradeFrame:IsVisible() == 1"
    ));
    send(&h, SessionEvent::IgnoreList { guids: vec![] });
    status(&h, TradeStatus::BeginTrade { partner: PEER });
    status(&h, TradeStatus::OpenWindow);
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BeginTrade)));
    assert!(lua::<bool>(
        &mut session,
        "return TradeFrame:IsVisible() == 1"
    ));
    assert_eq!(
        lua::<String>(&mut session, "return UnitName('npc')"),
        "Tradeprobe"
    );

    lua::<()>(
        &mut session,
        "PickupContainerItem(0, 1); ClickTradeButton(1); SetTradeMoney(123)",
    );
    let wire = h.commands.try_iter().collect::<Vec<_>>();
    assert!(wire.iter().any(|c| matches!(
        c,
        ClientCommand::SetTradeItem {
            trade_slot: 0,
            bag: 255,
            slot: 23
        }
    )));
    assert!(wire
        .iter()
        .any(|c| matches!(c, ClientCommand::SetTradeGold { copper: 123 })));
    assert_eq!(
        lua::<String>(&mut session, "return (GetTradePlayerItemInfo(1))"),
        "Own Cloth"
    );
    assert_eq!(
        lua::<(u32, u32)>(&mut session, "return GetPlayerTradeMoney(), GetMoney()"),
        (123, 2000)
    );
    send(
        &h,
        SessionEvent::TradeStatusExtended {
            state: Box::new(TradeStatusExtended {
                their_window: false,
                sequence: 1,
                flag: 1,
                gold: 0,
                enchant_spell_id: 0,
                slots: [None; 7],
            }),
        },
    );
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<u32>(&mut session, "return GetPlayerTradeMoney()"),
        123
    );
    assert_eq!(
        lua::<String>(&mut session, "return (GetTradePlayerItemInfo(1))"),
        "Own Cloth"
    );

    let mut offer = TradeStatusExtended {
        their_window: true,
        sequence: 1,
        flag: 42,
        gold: 321,
        enchant_spell_id: 0,
        slots: [None; 7],
    };
    offer.slots[0] = Some(TradeItem {
        entry: PEER_CLOTH,
        display_id: 0,
        count: 4,
        wrapped: false,
        gift_creator: 0,
        perm_enchant: 0,
        creator: 0,
        charges: 0,
        suffix_factor: 0,
        random_prop_id: 0,
        lock_id: 0,
        max_durability: 0,
        durability: 0,
    });
    send(
        &h,
        SessionEvent::TradeStatusExtended {
            state: Box::new(offer),
        },
    );
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "GetTradeTargetItemInfo(1)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::ItemQuery {
            entry: PEER_CLOTH,
            ..
        }
    )));
    template(&h, PEER_CLOTH, info(&session, "Peer Cloth"));
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<(String, u32)>(
            &mut session,
            "return (GetTradeTargetItemInfo(1)), GetTargetTradeMoney()"
        ),
        ("Peer Cloth".into(), 321)
    );

    lua::<()>(&mut session, "AcceptTrade()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::AcceptTrade { flag: 42 })));
    status(&h, TradeStatus::Accept);
    offer.flag = 43;
    offer.gold = 456;
    send(
        &h,
        SessionEvent::TradeStatusExtended {
            state: Box::new(offer),
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::UnacceptTrade)));
    lua::<()>(&mut session, "AcceptTrade()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::AcceptTrade { flag: 43 })));

    status(&h, TradeStatus::Canceled);
    pump(&mut session, &mut t);
    assert!(!lua::<bool>(
        &mut session,
        "return TradeFrame:IsVisible() == 1"
    ));
    assert_eq!(
        lua::<(u32, u32)>(&mut session, "return GetPlayerTradeMoney(), GetMoney()"),
        (0, 2000)
    );
    let signals = lua::<Vec<String>>(&mut session, "return SeenTrade");
    assert_eq!(signals[0], "TRADE_SHOW:nil:nil");
    assert!(signals.iter().any(|s| s == "TRADE_UPDATE:nil:nil"));
    assert!(signals.iter().any(|s| s == "TRADE_ACCEPT_UPDATE:0:1"));
    let canceled = signals
        .iter()
        .position(|s| s == "TRADE_REQUEST_CANCEL:nil:nil")
        .unwrap();
    let closed = signals
        .iter()
        .position(|s| s == "TRADE_CLOSED:nil:nil")
        .unwrap();
    assert!(canceled < closed);
    assert!(!session.shared.borrow().inventory.locks.contains(&STACK));
    assert_eq!(session.shared.borrow().interaction_guid, None);

    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        "TargetByName('Tradeprobe', true); DropItemOnUnit('target')",
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::InitiateTrade { .. })));
    lua::<()>(
        &mut session,
        "PickupContainerItem(0, 1); DropItemOnUnit('target')",
    );
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::InitiateTrade { target: PEER })));
    status(&h, TradeStatus::OpenWindow);
    pump(&mut session, &mut t);
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::SetTradeItem {
            trade_slot: 0,
            bag: 255,
            slot: 23
        }
    )));
    assert_eq!(
        lua::<String>(&mut session, "return (GetTradePlayerItemInfo(1))"),
        "Own Cloth"
    );
    assert!(session.objects().object(STACK).is_some());

    let mut removed = Vec::new();
    put_guid(&mut removed, 532, 0);
    send(&h, values(ME, &removed));
    send(&h, SessionEvent::ObjectDestroyed(STACK));
    send(&h, SessionEvent::ObjectUpdateEnd);
    status(&h, TradeStatus::Complete);
    pump(&mut session, &mut t);
    assert!(session.objects().object(STACK).is_none());
    assert!(!lua::<bool>(
        &mut session,
        "return TradeFrame:IsVisible() == 1"
    ));
    assert!(!session.shared.borrow().inventory.locks.contains(&STACK));
    assert_eq!(session.shared.borrow().interaction_guid, None);

    // A model click with coins held asks to trade before selecting the peer.
    let mut pick = super::selection_click::ClickPick {
        unit_distance: 3.,
        ..Default::default()
    };
    pick.seat_unit(&session.shared.borrow(), PEER);
    // A standing friendly spell gets the click first: holding coins at that
    // point must never start a trade.
    send(
        &h,
        SessionEvent::SpellBook {
            spell_ids: vec![133, 168, 1459, 6603],
            cooldowns: vec![],
        },
    );
    pump(&mut session, &mut t);
    let buff = &session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(1459)
        .unwrap()
        .name;
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .lua()
        .globals()
        .set("TradeTestBuff", buff.clone())
        .unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run_binding("SetCVar('autoSelfCast','0'); ClearTarget(); CastSpellByName(TradeTestBuff); PickupPlayerMoney(30)")
        })
        .unwrap();
    assert_eq!(
        lua::<(bool, u32)>(
            &mut session,
            "return SpellIsTargeting() == 1, GetCursorMoney()"
        ),
        (true, 30)
    );
    h.commands.try_iter().for_each(drop);
    super::casting_integration_tests::world_click(&mut session, pick);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::InitiateTrade { .. })));
    lua::<()>(&mut session, "SpellStopTargeting(); ClearTarget()");
    h.commands.try_iter().for_each(drop);
    super::casting_integration_tests::world_click(&mut session, pick);
    let wire: Vec<_> = h
        .commands
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::InitiateTrade { .. } | ClientCommand::SetSelection { .. }
            )
        })
        .collect();
    assert!(
        matches!(
            wire.as_slice(),
            [
                ClientCommand::InitiateTrade { target: PEER },
                ClientCommand::SetSelection { guid: PEER }
            ]
        ),
        "{wire:?}"
    );
}
