//! Source contracts that must survive the backend substitution.
use super::*;
use benilla_protocol::{
    messages::{ObjectType, QuestListEntry},
    EntityKind, ObjectFields, SessionEvent,
};
use benilla_ui::script::{QuestCall, QuestSelect, UiScript};
use menilla_session::{world::ObjectWorld, ClientCommand};
fn triple(item_id: u32) -> QuestRewardItem {
    QuestRewardItem {
        item_id,
        count: 2,
        display_id: 0,
    }
}
fn detail() -> QuestView {
    QuestView::Detail(QuestDetails {
        npc: 42,
        quest_id: 7,
        title: "A title".into(),
        details: "Hello $N".into(),
        objectives: String::new(),
        auto_finish: 1,
        choices: vec![triple(11)],
        rewards: vec![triple(12)],
        money: 123,
        reward_spell: 133,
    })
}
fn greeting() -> QuestView {
    QuestView::Greeting(QuestGiverList {
        npc: 42,
        greeting: "Hi".into(),
        emote_delay: 0,
        emote: 0,
        quests: vec![
            QuestListEntry {
                quest_id: 1,
                icon: 3,
                level: 10,
                title: "Active".into(),
            },
            QuestListEntry {
                quest_id: 2,
                icon: 0,
                level: 11,
                title: "Available".into(),
            },
        ],
    })
}
fn world() -> ObjectWorld {
    let mut world = ObjectWorld::default();
    world.begin(1);
    world.apply(&SessionEvent::ObjectCreate {
        guid: 1,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x19)]).into_created(ObjectType::Player),
    });
    world
}
#[test]
fn panel_writes_retain_offer_rows_and_world_enter_keeps_only_reward_money_and_spell() {
    let mut g = QuestGiver::default();
    g.open_expanded(42, detail(), &|t| t.replace("$N", "Probe"));
    assert_eq!(g.cells.state.quest_text, "Hello Probe");
    assert!(g.cells.state.objectives.is_empty());
    g.open(
        42,
        QuestView::Progress(QuestRequestItems {
            npc: 42,
            quest_id: 7,
            title: "Progress".into(),
            request_text: String::new(),
            emote: 0,
            close_on_cancel: 0,
            required_money: 5,
            required_items: vec![triple(15)],
            is_complete: true,
        }),
    );
    assert_eq!(g.cells.state.progress_text, " ");
    assert_eq!(g.cells.choices, [triple(11)]);
    assert_eq!(g.cells.state.reward_money, 123);
    g.open(42, greeting());
    assert_eq!(g.cells.state.available_levels, [11]);
    assert_eq!(g.cells.state.active_titles, ["Active"]);
    assert_eq!(g.cells.required, [triple(15)]);
    g.clear();
    assert_eq!(g.pools.available, [(2, true)]);
    assert_eq!(g.cells.quest, 0);
    g.world_enter();
    assert_eq!(g.cells.reward_spell, 133);
    assert_eq!(g.cells.state.reward_money, 123);
    assert!(g.cells.required.is_empty());
    assert!(g.pools.available.is_empty());
}
#[test]
fn decline_gossip_precedes_cancel_latch_and_closed_or_acted_sources_do_nothing() {
    assert_eq!(
        decline_leg(false, 1, Some((9, 1)), true),
        DeclineLeg::GossipHello
    );
    assert_eq!(
        decline_leg(false, 0, Some((0x19, 0)), true),
        DeclineLeg::Teardown
    );
    assert_eq!(
        decline_leg(false, 0, Some((9, 0)), true),
        DeclineLeg::QuestgiverHello
    );
    assert_eq!(
        decline_leg(true, 0, Some((9, 1)), true),
        DeclineLeg::Nothing
    );
    assert_eq!(decline_leg(false, 0, None, true), DeclineLeg::Nothing);
}
#[test]
fn available_select_is_one_click_once_and_one_past_closed_pool_uses_zero_guid() {
    let world = world();
    assert_eq!(world.active_player(), Some(1));
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut g = QuestGiver::default();
    g.open(42, greeting());
    let mut ui = UiScript::new().unwrap();
    {
        let mut v = verbs::QuestVerbs {
            giver: Some(&mut g),
            net: &tx,
            objects: &world,
        };
        v.apply(
            &mut ui,
            QuestCall::Select(QuestSelect {
                active: false,
                index: 1,
            }),
        );
        v.apply(
            &mut ui,
            QuestCall::Select(QuestSelect {
                active: false,
                index: 1,
            }),
        );
    }
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::QuestgiverComplete { npc: 42, quest: 2 }
    ));
    assert!(rx.is_empty());
    g.acted = false;
    g.clear();
    let mut v = verbs::QuestVerbs {
        giver: Some(&mut g),
        net: &tx,
        objects: &world,
    };
    v.apply(
        &mut ui,
        QuestCall::Select(QuestSelect {
            active: false,
            index: 2,
        }),
    );
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::QuestgiverQuery { npc: 0, quest: 0 }
    ));
}
#[test]
fn invalid_reward_never_latches_or_sends_and_valid_choice_sends_once() {
    let world = world();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut g = QuestGiver::default();
    g.open(
        42,
        QuestView::Reward(QuestOfferReward {
            npc: 42,
            quest_id: 7,
            title: "Reward".into(),
            offer_text: String::new(),
            auto_finish: 1,
            choices: vec![triple(12)],
            rewards: vec![],
            money: 0,
            quest_flags: 0,
            reward_spell: 0,
        }),
    );
    let mut ui = UiScript::new().unwrap();
    {
        let mut v = verbs::QuestVerbs {
            giver: Some(&mut g),
            net: &tx,
            objects: &world,
        };
        v.apply(&mut ui, QuestCall::Reward(-1));
    }
    assert!(!g.acted);
    assert_eq!(g.chosen_reward, 0);
    assert!(rx.is_empty());
    {
        let mut v = verbs::QuestVerbs {
            giver: Some(&mut g),
            net: &tx,
            objects: &world,
        };
        v.apply(&mut ui, QuestCall::Reward(0));
        v.apply(&mut ui, QuestCall::Reward(0));
    }
    assert_eq!(g.chosen_reward, 12);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::QuestgiverChooseReward {
            npc: 42,
            quest: 7,
            choice: 0
        }
    ));
    assert!(rx.is_empty());
}
#[test]
fn quest_lines_wait_by_record_keep_duplicates_and_drop_refusal_without_reordering_other_waits() {
    let mut lines = QuestLines::default();
    let log = super::super::quest_log::QuestLog::default();
    let items = CastingInventory::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    for line in [
        QuestLine::Accepted(7),
        QuestLine::Completed(8),
        QuestLine::Completed(7),
    ] {
        assert!(lines.raise(line, &log, &items, &tx).is_empty());
    }
    assert_eq!(
        rx.try_iter().count(),
        2,
        "query ask once per id while in flight"
    );
    let mut t = test_template(7, "Elite", 0);
    t.quest_type = 1;
    assert_eq!(
        lines.template_answered(&t),
        vec![
            QuestEvent::Line(QuestMessage::s("ERR_QUEST_ACCEPTED_S", "Elite")),
            QuestEvent::Tutorial(super::super::tutorial::id::ELITE_QUESTS),
            QuestEvent::Line(QuestMessage::s("ERR_QUEST_COMPLETE_S", "Elite"))
        ]
    );
    assert_eq!(lines.queued(), [QuestLine::Completed(8)]);
    assert!(lines.template_answered(&test_template(8, "", 0)).is_empty());
    assert!(lines.queued().is_empty());
}
#[test]
fn chained_quest_omits_completion_but_accept_and_paid_coins_remain() {
    let mut log = super::super::quest_log::QuestLog::default();
    log.insert_template(test_template(7, "Chain", 8));
    let mut lines = QuestLines::default();
    let items = CastingInventory::default();
    let (tx, _) = crossbeam_channel::unbounded();
    assert!(lines
        .raise(QuestLine::Completed(7), &log, &items, &tx)
        .is_empty());
    assert_eq!(coin_text(10001, &|k| k.to_lowercase()), "1 gold, 1 copper");
    assert_eq!(coin_text(0, &|k| k.into()), "");
}
#[test]
fn refused_item_callback_spends_only_one_reward_wait_even_when_no_interface_listens() {
    let mut lines = QuestLines::default();
    let log = super::super::quest_log::QuestLog::default();
    let items = CastingInventory::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    for line in [
        QuestLine::Item(10),
        QuestLine::Item(11),
        QuestLine::Item(10),
    ] {
        assert!(lines.raise(line, &log, &items, &tx).is_empty());
    }
    assert_eq!(rx.try_iter().count(), 2);
    assert!(lines.item_answered(10, &items).is_empty());
    assert_eq!(lines.queued(), [QuestLine::Item(11), QuestLine::Item(10)]);
    assert!(lines.item_answered(10, &items).is_empty());
    assert_eq!(lines.queued(), [QuestLine::Item(11)]);
    lines.free_store_callbacks();
    assert!(lines.item_answered(11, &items).is_empty());
}
#[test]
fn unknown_nonzero_reward_spell_still_counts_and_latch_refresh_is_separate_from_world_reset() {
    assert!(reward_spell_view(0, None).is_none());
    assert_eq!(reward_spell_view(133, None).unwrap().spell_id, 133);
    let mut g = QuestGiver::default();
    g.confirm = 9;
    g.refresh_latch();
    g.world_enter();
    assert_eq!(g.latch_epoch(), 1);
    assert_eq!(g.confirm, 9);
    g.clear_session();
    assert_eq!(g.confirm, 9);
}
pub(crate) fn test_template(
    quest_id: u32,
    title: &str,
    next_quest_in_chain: u32,
) -> benilla_protocol::messages::QuestTemplate {
    use benilla_protocol::messages::{QuestObjective, QuestTemplate};
    let objective = || QuestObjective {
        creature_or_go: 0,
        required_count: 0,
        item_id: 0,
        item_count: 0,
        text: String::new(),
    };
    QuestTemplate {
        quest_id,
        method: 2,
        level: 1,
        zone_or_sort: 12,
        quest_type: 0,
        rep_objective_faction: 0,
        rep_objective_value: 0,
        opposite_rep_faction: 0,
        opposite_rep_value: 0,
        next_quest_in_chain,
        money: 0,
        money_max_level: 0,
        reward_spell: 0,
        src_item_id: 0,
        flags: 0,
        rewards: [(0, 0); 4],
        choices: [(0, 0); 6],
        point_map_id: 0,
        point_x: 0.0,
        point_y: 0.0,
        point_opt: 0,
        title: title.into(),
        objectives_text: String::new(),
        details: String::new(),
        end_text: String::new(),
        objectives: std::array::from_fn(|_| objective()),
    }
}
