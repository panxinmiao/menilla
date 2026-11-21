//! MemoryNet and installed FrameXML exercises for the native party host.

use benilla_protocol::{
    messages::{GroupLootInfo, GroupMemberEntry, RaidInstanceEntry},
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

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua and MemoryNet"]
fn installed_party_and_raid_calls_send_in_lua_order_without_inventing_server_replies() {
    let (mut s, h, mut t) = setup();
    let fields = s.objects().object(ME).unwrap().fields.clone();
    send(
        &h,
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
    send(&h, SessionEvent::ObjectUpdateEnd);
    for (guid, name) in [(HELD, "Localpeer"), (REMOTE, "Remotepeer")] {
        send(
            &h,
            SessionEvent::PlayerName {
                guid,
                name: name.into(),
                race: 1,
                class: 8,
                gender: 0,
            },
        );
    }
    send(&h, SessionEvent::TutorialFlags(vec![0; 32]));
    send(&h, roster(false, ME));
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut s,
        "InviteByName('Newpeer'); AcceptGroup(); DeclineGroup(); InviteToParty('party1');          UninviteFromParty('party1'); PromoteToPartyLeader('party1'); SetLootMethod('group', 3);          SetLootThreshold(4); ConvertToRaid(); LeaveParty(); RequestRaidInfo();          assert(GetNumPartyMembers()==2); assert(GetNumRaidMembers()==0);",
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
                ClientCommand::GroupSetLeader { guid: HELD },
                ClientCommand::LootMethod { method: 3, master: 0, threshold: 3 },
                ClientCommand::LootMethod { method: 2, master: HELD, threshold: 4 },
                ClientCommand::GroupRaidConvert,
                ClientCommand::GroupLeave,
                ClientCommand::RequestRaidInfo,
            ] if new == "Newpeer" && invite == "Localpeer" && kick == invite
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
