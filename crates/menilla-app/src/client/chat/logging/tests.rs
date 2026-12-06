use std::fs;

use benilla_protocol::{messages as m, SessionEvent};

use crate::client::casting_integration_tests::{lua, pump, send, setup_with_state};

#[test]
#[ignore = "requires installed MPQs and an isolated native profile; stock UI and MemoryNet"]
fn installed_chat_log_slash_toggle_appends_localized_lines_and_closes_on_logout() {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let root = temp.join(format!("menilla-chat-log-{:016x}", rand::random::<u64>()));
    let path = root.join("Logs").join("WoWChatLog.txt");
    let (mut session, harness, mut clock) = setup_with_state(Some(root.clone()));
    session.set_interface_covered(false);
    assert!(!path.exists());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "previous session\n").unwrap();
    fs::create_dir(root.join("Logs").join("WoWCombatLog.txt")).unwrap();

    lua::<()>(
        &mut session,
        r#"
        ToggleChatFixture = function()
            local box=ChatFrameEditBox
            box.chatFrame=box.chatFrame or DEFAULT_CHAT_FRAME
            box:SetText('/chatlog')
            ChatEdit_ParseText(box, 1)
        end
        assert(LoggingCombat(1) == nil and LoggingCombat() == nil)
        assert(LoggingChat() == nil)
        ToggleChatFixture()
        assert(LoggingChat() == 1)
        "#,
    );

    let speaker = 0x2110;
    send(
        &harness,
        SessionEvent::PlayerName {
            guid: speaker,
            name: "LogPeer".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    let message = |text: &str| {
        SessionEvent::Chat(m::ChatMessage {
            chat_type: m::CHAT_MSG_SAY,
            language: 0, // Universal keeps the literal percent tokens in this fixture.
            sender_guid: speaker,
            target_guid: 0,
            sender_name: None,
            channel: None,
            text: text.into(),
            chat_tag: m::chat_tag::NONE,
        })
    };
    send(&harness, message("100% ready %s"));
    pump(&mut session, &mut clock);
    let rendered: String = lua(
        &mut session,
        r#"return format(CHAT_SAY_GET, '|Hplayer:LogPeer|h[LogPeer]|h') .. '100% ready %s'"#,
    );
    let logged = fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = logged.lines().collect();
    assert_eq!(lines[0], "previous session");
    let (stamp, text) = lines[1].split_once("  ").unwrap();
    assert!(
        regex::Regex::new(r"^\d{1,2}/\d{1,2} \d{2}:\d{2}:\d{2}\.\d{3}$")
            .unwrap()
            .is_match(stamp),
        "{stamp}"
    );
    assert_eq!(text, rendered);
    assert_eq!(lines.len(), 2);

    lua::<()>(
        &mut session,
        "ToggleChatFixture(); assert(LoggingChat() == nil)",
    );
    send(&harness, message("suppressed"));
    pump(&mut session, &mut clock);
    assert_eq!(fs::read_to_string(&path).unwrap(), logged);

    lua::<()>(&mut session, "assert(LoggingChat(1) == 1)");
    send(&harness, message("writing again"));
    pump(&mut session, &mut clock);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .ends_with("writing again\n"));
    lua::<()>(
        &mut session,
        r#"
        LootMoneyLines = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("CHAT_MSG_MONEY")
        f:SetScript("OnEvent", function() table.insert(LootMoneyLines, arg1) end)
        "#,
    );
    send(&harness, SessionEvent::LootMoneyNotify { amount: 1234 });
    pump(&mut session, &mut clock);
    let (count, money): (u32, String) =
        lua(&mut session, "return table.getn(LootMoneyLines), LootMoneyLines[1]");
    assert_eq!(count, 1);
    assert!(!money.is_empty());
    let logged_money = fs::read_to_string(&path).unwrap();
    assert_eq!(
        logged_money
            .lines()
            .filter_map(|line| line.split_once("  ").map(|(_, text)| text))
            .filter(|text| *text == money.as_str())
            .count(),
        1
    );
    assert!(session.shared.borrow().chat_logs.recording(false));
    session.shutdown().unwrap();
    assert!(!session.shared.borrow().chat_logs.recording(false));
    assert!(session.shared.borrow().chat_logs.chat.file.is_none());

    drop(session);
    let root = root.canonicalize().unwrap();
    assert_eq!(root.parent(), Some(temp.as_path()));
    fs::remove_dir_all(root).unwrap();
}
