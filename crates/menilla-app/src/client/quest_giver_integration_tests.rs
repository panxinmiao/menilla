//! Installed original FrameXML + MemoryNet questgiver/share composition.
//! Server packets are fixture ingress; no socket account, GPU or local reward grants.
use super::casting_integration_tests::{lua, pump, send, setup, ENEMY, ME};
use super::inventory_integration_tests::{info, template, values};
use super::*;
use benilla_protocol::{
    messages::{
        QuestComplete, QuestConfirmAccept, QuestDetails, QuestGiverList, QuestListEntry,
        QuestOfferReward, QuestRewardItem, QuestShareMsg,
    },
    SessionEvent,
};
use menilla_session::ClientCommand;
const QUEST: u32 = 941001;
const REWARD: u32 = 941002;
fn detail(npc: u64) -> SessionEvent {
    SessionEvent::QuestDetail(QuestDetails {
        npc,
        quest_id: QUEST,
        title: "An Actual Quest Panel".into(),
        details: "Welcome, $N.".into(),
        objectives: "Speak with the giver.".into(),
        auto_finish: 1,
        choices: vec![],
        rewards: vec![],
        money: 0,
        reward_spell: 0,
    })
}
fn near(s: &mut NativeSession, h: &tests::Harness, t: &mut Duration) {
    send(
        h,
        SessionEvent::ObjectMove {
            guid: ENEMY,
            position: [0.5, 0., 0.],
            orientation: 0.,
        },
    );
    send(h, values(ENEMY, &[(35, 11), (147, 3)]));
    send(h, SessionEvent::ObjectUpdateEnd);
    pump(s, t);
}
fn trace(s: &mut NativeSession) {
    lua::<()>(
        s,
        r#"P9Q={events={},chat={},items=0,confirm=0};local f=CreateFrame('Frame')
 for _,e in {'QUEST_GREETING','QUEST_DETAIL','QUEST_COMPLETE','QUEST_FINISHED','QUEST_ITEM_UPDATE','QUEST_ACCEPT_CONFIRM','CHAT_MSG_SYSTEM'} do f:RegisterEvent(e) end
 f:SetScript('OnEvent',function()
   if event=='CHAT_MSG_SYSTEM' then table.insert(P9Q.chat,arg1)
   elseif event=='QUEST_ITEM_UPDATE' then P9Q.items=P9Q.items+1
   elseif event=='QUEST_ACCEPT_CONFIRM' then P9Q.confirm=P9Q.confirm+1;P9Q.who=arg1;P9Q.title=arg2
   else table.insert(P9Q.events,event) end
 end)"#,
    );
}
#[test]
#[ignore = "requires installed MPQ via MYTH_WOW_DATA; MemoryNet only"]
fn installed_questgiver_select_accept_reward_and_server_authority() {
    let profile =
        std::env::temp_dir().join(format!("menilla-quest-log-{:016x}", rand::random::<u64>()));
    let (mut s, h, mut t) =
        super::casting_integration_tests::setup_with_state(Some(profile.clone()));
    s.set_interface_covered(false);
    near(&mut s, &h, &mut t);
    trace(&mut s);
    lua::<()>(&mut s, r#"
        local box = ChatFrameEditBox
        box.chatFrame = DEFAULT_CHAT_FRAME
        box:SetText('/chatlog')
        ChatEdit_ParseText(box, 1)
        assert(LoggingChat() == 1)
    "#);
    h.commands.try_iter().for_each(drop);
    send(
        &h,
        SessionEvent::QuestGreeting(QuestGiverList {
            npc: ENEMY,
            greeting: "Choose a quest".into(),
            emote_delay: 0,
            emote: 0,
            quests: vec![QuestListEntry {
                quest_id: QUEST,
                icon: 5,
                level: 10,
                title: "An Actual Quest Panel".into(),
            }],
        }),
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return GetNumAvailableQuests()"), 1);
    lua::<()>(&mut s, "SelectAvailableQuest(1);SelectAvailableQuest(1)");
    assert_eq!(h.commands.try_iter().filter(|c|matches!(c,ClientCommand::QuestgiverQuery{npc,quest} if *npc==ENEMY&&*quest==QUEST)).count(),1);
    send(&h, detail(ENEMY));
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<String>(&mut s, "return GetTitleText()"),
        "An Actual Quest Panel"
    );
    assert_eq!(
        lua::<String>(&mut s, "return table.concat(P9Q.events, ',')"),
        "QUEST_GREETING,QUEST_FINISHED,QUEST_DETAIL",
        "replacing the same giver clears/releases it before the new panel event"
    );
    for _ in 0..120 {
        if lua::<bool>(&mut s, "return QuestFrameAcceptButton:IsEnabled() == 1") {
            break;
        }
        pump(&mut s, &mut t);
    }
    lua::<()>(&mut s, "assert(QuestFrameAcceptButton:IsVisible());QuestFrameAcceptButton:Click()");
    lua::<()>(&mut s, "AcceptQuest()");
    assert_eq!(h.commands.try_iter().filter(|c|matches!(c,ClientCommand::QuestgiverAccept{npc,quest} if *npc==ENEMY&&*quest==QUEST)).count(),1);
    assert!(s.shared.borrow().quest_giver.npc.is_none());
    assert_eq!(
        lua::<String>(&mut s, "return table.concat(P9Q.events, ',')"),
        "QUEST_GREETING,QUEST_FINISHED,QUEST_DETAIL,QUEST_FINISHED",
        "the accepted quest's cleared cell prevents recursive double-close"
    );
    let original_money = s
        .shared
        .borrow()
        .objects
        .object(ME)
        .unwrap()
        .fields
        .player_money();
    template(&h, REWARD, info(&s, "Received Reward Template"));
    let slot = benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1;
    send(&h, values(ME, &[(slot, QUEST)]));
    send(&h, SessionEvent::ObjectUpdateEnd);
    send(
        &h,
        SessionEvent::QuestTemplate(Box::new(super::quest_giver::tests::test_template(
            QUEST,
            "An Actual Quest Panel",
            0,
        ))),
    );
    send(
        &h,
        SessionEvent::QuestOffer(QuestOfferReward {
            npc: ENEMY,
            quest_id: QUEST,
            title: "An Actual Quest Panel".into(),
            offer_text: "Choose your reward".into(),
            auto_finish: 1,
            choices: vec![QuestRewardItem {
                item_id: REWARD,
                count: 1,
                display_id: 0,
            }],
            rewards: vec![],
            money: 13005,
            quest_flags: 0,
            reward_spell: 133,
        }),
    );
    pump(&mut s, &mut t);
    assert_eq!(lua::<u32>(&mut s, "return GetNumQuestChoices()"), 1);
    lua::<()>(&mut s, "QuestRewardItem1:Click();QuestFrameCompleteQuestButton:Click()");
    lua::<()>(&mut s, "GetQuestReward(1)");
    assert_eq!(h.commands.try_iter().filter(|c|matches!(c,ClientCommand::QuestgiverChooseReward{npc,quest,choice:0} if *npc==ENEMY&&*quest==QUEST)).count(),1);
    send(
        &h,
        SessionEvent::QuestComplete(QuestComplete {
            quest_id: QUEST,
            xp: 123,
            money: 13005,
            items: vec![],
        }),
    );
    pump(&mut s, &mut t);
    assert!(s.shared.borrow().quest_giver.npc.is_none());
    assert_eq!(
        s.shared
            .borrow()
            .objects
            .object(ME)
            .unwrap()
            .fields
            .player_money(),
        original_money,
        "quest packets never grant coin locally"
    );
    lua::<()>(&mut s, r#"
        assert(P9Q.chat[1] == format(ERR_QUEST_ACCEPTED_S, 'An Actual Quest Panel'))
        assert(P9Q.chat[2] == format(ERR_QUEST_COMPLETE_S, 'An Actual Quest Panel'))
        assert(P9Q.chat[3] == format(ERR_QUEST_REWARD_EXP_I, 123))
        assert(P9Q.chat[4] == format(ERR_QUEST_REWARD_MONEY_S, format('1 %s, 30 %s, 5 %s', GOLD, SILVER, COPPER)))
        assert(string.find(P9Q.chat[5], '|Hitem:941002:0:0:0|h[Received Reward Template]|h', 1, true))
        assert(table.getn(P9Q.chat) == 5)
        assert(P9Q.events[table.getn(P9Q.events)] == 'QUEST_FINISHED')
    "#);
    assert!(s.shared.borrow().quest_statuses.reask_epoch() > 0);
    let displayed: Vec<String> = lua(&mut s, "return P9Q.chat");
    s.shutdown().unwrap();
    let logged = std::fs::read_to_string(profile.join("Logs/WoWChatLog.txt")).unwrap();
    let lines: Vec<_> = logged
        .lines()
        .map(|line| line.split_once("  ").unwrap().1)
        .collect();
    std::fs::remove_dir_all(&profile).unwrap();
    assert_eq!(lines, displayed, "quest acceptance and turn-in chat log");
}
#[test]
#[ignore = "requires installed MPQ via MYTH_WOW_DATA; MemoryNet only"]
fn installed_questgiver_late_item_callback_and_share_busy_confirm() {
    let (mut s, h, mut t) = setup();
    near(&mut s, &h, &mut t);
    trace(&mut s);
    h.commands.try_iter().for_each(drop);
    send(
        &h,
        SessionEvent::QuestOffer(QuestOfferReward {
            npc: ENEMY,
            quest_id: QUEST,
            title: "Late Item".into(),
            offer_text: "Wait for record".into(),
            auto_finish: 1,
            choices: vec![QuestRewardItem {
                item_id: REWARD,
                count: 1,
                display_id: 0,
            }],
            rewards: vec![],
            money: 0,
            quest_flags: 0,
            reward_spell: 0,
        }),
    );
    pump(&mut s, &mut t);
    lua::<()>(
        &mut s,
        "GetQuestItemInfo('choice',1);GetQuestItemInfo('choice',1)",
    );
    let asks = h
        .commands
        .try_iter()
        .filter(|c| matches!(c,ClientCommand::ItemQuery{entry,..} if *entry==REWARD))
        .count();
    assert_eq!(asks, 1);
    let sharer = 0x4711;
    send(&h, detail(sharer));
    pump(&mut s, &mut t);
    assert_eq!(h.commands.try_iter().filter(|c|matches!(c,ClientCommand::QuestPushResult{sharer:g,msg:QuestShareMsg::BUSY} if *g==sharer)).count(),1,"busy share must leave existing panel in place");
    lua::<()>(&mut s, "CloseQuest()");
    let before = lua::<u32>(&mut s, "return P9Q.items");
    template(&h, REWARD, info(&s, "Late Resolved Item"));
    pump(&mut s, &mut t);
    assert!(
        lua::<u32>(&mut s, "return P9Q.items") >= before + 2,
        "each registered callback survives closing the giver"
    );
    send(
        &h,
        SessionEvent::QuestPushResult {
            member: sharer,
            msg: QuestShareMsg::ACCEPT_QUEST,
        },
    );
    send(
        &h,
        SessionEvent::QuestConfirmAccept(QuestConfirmAccept {
            quest_id: QUEST,
            title: "Escort Confirmation".into(),
            sender: sharer,
        }),
    );
    pump(&mut s, &mut t);
    assert_eq!(s.shared.borrow().quest_giver.confirm, QUEST);
    // A name answer is real packet ingress; both pending verdict and confirm use the unique cache.
    send(
        &h,
        SessionEvent::PlayerName {
            guid: sharer,
            name: "Quest Ally".into(),
            race: 1,
            gender: 0,
            class: 8,
        },
    );
    pump(&mut s, &mut t);
    let (confirm, name): (u32, String) = lua(&mut s, "return P9Q.confirm,P9Q.who");
    assert_eq!(confirm, 1);
    assert_eq!(name, "Quest Ally");
    lua::<()>(&mut s, "ConfirmAcceptQuest()");
    assert_eq!(
        h.commands
            .try_iter()
            .filter(|c| matches!(c,ClientCommand::QuestConfirmAccept{quest} if *quest==QUEST))
            .count(),
        1
    );
}

/// SMSG_QUESTUPDATE_FAILEDTIMER must run its latch with actual player facts,
/// even though the packet handler holds the VM host out during its own apply.
#[test]
#[ignore = "requires installed MPQ via MYTH_WOW_DATA; MemoryNet only"]
fn installed_quest_timer_failure_latches_with_live_host_and_refreshes_at_the_packet() {
    let (mut s, h, mut t) = setup();
    trace(&mut s);
    let mut record = super::quest_giver::tests::test_template(QUEST, "Actual Timed Quest", 0);
    record.flags = 8;
    record.objectives[0].creature_or_go = 9300002;
    record.objectives[0].required_count = 1;
    let slot = benilla_protocol::messages::field::FIELD_PLAYER_QUEST_LOG_1_1;
    send(
        &h,
        SessionEvent::ServerUnixTime {
            unix_time: 2_000_000_000,
        },
    );
    send(&h, SessionEvent::QuestTemplate(Box::new(record)));
    send(
        &h,
        values(
            ME,
            &[(slot, QUEST), (slot + 1, 0), (slot + 2, 2_000_000_600)],
        ),
    );
    send(&h, SessionEvent::ObjectUpdateEnd);
    pump(&mut s, &mut t);
    assert_eq!(
        lua::<u32>(&mut s, "local _,n=GetNumQuestLogEntries();return n"),
        1
    );
    assert!(!s.world_ui.as_ref().unwrap().script.quest_log_latched(QUEST));
    lua::<()>(&mut s, "P9Q.chat={}");
    let before = s.shared.borrow().quest_giver.latch_epoch();
    send(
        &h,
        SessionEvent::QuestFailed {
            quest_id: QUEST,
            timed: true,
        },
    );
    pump(&mut s, &mut t);
    assert!(s.world_ui.as_ref().unwrap().script.quest_log_latched(QUEST));
    assert_eq!(
        s.shared.borrow().quest_giver.latch_epoch(),
        before.wrapping_add(1)
    );
    assert_eq!(lua::<u32>(&mut s, "return table.getn(P9Q.chat)"), 1);
    send(
        &h,
        SessionEvent::QuestFailed {
            quest_id: QUEST,
            timed: true,
        },
    );
    pump(&mut s, &mut t);
    assert_eq!(
        s.shared.borrow().quest_giver.latch_epoch(),
        before.wrapping_add(2),
        "source latches an already latched row again, still refreshing givers"
    );
    assert_eq!(
        lua::<u32>(&mut s, "return table.getn(P9Q.chat)"),
        1,
        "a prior expiry latch suppresses the duplicate failure line"
    );
}
