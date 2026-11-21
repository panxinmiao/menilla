//! The stock emote aliases and packet-driven chat/animation over MemoryNet.
use crate::client::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use benilla_formats::EmoteLine;
use benilla_protocol::SessionEvent;
use menilla_assets::source_creature_animation::Request;
use menilla_session::ClientCommand;

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_chat_emotes_use_stock_aliases_and_resolve_authoritative_lines() {
    let (mut session, harness, mut elapsed) = setup();
    session.set_interface_covered(false);
    let catalog = session.catalogs.emote_sounds.as_ref().unwrap();
    let (wave, sit) = (
        catalog.text_id("WAVE").unwrap(),
        catalog.text_id("SIT").unwrap(),
    );
    let emote_id = catalog.text_emote(wave).unwrap();
    let anim_id = u16::try_from(catalog.anim(emote_id).unwrap()).unwrap();
    lua::<()>(
        &mut session,
        r#"
        EmoteTrace = {}
        local frame=CreateFrame('Frame')
        frame:RegisterEvent('CHAT_MSG_TEXT_EMOTE')
        frame:SetScript('OnEvent', function()
            table.insert(EmoteTrace, {arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10})
        end)
        TargetByName('Cast target', true)
        assert(UnitName('target') == 'Cast target')
        -- The primary zhCN WAVE alias also belongs to the earlier BECKON row.
        local box=ChatFrameEditBox
        box.chatFrame=box.chatFrame or DEFAULT_CHAT_FRAME
        box:SetText('/wave %t')
        ChatEdit_ParseText(box, 1)
        DoEmote('wave', 'NoFixturePlayer')
        TargetUnit('player')
        DoEmote('WAVE')
        DoEmote('bogus_unknown_token')
        DoEmote('SIT')
        assert(table.getn(EmoteTrace) == 0)
        "#,
    );
    let requests: Vec<_> = harness
        .commands
        .try_iter()
        .filter(|p| {
            matches!(
                p,
                ClientCommand::TextEmote { .. } | ClientCommand::StandStateChange { .. }
            )
        })
        .collect();
    assert!(
        matches!(
            requests.as_slice(),
            [
                ClientCommand::TextEmote { text_id: first, target: initial },
                ClientCommand::TextEmote { text_id: second, target: 0 },
                ClientCommand::TextEmote { text_id: third, target: 0 },
                ClientCommand::StandStateChange { state: 1 },
                ClientCommand::TextEmote { text_id: fourth, target: 0 }
            ] if *first == wave && *initial == ENEMY && *second == wave && *third == wave && *fourth == sit
        ),
        "{requests:?}"
    );

    let own_name: String = lua(&mut session, "return UnitName('player')");
    for (guid, name, gender) in [(ME, own_name.as_str(), 0), (0x2043, "Peer", 1)] {
        send(
            &harness,
            SessionEvent::PlayerName {
                guid,
                name: name.into(),
                race: 1,
                class: 8,
                gender,
            },
        );
    }
    let text_packet = |guid, text_emote, target_name: &str| SessionEvent::TextEmote {
        guid,
        text_emote,
        target_name: target_name.into(),
    };
    send(&harness, text_packet(ME, wave, ""));
    send(&harness, text_packet(ME, sit, ""));
    send(&harness, text_packet(0x2043, wave, &own_name));
    // An offscreen performer has no model, yet its text waits for the name reply.
    send(&harness, text_packet(0x2044, wave, "TargetPerson"));
    send(&harness, SessionEvent::Emote { guid: ME, emote_id });
    pump(&mut session, &mut elapsed);
    let commands: Vec<_> = harness.commands.try_iter().collect();
    assert!(
        commands
            .iter()
            .any(|p| matches!(p, ClientCommand::NameQuery { guid: 0x2044 })),
        "{commands:?}"
    );
    assert_eq!(lua::<i64>(&mut session, "return table.getn(EmoteTrace)"), 2);
    let queued = session.actor_combat_frame(ME).unwrap().requests;
    assert!(
        matches!(queued.as_slice(), [Request::Emote { anim_id: id, via_player: true }] if *id == anim_id)
    );

    send(
        &harness,
        SessionEvent::PlayerName {
            guid: 0x2044,
            name: "Offscreen".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    send(
        &harness,
        SessionEvent::IgnoreList {
            guids: vec![0x2043],
        },
    );
    send(&harness, text_packet(0x2043, wave, ""));
    pump(&mut session, &mut elapsed);

    let emote_texts = session.catalogs.emote_texts.as_ref().unwrap();
    let expected: Vec<_> = [
        (own_name.as_str(), true, false, ""),
        ("Peer", false, true, own_name.as_str()),
        ("Offscreen", false, false, "TargetPerson"),
    ]
    .iter()
    .map(|&(name, performer_is_you, performer_female, target)| {
        emote_texts
            .compose(
                wave,
                &EmoteLine {
                    performer: name,
                    performer_is_you,
                    performer_female,
                    target,
                    your_name: &own_name,
                },
            )
            .unwrap()
    })
    .collect();
    assert_eq!(
        lua::<(String, String, String)>(
            &mut session,
            "return EmoteTrace[1][1], EmoteTrace[2][1], EmoteTrace[3][1]"
        ),
        (
            expected[0].clone(),
            expected[1].clone(),
            expected[2].clone()
        )
    );
    assert_eq!(
        lua::<(i64, String, String, String, i64, i64)>(&mut session,
            "return table.getn(EmoteTrace), EmoteTrace[2][2], EmoteTrace[2][5], EmoteTrace[2][6], EmoteTrace[2][7], EmoteTrace[2][10]"),
        (3, "Peer".into(), "".into(), "".into(), 0, 0)
    );
    assert!(session
        .world_ui
        .as_ref()
        .unwrap()
        .host
        .text_emote_ignored(0x2043));

    session.set_interface_covered(true);
    send(&harness, text_packet(0x2044, wave, ""));
    pump(&mut session, &mut elapsed);
    session.set_interface_covered(false);
    pump(&mut session, &mut elapsed);
    assert_eq!(lua::<i64>(&mut session, "return table.getn(EmoteTrace)"), 3);
}
