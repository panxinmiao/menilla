//! P9 installed stock Lua/DBC with MemoryNet quest packets and canonical descriptors.
//! No socket, credentials, local quest completion or inventory simulation.
use super::casting_integration_tests::{lua, pump, send, setup, ME};
use super::inventory_integration_tests::{binding, info, item, put_guid, template, values};
use super::*;
use benilla_protocol::{
    guid,
    messages::{QuestObjective, QuestTemplate},
};
use menilla_session::ClientCommand;

const QUEST: u32 = 9_700_001;
const PELT: u32 = 9_700_002;
const STACK: u64 = ((guid::HIGH_ITEM as u64) << 48) | 0x7001;
const SLOT: u16 = benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1;

// Minimal wire record shaped like pinned631 ui_quest/lines.rs::test_template.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
fn record(title: &str) -> QuestTemplate {
    QuestTemplate {
        quest_id: QUEST,
        method: 2,
        level: 10,
        zone_or_sort: 12,
        quest_type: 0,
        rep_objective_faction: 0,
        rep_objective_value: 0,
        opposite_rep_faction: 0,
        opposite_rep_value: 0,
        next_quest_in_chain: 0,
        money: 0,
        money_max_level: 0,
        reward_spell: 0,
        src_item_id: 0,
        flags: 8,
        rewards: [(0, 0); 4],
        choices: [(0, 0); 6],
        point_map_id: 0,
        point_x: 0.,
        point_y: 0.,
        point_opt: 0,
        title: title.into(),
        objectives_text: "Bring five pelts to $N".into(),
        details: "P9 $N".into(),
        end_text: String::new(),
        objectives: std::array::from_fn(|_| QuestObjective {
            creature_or_go: 0,
            required_count: 0,
            item_id: 0,
            item_count: 0,
            text: String::new(),
        }),
    }
}
fn trace(s: &mut NativeSession) {
    lua::<()>(
        s,
        r#"P9Q={rows={},watch=0,lines={}}
      local f=CreateFrame('Frame')
      for _,e in {'QUEST_LOG_UPDATE','QUEST_WATCH_UPDATE','UI_INFO_MESSAGE'} do f:RegisterEvent(e) end
      f:SetScript('OnEvent',function()
        if event=='QUEST_LOG_UPDATE' then local _,n=GetNumQuestLogEntries();table.insert(P9Q.rows,n)
        elseif event=='QUEST_WATCH_UPDATE' then P9Q.watch=P9Q.watch+1
        elseif event=='UI_INFO_MESSAGE' then table.insert(P9Q.lines,arg1) end
      end)"#,
    );
}
fn rows(s: &mut NativeSession) -> Vec<u32> {
    lua(s, "local r=P9Q.rows;P9Q.rows={};return r")
}
fn put_slot(h: &tests::Harness, id: u32) {
    send(h, values(ME, &[(SLOT, id)]));
    send(h, SessionEvent::ObjectUpdateEnd);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua, no external server"]
fn installed_quest_template_and_clock_callbacks_keep_packet_order_and_refusal() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    put_slot(&h, QUEST);
    pump(&mut s, &mut t);
    h.commands.try_iter().for_each(drop);
    rows(&mut s);
    assert_eq!(
        lua::<u32>(&mut s, "local _,n=GetNumQuestLogEntries();return n"),
        0
    );
    send(
        &h,
        SessionEvent::ServerUnixTime {
            unix_time: 1_000_000,
        },
    );
    send(
        &h,
        SessionEvent::QuestTemplate(Box::new(record("P9 cold quest"))),
    );
    pump(&mut s, &mut t);
    assert_eq!(
        rows(&mut s),
        [0, 1],
        "clock before template must see the old log"
    );
    binding(&mut s, "SelectQuestLogEntry(2)");
    let (details, objectives): (String, String) = lua(&mut s, "return GetQuestLogQuestText()");
    assert_eq!(details, "P9 Nativeprobe");
    assert_eq!(objectives, "Bring five pelts to Nativeprobe");
    // A source asking miss may retry a refused row, but the refused record itself
    // cannot invent a log entry or a successful landing signal.
    put_slot(&h, 0);
    pump(&mut s, &mut t);
    let second = QUEST + 10;
    put_slot(&h, second);
    pump(&mut s, &mut t);
    rows(&mut s);
    let mut refused = record("");
    refused.quest_id = second;
    send(&h, SessionEvent::QuestTemplate(Box::new(refused)));
    send(
        &h,
        SessionEvent::ServerUnixTime {
            unix_time: 1_000_001,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(rows(&mut s), [0]);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua, no external server"]
fn installed_quest_objectives_read_server_bag_counts_and_abandon_waits_for_fields() {
    let (mut s, h, mut t) = setup();
    let mut quest = record("P9 pelts");
    quest.objectives[0].item_id = PELT;
    quest.objectives[0].item_count = 5;
    template(&h, PELT, info(&s, "P9 Pelt"));
    send(&h, SessionEvent::QuestTemplate(Box::new(quest)));
    send(&h, item(STACK, PELT, 2, false, &[]));
    let mut fields = vec![(SLOT, QUEST)];
    put_guid(&mut fields, 532, STACK);
    send(&h, values(ME, &fields));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    binding(&mut s, "SelectQuestLogEntry(2)");
    let (_, kind, done): (String, String, bool) = lua(&mut s, "return GetQuestLogLeaderBoard(1)");
    assert_eq!(kind, "item");
    assert!(!done);
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "SetAbandonQuest();AbandonQuest()");
    assert!(h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::QuestlogRemove { slot: 0 })));
    assert_eq!(
        lua::<u32>(&mut s, "local _,n=GetNumQuestLogEntries();return n"),
        1,
        "a request cannot erase the server's quest slot"
    );
    send(&h, values(STACK, &[(14, 5)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(lua::<bool>(
        &mut s,
        "local _,_,done=GetQuestLogLeaderBoard(1);return done and true or false"
    ));
    put_slot(&h, 0);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<u32>(&mut s, "local _,n=GetNumQuestLogEntries();return n"),
        0
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua, no external server"]
fn installed_vendor_purchase_notifies_quest_before_stock_and_server_stack_update() {
    use super::casting_integration_tests::ENEMY;
    use benilla_protocol::messages::VendorItem;
    let (mut s, h, mut t) = setup();
    let pelt = info(&s, "P9 Pelt");
    let display = pelt.display_info_id;
    template(&h, PELT, pelt);
    let mut quest = record("P9 vendor quest");
    quest.objectives[0].item_id = PELT;
    quest.objectives[0].item_count = 5;
    send(&h, SessionEvent::QuestTemplate(Box::new(quest)));
    send(&h, item(STACK, PELT, 2, false, &[]));
    let mut fields = vec![(SLOT, QUEST), (1176, 100_000)];
    put_guid(&mut fields, 532, STACK);
    send(&h, values(ME, &fields));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, values(ENEMY, &[(35, 11), (147, 4)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::VendorInventory {
            vendor: ENEMY,
            items: vec![VendorItem {
                slot: 7,
                entry: PELT,
                display_id: display,
                current_count: 8,
                price: 1,
                max_durability: 0,
                buy_count: 1,
            }],
        },
    );
    pump(&mut s, &mut t);
    trace(&mut s);
    lua::<()>(
        &mut s,
        r#"ERR_QUEST_ADD_ITEM_SII='P9 %s %d/%d';P9Buy={trace='',held=0}
      local f=CreateFrame('Frame');for _,e in {'UI_INFO_MESSAGE','QUEST_WATCH_UPDATE','MERCHANT_UPDATE'} do f:RegisterEvent(e) end
      f:SetScript('OnEvent',function()
        if event=='UI_INFO_MESSAGE' then P9Buy.trace=P9Buy.trace..'I'
        elseif event=='QUEST_WATCH_UPDATE' then P9Buy.trace=P9Buy.trace..'W'
        else P9Buy.trace=P9Buy.trace..'M';local _,n=GetContainerItemInfo(0,1);P9Buy.held=n end
      end)"#,
    );
    h.commands.try_iter().for_each(drop);
    binding(&mut s, "BuyMerchantItem(1,1)");
    assert!(h.commands.try_iter().any(|c| matches!(
        c,
        ClientCommand::BuyItem {
            vendor: ENEMY,
            entry: PELT,
            count: 1
        }
    )));
    send(
        &h,
        SessionEvent::VendorBuyResult {
            vendor: ENEMY,
            slot: 7,
            new_count: 7,
            purchase_count: 1,
        },
    );
    send(&h, values(STACK, &[(14, 3)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    let (order, held, line): (String, u32, String) =
        lua(&mut s, "return P9Buy.trace,P9Buy.held,P9Q.lines[1]");
    assert_eq!(order, "IWM");
    assert_eq!(held, 2, "stock callback precedes the server stack packet");
    assert_eq!(line, "P9 P9 Pelt 3/5");
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(STACK)
            .unwrap()
            .fields
            .item_stack_count(),
        Some(3)
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no interface, socket or account"]
fn installed_quest_accept_without_vm_still_queries_and_spends_the_late_callback() {
    let (mut s, h, mut t) = setup();
    drop(s.world_ui.take());
    h.commands.try_iter().for_each(drop);
    put_slot(&h, QUEST);
    pump(&mut s, &mut t);
    assert!(
        h.commands
            .try_iter()
            .any(|c| matches!(c, ClientCommand::QuestQuery { quest: QUEST })),
        "removing the interface must not remove the source engine-side accept lookup"
    );
    assert_eq!(s.shared.borrow().quest_lines.queued().len(), 1);
    send(
        &h,
        SessionEvent::QuestTemplate(Box::new(record("P9 unheard acceptance"))),
    );
    pump(&mut s, &mut t);
    assert!(
        s.shared.borrow().quest_lines.queued().is_empty(),
        "late callback was spent while no interface listened"
    );
    assert_eq!(
        s.shared
            .borrow()
            .quest_log
            .template(QUEST, query_cache::Ask::Read)
            .unwrap()
            .title,
        "P9 unheard acceptance"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no socket/account"]
fn installed_standing_and_group_packets_reask_an_unchanged_questgiver() {
    use super::casting_integration_tests::ENEMY;
    let (mut s, h, mut t) = setup();
    let faction = s
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(&h, values(ENEMY, &[(35, faction), (147, 2)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::QuestgiverStatusQuery { npc: ENEMY }))
            .count(),
        1
    );
    send(
        &h,
        SessionEvent::QuestGiverStatus {
            npc: ENEMY,
            status: 5,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().quest_statuses.status(ENEMY), Some(5));
    h.commands.try_iter().for_each(drop);
    pump(&mut s, &mut t);
    assert!(!h
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::QuestgiverStatusQuery { npc: ENEMY })));
    // Even an empty standing delta has the source handler's reask leg. The
    // friendly NPC's own descriptor and status are deliberately unchanged.
    send(&h, SessionEvent::ReputationDelta { standings: vec![] });
    pump(&mut s, &mut t);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::QuestgiverStatusQuery { npc: ENEMY }))
            .count(),
        1
    );
    send(
        &h,
        SessionEvent::GroupList {
            group_type: 0,
            own_flags: 0,
            leader: ME,
            members: vec![],
            loot: None,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::QuestgiverStatusQuery { npc: ENEMY }))
            .count(),
        1
    );
    assert_eq!(
        s.shared.borrow().quest_statuses.status(ENEMY),
        Some(5),
        "light reask keeps the current marker until its reply"
    );
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA); no socket/account"]
fn installed_flight_master_packets_publish_marker_and_discovery_feedback_in_order() {
    use super::casting_integration_tests::ENEMY;
    let (mut s, h, mut t) = setup();
    let faction = s
        .objects()
        .object(ME)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        &h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(&h, values(ENEMY, &[(35, faction), (147, 9)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::TaxiNodeStatusQuery { guid: ENEMY }))
            .count(),
        1
    );
    let marker = |s: &NativeSession| {
        s.quest_marker_inputs()
            .into_iter()
            .find(|marker| marker.guid == ENEMY)
    };
    assert!(marker(&s).is_none(), "no marker before an answer");
    send(
        &h,
        SessionEvent::TaxiNodeStatus {
            guid: ENEMY,
            known: false,
        },
    );
    pump(&mut s, &mut t);
    let unknown = marker(&s).unwrap();
    assert_eq!(unknown.status, None);
    assert_eq!(
        unknown.flight_known,
        Some(false),
        "a taxi-only NPC supplies the green marker"
    );

    lua::<()>(
        &mut s,
        r#"
        TAXI_TEST = ''
        local f = CreateFrame('Frame')
        f:RegisterEvent('UI_INFO_MESSAGE')
        f:RegisterEvent('GOSSIP_CLOSED')
        f:SetScript('OnEvent', function()
            if event == 'UI_INFO_MESSAGE' and arg1 == ERR_NEWTAXIPATH then
                TAXI_TEST = TAXI_TEST .. 'I'
            elseif event == 'GOSSIP_CLOSED' then
                TAXI_TEST = TAXI_TEST .. 'C'
            end
        end)
    "#,
    );
    assert!(lua::<bool>(
        &mut s,
        "return type(ERR_NEWTAXIPATH) == 'string' and ERR_NEWTAXIPATH ~= ''"
    ));
    send(
        &h,
        SessionEvent::GossipMenu {
            npc: ENEMY,
            text_id: 9_700_997,
            options: vec![],
            quests: vec![],
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().gossip.npc, Some(ENEMY));

    send(&h, SessionEvent::NewTaxiPath);
    send(
        &h,
        SessionEvent::TaxiNodeStatus {
            guid: ENEMY,
            known: true,
        },
    );
    t += Duration::from_millis(10);
    let discovered = s.pump(t, 0.01).unwrap();
    assert!(discovered.errors.is_empty(), "{:?}", discovered.errors);
    // A direct close with the source interaction latch re-enters its own
    // close core. Both close signals follow the one discovery line.
    assert_eq!(lua::<String>(&mut s, "return TAXI_TEST"), "ICC");
    assert_eq!(s.shared.borrow().gossip.npc, None);
    assert_eq!(
        discovered
            .actions
            .iter()
            .filter(|action| matches!(action, HostAction::MessageSound(record)
            if record.key == "ERR_NEWTAXIPATH" && record.sound == Some("TaxiNodeDiscovered")))
            .count(),
        1
    );
    assert_eq!(marker(&s).unwrap().flight_known, Some(true));

    send(&h, SessionEvent::NewTaxiPath);
    pump(&mut s, &mut t);
    assert_eq!(lua::<String>(&mut s, "return TAXI_TEST"), "ICCI");

    send(&h, values(ENEMY, &[(147, 0)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert!(
        marker(&s).is_none(),
        "losing the flight-master role clears the answer"
    );
}
