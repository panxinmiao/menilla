use super::*;
use benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE;

fn observe_refusals(session: &mut NativeSession) {
    lua::<()>(
        session,
        r#"
        ShowUIPanel(DressUpFrame)
        assert(DressUpFrame:IsVisible() and ERR_NOT_EQUIPPABLE)
        DressErrors = {}
        local listener = CreateFrame("Frame")
        listener:RegisterEvent("UI_ERROR_MESSAGE")
        listener:SetScript("OnEvent", function()
            if arg1 == ERR_NOT_EQUIPPABLE then
                table.insert(DressErrors, GetMoney())
            end
        end)
    "#,
    );
}

#[test]
#[ignore = "requires installed FrameXML via MYTH_WOW_DATA; MemoryNet only"]
fn installed_dressup_keeps_item_callbacks_at_their_calls_and_packet_places() {
    let (mut session, h, mut elapsed) = setup();
    let box_record = info(&session, "A box");
    assert_eq!(box_record.inventory_type, 0);
    assert_ne!(box_record.display_info_id, 0);
    observe_refusals(&mut session);
    let requests = || {
        h.commands
            .try_iter()
            .filter_map(|command| match command {
                ClientCommand::ItemQuery { entry, guid: 0 } => Some(entry),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    requests();

    // Both TryOn calls survive the reset. They share a query but register two callbacks.
    lua::<()>(
        &mut session,
        &format!("DressUpModel:TryOn({ENTRY}); DressUpModel:Dress(); DressUpModel:TryOn({ENTRY})"),
    );
    assert_eq!(requests(), [ENTRY]);
    assert!(lua::<Vec<u32>>(&mut session, "return DressErrors").is_empty());
    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, 111)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    template(&h, ENTRY, box_record.clone());
    send(&h, values(ME, &[(FIELD_PLAYER_FIELD_COINAGE, 222)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<Vec<u32>>(&mut session, "return DressErrors"),
        [111, 111]
    );

    // With the record in hand, listeners run before the next Lua statement.
    assert_eq!(
        lua::<u32>(
            &mut session,
            &format!("DressUpModel:TryOn({ENTRY}); return DressErrors[3]")
        ),
        222
    );
    assert!(requests().is_empty());

    // A hidden booth ignores both a direct call and an in-flight record's answer.
    lua::<()>(&mut session, &format!(
        "DressUpModel:TryOn({GEAR_ENTRY}); HideUIPanel(DressUpFrame); DressUpModel:TryOn({BAG_ENTRY})"
    ));
    assert_eq!(requests(), [GEAR_ENTRY]);
    template(&h, GEAR_ENTRY, box_record.clone());
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<Vec<u32>>(&mut session, "return DressErrors"),
        [111, 111, 222]
    );

    // The new VM may use an old response, but it must not receive the old VM's callback.
    lua::<()>(
        &mut session,
        &format!("ShowUIPanel(DressUpFrame); DressUpModel:TryOn({BAG_ENTRY}); ReloadUI()"),
    );
    assert_eq!(requests(), [BAG_ENTRY]);
    pump(&mut session, &mut elapsed);
    assert!(lua::<bool>(&mut session, "return DressErrors == nil"));
    observe_refusals(&mut session);
    template(&h, BAG_ENTRY, box_record);
    pump(&mut session, &mut elapsed);
    assert!(lua::<Vec<u32>>(&mut session, "return DressErrors").is_empty());
    assert_eq!(
        lua::<u32>(
            &mut session,
            &format!("DressUpModel:TryOn({BAG_ENTRY}); return DressErrors[1]")
        ),
        222
    );
    assert!(requests().is_empty());
}

#[test]
#[ignore = "requires installed Blizzard_AuctionUI via MYTH_WOW_DATA; MemoryNet only"]
fn installed_auction_dressup_retries_a_missing_link_only_on_another_click() {
    const ROBE: u32 = 56;
    let (mut session, h, mut elapsed) = setup();
    // This transport-only fixture has no world renderer to commit the human model.
    let player = session.objects().object(ME).unwrap().allocation;
    session
        .shared
        .borrow_mut()
        .objects
        .commit_source_display(ME, player, Some(49));
    let mut robe = info(&session, "学徒长袍");
    robe.display_info_id = 12647;
    robe.inventory_type = 20;
    let try_link = "DressUpItemLink('|cffffffff|Hitem:56:0:0:0|h[学徒长袍]|h|r')";
    let queries = || {
        h.commands
            .try_iter()
            .filter(|command| {
                matches!(
                    command,
                    ClientCommand::ItemQuery {
                        entry: ROBE,
                        guid: 0
                    }
                )
            })
            .count()
    };
    lua::<()>(
        &mut session,
        r#"
        assert(LoadAddOn("Blizzard_AuctionUI"))
        ShowUIPanel(AuctionFrame)
        assert(AuctionFrame:IsVisible() and not AuctionDressUpFrame:IsVisible())
    "#,
    );
    lua::<()>(&mut session, try_link);
    assert!(lua::<bool>(
        &mut session,
        "return AuctionDressUpFrame:IsVisible() and not DressUpFrame:IsVisible()"
    ));
    assert_eq!(queries(), 1);
    send(
        &h,
        SessionEvent::ItemTemplate {
            entry: ROBE,
            info: None,
        },
    );
    pump(&mut session, &mut elapsed);
    pump(&mut session, &mut elapsed);
    assert_eq!(queries(), 0);
    lua::<()>(&mut session, try_link);
    assert_eq!(queries(), 1);
    template(&h, ROBE, robe);
    pump(&mut session, &mut elapsed);
    let preview = session
        .world_ui
        .as_ref()
        .unwrap()
        .host
        .dressup_look()
        .expect("auction preview")
        .1;
    assert_eq!(preview.equipment[4].display, 12647);
    assert_eq!(queries(), 0);
    lua::<()>(
        &mut session,
        "HideUIPanel(AuctionDressUpFrame); HideUIPanel(AuctionFrame)",
    );
    pump(&mut session, &mut elapsed);
    assert!(session
        .world_ui
        .as_ref()
        .unwrap()
        .host
        .dressup_look()
        .is_none());
}
