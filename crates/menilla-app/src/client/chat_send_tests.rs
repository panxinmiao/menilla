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
