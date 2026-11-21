use super::super::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY, ME},
    inventory_integration_tests::values,
};
use benilla_protocol::{messages::MirrorTimerStart, AttackSwingError, SessionEvent};
use menilla_session::ClientCommand;

#[test]
#[ignore = "requires installed MPQs; exercises stock FrameXML and MemoryNet"]
fn installed_native_summon_keeps_packet_order_and_queries_a_missing_name() {
    let (mut s, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        summonSeen = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('CONFIRM_SUMMON')
        f:SetScript('OnEvent', function()
            table.insert(summonSeen, GetSummonConfirmTimeLeft())
        end)
    "#,
    );
    let summoner = 0x325A;
    send(
        &h,
        SessionEvent::SummonRequest {
            summoner,
            zone: 1519,
            delay_ms: 120_000,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<Vec<u32>>(&mut s, "return summonSeen"), [120]);
    let area = s.catalogs.areas.name(1519).unwrap().to_string();
    assert_eq!(
        lua::<String>(&mut s, "return GetSummonConfirmAreaName()"),
        area
    );
    assert_eq!(
        lua::<String>(&mut s, "return GetSummonConfirmSummoner()"),
        ""
    );
    assert!(h.commands.try_iter().any(|command| matches!(command,
        ClientCommand::NameQuery { guid } if guid == summoner
    )));

    send(
        &h,
        SessionEvent::PlayerName {
            guid: summoner,
            name: "Portalprobe".into(),
            race: 1,
            class: 9,
            gender: 0,
        },
    );
    send(&h, values(ME, &[(22, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::SummonRequest {
            summoner: 0x325B,
            zone: 1,
            delay_ms: 30_000,
        },
    );
    t += std::time::Duration::from_secs(10);
    pump(&mut s, &mut t);
    assert_eq!(lua::<Vec<u32>>(&mut s, "return summonSeen"), [120]);
    assert_eq!(
        lua::<String>(&mut s, "return GetSummonConfirmSummoner()"),
        "Portalprobe"
    );
    assert_eq!(lua::<u32>(&mut s, "return GetSummonConfirmTimeLeft()"), 109);
    lua::<()>(&mut s, "ConfirmSummon(); ConfirmSummon()");
    let answers: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::SummonResponse { summoner } => Some(summoner),
            _ => None,
        })
        .collect();
    assert_eq!(answers, [summoner, summoner]);

    lua::<()>(
        &mut s,
        r#"
        local f = CreateFrame('Frame')
        f:RegisterEvent('TIME_PLAYED_MSG')
        f:SetScript('OnEvent', function() PlaytimeSeen = {arg1, arg2} end)
        RequestTimePlayed()
    "#,
    );
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::PlayedTime)));
    send(
        &h,
        SessionEvent::PlayedTime {
            total: 9_182,
            level: 531,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<Vec<u32>>(&mut s, "return PlaytimeSeen"), [9_182, 531]);
}

#[test]
#[ignore = "requires installed MPQs; exercises stock mirror bars and native combat errors"]
fn installed_native_mirror_timers_and_swing_verdicts() {
    let (mut s, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        verdicts = {}
        ERR_BADATTACKPOS = 'swing range probe'
        ERR_FEIGN_DEATH_RESISTED = 'feign probe'
        local f = CreateFrame('Frame')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:SetScript('OnEvent', function() table.insert(verdicts, arg1) end)
    "#,
    );
    send(
        &h,
        SessionEvent::MirrorTimerStart(MirrorTimerStart {
            kind: 1,
            remaining_ms: 45_000,
            duration_ms: 60_000,
            scale: -1,
            paused: false,
            spell_id: 0,
        }),
    );
    send(
        &h,
        SessionEvent::AttackStart {
            attacker: ME,
            victim: ENEMY,
        },
    );
    send(
        &h,
        SessionEvent::AttackSwingError(AttackSwingError::NotInRange),
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return MirrorTimer1:IsShown() == 1"));
    assert_eq!(
        lua::<String>(&mut s, "return MirrorTimer1Text:GetText()"),
        lua::<String>(&mut s, "return BREATH_LABEL")
    );
    let value = lua::<f32>(&mut s, "return MirrorTimer1StatusBar:GetValue()");
    assert!((44.9..=45.0).contains(&value), "{value}");
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return verdicts"),
        ["swing range probe"]
    );
    t += std::time::Duration::from_secs(4);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return verdicts"),
        ["swing range probe", "swing range probe"]
    );

    send(&h, SessionEvent::MirrorTimerStop { kind: 1 });
    send(&h, SessionEvent::CancelCombat);
    send(
        &h,
        SessionEvent::AttackStop {
            attacker: ME,
            victim: ENEMY,
        },
    );
    send(&h, SessionEvent::FeignDeathResisted);
    pump(&mut s, &mut t);
    assert!(!lua::<bool>(&mut s, "return MirrorTimer1:IsShown() == 1"));
    assert!(h
        .commands
        .try_iter()
        .any(|command| matches!(command, ClientCommand::AttackStop)));
    t += std::time::Duration::from_secs(4);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return verdicts"),
        ["swing range probe", "swing range probe", "feign probe"]
    );
}
