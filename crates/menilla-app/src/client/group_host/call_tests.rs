//! MemoryNet and installed FrameXML exercises for the native party host.

use benilla_protocol::{
    messages::{GroupLootInfo, GroupMemberEntry, PartyMemberStatsInfo, RaidInstanceEntry},
    EntityKind, SessionEvent,
};
use menilla_session::ClientCommand;

use crate::client::casting_integration_tests::{lua, pump, send, setup, ME};

const HELD: u64 = 0x43;
const REMOTE: u64 = 0x44;

fn roster(raid: bool, leader: u64) -> SessionEvent {
    SessionEvent::GroupList {
        group_type: u8::from(raid),
        own_flags: 0,
        members: vec![
            GroupMemberEntry {
                name: "Localpeer".into(),
                guid: HELD,
                status: 1,
                flags: 0,
            },
            GroupMemberEntry {
                name: "Remotepeer".into(),
                guid: REMOTE,
                status: 1,
                flags: u8::from(raid),
            },
        ],
        leader,
        loot: Some(GroupLootInfo {
            method: 2,
            master: HELD,
            threshold: 2,
        }),
    }
}

fn stream_peers(s: &crate::client::NativeSession, h: &crate::client::tests::Harness) {
    let fields = s.objects().object(ME).unwrap().fields.clone();
    send(
        h,
        SessionEvent::ObjectCreate {
            guid: HELD,
            kind: EntityKind::Player,
            display_id: None,
            position: [1., 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields,
        },
    );
    send(h, SessionEvent::ObjectUpdateEnd);
    for (guid, name) in [(HELD, "Localpeer"), (REMOTE, "Remotepeer")] {
        send(
            h,
            SessionEvent::PlayerName {
                guid,
                name: name.into(),
                race: 1,
                class: 8,
                gender: 0,
            },
        );
    }
}

#[test]
#[ignore = "requires installed MPQs; stock pet and player field notifications"]
fn installed_unit_fields_follow_token_links_across_pet_changes_and_release() {
    use crate::client::inventory_integration_tests::values;
    use crate::client::selection_integration_tests::create;
    const PET: u64 = 0xF140_0000_0000_1234;
    let (mut session, h, mut t) = setup();
    let linked = |s: &crate::client::NativeSession, guid| {
        s.world_ui
            .as_ref()
            .unwrap()
            .script
            .unit_has_field_watchers(guid)
    };
    assert!(
        linked(&session, ME),
        "the player create linked its field watches"
    );
    let pet = || create(PET, EntityKind::Unit, 1, [1., 0., 0.]);
    send(&h, pet());
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    assert!(!linked(&session, PET));
    lua::<()>(
        &mut session,
        r#"
        PetLevels = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("UNIT_LEVEL")
        f:SetScript("OnEvent", function()
            if arg1 == "pet" then table.insert(PetLevels, UnitLevel("pet")) end
        end)
    "#,
    );
    for (owner, level, expect) in [(PET, 12, true), (0, 13, false), (PET, 14, true)] {
        send(
            &h,
            values(ME, &[(8, owner as u32), (9, (owner >> 32) as u32)]),
        );
        send(&h, SessionEvent::ObjectUpdateEnd);
        send(&h, values(PET, &[(34, level)]));
        send(&h, SessionEvent::ObjectUpdateEnd);
        pump(&mut session, &mut t);
        assert_eq!(linked(&session, PET), expect);
    }
    assert_eq!(lua::<Vec<u32>>(&mut session, "return PetLevels"), [12, 14]);
    send(&h, SessionEvent::ObjectsRemoved(vec![PET]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    assert!(
        !linked(&session, PET),
        "release unlinks the old unit's watchers"
    );
    send(&h, pet());
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    assert!(
        linked(&session, PET),
        "reactivation reads the owner's live pet GUID"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and MemoryNet"]
fn installed_party_and_raid_calls_send_in_lua_order_without_inventing_server_replies() {
    let (mut s, h, mut t) = setup();
    stream_peers(&s, &h);
    send(&h, SessionEvent::TutorialFlags(vec![0; 32]));
    send(&h, roster(false, ME));
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut s,
        r#"
        InviteByName('Newpeer'); AcceptGroup(); DeclineGroup(); InviteToParty('party1')
        UninviteFromParty('party1')
        SlashCmdList.UNINVITE(' Remotepeer ')
        PromoteToPartyLeader('party1'); SetLootMethod('group', 3); SetLootThreshold(4)
        ConvertToRaid(); LeaveParty(); RequestRaidInfo()
        assert(GetNumPartyMembers()==2); assert(GetNumRaidMembers()==0)
        "#,
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            commands.as_slice(),
            [
                ClientCommand::GroupInvite { name: new },
                ClientCommand::GroupAccept,
                ClientCommand::GroupDecline,
                ClientCommand::TutorialFlag { id: 0x11 },
                ClientCommand::GroupInvite { name: invite },
                ClientCommand::GroupUninvite { name: kick },
                ClientCommand::GroupUninvite { name: slash_kick },
                ClientCommand::GroupSetLeader { guid: HELD },
                ClientCommand::LootMethod { method: 3, master: 0, threshold: 3 },
                ClientCommand::LootMethod { method: 2, master: HELD, threshold: 4 },
                ClientCommand::GroupRaidConvert,
                ClientCommand::GroupLeave,
                ClientCommand::RequestRaidInfo,
            ] if new == "Newpeer" && invite == "Localpeer" && kick == invite && slash_kick == "Remotepeer"
        ),
        "{commands:?}",
    );

    send(&h, roster(true, ME));
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        "RaidFrame_LoadUI(); assert(IsAddOnLoaded('Blizzard_RaidUI'));          assert(RaidGroupButton_OnDragStop and ReadyCheckFrame);",
    );
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut s,
        "assert(GetNumRaidMembers()==3);          SetRaidSubgroup(1,1); SetRaidSubgroup(4,2); SetRaidSubgroup(1,8);          SwapRaidSubgroup(1,3); SwapRaidSubgroup(1,2);          PromoteToAssistant('Localpeer'); DemoteAssistant('Localpeer');          UninviteFromRaid(2); SetRaidTarget('raid2',8);          assert(not GetRaidTargetIndex('raid2')); SetRaidTarget('raid2',0);          DoReadyCheck();",
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            commands.as_slice(),
            [
                ClientCommand::GroupChangeSubGroup { name: move_name, group: 7 },
                ClientCommand::GroupSwapSubGroup { name: swap_name, other },
                ClientCommand::GroupAssistantLeader { guid: HELD, grant: true },
                ClientCommand::GroupAssistantLeader { guid: HELD, grant: false },
                ClientCommand::GroupUninviteGuid { guid: REMOTE },
                ClientCommand::SetRaidTarget { icon: 7, guid: REMOTE },
                ClientCommand::ReadyCheckStart,
            ] if move_name == "Localpeer" && move_name == swap_name && other == "Remotepeer"
        ),
        "{commands:?}",
    );

    send(
        &h,
        SessionEvent::RaidTargetSet {
            icon: 7,
            guid: REMOTE,
        },
    );
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        "assert(GetRaidTargetIndex('raid2')==8); SetRaidTarget('raid2',0);          assert(GetRaidTargetIndex('raid2')==8);",
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            commands.as_slice(),
            [ClientCommand::SetRaidTarget { icon: 7, guid: 0 }]
        ),
        "{commands:?}",
    );

    lua::<()>(
        &mut s,
        r#"
        TargetUnit("party1")
        assert(TargetFrame:IsVisible() and UnitIsUnit("target", "raid1"))
        assert(not TargetRaidTargetIcon:IsShown())
        MarkTrace = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("RAID_TARGET_UPDATE")
        f:SetScript("OnEvent", function()
            local mark = GetRaidTargetIndex("raid1") or 0
            table.insert(MarkTrace, mark .. "/" .. (TargetRaidTargetIcon:IsVisible() and 1 or 0))
        end)
    "#,
    );
    send(
        &h,
        SessionEvent::RaidTargetSet {
            icon: 7,
            guid: HELD,
        },
    );
    send(
        &h,
        SessionEvent::RaidTargetList {
            entries: vec![(7, REMOTE)],
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<Vec<String>>(&mut s, "return MarkTrace"),
        ["8/1", "0/0"]
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock RaidUI and MemoryNet"]
fn installed_raid_rows_and_party_tooltips_follow_member_zone_sources() {
    const GOLDSHIRE: u32 = 87;
    const ELWYNN: u32 = 12;
    const WESTFALL: u32 = 40;
    const STORMWIND: u32 = 1519;
    let (mut s, h, mut t) = setup();
    stream_peers(&s, &h);
    send(&h, roster(true, ME));
    send(
        &h,
        SessionEvent::PartyMemberStats {
            guid: REMOTE,
            full: false,
            info: Box::new(PartyMemberStatsInfo {
                zone: Some(STORMWIND as u16),
                ..Default::default()
            }),
        },
    );
    pump(&mut s, &mut t);
    let zone = |id| s.catalogs.areas.name(id).unwrap().to_owned();
    let (elwynn, westfall, stormwind) = (zone(ELWYNN), zone(WESTFALL), zone(STORMWIND));
    assert_eq!(s.catalogs.areas.top_zone(GOLDSHIRE), Some(ELWYNN));
    s.set_service_area(Some(GOLDSHIRE));
    s.commit_zone_text(Some(GOLDSHIRE), None, None, false);
    lua::<()>(
        &mut s,
        r#"
        ToggleFriendsFrame(4)
        assert(RaidFrame:IsVisible() and RaidGroupButton1Name:GetText() == "Localpeer")
        function RosterZone(i)
            local _,_,_,_,_,_,zone = GetRaidRosterInfo(i)
            return zone or ""
        end
        function MemberTooltipLastLine(button)
            this = button
            button:GetScript("OnEnter")()
            this = nil
            assert(GameTooltip:IsVisible())
            return getglobal("GameTooltipTextLeft" .. GameTooltip:NumLines()):GetText()
        end
    "#,
    );
    let zones = |s: &mut crate::client::NativeSession| {
        lua::<(String, String, String)>(s, "return RosterZone(1), RosterZone(2), RosterZone(3)")
    };
    assert_eq!(
        zones(&mut s),
        (elwynn.clone(), stormwind.clone(), elwynn.clone())
    );
    for status in [0, benilla_protocol::messages::member_status::ONLINE] {
        send(
            &h,
            SessionEvent::PartyMemberStats {
                guid: HELD,
                full: false,
                info: Box::new(PartyMemberStatsInfo {
                    status: Some(status),
                    ..Default::default()
                }),
            },
        );
        pump(&mut s, &mut t);
        assert_eq!(
            lua::<(bool, bool)>(
                &mut s,
                r#"
            return MemberTooltipLastLine(RaidGroupButton1) == PLAYER_OFFLINE,
                MemberTooltipLastLine(PartyMemberFrame1) == PLAYER_OFFLINE
        "#
            ),
            (status == 0, status == 0)
        );
    }

    // The body has crossed the border before the next tenth-frame zone-text commit.
    s.set_service_area(Some(WESTFALL));
    assert_eq!(
        zones(&mut s),
        (westfall.clone(), stormwind.clone(), westfall.clone())
    );
    h.commands.try_iter().for_each(drop);
    send(&h, SessionEvent::ObjectsRemoved(vec![HELD]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(zones(&mut s), (elwynn.clone(), stormwind, westfall));
    assert_eq!(
        lua::<(String, String)>(
            &mut s,
            "return MemberTooltipLastLine(RaidGroupButton1), MemberTooltipLastLine(PartyMemberFrame1)"
        ),
        (elwynn.clone(), elwynn),
    );
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|command| matches!(
                command,
                ClientCommand::RequestPartyMemberStats { guid: HELD }
            ))
            .count(),
        2
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and MemoryNet"]
fn installed_ready_check_feedback_and_lockouts_survive_the_stock_ui_path() {
    let (mut s, h, mut t) = setup();
    send(
        &h,
        SessionEvent::PlayerName {
            guid: REMOTE,
            name: "Remotepeer".into(),
            race: 1,
            class: 8,
            gender: 0,
        },
    );
    send(&h, roster(true, REMOTE));
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        r#"RaidFrame_LoadUI(); P_READY={}
           local f=CreateFrame('Frame')
           f:RegisterEvent('CHAT_MSG_SYSTEM')
           f:RegisterEvent('READY_CHECK')
           f:SetScript('OnEvent', function()
             table.insert(P_READY, event=='READY_CHECK' and 'ready' or arg1)
           end)"#,
    );
    h.commands.try_iter().for_each(drop);

    send(&h, SessionEvent::ReadyCheckRequest);
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        "assert(string.find(P_READY[1] or '', 'Remotepeer', 1, true));          assert(P_READY[2]=='ready'); assert(ReadyCheckFrame:IsShown());          ReadyCheckFrameYesButton:Click(); assert(not ReadyCheckFrame:IsShown());",
    );
    let commands: Vec<_> = h.commands.try_iter().collect();
    assert!(matches!(
        commands.as_slice(),
        [ClientCommand::ReadyCheckAnswer { status: 1 }]
    ));

    let map = 469;
    let expected = s
        .catalogs
        .inventory
        .maps
        .as_ref()
        .unwrap()
        .name(map)
        .unwrap()
        .to_owned();
    send(
        &h,
        SessionEvent::RaidInstanceInfo {
            entries: vec![
                RaidInstanceEntry {
                    map,
                    instance: 123456,
                    reset: 789,
                },
                RaidInstanceEntry {
                    map: 999_999,
                    instance: 5678,
                    reset: 90,
                },
            ],
        },
    );
    pump(&mut s, &mut t);
    let lockouts = |s: &mut crate::client::NativeSession| {
        lua::<(i64, String, i64, i64, String)>(
            s,
            "local name,id,reset=GetSavedInstanceInfo(1);              return GetNumSavedInstances(),name,id,reset,GetSavedInstanceInfo(2);",
        )
    };
    assert_eq!(
        lockouts(&mut s),
        (2, expected.clone(), 123456, 789, "999999".into())
    );
    let ui = s.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.run_binding("ReloadUI()"))
        .unwrap();
    pump(&mut s, &mut t);
    assert_eq!(
        lockouts(&mut s),
        (2, expected, 123456, 789, "999999".into())
    );
}
