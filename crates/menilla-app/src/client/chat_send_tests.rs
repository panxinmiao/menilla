//! One installed source-VM send sequence over MemoryNet; no socket or account.
use super::super::*;
use menilla_session::{ChatKind, ClientCommand};
use std::{cell::RefCell, rc::Rc};

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_chat_send_reaches_wire_in_call_order_with_resolved_fields() {
    let (mut session, harness, _) = casting_integration_tests::setup();
    let data = std::path::PathBuf::from(std::env::var_os("MYTH_WOW_DATA").unwrap());
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let languages = benilla_formats::load_languages(&mut chain).unwrap();
    let default = benilla_formats::load_default_languages(&mut chain).unwrap();
    let name = default.name(1).unwrap();
    let (language, _) = languages.names().find(|(_, n)| *n == name).unwrap();
    let ui = session.world_ui.as_mut().unwrap();
    ui.script.set_language_table(
        languages
            .names()
            .map(|(id, n)| (id, n.to_owned()))
            .collect(),
    );
    ui.script.set_joined_channels(vec![
        None,
        Some(benilla_ui::script::JoinedChannel::from("FixtureChannel")),
    ]);
    ui.script.lua().globals().set("P20_LANGUAGE", name).unwrap();
    let observed = Rc::new(RefCell::new(Vec::new()));
    let counts = observed.clone();
    let receiver = harness.commands.clone();
    ui.script
        .lua()
        .globals()
        .set(
            "P20_SENT",
            ui.script
                .lua()
                .create_function(move |_, ()| {
                    counts.borrow_mut().push(receiver.len());
                    Ok(())
                })
                .unwrap(),
        )
        .unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run(
                r#"
        SendChatMessage('.cooldown', 'SAY'); P20_SENT()
        RandomRoll(3, 4); P20_SENT()
        SendChatMessage('fixture whisper', 'WHISPER', P20_LANGUAGE, 'FixtureRecipient'); P20_SENT()
        SendChatMessage('fixture channel', 'CHANNEL', P20_LANGUAGE, 2.7); P20_SENT()
        SendChatMessage('unjoined', 'CHANNEL', nil, 9); P20_SENT()
    "#,
            )
        })
        .unwrap();
    let observed = observed.borrow();
    assert!(
        observed[0] >= 1,
        "the first chat packet exists before the next Lua statement"
    );
    assert_eq!(
        &observed[1..],
        &[
            observed[0] + 1,
            observed[0] + 2,
            observed[0] + 3,
            observed[0] + 3
        ]
    );
    let packets = harness
        .commands
        .try_iter()
        .filter(|p| !matches!(p, ClientCommand::TutorialFlag { .. }))
        .collect::<Vec<_>>();
    assert!(
        matches!(packets.as_slice(), [
        ClientCommand::Chat { kind: ChatKind::Say, target: None, text, language: None },
        ClientCommand::RandomRoll { min:3, max:4 },
        ClientCommand::Chat { kind: ChatKind::Whisper, target: Some(target), text: whisper, language: Some(whisper_language) },
        ClientCommand::Chat { kind: ChatKind::Channel, target: Some(channel), text: channel_text, language: Some(channel_language) },
    ] if text == ".cooldown" && target == "FixtureRecipient" && whisper == "fixture whisper"
        && *whisper_language == language && channel == "FixtureChannel" && channel_text == "fixture channel"
        && *channel_language == language),
        "resolved source fields and synchronous wire order: {packets:?}"
    );
}

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_chat_channels_keep_confirmed_slots_and_release_lines_in_packet_order() {
    use crate::client::casting_integration_tests::{lua, pump, send, setup};
    use benilla_protocol::messages::{self as m, channel_notice as n, ChannelNoticeTail};

    let (mut session, harness, mut elapsed) = setup();
    session.set_interface_covered(false);
    let skill = benilla_protocol::field::FIELD_PLAYER_SKILL_INFO_1_1;
    send(
        &harness,
        SessionEvent::SpellBook {
            spell_ids: vec![133, 168, 668, 6603],
            cooldowns: Vec::new(),
        },
    );
    send(
        &harness,
        SessionEvent::ObjectValues {
            guid: crate::client::casting_integration_tests::ME,
            fields: benilla_protocol::ObjectFields::from_pairs(&[
                (skill, 98),
                (skill + 1, 300 | (300 << 16)),
            ]),
        },
    );
    pump(&mut session, &mut elapsed);
    let default = lua::<String>(&mut session, "return GetDefaultLanguage()");
    assert_eq!(
        default,
        session
            .catalogs
            .default_languages
            .as_ref()
            .unwrap()
            .name(1)
            .unwrap()
    );
    session.commit_zone_text(Some(12), None, None, true); // Elwynn Forest, in the installed locale.
    pump(&mut session, &mut elapsed);
    let initial: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|event| match event {
            ClientCommand::JoinChannel { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    assert!(
        !initial.is_empty(),
        "the installed zone's INITIAL rows are joined"
    );
    let general = initial[0].clone();
    let joined = |channel: &str, instance: u32| SessionEvent::ChannelNotify {
        notice: n::YOU_JOINED,
        channel: channel.to_owned(),
        tail: ChannelNoticeTail::YouJoined { flags: 0, instance },
    };
    send(&harness, joined(&general, 0));
    pump(&mut session, &mut elapsed);
    let general_slot = lua::<i64>(&mut session, "return GetChannelName(1)");
    assert_eq!(general_slot, 1);

    lua::<()>(
        &mut session,
        r#"
        CHAT_TRACE={}
        local f=CreateFrame('Frame')
        for _, eventName in {'CHAT_MSG_CHANNEL_NOTICE', 'CHAT_MSG_CHANNEL', 'CHAT_MSG_CHANNEL_LIST'} do
            f:RegisterEvent(eventName)
        end
        f:SetScript('OnEvent', function()
            local slot = GetChannelName(arg8)
            table.insert(CHAT_TRACE, {event, arg1, arg2, arg3, arg4, arg7, arg8, arg9, arg10, slot})
        end)
        SlashCmdList['JOIN']('NativeFixture fixture-password')
        assert(GetChannelName('NativeFixture') > 0)
        local slot = GetChannelName('NativeFixture')
        assert(GetChannelName(slot) == 0)
        SetChannelPassword(tostring(slot), 'should-not-send')
    "#,
    );
    assert!(matches!(
        harness.commands.try_iter().collect::<Vec<_>>().as_slice(),
        [ClientCommand::JoinChannel { name, password }] if name == "NativeFixture" && password == "fixture-password"
    ));
    send(&harness, joined("NativeFixture", 9));
    pump(&mut session, &mut elapsed);
    let slot = lua::<i64>(
        &mut session,
        r#"
        local seen = CHAT_TRACE[1]
        assert(seen[1] == 'CHAT_MSG_CHANNEL_NOTICE' and seen[2] == 'YOU_JOINED')
        assert(seen[8] == 'NativeFixture' and seen[9] == 9 and seen[7] == seen[10])
        local number = GetChannelName('NativeFixture')
        ListChannelByName(tostring(number))
        return number
    "#,
    );
    assert!(
        matches!(harness.commands.try_recv().unwrap(), ClientCommand::ChannelList { name } if name == "NativeFixture")
    );

    let visible = lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()");
    let text = |sender_guid, text: &str| {
        SessionEvent::Chat(m::ChatMessage {
            chat_type: m::CHAT_MSG_CHANNEL,
            language: 7,
            sender_guid,
            target_guid: 0,
            sender_name: None,
            channel: Some("NativeFixture".into()),
            text: text.into(),
            chat_tag: m::chat_tag::NONE,
        })
    };
    let player_name = |guid, name: &str| SessionEvent::PlayerName {
        guid,
        name: name.into(),
        race: 1,
        class: 8,
        gender: 0,
    };
    let (alice, bob, charlie) = (0x1010, 0x1011, 0x1012);
    for event in [
        text(alice, "first"),
        text(bob, "second"),
        text(alice, "third"),
        text(charlie, "fourth"),
        SessionEvent::ChannelList {
            channel: "NativeFixture".into(),
            flags: 2,
            members: vec![(alice, 1), (bob, 2), (charlie, 0)],
        },
        player_name(0x1013, "Unrelated"),
        player_name(alice, "Alice"),
        player_name(charlie, "Charlie"),
        player_name(bob, "Bob"),
    ] {
        send(&harness, event);
    }
    pump(&mut session, &mut elapsed);
    let (order, language, member_list, color_slot, instance): (String, String, String, i64, i64) =
        lua(
            &mut session,
            r#"
            return CHAT_TRACE[2][2]..':'..CHAT_TRACE[2][3]..'|'..
                CHAT_TRACE[3][2]..':'..CHAT_TRACE[3][3]..'|'..
                CHAT_TRACE[4][2]..':'..CHAT_TRACE[4][3]..'|'..
                CHAT_TRACE[5][2]..':'..CHAT_TRACE[5][3],
                CHAT_TRACE[2][4], CHAT_TRACE[6][2], CHAT_TRACE[2][7], CHAT_TRACE[2][9]
        "#,
        );
    assert_eq!(order, "first:Alice|third:Alice|fourth:Charlie|second:Bob");
    assert_eq!(language, default);
    assert_eq!((color_slot, instance), (slot, 9));
    assert_eq!(member_list, "*Alice, @Bob, #Charlie");
    assert!(
        lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()") >= visible + 4,
        "stock ChatFrame1 renders the channel messages",
    );
    harness.commands.try_iter().for_each(drop);

    lua::<()>(&mut session, "LeaveChannelByName('NativeFixture')");
    assert!(
        matches!(harness.commands.try_recv().unwrap(), ClientCommand::LeaveChannel { name } if name == "NativeFixture")
    );
    send(
        &harness,
        SessionEvent::ChannelNotify {
            notice: n::YOU_LEFT,
            channel: "NativeFixture".into(),
            tail: ChannelNoticeTail::Empty,
        },
    );
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<(i64, i64)>(
            &mut session,
            "return CHAT_TRACE[7][10], (GetChannelName('NativeFixture'))"
        ),
        (slot, 0),
        "the leave listener sees the slot before the server acknowledgement frees it"
    );
    send(&harness, SessionEvent::IgnoreList { guids: vec![alice] });
    let SessionEvent::Chat(mut whisper) = text(alice, "ignored whisper") else {
        unreachable!()
    };
    whisper.chat_type = m::CHAT_MSG_WHISPER;
    whisper.channel = None;
    lua::<()>(
        &mut session,
        r#"
        CHAT_WHISPER=0
        local f=CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_WHISPER')
        f:SetScript('OnEvent', function() CHAT_WHISPER=CHAT_WHISPER+1 end)
    "#,
    );
    send(&harness, SessionEvent::Chat(whisper.clone()));
    whisper.chat_tag = m::chat_tag::GM;
    send(&harness, SessionEvent::Chat(whisper));
    pump(&mut session, &mut elapsed);
    assert!(matches!(
        harness.commands.try_iter().collect::<Vec<_>>().as_slice(),
        [ClientCommand::ChatIgnored { guid }] if *guid == alice
    ));
    assert_eq!(lua::<i64>(&mut session, "return CHAT_WHISPER"), 1);
    let westfall = session.catalogs.areas.get(40).unwrap().name.clone();
    session.commit_zone_text(Some(40), None, None, true);
    pump(&mut session, &mut elapsed);
    let packets = harness.commands.try_iter().collect::<Vec<_>>();
    assert!(
        matches!(packets.as_slice(),
            [ClientCommand::LeaveChannel { name: old }, ClientCommand::JoinChannel { name: new, .. }, ..]
            if old == &general && new.ends_with(&westfall)),
        "zone walk should leave then join without renumbering: {packets:?}"
    );
}

#[test]
#[ignore = "requires installed original chat frame and a MemoryNet name reply"]
fn installed_chat_keeps_the_newest_64_monster_subject_waits_in_order() {
    use crate::client::casting_integration_tests::{lua, pump, send, setup};
    use benilla_protocol::messages as m;
    let (mut s, h, mut time) = setup();
    s.set_interface_covered(false);
    lua::<()>(
        &mut s,
        r#"
        MonsterLines = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("CHAT_MSG_MONSTER_SAY")
        f:SetScript("OnEvent", function() table.insert(MonsterLines, arg1) end)
    "#,
    );
    let subject = 0x2031;
    for n in 0..65 {
        send(
            &h,
            SessionEvent::Chat(m::ChatMessage {
                chat_type: m::CHAT_MSG_MONSTER_SAY,
                sender_guid: 0xf130_0000_0000_0011,
                sender_name: Some("Guide".into()),
                target_guid: subject,
                language: 0,
                channel: None,
                text: format!("{n} $N"),
                chat_tag: 0,
            }),
        );
    }
    pump(&mut s, &mut time);
    assert!(lua::<Vec<String>>(&mut s, "return MonsterLines").is_empty());
    send(
        &h,
        SessionEvent::PlayerName {
            guid: subject,
            name: "Visitor".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    pump(&mut s, &mut time);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return MonsterLines"),
        (1..65).map(|n| format!("{n} Visitor")).collect::<Vec<_>>()
    );
}
