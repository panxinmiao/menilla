//! Selected source behavior contracts, not an exhaustive state matrix.
use super::*;
const ME: u64 = 0x5E1F;
const THRALL: u64 = 0x7A;
fn member(name: &str, guid: u64) -> GroupMemberEntry {
    GroupMemberEntry {
        name: name.into(),
        guid,
        status: 1,
        flags: 0,
    }
}
fn count(signals: &[GroupSignal], signal: GroupSignal) -> usize {
    signals.iter().filter(|s| **s == signal).count()
}
fn sub(name: &str, guid: u64, subgroup: u8) -> GroupMemberEntry {
    GroupMemberEntry {
        flags: subgroup,
        ..member(name, guid)
    }
}
fn threshold(n: u8) -> UiError {
    UiError::args(
        "ERR_SET_LOOT_THRESHOLD_S",
        vec![FillArg::Global(format!("ITEM_QUALITY{n}_DESC"))],
    )
}
fn loot_list(g: &mut GroupState, loot: GroupLootInfo) -> (Vec<UiError>, Vec<GroupSignal>) {
    let cached = |guid: u64| (guid == THRALL).then(|| "Thrall".to_string());
    let lines = g
        .apply_list_awaiting(
            0,
            0,
            vec![member("Alice", 1), member("Thrall", THRALL)],
            1,
            Some(loot),
            Some(ME),
            &|_| Some(String::new()),
            &cached,
        )
        .lines;
    let signals = g.signals.take_events();
    (lines, signals)
}
fn tail(method: u8, master: u64, threshold: u8) -> GroupLootInfo {
    GroupLootInfo {
        method,
        master,
        threshold,
    }
}
#[test]
fn a_list_signals_in_its_handlers_order() {
    use GroupSignal::*;
    let mut g = GroupState::default();
    g.apply_list(1, 0, vec![sub("Alice", 1, 0)], ME, None, Some(ME));
    g.signals.take_events();
    let loot = GroupLootInfo {
        method: 2,
        master: 1,
        threshold: 3,
    };
    g.apply_list(0, 0, vec![sub("Alice", 1, 0)], 1, Some(loot), Some(ME));
    assert_eq!(
        g.signals.take(),
        [
            MembersChanged,
            LeaderChanged,
            Line(UiError::key("ERR_SET_LOOT_MASTER")),
            Line(UiError::s("ERR_NEW_LOOT_MASTER_S", "Alice")),
            Line(UiError::args(
                "ERR_SET_LOOT_THRESHOLD_S",
                vec![FillArg::Global("ITEM_QUALITY3_DESC".into())]
            )),
            LootMethodChanged,
            Line(UiError::key("ERR_RAID_YOU_LEFT")),
            RaidRosterUpdate,
            RaidTargetUpdate
        ]
    );
}
#[test]
fn the_raid_rows_stay_as_stored_until_the_rebuild_writes_them() {
    use GroupSignal::*;
    let mut g = GroupState::default();
    g.apply_list(
        1,
        0,
        vec![sub("Alice", 1, 0), sub("Bob", 2, 1)],
        ME,
        None,
        Some(ME),
    );
    let old_rows: Vec<u64> = g.raid_rows().collect();
    assert_eq!(old_rows, [1, 2, ME]);
    g.signal_cells = Some(Vec::new());
    // Bob leaves, Carol joins our subgroup, and Alice leads.
    let loot = GroupLootInfo {
        method: 3,
        master: 0,
        threshold: 2,
    };
    g.apply_list(
        1,
        0,
        vec![sub("Alice", 1, 0), sub("Carol", 3, 0)],
        1,
        Some(loot),
        Some(ME),
    );
    let seen = g.signal_cells.take().unwrap();
    let at = |signal: &GroupSignal| {
        let (_, cells) = seen
            .iter()
            .find(|(s, _)| s == signal)
            .unwrap_or_else(|| panic!("{signal:?} signalled"));
        let cells = cells.cells();
        if *signal == MembersChanged {
            assert_eq!(
                cells.leader_index, 1,
                "the index cell zeroed, read plus one"
            );
        }
        (
            cells.party_slots().map(|m| m.guid).collect::<Vec<_>>(),
            cells.leader,
            cells.loot_stored.method,
            cells.raid_rows().collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        at(&MembersChanged),
        (vec![1, 3], 0, 0, old_rows.clone()),
        "the new slots beside the emptier's zeroed leader and the old loot and rows"
    );
    assert_eq!(
        at(&LeaderChanged),
        (vec![1, 3], 1, 0, old_rows.clone()),
        "the leader stored, the rows still the old"
    );
    assert_eq!(
        at(&LootMethodChanged),
        (vec![1, 3], 1, 3, old_rows),
        "the loot cells stored, the rows still the old"
    );
    assert_eq!(
        at(&RaidRosterUpdate),
        (vec![1, 3], 1, 3, vec![1, 3, ME]),
        "the rebuild's own event reads its rows"
    );
    assert_eq!(
        g.raid.iter().map(|r| r.rank).collect::<Vec<_>>(),
        [2, 0, 0],
        "ranked against this list's leader"
    );
}
#[test]
fn the_signal_log_keeps_an_entry_for_two_ages() {
    use GroupSignal::*;
    let mut log = SignalLog::default();
    let view = || GroupView {
        cells: GroupState::default().cells().to_owned(),
        records: Default::default(),
    };
    log.push(MembersChanged, view());
    log.age();
    assert_eq!(log.since(0), [MembersChanged], "logged before this age");
    log.push(LeaderChanged, view());
    log.age();
    assert_eq!(log.since(0), [LeaderChanged], "the first is gone");
    assert_eq!(log.since(1), [LeaderChanged]);
    assert_eq!(log.since(2), []);
    log.clear();
    assert_eq!(log.end(), 2, "the numbering runs on");
    log.push(RaidTargetUpdate, view());
    assert_eq!(log.since(2), [RaidTargetUpdate]);
    assert_eq!(
        log.since(0),
        [RaidTargetUpdate],
        "an old cursor reads what is left"
    );
}
#[test]
fn a_raid_list_waits_on_its_rows_names() {
    use GroupSignal::*;
    let mut g = GroupState::default();
    // Alice shares our subgroup, so her seat waits too; Bob is in another.
    let raid = vec![sub("Alice", 1, 0), sub("Bob", 2, 1)];
    let list = |g: &mut GroupState, group_type: u8, missing: &[u64]| {
        let missing = missing.to_vec();
        g.apply_list_awaiting(
            group_type,
            0,
            raid.clone(),
            1,
            None,
            Some(ME),
            &|guid| (!missing.contains(&guid)).then(String::new),
            &|_| Some(String::new()),
        );
        g.signals.take_events()
    };
    let answer = |g: &mut GroupState, guid: u64| {
        let _ = g.apply_player_name(guid, None);
        g.signals.take_events()
    };

    assert_eq!(
        list(&mut g, 1, &[1, 2]),
        [MembersChanged, LeaderChanged],
        "two names pending"
    );
    assert_eq!(g.members.len(), 2, "the roster is rebuilt regardless");
    assert_eq!(answer(&mut g, 2), [], "one left");
    assert_eq!(
        answer(&mut g, 1),
        [MembersChanged, RaidRosterUpdate, MembersChanged],
        "the last: Alice's seat's, then the roster and the members"
    );
    assert_eq!(answer(&mut g, 1), [], "nothing left waiting");

    let pending = [MembersChanged, LeaderChanged];
    assert_eq!(list(&mut g, 1, &[2]), pending, "Bob pending");
    assert_eq!(
        list(&mut g, 1, &[]),
        [MembersChanged, LeaderChanged, RaidRosterUpdate],
        "every name held"
    );
    assert_eq!(answer(&mut g, 2), [], "the rebuild cancelled his");

    assert_eq!(list(&mut g, 1, &[2]), pending, "Bob pending again");
    assert_eq!(
        list(&mut g, 0, &[2]),
        [
            MembersChanged,
            LeaderChanged,
            RaidRosterUpdate,
            RaidTargetUpdate
        ],
        "the drop signals its own"
    );
    assert_eq!(
        answer(&mut g, 2),
        [RaidRosterUpdate, MembersChanged],
        "and keeps his lookup"
    );
}
#[test]
fn a_party_seat_waits_on_its_name_once_per_list() {
    use GroupSignal::*;
    let mut g = GroupState::default();
    let party = vec![member("Alice", 1), sub("Bob", 2, 1)];
    let list = |g: &mut GroupState| {
        g.apply_list_awaiting(0, 0, party.clone(), 1, None, Some(ME), &|_| None, &|_| {
            Some(String::new())
        });
    };
    list(&mut g);
    list(&mut g);
    g.signals.take_events();
    let _ = g.apply_player_name(2, None);
    assert_eq!(g.signals.take_events(), [], "Bob holds no seat of ours");
    let _ = g.apply_player_name(1, None);
    assert_eq!(
        g.signals.take_events(),
        [MembersChanged, MembersChanged],
        "one per list"
    );
    let _ = g.apply_player_name(1, None);
    assert_eq!(g.signals.take_events(), []);

    list(&mut g);
    g.apply_list(0, 0, Vec::new(), 0, None, Some(ME));
    g.signals.take_events();
    let _ = g.apply_player_name(1, None);
    assert_eq!(
        g.signals.take_events(),
        [MembersChanged],
        "the group's end leaves the lookup"
    );
}
#[test]
fn a_name_answer_runs_every_wait_in_the_order_it_was_added() {
    use GroupSignal::*;
    let mut g = GroupState::default();
    let list = |g: &mut GroupState, group_type: u8| {
        g.apply_list_awaiting(
            group_type,
            0,
            vec![member("Alice", 1)],
            1,
            None,
            Some(ME),
            &|guid| (guid != 1).then(String::new),
            &|_| Some(String::new()),
        );
    };
    list(&mut g, 1);
    list(&mut g, 0);
    g.signals.take_events();
    let _ = g.apply_player_name(1, None);
    assert_eq!(
        g.signals.take_events(),
        [
            MembersChanged,
            RaidRosterUpdate,
            MembersChanged,
            MembersChanged
        ],
        "the raid list's seat, its row, then the party list's seat"
    );
}
#[test]
fn an_ending_empties_the_slots_and_the_leader_at_once() {
    type Ending = fn(&mut GroupState) -> Vec<UiError>;
    let endings: [Ending; 3] = [
        |g| {
            g.apply_command_result(party_operation::LEAVE, "Us", party_result::OK)
                .into_iter()
                .collect()
        },
        |g| g.apply_uninvited(),
        |g| g.apply_destroyed(),
    ];
    for (i, end) in endings.into_iter().enumerate() {
        let mut g = GroupState::default();
        g.apply_list(
            1,
            0,
            vec![sub("Alice", 1, 0), sub("Bob", 2, 1)],
            1,
            None,
            Some(ME),
        );
        g.signals.take_events();
        end(&mut g);
        assert_eq!(g.party_slots().count(), 0, "ending {i}: the slots");
        assert_eq!(g.leader, 0, "ending {i}: the leader cell");
        assert_eq!(
            g.signals.take_events(),
            [GroupSignal::MembersChanged],
            "ending {i}: signalled, and the leader store finds the 0 already there"
        );
        assert_eq!(
            g.raid_rows().count(),
            3,
            "ending {i}: the raid roster stays"
        );
        assert_eq!(
            g.raid.iter().map(|r| r.rank).collect::<Vec<_>>(),
            [2, 0, 0],
            "and ranks as it was rebuilt"
        );
        assert_eq!(
            g.apply_list(0, 0, Vec::new(), 0, None, Some(ME)).lines,
            vec![UiError::key("ERR_RAID_YOU_LEFT")],
            "ending {i}: the all-zero list drops the raid"
        );
        assert_eq!(
            count(&g.signals.take_events(), GroupSignal::LeaderChanged),
            0,
            "ending {i}: and leads nobody new"
        );
    }

    // A disband after a kick finds no slot held and prints nothing (`0x5e6887`); so does one in
    // a raid whose subgroup holds only us.
    let mut g = GroupState::default();
    g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, Some(ME));
    g.apply_uninvited();
    assert!(g.apply_destroyed().is_empty(), "after a kick");
    let mut g = GroupState::default();
    g.apply_list(1, 0, vec![sub("Bob", 2, 1)], 2, None, Some(ME));
    assert!(g.in_group);
    assert!(g.apply_destroyed().is_empty(), "alone in our subgroup");
}
#[test]
fn a_raid_of_one_holds_no_roster() {
    let mut g = GroupState::default();
    let alone = |g: &mut GroupState| g.apply_list(1, 0, Vec::new(), ME, None, Some(ME));
    assert_eq!(
        alone(&mut g).lines,
        vec![UiError::key("ERR_RAID_YOU_JOINED")]
    );
    assert!(!g.raid_held());
    assert_eq!(g.raid_rows().count(), 0, "not even our own row");
    assert_eq!(
        alone(&mut g).lines,
        vec![UiError::key("ERR_RAID_YOU_JOINED")],
        "no roster held, so joined again"
    );
    g.signals.take_events();
    assert_eq!(
        g.apply_list(0, 0, Vec::new(), ME, None, Some(ME)).lines,
        Vec::new(),
        "no raid to leave"
    );
    assert_eq!(
        count(&g.signals.take_events(), GroupSignal::RaidRosterUpdate),
        0,
        "and none to drop"
    );

    g.apply_list(1, 0, vec![sub("Alice", 1, 2)], ME, None, Some(ME));
    assert!(g.raid_held());
    assert_eq!(g.raid_rows().collect::<Vec<_>>(), vec![1, ME]);
    assert_eq!(
        g.apply_list(0, 0, vec![sub("Alice", 1, 2)], ME, None, Some(ME))
            .lines,
        vec![UiError::key("ERR_RAID_YOU_LEFT")],
        "a roster held is dropped"
    );
    assert_eq!(g.raid_rows().count(), 0);
}
#[test]
fn party_slots_filter_to_own_subgroup() {
    let mut g = GroupState::default();
    let mut m2 = member("Bob", 2);
    m2.flags = 0x01; // subgroup 1
    let mut m3 = member("Carol", 3);
    m3.flags = 0x80; // subgroup 0, assistant: the filter ignores 0x80
    g.apply_list(1, 0x00, vec![member("Alice", 1), m2, m3], 1, None, None);
    let slots: Vec<&str> = g.party_slots().map(|m| m.name.as_str()).collect();
    assert_eq!(slots, vec!["Alice", "Carol"]);
}
#[test]
fn stats_merge_and_retention() {
    let mut g = GroupState::default();
    g.apply_list(0, 0, vec![member("Alice", 1)], 1, None, None);
    g.apply_stats(
        1,
        false,
        PartyMemberStatsInfo {
            cur_hp: Some(50),
            max_hp: Some(100),
            ..Default::default()
        },
    );
    g.apply_stats(
        1,
        false,
        PartyMemberStatsInfo {
            cur_hp: Some(60),
            ..Default::default()
        },
    );
    let s = g.stats.get(&1).unwrap();
    assert_eq!(s.cur_hp, Some(60));
    assert_eq!(s.max_hp, Some(100), "delta merge keeps unmentioned fields");

    g.apply_stats(
        1,
        true,
        PartyMemberStatsInfo {
            cur_hp: Some(70),
            ..Default::default()
        },
    );
    let s = g.stats.get(&1).unwrap();
    assert_eq!(s.cur_hp, Some(70));
    assert_eq!(s.max_hp, None, "FULL replaces the snapshot outright");

    g.apply_list(0, 0, Vec::new(), 0, None, None);
    assert!(g.stats.is_empty());
}
#[test]
fn the_stored_cells_outlive_the_group_and_the_session() {
    let mut g = GroupState::default();
    loot_list(&mut g, tail(2, THRALL, 3));
    g.apply_list(0, 0, Vec::new(), 0, None, Some(ME));
    assert!(!g.in_group);
    let (lines, _) = loot_list(&mut g, tail(2, THRALL, 3));
    assert_eq!(lines, [], "the same settings after the group ended");

    g.clear_session();
    let (lines, _) = loot_list(&mut g, tail(2, THRALL, 3));
    assert_eq!(lines, [], "and after the session ended");
    let (lines, _) = loot_list(&mut g, tail(1, THRALL, 3));
    assert_eq!(lines, [UiError::key("ERR_SET_LOOT_ROUNDROBIN")]);
}
