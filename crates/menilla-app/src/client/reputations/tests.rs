use super::*;
use benilla_formats::{faction_flags as flag, FactionCatalog};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{CallHost, ReputationCall, ScriptCall};

fn catalog() -> FactionCatalog {
    FactionCatalog::from_rows(Default::default(), Default::default())
        .with_reputation(72, 3, 1, 4000)
        .with_faction_text(72, 0, "Stormwind", "City")
        .with_reputation(73, 4, 2, 700)
        .with_faction_text(73, 0, "NotHuman", "Other race")
}
fn player() -> PlayerFacts {
    PlayerFacts {
        race: Some(1),
        class: Some(1),
        female: true,
        level: Some(10),
        in_combat: false,
        watched: Some(-1),
    }
}
fn seated(flags: u8, standing: i32) -> Reputations {
    let mut store = Reputations::default();
    store.set_flags(3, flags);
    store.set_standing(3, standing);
    store
}
fn event(
    store: &mut Reputations,
    event: SessionEvent,
    player: Option<PlayerFacts>,
) -> Vec<ReputationDebt> {
    let mut debts = Vec::new();
    assert!(store.event(&event, Some(&catalog()), player, |debt| debts.push(debt)));
    debts
}

#[test]
fn source_slots_are_fixed_and_clones_share_both_live_tables_and_teardown() {
    let mut store = Reputations::from_slots(vec![(3, 12); 65]);
    let clone = store.clone();
    assert_eq!(clone.slot(63), (3, 12));
    assert_eq!(clone.slot(64), (0, 0));
    store.set_standing(usize::MAX, 8);
    store.set_forced(vec![(72, 6), (72, 1)]);
    assert_eq!(
        clone.forced_rank(72),
        Some(6),
        "the first matching forced row wins"
    );
    store.set_slots(&[(2, -200)]);
    assert_eq!(clone.slot(0), (2, -200));
    assert_eq!(clone.slot(1), (0, 0));
    store.set_forced(vec![(73, 2)]);
    assert_eq!(clone.forced_rank(72), None);
    assert_eq!(clone.forced(), [(73, 2)]);
    store.tear_down();
    assert!(clone.forced().is_empty());
    assert!((0..64).all(|slot| clone.slot(slot) == (0, 0)));
}

#[test]
fn visible_adder_and_rank_line_read_before_the_flag_then_sort_after_it() {
    let mut store = seated(flag::HIDDEN, 0);
    let view = store.clone();
    let mut trace = Vec::new();
    store.event(
        &SessionEvent::ReputationVisible { list_id: 3 },
        Some(&catalog()),
        Some(player()),
        |debt| trace.push((debt, view.slot(3))),
    );
    assert!(
        matches!(&trace[0], (ReputationDebt::List(ReputationListOp::Edit { listed, sort: false }), (flag::HIDDEN, 0)) if listed==&[3])
    );
    assert!(matches!(
        &trace[1],
        (
            ReputationDebt::StandingLine {
                rank: 4,
                female: true,
                ..
            },
            (flag::HIDDEN, 0)
        )
    ));
    assert!(
        matches!(&trace[2], (ReputationDebt::List(ReputationListOp::Edit {listed,sort:true}), (flags,0)) if listed.is_empty() && *flags==flag::HIDDEN|flag::VISIBLE)
    );
    assert_eq!(trace[3].0, ReputationDebt::UpdateFaction);
    assert!(event(
        &mut store,
        SessionEvent::ReputationVisible { list_id: 3 },
        Some(player())
    )
    .is_empty());
}

#[test]
fn delta_latches_rank_war_and_notifications_once_for_the_message() {
    let mut store = seated(flag::VISIBLE | flag::AT_WAR, -5000); // total -1000, Unfriendly
    let debts = event(
        &mut store,
        SessionEvent::ReputationDelta {
            standings: vec![(3, 6000), (3, 7000)],
        },
        Some(player()),
    );
    assert_eq!(store.standing(3), 7000);
    assert_eq!(store.flags(3), flag::VISIBLE);
    assert_eq!(
        debts
            .iter()
            .filter(|d| matches!(d, ReputationDebt::StandingChange { .. }))
            .count(),
        1
    );
    assert_eq!(
        debts
            .iter()
            .filter(|d| matches!(d, ReputationDebt::StandingLine { .. }))
            .count(),
        1
    );
    assert_eq!(
        debts
            .iter()
            .filter(|d| **d == ReputationDebt::QuestLogRankMoved)
            .count(),
        1
    );
    assert_eq!(
        debts
            .iter()
            .filter(|d| **d == ReputationDebt::RefreshPlayerReaction)
            .count(),
        1
    );
    assert_eq!(
        debts
            .iter()
            .filter(|d| **d == ReputationDebt::UpdateFaction)
            .count(),
        2
    );
    assert!(matches!(
        &debts[0],
        ReputationDebt::StandingChange {
            old: -5000,
            standing: 6000,
            ..
        }
    ));
    assert!(debts.ends_with(&[
        ReputationDebt::QuestLogRankMoved,
        ReputationDebt::RefreshPlayerReaction,
        ReputationDebt::TutorialReputation,
        ReputationDebt::UpdateFaction
    ]));
    event(
        &mut store,
        SessionEvent::ReputationDelta {
            standings: vec![(3, -11000)],
        },
        Some(player()),
    );
    assert_eq!(store.flags(3), flag::VISIBLE | flag::AT_WAR);
}

#[test]
fn first_listing_reads_new_standing_with_old_flags_and_hidden_rows_still_move_rank() {
    let mut store = seated(0, 0);
    let view = store.clone();
    let mut trace = Vec::new();
    store.event(
        &SessionEvent::ReputationDelta {
            standings: vec![(3, 6000)],
        },
        Some(&catalog()),
        Some(player()),
        |debt| trace.push((debt, view.slot(3))),
    );
    assert!(matches!(
        &trace[0],
        (ReputationDebt::StandingChange { .. }, (0, 6000))
    ));
    assert!(
        matches!(&trace[1], (ReputationDebt::List(ReputationListOp::Edit {listed,sort:false}), (0,6000)) if listed==&[3])
    );
    assert!(matches!(
        &trace[2],
        (ReputationDebt::StandingLine { rank: 5, .. }, (0, 6000))
    ));
    assert_eq!(store.flags(3), flag::VISIBLE);
    store.set_flags(3, flag::HIDDEN);
    let debts = event(
        &mut store,
        SessionEvent::ReputationDelta {
            standings: vec![(3, -11000)],
        },
        Some(player()),
    );
    assert!(!debts.iter().any(|d| matches!(
        d,
        ReputationDebt::StandingLine { .. } | ReputationDebt::StandingChange { .. }
    )));
    assert!(debts.contains(&ReputationDebt::QuestLogRankMoved));
    assert_eq!(store.flags(3), flag::HIDDEN | flag::AT_WAR);
}

#[test]
fn invalid_entry_zero_never_promotes_a_later_change_line_and_empty_packets_still_signal() {
    let mut store = seated(flag::VISIBLE, 0);
    let debts = event(
        &mut store,
        SessionEvent::ReputationDelta {
            standings: vec![(u32::MAX, 10), (3, 6000)],
        },
        None,
    );
    assert!(!debts
        .iter()
        .any(|d| matches!(d, ReputationDebt::StandingChange { .. })));
    assert!(
        !debts.contains(&ReputationDebt::RefreshPlayerReaction),
        "no self facts means no rank rule"
    );
    let debts = event(
        &mut store,
        SessionEvent::ReputationDelta { standings: vec![] },
        None,
    );
    assert_eq!(
        debts,
        vec![
            ReputationDebt::QuestGiverReask,
            ReputationDebt::List(ReputationListOp::Edit {
                listed: vec![],
                sort: false
            }),
            ReputationDebt::UpdateFaction
        ]
    );
    store.set_flags(3, flag::VISIBLE | flag::INACTIVE | flag::HIDDEN);
    let debts = event(
        &mut store,
        SessionEvent::ReputationAtWar {
            list_id: 3,
            flags: 0xff,
        },
        None,
    );
    assert_eq!(
        store.flags(3),
        flag::VISIBLE | flag::INACTIVE | flag::HIDDEN | flag::AT_WAR
    );
    assert_eq!(
        debts,
        vec![
            ReputationDebt::List(ReputationListOp::Edit {
                listed: vec![],
                sort: false
            }),
            ReputationDebt::UpdateFaction
        ]
    );
    let debts = event(
        &mut store,
        SessionEvent::ReputationAtWar {
            list_id: u32::MAX,
            flags: 0,
        },
        None,
    );
    assert_eq!(debts.len(), 2, "invalid atwar still has the message signal");
}

#[test]
fn initialize_forced_and_teardown_keep_the_source_held_player_gates() {
    let mut store = Reputations::default();
    let debts = event(
        &mut store,
        SessionEvent::Reputations {
            standings: vec![(1, 17)],
        },
        None,
    );
    assert_eq!(debts, vec![ReputationDebt::UpdateFaction]);
    let debts = event(
        &mut store,
        SessionEvent::Reputations {
            standings: vec![(1, 18)],
        },
        Some(player()),
    );
    assert_eq!(
        debts,
        vec![
            ReputationDebt::List(ReputationListOp::Rebuild),
            ReputationDebt::UpdateFaction,
            ReputationDebt::UpdateFaction,
            ReputationDebt::UpdateFaction
        ]
    );
    assert_eq!(
        event(
            &mut store,
            SessionEvent::ForcedReactions {
                reactions: vec![(72, 2)]
            },
            Some(player())
        ),
        vec![ReputationDebt::RefreshPlayerReaction]
    );
    assert!(event(
        &mut store,
        SessionEvent::ForcedReactions { reactions: vec![] },
        None
    )
    .is_empty());
    let before = store.slot(0);
    assert!(!store.event(
        &SessionEvent::TransferPending {
            map_id: 1,
            transport_entry: None,
            from_map: None
        },
        None,
        None,
        |_| {}
    ));
    assert_eq!(store.slot(0), before);
    assert!(event(&mut store, SessionEvent::LoggedOut, None).is_empty());
    assert_eq!(store.slot(0), (0, 0));
}

#[test]
fn live_rows_gate_membership_but_standings_keep_wire_for_an_unlisted_faction() {
    let catalog = catalog();
    let mut store = seated(flag::VISIBLE | flag::HEADER, 6000);
    store.set_standing(4, 81);
    let book = live::book(Some(&catalog), &store, Some(player())).unwrap();
    assert_eq!(book.state.entries.len(), 1);
    let row = &book.state.entries[0];
    assert_eq!(
        (row.standing, row.standing_id, row.bar_min, row.bar_max),
        (10000, 6, 9000, 21000)
    );
    assert!(row.is_header && row.visible);
    assert_eq!(
        book.standings.get(&73),
        Some(&81),
        "no matching base still preserves wire standing"
    );
    let mut p = player();
    p.watched = Some(3);
    assert_eq!(
        live::faction(
            Some(&catalog),
            &store,
            Some(p),
            benilla_ui::script::FactionQuery::Watched
        )
        .unwrap()
        .entry
        .unwrap()
        .faction_id,
        72
    );
    assert!(live::book(Some(&catalog), &store, None).is_none());
    assert_eq!(live::faction_standing(&catalog, &store, 1, 1, 72), 10000);
}

#[test]
fn verbs_write_immediately_send_the_asked_war_and_refuse_in_combat_without_mutation() {
    let mut store = seated(flag::VISIBLE | flag::PEACE_FORCED, 0);
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut debts = Vec::new();
    assert!(store
        .apply_call(
            ReputationCall::AtWar {
                rep_list_id: 3,
                at_war: true
            },
            Some(player()),
            &tx,
            |d| debts.push(d)
        )
        .is_some());
    assert_eq!(store.flags(3), flag::VISIBLE | flag::PEACE_FORCED);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::SetFactionAtWar {
            rep_list_id: 3,
            at_war: true
        }
    ));
    let mut combat = player();
    combat.in_combat = true;
    assert!(store
        .apply_call(
            ReputationCall::AtWar {
                rep_list_id: 3,
                at_war: false
            },
            Some(combat),
            &tx,
            |d| debts.push(d)
        )
        .is_none());
    assert_eq!(debts, [ReputationDebt::NotInCombat]);
    assert!(rx.is_empty());
    store.apply_call(ReputationCall::Watch(-1), Some(player()), &tx, |_| {});
    store.apply_call(ReputationCall::Watch(0), None, &tx, |_| {});
    assert!(rx.is_empty());
    store.apply_call(ReputationCall::Watch(0), Some(player()), &tx, |_| {});
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::SetWatchedFaction { rep_list_id: 0 }
    ));
}

#[test]
fn the_real_lua_host_observes_war_on_the_calls_next_line_and_inactive_signals_inside_call() {
    struct Host {
        store: Reputations,
        catalog: FactionCatalog,
        tx: Sender<ClientCommand>,
    }
    impl CallHost for Host {
        fn apply(&mut self, _: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
            if let ScriptCall::Reputation(call) = call {
                self.store
                    .apply_call(call, Some(player()), &self.tx, |debt| {
                        panic!("unexpected debt: {debt:?}")
                    })
            } else {
                None
            }
        }
        fn read_live(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
            live::answer_live(ask, Some(&self.catalog), &self.store, Some(player()))
        }
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut host = Host {
        store: seated(flag::VISIBLE, 0),
        catalog: catalog(),
        tx,
    };
    let view = host.store.clone();
    let mut script = UiScript::new().unwrap();
    script.set_reputation(
        live::book(Some(&host.catalog), &host.store, Some(player()))
            .unwrap()
            .state,
    );
    let result: (bool, usize) = script
        .hosted(&mut host, |script| {
            script.eval(
                r#"
        local f=CreateFrame('Frame'); local n=0
        f:RegisterEvent('UPDATE_FACTION');f:SetScript('OnEvent',function() n=n+1 end)
        local row
        for i=1,GetNumFactions() do if GetFactionInfo(i)=='Stormwind' then row=i end end
        FactionToggleAtWar(row)
        local _,_,_,_,_,_,war=GetFactionInfo(row)
        SetFactionInactive(row)
        return war and true or false,n
    "#,
            )
        })
        .unwrap();
    assert_eq!(result, (true, 1));
    assert_eq!(view.flags(3), flag::VISIBLE | flag::AT_WAR | flag::INACTIVE);
    let commands: Vec<_> = rx.try_iter().collect();
    assert!(matches!(
        commands.as_slice(),
        [
            ClientCommand::SetFactionAtWar {
                rep_list_id: 3,
                at_war: true
            },
            ClientCommand::SetFactionInactive {
                rep_list_id: 3,
                inactive: true
            }
        ]
    ));
}
