use benilla_protocol::{
    SessionEvent,
    messages::{ChannelNoticeTail, channel_notice},
};
use menilla_session::ClientCommand;

use crate::client::casting_integration_tests::{lua, pump, send, setup};

#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_chat_defense_broadcast_uses_confirmed_channels_and_the_attacked_area() {
    const ELWYNN: u32 = 12;
    const GOLDSHIRE: u32 = 87;
    const WESTFALL: u32 = 40;
    const UNKNOWN: u32 = u32::MAX;

    let (mut session, harness, mut elapsed) = setup();
    session.set_interface_covered(false);
    let areas = &session.catalogs.areas;
    assert_eq!(areas.get(GOLDSHIRE).unwrap().zone_id, ELWYNN);
    let area_name = areas.name(GOLDSHIRE).unwrap().to_owned();
    let world_name = session
        .catalogs
        .chat_channels
        .row(23)
        .unwrap()
        .pattern
        .clone();
    session.set_service_area(Some(GOLDSHIRE));
    session.commit_zone_text(Some(GOLDSHIRE), None, None, true);
    pump(&mut session, &mut elapsed);
    let initial: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::JoinChannel { name, .. } => Some(name),
            _ => None,
        })
        .collect();
    let get_join = |id| {
        initial
            .iter()
            .find(|name| session.catalogs.chat_channels.zone_channel_id(name) == id)
            .unwrap()
            .clone()
    };
    let general_name = get_join(1);
    let local_name = get_join(22);
    assert!(
        !initial.contains(&world_name),
        "the realm-wide channel is a manual join"
    );
    let ui = session.world_ui.as_mut().unwrap();
    ui.script
        .lua()
        .globals()
        .set("DEFENSE_WORLD_CHANNEL", world_name.as_str())
        .unwrap();
    let attack_text = ui.script.global_text("ZONE_UNDER_ATTACK");
    assert!(!attack_text.is_empty());
    let attack_text = attack_text.replacen("%s", &area_name, 1);

    let joined = |name: &str, instance| SessionEvent::ChannelNotify {
        notice: channel_notice::YOU_JOINED,
        channel: name.to_owned(),
        tail: ChannelNoticeTail::YouJoined { flags: 0, instance },
    };
    let defense = |zone_id, text: &str| SessionEvent::DefenseMessage {
        zone_id,
        text: text.into(),
    };
    send(&harness, joined(&general_name, 0));
    pump(&mut session, &mut elapsed);
    lua::<()>(
        &mut session,
        r#"
        DEFENSE_TRACE = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_CHANNEL')
        f:SetScript('OnEvent', function()
            assert(arg2 == '' and arg3 == '' and arg5 == '' and arg6 == '')
            table.insert(DEFENSE_TRACE, {arg1, arg4, arg7, arg8, arg9, arg10})
        end)
        SlashCmdList['JOIN'](DEFENSE_WORLD_CHANNEL)
    "#,
    );
    let initial_visible = lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()");
    send(&harness, defense(GOLDSHIRE, "pending channels"));
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(DEFENSE_TRACE)"),
        0
    );
    assert_eq!(
        lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()"),
        initial_visible
    );

    for event in [
        joined(&local_name, 8),
        SessionEvent::ZoneUnderAttack { area_id: GOLDSHIRE },
        joined(&world_name, 9),
    ] {
        send(&harness, event);
    }
    pump(&mut session, &mut elapsed);
    let visible_after_joins = lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()");

    for event in [
        defense(GOLDSHIRE, "same-zone wire text"),
        defense(WESTFALL, "remote wire text"),
        SessionEvent::ZoneUnderAttack { area_id: UNKNOWN },
        defense(UNKNOWN, "unknown-zone wire text"),
    ] {
        send(&harness, event);
    }
    pump(&mut session, &mut elapsed);
    let (texts, ids, names): (Vec<String>, Vec<u32>, Vec<String>) = lua(
        &mut session,
        r#"
        local texts, ids, names = {}, {}, {}
        for _, row in ipairs(DEFENSE_TRACE) do
            assert(row[2] == row[4]..'. '..row[5])
            assert(row[6] == (row[3] == 22 and 8 or 9))
            table.insert(texts, row[1])
            table.insert(ids, row[3])
            table.insert(names, row[5])
        end
        return texts, ids, names
    "#,
    );
    assert_eq!(
        texts,
        [
            attack_text.as_str(),
            "same-zone wire text",
            "same-zone wire text",
            "remote wire text",
            "unknown-zone wire text"
        ]
    );
    assert_eq!(ids, [22, 22, 23, 23, 23]);
    assert_eq!(
        names,
        [
            local_name.clone(),
            local_name.clone(),
            world_name.clone(),
            world_name.clone(),
            world_name.clone()
        ]
    );
    let visible = lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()");
    assert_eq!(
        visible,
        visible_after_joins + texts.len() - 1,
        "stock ChatFrame1 renders every subsequent defense line"
    );

    session.set_interface_covered(true);
    send(&harness, defense(GOLDSHIRE, "held defense notice"));
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(DEFENSE_TRACE)"),
        texts.len()
    );
    assert_eq!(
        lua::<usize>(&mut session, "return ChatFrame1:GetNumMessages()"),
        visible
    );
    session.set_service_area(Some(WESTFALL));
    session.set_interface_covered(false);
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<(u32, u32, String)>(
            &mut session,
            r#"
        return DEFENSE_TRACE[6][3], DEFENSE_TRACE[7][3], DEFENSE_TRACE[6][1]
    "#
        ),
        (22, 23, "held defense notice".to_owned())
    );

    // The live underfoot area chooses the audience at receipt, even before a zone poll.
    send(&harness, defense(GOLDSHIRE, "now outside"));
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<(usize, u32)>(
            &mut session,
            "return table.getn(DEFENSE_TRACE), DEFENSE_TRACE[8][3]"
        ),
        (8, 23)
    );

    session.set_interface_covered(true);
    session.set_service_area(Some(GOLDSHIRE));
    send(&harness, defense(GOLDSHIRE, "held through a zone poll"));
    pump(&mut session, &mut elapsed);
    session.set_service_area(Some(WESTFALL));
    session.commit_zone_text(Some(WESTFALL), None, None, true);
    session.set_interface_covered(false);
    pump(&mut session, &mut elapsed);
    // Pinned broadcast.rs retains each raw recipient name. feed.rs::deliver_before
    // stamps it at display, after the zone walk renamed LocalDefense (edit.rs::stamp_channel).
    assert_eq!(
        lua::<usize>(&mut session, "return table.getn(DEFENSE_TRACE)"),
        10
    );
    let local = lua::<(String, String, u32, u32)>(
        &mut session,
        "local row = DEFENSE_TRACE[9] return row[1], row[2], row[3], row[4]",
    );
    assert_eq!(local, ("held through a zone poll".into(), local_name, 0, 0));
    let world = lua::<(String, String, u32, u32)>(
        &mut session,
        "local row = DEFENSE_TRACE[10] return row[1], row[5], row[3], row[6]",
    );
    assert_eq!(
        world,
        ("held through a zone poll".into(), world_name, 23, 9)
    );
}
#[test]
#[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
fn installed_server_notices_use_localized_system_events_while_covered() {
    let (mut session, harness, mut elapsed) = setup();
    session.set_interface_covered(true);
    let countdown = session
        .catalogs
        .server_messages
        .as_ref()
        .unwrap()
        .compose(1, "05:00");
    let blocked: String = lua(&mut session, "return TRANSFER_ABORT_TOO_MANY_INSTANCES");
    assert!(!blocked.is_empty());
    lua::<()>(
        &mut session,
        r#"
        ServerNoticeTrace = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:SetScript('OnEvent', function()
            assert(arg2 == '' and arg4 == '' and arg8 == 0 and arg10 == 0)
            table.insert(ServerNoticeTrace, arg1)
        end)
    "#,
    );
    for event in [
        SessionEvent::ServerMessage {
            message_type: 1,
            text: "05:00".into(),
        },
        SessionEvent::TransferAborted { reason: 4 },
        SessionEvent::TransferAborted { reason: 3 },
        SessionEvent::ServerMessage {
            message_type: 99,
            text: "Fixture notice".into(),
        },
    ] {
        send(&harness, event);
    }
    pump(&mut session, &mut elapsed);
    assert_eq!(
        lua::<Vec<String>>(&mut session, "return ServerNoticeTrace"),
        [countdown, blocked, "[99]: Fixture notice".to_string()]
    );
}
