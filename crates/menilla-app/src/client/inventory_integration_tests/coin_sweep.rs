use super::*;
use benilla_protocol::{
    field::{FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH},
    messages::{loot_type, GroupMemberEntry},
};

#[test]
#[ignore = "requires installed stock FrameXML via MYTH_WOW_DATA; MemoryNet only"]
fn installed_party_autoloot_plays_the_coin_once_per_loot_window() {
    let (mut session, h, mut time) = setup();
    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            members: vec![GroupMemberEntry {
                guid: 0x43,
                name: "PartyMember".into(),
                status: 1,
                flags: 0,
            }],
            leader: ME,
            loot: None,
        },
    );
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(
        &h,
        values(
            ENEMY,
            &[(FIELD_UNIT_HEALTH, 0), (FIELD_UNIT_DYNAMIC_FLAGS, 1)],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut time);
    lua::<()>(
        &mut session,
        r#"
        assert(GetNumPartyMembers()==1)
        SetCVar("autoLootDefault", "1")
        CoinLines = 0
        local f = CreateFrame("Frame")
        f:RegisterEvent("CHAT_MSG_MONEY")
        f:SetScript("OnEvent", function() CoinLines = CoinLines + 1 end)
    "#,
    );

    let mut coin_sounds = |session: &mut NativeSession| {
        time += Duration::from_millis(10);
        let frame = session.pump(time, 0.01).unwrap();
        assert!(frame.errors.is_empty(), "{:?}", frame.errors);
        let script = &session.world_ui.as_ref().unwrap().script;
        assert!(script.errors().is_empty(), "{:?}", script.errors());
        frame
            .actions
            .iter()
            .filter(|action| matches!(action, HostAction::Loot(loot::LootEffect::CoinSound)))
            .count()
    };
    let coin_requests = || {
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::LootMoney))
            .count()
    };
    // Leave the balance alone: only a request from the sweep itself can be observed here.
    for gold in [500, 240] {
        let corpse = selection::ObjectRef::of(ENEMY, session.objects().object(ENEMY).unwrap());
        let ui = session.world_ui.as_mut().unwrap();
        ui.script.host_out(|script| {
            ui.host.right_pick(
                script,
                selection_click::ClickPick {
                    unit: Some(corpse),
                    unit_distance: 0.5,
                    ..Default::default()
                },
                false,
                true,
            )
        });
        assert!(h
            .commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::Loot { guid: ENEMY })));
        send(
            &h,
            SessionEvent::LootResponse {
                guid: ENEMY,
                loot_type: loot_type::CORPSE,
                gold,
                items: vec![],
            },
        );
        assert_eq!(coin_sounds(&mut session), 1);
        assert_eq!(coin_requests(), 1);

        // Start another sweep before the server has cleared this window's money.
        let ui = session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| s.set_auto_loot(true));
        assert_eq!(coin_sounds(&mut session), 0);
        assert_eq!(coin_requests(), 1);
        assert_eq!(lua::<u32>(&mut session, "return CoinLines"), 0);
        send(&h, SessionEvent::LootClearMoney);
        assert_eq!(coin_sounds(&mut session), 0);
        assert_eq!(lua::<u32>(&mut session, "return GetNumLootItems()"), 0);
    }
}
