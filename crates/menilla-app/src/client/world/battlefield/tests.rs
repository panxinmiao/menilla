use super::*;
use crate::client::{
    casting_integration_tests::{lua, pump, send, setup, ENEMY as MASTER, ME},
    gameobjects::npc::flags::BATTLEMASTER,
    inventory_integration_tests::values,
    selection::ObjectRef,
};
use benilla_protocol::messages::{PvpLogData, PvpLogRow};

const WARSONG: u32 = 489;
const PEER: u64 = 0x44;
const RIVAL: u64 = 0x45;
const SLOT: u32 = 1;
const INSTANCE: u32 = 7;

fn status(slot: u32, map_id: u32, status: u32) -> BattlefieldStatus {
    BattlefieldStatus {
        slot,
        map_id,
        bracket: 1,
        instance_id: INSTANCE,
        status,
        time_ms: (status == 2).then_some(30_000),
        in_progress: (status == 3).then_some((20_000, 15_000)),
        queued: (status == 1).then_some((60_000, 2_000)),
    }
}

fn positions() -> BattlefieldPositions {
    BattlefieldPositions {
        players: vec![BattlefieldPosition {
            guid: PEER,
            x: 1195.,
            y: 1460.,
        }],
        carrier: Some(BattlefieldPosition {
            guid: PEER,
            x: 1195.,
            y: 1460.,
        }),
    }
}

#[test]
fn idle_positions_clear_only_teammates_and_active_poll_obeys_five_seconds() {
    let mut bg = Battlefield::default();
    let now = Instant::now();
    bg.positions.packet = Some(positions());
    assert!(!bg.positions.request(now, bg.active_map().is_some()));
    assert!(bg.positions.teammates().is_empty());
    assert!(bg.positions.carrier().is_some());
    bg.apply_status(status(0, WARSONG, 3), now);
    assert!(bg.positions.request(now, bg.active_map().is_some()));
    assert!(!bg
        .positions
        .request(now + duration(4999), bg.active_map().is_some()));
    assert!(bg
        .positions
        .request(now + duration(5000), bg.active_map().is_some()));
    bg.apply_status(status(2, 529, 1), now);
    assert_eq!(bg.active_map(), Some(WARSONG));
    assert_eq!(
        bg.times(now).run_time_ms,
        0,
        "another slot's queued state clears the instance clocks"
    );
    let cleared = bg.apply_status(status(0, 0, 0), now).unwrap();
    assert!(cleared.cleared);
    assert_eq!(
        bg.active_map(),
        Some(WARSONG),
        "zero-map leaves the active slot"
    );
    bg.apply_status(status(0, WARSONG, 1), now);
    assert_eq!(bg.active_map(), None);
    assert!(bg.apply_status(status(3, WARSONG, 3), now).is_none());
    assert!(!bg
        .positions
        .request(now + duration(20000), bg.active_map().is_some()));
    bg.clear_session();
    assert!(bg.positions.packet.is_none());
    assert!(bg.positions.last_request.is_none());
}

fn relocate_player(session: &mut crate::client::NativeSession, position: [f32; 3]) {
    let mut shared = session.shared.borrow_mut();
    let mut pose = shared.objects.object(ME).unwrap().pose().unwrap();
    pose.position = position;
    assert!(shared.objects.relocate(ME, pose));
}

fn score(guid: u64, killing_blows: u32) -> PvpLogRow {
    PvpLogRow {
        guid,
        killing_blows,
        rank: 4,
        honorable_kills: 7,
        deaths: 2,
        honor_gained: 123,
        stats: vec![3, 4],
    }
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock battlefield frames and memory transport"]
fn installed_battlefield_uses_stock_queue_score_and_server_replies_in_order() {
    let (mut session, h, mut t) = setup();
    let faction = session
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    relocate_player(&mut session, [10., 0., 0.]);
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: MASTER,
            position: [11., 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, values(MASTER, &[(35, faction), (147, BATTLEMASTER)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut session, &mut t);
    h.commands.try_iter().for_each(drop);

    lua::<()>(
        &mut session,
        r#"
        BG_TRACE={show=0,close=0,status=0,score=0}
        local f=CreateFrame('Frame')
        for _,e in {'BATTLEFIELDS_SHOW','BATTLEFIELDS_CLOSED','UPDATE_BATTLEFIELD_STATUS','UPDATE_BATTLEFIELD_SCORE'} do f:RegisterEvent(e) end
        f:SetScript('OnEvent',function()
            if event=='BATTLEFIELDS_SHOW' then BG_TRACE.show=GetNumBattlefields() end
            if event=='BATTLEFIELDS_CLOSED' then BG_TRACE.close=BG_TRACE.close+1 end
            if event=='UPDATE_BATTLEFIELD_STATUS' then
                BG_TRACE.status=BG_TRACE.status+1
                BG_TRACE.mode=GetBattlefieldStatus(2)
            end
            if event=='UPDATE_BATTLEFIELD_SCORE' then
                BG_TRACE.score=BG_TRACE.score+1
                BG_TRACE.rows=GetNumBattlefieldScores()
                BG_TRACE.first=GetBattlefieldScore(1)
            end
        end)
    "#,
    );
    let master = ObjectRef::of(MASTER, session.objects().object(MASTER).unwrap());
    {
        let ui = session.world_ui.as_mut().unwrap();
        ui.script.host_out(|s| ui.host.talk_ladder_here(s, master));
    }
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BattlemasterHello { npc: MASTER })));
    assert!(lua::<bool>(&mut session, "return BG_TRACE.show==0"));
    let mut list = BattlefieldList {
        battlemaster: MASTER,
        map_id: WARSONG,
        bracket: 1,
        instances: vec![INSTANCE, 9],
    };
    send(&h, SessionEvent::BattlefieldList(list.clone()));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local name, desc, low, high, a, b, c, min, max = GetBattlefieldInfo()
        return BG_TRACE.show==2 and BattlefieldFrame:IsVisible()==1
            and type(name)=='string' and type(desc)=='string' and low>=10 and min<=max
    "#
    ));
    lua::<()>(
        &mut session,
        "SetSelectedBattlefield(1); JoinBattlefield(GetSelectedBattlefield())",
    );
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::BattlemasterJoin {
            battlemaster: MASTER,
            map_id: WARSONG,
            instance_id: INSTANCE,
            as_group: false
        }
    )));
    assert!(lua::<bool>(
        &mut session,
        "return GetBattlefieldStatus(2)=='none'"
    ));

    send(
        &h,
        SessionEvent::BattlefieldStatus(status(SLOT, WARSONG, 1)),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local status, name, instance = GetBattlefieldStatus(2)
        return BG_TRACE.mode=='queued' and status=='queued' and type(name)=='string'
           and instance==7 and GetBattlefieldEstimatedWaitTime(2)==60000
           and GetBattlefieldTimeWaited(2)>=2000
    "#
    ));
    lua::<()>(&mut session, "ShowBattlefieldList(2)");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::BattlefieldList { map_id: WARSONG })));
    list.battlemaster = 0;
    send(&h, SessionEvent::BattlefieldList(list));
    pump(&mut session, &mut t);
    lua::<()>(&mut session, "JoinBattlefield(0)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::BattlefieldJoin {
            map_id: WARSONG,
            instance_id: 0,
            as_group: false
        }
    )));
    send(
        &h,
        SessionEvent::BattlefieldStatus(status(SLOT, WARSONG, 2)),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local remaining=GetBattlefieldPortExpiration(2)
        return BG_TRACE.mode=='confirm' and remaining>0 and remaining<=30000
    "#
    ));
    lua::<()>(
        &mut session,
        "AcceptBattlefieldPort(2, 1); AcceptBattlefieldPort(2, nil)",
    );
    let port: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::BattlefieldPort {
                map_id: WARSONG,
                accept,
            } => Some(accept),
            _ => None,
        })
        .collect();
    assert_eq!(port, [true, false]);

    let before = lua::<u32>(&mut session, "return BG_TRACE.score");
    send(
        &h,
        SessionEvent::BattlefieldStatus(status(SLOT, WARSONG, 3)),
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        return BG_TRACE.mode=='active' and GetBattlefieldInstanceRunTime()>=15000
           and GetBattlefieldInstanceExpiration()>0 and GetNumBattlefieldStats()>0
    "#
    ));
    let active = lua::<u32>(&mut session, "return BG_TRACE.score");
    assert!(active > before);
    lua::<()>(
        &mut session,
        "RequestBattlefieldScoreData(); RequestBattlefieldScoreData(); LeaveBattlefield()",
    );
    let cmds: Vec<_> = h.commands.try_iter().collect();
    assert_eq!(
        cmds.iter()
            .filter(|c| matches!(c, ClientCommand::RequestBattlefieldScoreData))
            .count(),
        1
    );
    assert!(!cmds
        .iter()
        .any(|c| matches!(c, ClientCommand::LeaveBattlefield { .. })));

    send(
        &h,
        SessionEvent::PvpLogData(PvpLogData {
            ended: false,
            winner: None,
            rows: vec![score(RIVAL, 4), score(PEER, 7)],
        }),
    );
    pump(&mut session, &mut t);
    assert_eq!(lua::<u32>(&mut session, "return BG_TRACE.score"), active);
    let queries: Vec<_> = h
        .commands
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::NameQuery { guid } if matches!(guid, PEER | RIVAL) => Some(guid),
            _ => None,
        })
        .collect();
    assert_eq!(queries, [RIVAL, PEER]);
    for (guid, name, race) in [(RIVAL, "Rival", 2), (PEER, "Teammate", 1)] {
        send(
            &h,
            SessionEvent::PlayerName {
                guid,
                name: name.into(),
                race,
                class: 1,
                gender: 0,
            },
        );
    }
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        local name, kills, hk, deaths, honor, faction, rank = GetBattlefieldScore(1)
        return BG_TRACE.rows==2 and BG_TRACE.first=='Teammate' and name=='Teammate'
          and kills==7 and hk==7 and deaths==2 and honor==123 and faction==1 and rank==4
          and GetBattlefieldStatData(1,1)==3
    "#
    ));
    lua::<()>(&mut session, "SetBattlefieldScoreFaction(0)");
    assert!(lua::<bool>(
        &mut session,
        "return BG_TRACE.rows==1 and BG_TRACE.first=='Rival'"
    ));

    send(&h, SessionEvent::BattlefieldPositions(positions()));
    send(
        &h,
        SessionEvent::WorldStates {
            scope: Some((WARSONG, 3277)),
            states: vec![],
        },
    );
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        r#"
        SetMapToCurrentZone()
        local x,y,peer = GetBattlefieldPosition(1)
        local fx,fy,flag = GetBattlefieldFlagPosition(1)
        return GetNumBattlefieldPositions()==1 and x>0 and y>0 and fx==x and fy==y
            and peer=='Teammate' and flag=='HordeFlag' and GetNumWorldStateUI()>0
            and GetMapInfo()=='WarsongGulch'
    "#
    ));

    lua::<()>(&mut session, "ToggleBattlefieldMinimap()");
    assert!(lua::<bool>(
        &mut session,
        "return IsAddOnLoaded('Blizzard_BattlefieldMinimap')==1 and BattlefieldMinimap:IsShown()==1"
    ));

    send(
        &h,
        SessionEvent::PvpLogData(PvpLogData {
            ended: true,
            winner: Some(1),
            rows: vec![score(PEER, 7)],
        }),
    );
    pump(&mut session, &mut t);
    assert_eq!(lua::<u32>(&mut session, "return GetBattlefieldWinner()"), 1);
    lua::<()>(&mut session, "LeaveBattlefield()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::LeaveBattlefield { map_id: WARSONG })));
    relocate_player(&mut session, [17., 0., 0.]);
    send(&h, SessionEvent::BattlefieldStatus(status(SLOT, 0, 0)));
    pump(&mut session, &mut t);
    assert!(lua::<bool>(
        &mut session,
        "return BG_TRACE.close==1 and BG_TRACE.mode=='none'"
    ));
}
