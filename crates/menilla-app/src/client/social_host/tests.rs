use benilla_protocol::{
    messages::{
        friend_result, friend_status, FriendEntry, FriendStatusUpdate, LfgEntry, LfgResults,
        WhoEntry, WhoResults,
    },
    SessionEvent,
};
use menilla_session::ClientCommand;

use crate::client::casting_integration_tests::{lua, pump, send, setup};

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_social_friends_ignore_who_and_lfg_follow_wire_and_vm_order() {
    const ONLINE: u64 = 0x5481;
    const OFFLINE: u64 = 0x5482;
    const IGNORED: u64 = 0x5483;
    let (mut session, harness, mut elapsed) = setup();
    session.set_interface_covered(false);
    harness.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut session,
        r#"
        SocialTrace, SocialLines = {}, {}
        local f = CreateFrame('Frame')
        for _, e in {'FRIENDLIST_UPDATE','IGNORELIST_UPDATE','WHO_LIST_UPDATE','UPDATE_LFG_LIST','CHAT_MSG_SYSTEM'} do
            f:RegisterEvent(e)
        end
        f:SetScript('OnEvent', function()
            if event == 'CHAT_MSG_SYSTEM' then
                table.insert(SocialLines, arg1)
            elseif event == 'FRIENDLIST_UPDATE' then
                table.insert(SocialTrace, 'friends:' .. GetNumFriends() .. ':' .. (GetFriendInfo(1) or '?'))
            elseif event == 'IGNORELIST_UPDATE' then
                table.insert(SocialTrace, 'ignore:' .. GetNumIgnores())
            elseif event == 'WHO_LIST_UPDATE' then
                table.insert(SocialTrace, 'who:' .. GetNumWhoResults())
            else
                table.insert(SocialTrace, 'lfg:' .. GetNumLFGResults())
            end
        end)
        ShowFriends()
    "#,
    );
    assert!(matches!(
        harness.commands.try_recv().unwrap(),
        ClientCommand::FriendListRequest
    ));

    let name = |guid, text: &str| SessionEvent::PlayerName {
        guid,
        name: text.into(),
        race: 1,
        class: 1,
        gender: 0,
    };
    let status = |result, guid| {
        SessionEvent::FriendStatus(FriendStatusUpdate {
            result,
            guid,
            online: None,
        })
    };
    send(
        &harness,
        SessionEvent::FriendList {
            friends: vec![
                FriendEntry {
                    guid: OFFLINE,
                    ..Default::default()
                },
                FriendEntry {
                    guid: ONLINE,
                    status: friend_status::AFK,
                    area: 87,
                    level: 21,
                    class: 8,
                },
            ],
        },
    );
    pump(&mut session, &mut elapsed);
    let asks: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::NameQuery { guid } => Some(guid),
            _ => None,
        })
        .collect();
    assert_eq!(asks, [OFFLINE, ONLINE]);
    assert!(lua::<Vec<String>>(&mut session, "return SocialTrace").is_empty());

    send(&harness, name(ONLINE, "Zoltan"));
    pump(&mut session, &mut elapsed);
    assert!(lua::<Vec<String>>(&mut session, "return SocialTrace").is_empty());
    send(&harness, name(OFFLINE, "Alva"));
    pump(&mut session, &mut elapsed);
    let zone = session.catalogs.areas.name(12).unwrap().to_owned();
    let class = session.catalogs.classes.name(8).unwrap().to_owned();
    let tag: String = lua(&mut session, "return CHAT_FLAG_AFK");
    let info: (String, u32, String, String, u32, String) = lua(
        &mut session,
        "SetSelectedFriend(1); return GetFriendInfo(1)",
    );
    assert_eq!(info, ("Zoltan".into(), 21, class, zone.clone(), 1, tag));
    lua::<()>(
        &mut session,
        r#"
        ToggleFriendsFrame(1)
        assert(FriendsListFrame:IsVisible())
        assert(string.find(FriendsFrameFriendButton1ButtonTextNameLocation:GetText(), "Zoltan"))
        FriendsFrameFriendButton1:Click()
        FriendsFrameGroupInviteButton:Click()
    "#,
    );
    let invites: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::GroupInvite { name } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(invites, ["Zoltan"]);
    send(&harness, status(friend_result::OFFLINE, ONLINE));
    pump(&mut session, &mut elapsed);
    let selected: (u32, String) = lua(
        &mut session,
        "return GetSelectedFriend(), (GetFriendInfo(1))",
    );
    assert_eq!(selected, (2, "Alva".into()));
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return SocialTrace"),
        ["friends:2:Zoltan", "friends:2:Alva",]
    );

    // The packet seats the same ignore used by chat/mail/trade before names land.
    send(
        &harness,
        SessionEvent::IgnoreList {
            guids: vec![IGNORED],
        },
    );
    pump(&mut session, &mut elapsed);
    assert!(session.shared.borrow().is_ignored_player(IGNORED));
    assert_eq!(lua::<u32>(&mut session, "return GetNumIgnores()"), 1);
    assert!(harness
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: IGNORED })));
    send(&harness, name(IGNORED, "Muted"));
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<String>(&mut session, "return GetIgnoreName(1)"),
        "Muted"
    );
    lua::<()>(
        &mut session,
        "AddIgnore('mUTED'); AddOrDelIgnore('Muted'); RemoveFriend('aLVA'); AddFriend('Beth')",
    );
    let requests: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AddIgnore { name } => Some(format!("addignore {name}")),
            ClientCommand::DelIgnore { guid } => Some(format!("delignore {guid}")),
            ClientCommand::DelFriend { guid } => Some(format!("delfriend {guid}")),
            ClientCommand::AddFriend { name } => Some(format!("addfriend {name}")),
            _ => None,
        })
        .collect();
    assert_eq!(
        requests,
        [
            format!("delignore {IGNORED}"),
            format!("delfriend {OFFLINE}"),
            "addfriend Beth".into()
        ]
    );
    assert!(session.shared.borrow().is_ignored_player(IGNORED));
    send(&harness, status(friend_result::IGNORE_REMOVED, IGNORED));
    pump(&mut session, &mut elapsed);
    assert!(!session.shared.borrow().is_ignored_player(IGNORED));

    lua::<()>(
        &mut session,
        r#"SetWhoToUI(0); SocialLines = {}; SendWho(WHO_TAG_NAME..'"Alva Realm" 10-40')"#,
    );
    assert!(harness.commands.try_iter().any(|c| matches!(c, ClientCommand::Who { request }
        if request.player_name == b"Alva Realm" && request.level_min == 10 && request.level_max == 40)));
    let row = |name: &str, level| WhoEntry {
        name: name.into(),
        level,
        class: 1,
        race: 1,
        zone: 12,
        ..Default::default()
    };
    send(
        &harness,
        SessionEvent::WhoResults(WhoResults {
            displayed: 1,
            total: 1,
            entries: vec![row("Alva", 25)],
        }),
    );
    pump(&mut session, &mut elapsed);
    let lines: Vec<String> = lua(&mut session, "return SocialLines");
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("Alva") && lines[0].contains(&zone));

    lua::<()>(
        &mut session,
        "FriendsFrameTab2:Click(); assert(WhoFrame:IsVisible())",
    );
    send(
        &harness,
        SessionEvent::WhoResults(WhoResults {
            displayed: 2,
            total: 8,
            entries: vec![row("Zoltan", 38), row("Alva", 25)],
        }),
    );
    pump(&mut session, &mut elapsed);
    let clicked: String = lua(
        &mut session,
        r#"
        assert(WhoFrameButton2:IsVisible())
        local name = WhoFrameButton2Name:GetText()
        WhoFrameButton2:Click()
        WhoFrameAddFriendButton:Click()
        return name
    "#,
    );
    let added: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AddFriend { name } => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(added, [clicked]);
    let who: (u32, u32, String) = lua(&mut session, "SortWho('level'); local kept,total = GetNumWhoResults(); return kept,total,(GetWhoInfo(1))");
    assert_eq!(who, (2, 8, "Alva".into()));
    assert!(lua::<Vec<String>>(&mut session, "return SocialTrace").contains(&"who:2".into()));

    send(
        &harness,
        SessionEvent::LfgResults(LfgResults {
            count: Some(1),
            total: Some(3),
            entries: vec![LfgEntry {
                name: "Zoltan".into(),
                level: Some(38),
                class: Some(1),
                slots: [Some(0); 3],
                comment: "LFG".into(),
            }],
        }),
    );
    pump(&mut session, &mut elapsed);
    let lfg: (u32, u32, String) = lua(
        &mut session,
        "local kept,total = GetNumLFGResults(); return kept,total,(GetLFGResults(1))",
    );
    assert_eq!(lfg, (1, 3, "Zoltan".into()));
    assert!(lua::<Vec<String>>(&mut session, "return SocialTrace").contains(&"lfg:1".into()));
}
