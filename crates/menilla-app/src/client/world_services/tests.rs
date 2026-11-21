//! Pinned 1.12 FrameXML and MemoryNet coverage for world service packets.

use std::time::Duration;

use benilla_protocol::{
    guid,
    messages::{
        GroupMemberEntry, InstanceResetFailed, MeetingStoneNotice, ObjectType, RaidInstanceMessage,
    },
    EntityKind, ObjectFields, SessionEvent,
};
use menilla_session::ClientCommand;

use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ME},
    combat_presentation::PresentationDebt,
    host::HostAction,
    selection::ObjectRef,
    selection_click::ClickPick,
    NativeSession,
};

const ENTRY: u32 = 9_500_001;
const STONE: u64 = ((guid::HIGH_GAMEOBJECT as u64) << 48) | ((ENTRY as u64) << 24) | 7;
const AREA: u32 = 1519;

fn click_stone(s: &mut NativeSession) {
    let (reference, cursor) = {
        let shared = s.shared.borrow();
        let reference = ObjectRef::of(STONE, shared.objects.object(STONE).unwrap());
        let cursor = crate::client::gameobjects::cursor(&shared, &s.catalogs, STONE);
        (reference, cursor)
    };
    let ui = s.world_ui.as_mut().unwrap();
    ui.script.host_out(|script| {
        ui.host.right_pick(
            script,
            ClickPick {
                object: Some(STONE),
                object_ref: Some(reference),
                object_cursor: cursor,
                object_distance: 0.5,
                ..Default::default()
            },
            false,
            true,
        );
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); original UI over MemoryNet"]
fn installed_meeting_stone_checked_use_queue_updates_and_leave() {
    let (mut s, h, mut t) = setup();
    send(
        &h,
        SessionEvent::ObjectCreate {
            guid: STONE,
            kind: EntityKind::GameObject,
            display_id: None,
            position: [0.5, 0., 0.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x21), (3, ENTRY), (14, 1), (21, 23), (22, 1)])
                .into_created(ObjectType::GameObject),
        },
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    let mut data = [0; 24];
    data[..3].copy_from_slice(&[5, 60, AREA as i32]);
    send(
        &h,
        SessionEvent::GameObjectInfo {
            entry: ENTRY,
            type_id: 23,
            display_id: 0,
            name: "Stone probe".into(),
            data,
        },
    );
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        Stone = { changed = 0, queued = 0, text = nil, seen = {} }
        local f = CreateFrame('Frame')
        f:RegisterEvent('MEETINGSTONE_CHANGED')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:SetScript('OnEvent', function()
            if event=='MEETINGSTONE_CHANGED' then
                Stone.changed = Stone.changed + 1
                Stone.queued = IsInMeetingStoneQueue()
                Stone.text = GetMeetingStoneStatusText()
            else
                table.insert(Stone.seen, arg1)
            end
        end)
        assert(IsInMeetingStoneQueue() == nil)
        assert(GetMeetingStoneStatusText() == UNKNOWN)
    "#,
    );
    click_stone(&mut s);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MeetingStoneJoin { go_guid: STONE })));
    assert!(lua::<bool>(&mut s, "return IsInMeetingStoneQueue()==nil"));

    let queue = SessionEvent::MeetingStoneSetQueue {
        area: AREA,
        status: 1,
    };
    send(&h, queue.clone());
    t += Duration::from_millis(10);
    let frame = s.pump(t, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert!(frame.actions.iter().any(|action| matches!(action,
        HostAction::Combat(PresentationDebt::MeetingStoneJoinFx { owner, .. })
            if owner.guid == ME
    )));
    let area = s.catalogs.areas.name(AREA).unwrap().to_owned();
    let (changed, queued, text): (u32, u32, String) =
        lua(&mut s, "return Stone.changed, Stone.queued, Stone.text");
    assert_eq!(changed, 1);
    assert_eq!(queued, 1);
    assert!(text.contains(&area), "{text:?}");

    send(&h, queue);
    t += Duration::from_millis(10);
    let frame = s.pump(t, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert!(
        !frame.actions.iter().any(|action| matches!(
            action,
            HostAction::Combat(PresentationDebt::MeetingStoneJoinFx { .. })
        )),
        "a same-area status response does not repeat the one-shot"
    );

    const FRIEND: u64 = 0x972;
    send(
        &h,
        SessionEvent::MeetingStoneNotice(MeetingStoneNotice::MemberAdded { guid: FRIEND }),
    );
    pump(&mut s, &mut t);
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::NameQuery { guid: FRIEND })));
    send(
        &h,
        SessionEvent::PlayerName {
            guid: FRIEND,
            name: "Stonefriend".into(),
            race: 1,
            gender: 0,
            class: 1,
        },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s,
        "for _,line in ipairs(Stone.seen) do if string.find(line,'Stonefriend',1,true) then return true end end return false"
    ));

    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            members: vec![GroupMemberEntry {
                name: "Stonefriend".into(),
                guid: FRIEND,
                status: 1,
                flags: 0,
            }],
            leader: FRIEND,
            loot: None,
        },
    );
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        "CancelMeetingStoneRequest() assert(IsInMeetingStoneQueue() == 1)",
    );
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MeetingStoneLeave)));

    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            members: vec![GroupMemberEntry {
                name: "Stonefriend".into(),
                guid: FRIEND,
                status: 1,
                flags: 0,
            }],
            leader: ME,
            loot: None,
        },
    );
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        "CancelMeetingStoneRequest() assert(IsInMeetingStoneQueue() == 1)",
    );
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::MeetingStoneLeave)));
    send(
        &h,
        SessionEvent::MeetingStoneSetQueue { area: 0, status: 0 },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "return Stone.changed==3 and IsInMeetingStoneQueue()==nil"
    ));
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); original UI over MemoryNet"]
fn installed_instance_type_reset_age_and_ejection_packet_order() {
    let (mut s, h, mut t) = setup();
    lua::<()>(
        &mut s,
        r#"
        Lockout = { signals = {}, lines = {} }
        local f = CreateFrame('Frame')
        f:RegisterEvent('INSTANCE_BOOT_START')
        f:RegisterEvent('INSTANCE_BOOT_STOP')
        f:RegisterEvent('CHAT_MSG_SYSTEM')
        f:RegisterEvent('UI_ERROR_MESSAGE')
        f:SetScript('OnEvent', function()
            if event=='INSTANCE_BOOT_START' or event=='INSTANCE_BOOT_STOP' then
                table.insert(Lockout.signals, event..':'..GetInstanceBootTimeRemaining())
            elseif arg1 then
                table.insert(Lockout.lines, arg1)
            end
        end)
        assert(IsInInstance()==nil and CanShowResetInstances()==nil)
    "#,
    );
    let world = |map_id| SessionEvent::Worldport {
        map_id,
        position: [20., 20., 3.],
        orientation: 0.,
        needs_ack: false,
    };
    send(&h, world(36));
    send(&h, SessionEvent::UpdateInstanceOwnership { owns: false });
    send(
        &h,
        SessionEvent::RaidGroupOnly {
            delay_ms: 9000,
            reason: 1,
        },
    );
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s,
        "local active, kind = IsInInstance(); return active==1 and kind=='party' and CanShowResetInstances()==nil"
    ));

    send(
        &h,
        SessionEvent::RaidGroupOnly {
            delay_ms: 0,
            reason: 1,
        },
    );
    send(
        &h,
        SessionEvent::RaidInstanceMessage {
            message: RaidInstanceMessage {
                message_type: 2,
                map: 36,
                reset: 120,
            },
        },
    );
    send(&h, world(0));
    send(&h, SessionEvent::UpdateInstanceOwnership { owns: false });
    pump(&mut s, &mut t);
    let signals: Vec<String> = lua(&mut s, "return Lockout.signals");
    assert_eq!(signals, ["INSTANCE_BOOT_START:9", "INSTANCE_BOOT_STOP:0"]);
    assert!(lua::<bool>(
        &mut s,
        "return IsInInstance()==nil and CanShowResetInstances()==1"
    ));
    lua::<()>(&mut s, "ResetInstances()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::ResetInstances)));
    send(
        &h,
        SessionEvent::InstanceResetFailed {
            failure: InstanceResetFailed { reason: 0, map: 36 },
        },
    );
    send(&h, SessionEvent::InstanceSaveCreated { flag: 0 });
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return CanShowResetInstances()==1"));
    send(&h, SessionEvent::InstanceReset { map: 36 });
    pump(&mut s, &mut t);
    assert!(lua::<bool>(&mut s, "return CanShowResetInstances()==nil"));
    let map_name = s
        .catalogs
        .inventory
        .maps
        .as_ref()
        .unwrap()
        .name(36)
        .unwrap()
        .to_owned();
    let lines: Vec<String> = lua(&mut s, "return Lockout.lines");
    assert!(
        lines.iter().filter(|line| line.contains(&map_name)).count() >= 3,
        "{lines:?}"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock HelpFrame and MemoryNet"]
fn installed_gm_ticket_writes_and_answers_use_stock_help_frame() {
    let (mut s, h, mut t) = setup();
    h.commands.try_iter().for_each(drop);
    lua::<()>(
        &mut s,
        r#"
        GM = { tickets = {}, status = {} }
        local f = CreateFrame('Frame')
        f:RegisterEvent('UPDATE_TICKET')
        f:RegisterEvent('UPDATE_GM_STATUS')
        f:SetScript('OnEvent', function()
            if event == 'UPDATE_TICKET' then
                table.insert(GM.tickets, arg1..':'..arg2)
            else
                table.insert(GM.status, arg1)
            end
        end)
        local id, name = GetGMTicketCategories()
        assert(id~=nil and name~='')
        GetGMStatus()
        NewGMTicket(1, 'fixture only')
        NewGMTicket(256, 'invalid category')
        UpdateGMTicket(2, 'fixture updated')
        DeleteGMTicket()
    "#,
    );
    let sent: Vec<_> = h.commands.try_iter().collect();
    assert!(
        matches!(
            sent.as_slice(),
            [
                ClientCommand::GmTicketSystemStatus,
                ClientCommand::GmTicketCreate { category: 1, map: 0, pos, text },
                ClientCommand::GmTicketUpdate { category: 2, text: updated },
                ClientCommand::GmTicketDelete,
            ] if *pos == [0., 0., 0.] && text == "fixture only" && updated == "fixture updated"
        ),
        "{sent:?}"
    );

    send(&h, SessionEvent::GmTicketSystemStatus { status: -1 });
    send(&h, SessionEvent::GmTicketCreated { response: 2 });
    send(&h, SessionEvent::GmTicketUpdated { response: 4 });
    send(&h, SessionEvent::GmTicketStatusUpdate { status: 1 });
    send(
        &h,
        SessionEvent::GmTicket {
            status: 6,
            ticket: Some(Box::new(benilla_protocol::messages::GmTicket {
                text: "fixture answer".into(),
                category: 2,
                ticket_age: 0.5,
                oldest_ticket_age: 2.5,
                update_time: -1.,
                assigned_to_gm: 0,
                opened_by_gm: 0,
            })),
        },
    );
    send(&h, SessionEvent::GmTicketDeleted { response: 9 });
    pump(&mut s, &mut t);
    let (status, tickets): (Vec<i32>, Vec<String>) = lua(&mut s, "return GM.status, GM.tickets");
    assert_eq!(status, [-1]);
    assert_eq!(tickets, ["2:fixture answer", "0:"]);
    let reads = h
        .commands
        .try_iter()
        .filter(|c| matches!(c, ClientCommand::GmTicketGet))
        .count();
    assert_eq!(reads, 3);
}
