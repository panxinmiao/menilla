//! AFK/DND over the stock chat frame and packet-place descriptor updates.
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    inventory_integration_tests::values,
    tests::Harness,
};
use benilla_protocol::{field::FIELD_PLAYER_FLAGS, messages as m, SessionEvent};
use menilla_session::{ChatKind, ClientCommand};

fn chat_packets(h: &Harness) -> Vec<(ChatKind, String, Option<u32>)> {
    h.commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::Chat {
                kind,
                text,
                language,
                ..
            } => Some((kind, text, language)),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_chat_away_commands_use_live_flags_and_echo_before_the_wire() {
    use ChatKind::{Afk, Dnd, Say};
    let (mut session, h, mut elapsed) = setup();
    session.set_interface_covered(false);
    let commands = h.commands.clone();
    let ui = session.world_ui.as_mut().unwrap();
    let vm = ui.script.lua();
    vm.globals()
        .set(
            "AwaitWireCount",
            vm.create_function(move |_, ()| Ok(commands.len())).unwrap(),
        )
        .unwrap();

    let default_afk: String = lua(&mut session, "return DEFAULT_AFK_MESSAGE");
    let default_dnd: String = lua(&mut session, "return DEFAULT_DND_MESSAGE");
    let cleared_afk: String = lua(&mut session, "return CLEARED_AFK");
    let cleared_dnd: String = lua(&mut session, "return CLEARED_DND");
    assert!(!default_afk.is_empty());
    assert!(!default_dnd.is_empty());
    let mut visible: usize = lua(&mut session, "return ChatFrame1:GetNumMessages()");
    lua::<()>(
        &mut session,
        r#"
        AwayLines, AwayCounts = {}, {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:SetScript('OnEvent', function()
            table.insert(AwayLines, arg1)
            table.insert(AwayCounts, AwaitWireCount())
            assert(arg2 == '' and arg4 == '' and arg8 == 0 and arg10 == 0)
        end)
        SlashCmdList['CHAT_AFK']('')
        assert(table.getn(AwayLines) == 1)
        SlashCmdList['CHAT_AFK']('back soon|')
        assert(table.getn(AwayLines) == 1)
    "#,
    );
    assert_eq!(
        chat_packets(&h),
        [
            (Afk, default_afk.clone(), None),
            (Afk, "back soon|".into(), None)
        ],
        "custom AFK text bypasses the ordinary escape scan",
    );
    assert_eq!(lua::<i32>(&mut session, "return AwayCounts[1]"), 0);
    let line: String = lua(&mut session, "return AwayLines[1]");
    assert!(line.contains(&default_afk));
    assert!(lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()") > visible);

    // A resting-only delta must leave the command's optimistic bit alone.
    send(&h, values(ME, &[(FIELD_PLAYER_FLAGS, 0x20)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    lua::<()>(&mut session, "SendChatMessage('', 'AFK')");
    assert_eq!(chat_packets(&h), [(Afk, String::new(), None)]);
    assert_eq!(
        lua::<String>(&mut session, "return AwayLines[2]"),
        cleared_afk
    );

    // Both DND marks arrive while the descriptor is still clear.
    lua::<()>(
        &mut session,
        "SlashCmdList['CHAT_DND'](''); SlashCmdList['CHAT_DND']('')",
    );
    assert_eq!(
        chat_packets(&h),
        [
            (Dnd, default_dnd.clone(), None),
            (Dnd, default_dnd.clone(), None)
        ],
    );
    assert!(lua::<String>(&mut session, "return AwayLines[3]").contains(&default_dnd));
    assert_eq!(lua::<i32>(&mut session, "return table.getn(AwayLines)"), 4);

    send(&h, values(ME, &[(FIELD_PLAYER_FLAGS, 0x24)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<i32>(&mut session, "return table.getn(AwayLines)"),
        4,
        "descriptor edges are silent"
    );
    lua::<()>(
        &mut session,
        "SendChatMessage('busy now', 'DND'); SendChatMessage('', 'DND')",
    );
    assert_eq!(
        chat_packets(&h),
        [(Dnd, "busy now".into(), None), (Dnd, String::new(), None)]
    );
    assert!(lua::<String>(&mut session, "return AwayLines[5]").contains("busy now"));
    assert_eq!(
        lua::<String>(&mut session, "return AwayLines[6]"),
        cleared_dnd
    );

    // A real flag update from DND to AFK reseats the mirror. Rejected or empty lines leave it alone.
    send(&h, values(ME, &[(FIELD_PLAYER_FLAGS, 0x22)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut elapsed);
    lua::<()>(&mut session, "SendChatMessage('', 'SAY'); SendChatMessage('party', 'PARTY'); SendChatMessage('room', 'CHANNEL', nil, 99)");
    assert!(chat_packets(&h).is_empty());

    lua::<()>(
        &mut session,
        r#"
        SetCVar('autoClearAFK', '0')
        SendChatMessage('keep AFK', 'SAY')
        SetCVar('autoClearAFK', '1')
        SendChatMessage('clear AFK', 'SAY')
    "#,
    );
    assert_eq!(
        chat_packets(&h),
        [
            (Say, "keep AFK".into(), None),
            (Afk, String::new(), None),
            (Say, "clear AFK".into(), None),
        ]
    );
    assert_eq!(
        lua::<String>(&mut session, "return AwayLines[table.getn(AwayLines)]"),
        cleared_afk
    );

    lua::<()>(
        &mut session,
        "SlashCmdList['CHAT_AFK']('leaving'); SlashCmdList['CHAT_DND']('busy instead')",
    );
    assert_eq!(
        chat_packets(&h),
        [
            (Afk, "leaving".into(), None),
            (Afk, String::new(), None),
            (Dnd, "busy instead".into(), None)
        ],
        "a DND command clears a standing AFK first",
    );

    visible = lua(&mut session, "return ChatFrame1:GetNumMessages()");
    lua::<()>(
        &mut session,
        r#"
        AwayReplies={}
        local f = CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_AFK')
        f:RegisterEvent('CHAT_MSG_DND')
        f:SetScript('OnEvent', function()
            table.insert(AwayReplies, event .. '|' .. arg2 .. '|' .. arg1)
        end)
    "#,
    );
    let reply = |chat_type, body: &str| {
        SessionEvent::Chat(m::ChatMessage {
            chat_type,
            language: 0,
            sender_guid: 0x5501,
            target_guid: 0,
            sender_name: None,
            channel: None,
            text: body.into(),
            chat_tag: m::chat_tag::NONE,
        })
    };
    send(&h, reply(m::CHAT_MSG_AFK, "Away reply"));
    send(&h, reply(m::CHAT_MSG_DND, "Busy reply"));
    pump(&mut session, &mut elapsed);
    assert!(h
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, ClientCommand::NameQuery { guid: 0x5501 })));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: 0x5501,
            name: "Fixturepeer".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    );
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return AwayReplies"),
        [
            "CHAT_MSG_AFK|Fixturepeer|Away reply",
            "CHAT_MSG_DND|Fixturepeer|Busy reply",
        ]
    );
    assert_eq!(
        lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()"),
        visible + 2
    );
    assert!(
        chat_packets(&h).is_empty(),
        "the server emits remote auto-replies"
    );
}
