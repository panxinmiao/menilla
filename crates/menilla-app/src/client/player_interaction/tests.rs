//! Installed stock InspectUI and duel popup with MemoryNet ingress.
use super::super::casting_integration_tests::{lua, pump, send, setup, ME};
use super::super::inventory_integration_tests::{info, template, values};
use super::super::tests::Harness;
use super::super::NativeSession;
use benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR;
use benilla_protocol::messages::{InspectHonorStats, ObjectType};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use menilla_session::ClientCommand;
use std::time::Duration;

const PEER: u64 = ME + 1;
const FLAG: u64 = 0xf110_0000_0000_2901;
const HELM: u32 = 9_660_001;
const HELM_ENTRY: u16 = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2;

fn peer(session: &NativeSession) -> SessionEvent {
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    SessionEvent::ObjectCreate {
        guid: PEER,
        kind: EntityKind::Player,
        display_id: None,
        position: [3.0, 0.0, 0.0],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 10),
            (35, faction),
            (36, 0x0801),
            (HELM_ENTRY, HELM),
            (HELM_ENTRY + 1, 1900),
        ])
        .into_created(ObjectType::Player),
    }
}

fn name(h: &Harness, name: &str) {
    send(
        h,
        SessionEvent::PlayerName {
            guid: PEER,
            name: name.into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
}

fn honor(guid: u64, kills: u32) -> SessionEvent {
    SessionEvent::InspectHonorStats(InspectHonorStats {
        player_guid: guid,
        highest_rank: 9,
        session_kills: kills,
        yesterday_hk: 0,
        unknown_old1: 0,
        last_week_hk: 0,
        unknown_old2: 0,
        this_week_hk: 0,
        unknown_old3: 0,
        lifetime_hk: 0,
        lifetime_dhk: 0,
        yesterday_honor: 0,
        last_week_honor: 0,
        this_week_honor: 0,
        last_week_rank: 0,
        rank_bar: 0,
    })
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_inspect_loads_stock_gear_and_reads_only_the_requested_honor() {
    let (mut session, h, mut t) = setup();
    template(&h, HELM, info(&session, "Field Helm"));
    send(&h, peer(&session));
    name(&h, "Inspectprobe");
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut session,
        r#"
        SeenHonor = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("INSPECT_HONOR_UPDATE")
        f:RegisterEvent("PLAYER_PVP_KILLS_CHANGED")
        f:SetScript("OnEvent", function()
            if event == "INSPECT_HONOR_UPDATE" then
                local kills = GetInspectHonorData()
                table.insert(SeenHonor, "inspect:" .. kills)
            else
                local kills, dishonor = GetPVPSessionStats()
                table.insert(SeenHonor, "self:" .. kills .. ":" .. dishonor)
            end
        end)
        TargetByName("Inspectprobe", true)
        "#,
    );
    assert!(lua::<bool>(
        &mut session,
        r#"return CanInspect("target") == 1 and CheckInteractDistance("target", 1) == 1"#,
    ));
    assert!(lua::<bool>(
        &mut session,
        r#"return not IsAddOnLoaded("Blizzard_InspectUI")"#,
    ));
    assert!(lua::<bool>(
        &mut session,
        r#"
        InspectUnit("target")
        return IsAddOnLoaded("Blizzard_InspectUI") and InspectFrame:IsVisible() and true
        "#,
    ));
    let link = lua::<String>(&mut session, r#"return GetInventoryItemLink("target", 1)"#);
    assert!(
        link.contains(&format!("|Hitem:{HELM}:1900:0:0|h[Field Helm]")),
        "{link}"
    );
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::Inspect { target: PEER })));

    lua::<()>(&mut session, "RequestInspectHonorData()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::InspectHonorStats { target: PEER })));
    send(&h, honor(PEER + 1, 99));
    send(&h, values(ME, &[(1250, (3 << 16) | 7)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(&h, honor(PEER, (2 << 16) | 15));
    pump(&mut session, &mut t);
    assert_eq!(
        lua::<String>(&mut session, r#"return table.concat(SeenHonor, ",")"#),
        "self:7:3,inspect:15",
    );
    assert_eq!(
        lua::<(bool, u16, u16)>(
            &mut session,
            r#"
            local kills, dishonor = GetInspectHonorData()
            return HasInspectHonorData() == 1, kills, dishonor
            "#,
        ),
        (true, 15, 2),
    );

    lua::<()>(&mut session, "HideUIPanel(InspectFrame)");
    assert!(lua::<bool>(
        &mut session,
        "return not HasInspectHonorData()"
    ));
    send(&h, honor(PEER, 8));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return not HasInspectHonorData()"
    ));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no account, GPU or external server"]
fn installed_duel_uses_stock_popup_explicit_cast_and_server_lifecycle() {
    let (mut session, h, mut t) = setup();
    const DUEL: u32 = 7266;
    send(&h, peer(&session));
    send(&h, SessionEvent::SpellLearned { spell_id: DUEL });
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);

    lua::<()>(
        &mut session,
        r#"
        SeenDuel = {}
        local f = CreateFrame("Frame")
        for _, e in ipairs({"DUEL_REQUESTED", "DUEL_OUTOFBOUNDS", "DUEL_INBOUNDS",
                             "DUEL_FINISHED", "CHAT_MSG_SYSTEM"}) do
            f:RegisterEvent(e)
        end
        f:SetScript("OnEvent", function()
            table.insert(SeenDuel, event .. ":" .. tostring(arg1))
        end)
        "#,
    );
    send(
        &h,
        SessionEvent::DuelRequested {
            arbiter: FLAG,
            challenger: PEER,
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: PEER })));
    assert!(lua::<bool>(
        &mut session,
        r#"return not StaticPopup_Visible("DUEL_REQUESTED")"#,
    ));
    name(&h, "Duelprobe");
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"return StaticPopup_Visible("DUEL_REQUESTED") and true"#,
    ));
    lua::<()>(
        &mut session,
        r#"
        for i = 1, STATICPOPUP_NUMDIALOGS do
            local frame = getglobal("StaticPopup" .. i)
            if frame.which == "DUEL_REQUESTED" and frame:IsVisible() then
                getglobal(frame:GetName() .. "Button1"):Click()
                break
            end
        end
        "#,
    );
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::DuelAccepted { arbiter: FLAG })));

    send(&h, SessionEvent::DuelCountdown { seconds: 3 });
    send(&h, SessionEvent::DuelOutOfBounds);
    send(&h, SessionEvent::DuelInBounds);
    pump(&mut session, &mut t);
    t += Duration::from_secs(1);
    let frame = session.pump(t, 1.0).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    let seen = lua::<Vec<String>>(&mut session, "return SeenDuel");
    assert_eq!(
        seen.len(),
        5,
        "the timer fires on a frame without packets: {seen:?}"
    );
    assert!(
        seen[4].starts_with("CHAT_MSG_SYSTEM:") && seen[4].contains('2'),
        "{seen:?}"
    );
    send(
        &h,
        SessionEvent::DuelWinner {
            fled: false,
            winner: "Duelprobe".into(),
            loser: "Nativeprobe".into(),
        },
    );
    send(&h, SessionEvent::DuelComplete { started: true });
    pump(&mut session, &mut t);
    let seen = lua::<Vec<String>>(&mut session, "return SeenDuel");
    assert_eq!(seen[0], "DUEL_REQUESTED:Duelprobe");
    assert!(
        seen[1].starts_with("CHAT_MSG_SYSTEM:") && seen[1].contains('3'),
        "{seen:?}"
    );
    assert!(seen[2].starts_with("DUEL_OUTOFBOUNDS:"));
    assert!(seen[3].starts_with("DUEL_INBOUNDS:"));
    assert!(
        seen[4].starts_with("CHAT_MSG_SYSTEM:") && seen[4].contains('2'),
        "{seen:?}"
    );
    assert!(seen[5].starts_with("CHAT_MSG_SYSTEM:") && seen[5].contains("Duelprobe"));
    assert!(seen[6].starts_with("DUEL_FINISHED:"));
    assert_eq!(seen.len(), 7, "{seen:?}");
    assert!(lua::<bool>(
        &mut session,
        r#"return not StaticPopup_Visible("DUEL_REQUESTED")"#,
    ));

    lua::<()>(
        &mut session,
        r#"TargetByName("Duelprobe", true); StartDuelUnit("target")"#,
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::CastSpell {
            spell_id: DUEL,
            target: Some(PEER)
        }
    )));

    send(&h, SessionEvent::IgnoreList { guids: vec![PEER] });
    send(
        &h,
        SessionEvent::DuelRequested {
            arbiter: FLAG,
            challenger: PEER,
        },
    );
    pump(&mut session, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::DuelCancelled { arbiter: FLAG })));
    assert!(lua::<bool>(
        &mut session,
        r#"return not StaticPopup_Visible("DUEL_REQUESTED")"#,
    ));
}
