use super::*;
use benilla_formats::SpellDisplay;
use benilla_protocol::{
    messages::{ActionButton, ACTION_KIND_ITEM, ACTION_KIND_MACRO, ACTION_KIND_SPELL},
    ObjectFields, SessionEvent,
};
use benilla_ui::script::{ActionBarCall, MacroBinding, ScriptValue};
use menilla_session::ClientCommand;

fn tables() -> Spells {
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(HashMap::from([
        (
            1,
            SpellDisplay {
                name: "Opening".into(),
                effects: [0x21, 0, 0],
                ..Default::default()
            },
        ),
        (
            2,
            SpellDisplay {
                name: "Strike".into(),
                rank: Some("Rank 2".into()),
                attributes_ex4: 0x200,
                ..Default::default()
            },
        ),
    ]));
    spells
}
fn player() -> ObjectFields {
    ObjectFields::from_pairs(&[(2, 0x19), (22, 100), (36, 0x0101), (46, 8)])
}
fn events(out: &[ActionDebt]) -> Vec<&'static str> {
    out.iter()
        .filter_map(|d| match d {
            ActionDebt::Signal { event, .. } => Some(*event),
            _ => None,
        })
        .collect()
}

#[test]
fn server_book_preserves_wire_list_duplicates_and_staged_bar_waits_for_arrival() {
    let mut actions = Actions::default();
    let spells = tables();
    let (tx, rx) = crossbeam_channel::unbounded();
    net::event(
        &mut actions,
        &SessionEvent::SpellBook {
            spell_ids: vec![1, 1, 2],
            cooldowns: vec![],
        },
        Some(&spells),
        None,
        None,
        None,
        &mut |_| None,
        &tx,
    )
    .unwrap();
    assert_eq!(actions.book.spells, BTreeSet::from([1, 2]));
    assert_eq!(actions.book.profession_order, [1, 1, 2]);
    assert_eq!(actions.book.craft_order, [1, 2]);
    assert_eq!(actions.book.openers, [1, 1]);
    net::event(
        &mut actions,
        &SessionEvent::ActionButtons {
            buttons: vec![
                ActionButton {
                    slot: 0,
                    action: 1,
                    kind: ACTION_KIND_SPELL,
                },
                ActionButton {
                    slot: 1,
                    action: 999,
                    kind: ACTION_KIND_SPELL,
                },
                ActionButton {
                    slot: 2,
                    action: 17,
                    kind: ACTION_KIND_MACRO,
                },
            ],
        },
        Some(&spells),
        None,
        None,
        None,
        &mut |_| None,
        &tx,
    )
    .unwrap();
    assert!(actions.slots.buttons.is_empty());
    assert!(actions.slots.staged_unloaded());
    let replay = net::arrival_begin(&mut actions);
    assert_eq!(replay, [1, 1, 2]);
    for id in replay {
        net::arrival_learn(&mut actions, id, Some(&spells));
    }
    let out = net::arrival_finish(&mut actions, Some(&spells));
    let loaded: Vec<_> = out
        .iter()
        .filter_map(|d| match d {
            ActionDebt::Slot { action, .. } => Some(*action),
            _ => None,
        })
        .collect();
    assert_eq!(loaded, [1, 3]);
    assert!(actions.slots.loaded());
    assert!(!actions.slots.buttons.contains_key(&1));
    assert!(
        rx.is_empty(),
        "arrival's load mirrors without sending slot writes"
    );
}

#[test]
fn supersede_clears_then_sets_spell_words_and_rebinds_macro_before_later_unlearn_clear() {
    let mut actions = Actions::default();
    let spells = tables();
    let p = player();
    let (tx, rx) = crossbeam_channel::unbounded();
    actions.book.spells.insert(1);
    actions.slots.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: 1,
            kind: ACTION_KIND_SPELL,
        },
    );
    actions.slots.buttons.insert(
        1,
        ActionButton {
            slot: 1,
            action: 17,
            kind: ACTION_KIND_MACRO,
        },
    );
    let macros = HashMap::from([(
        17,
        MacroBinding {
            spell: 1,
            pet_book: false,
        },
    )]);
    let out = net::event(
        &mut actions,
        &SessionEvent::SpellSuperceded {
            old_spell_id: 1,
            new_spell_id: 2,
        },
        Some(&spells),
        None,
        Some(&p),
        Some(&macros),
        &mut |_| None,
        &tx,
    )
    .unwrap();
    let wire: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetActionButton { button, packed } => Some((button, packed)),
            _ => None,
        })
        .collect();
    assert_eq!(wire, [(0, 0), (0, 2)]);
    assert_eq!(actions.slots.button(1).unwrap().action, 2);
    assert_eq!(
        actions.slots.button(2).unwrap().action,
        17,
        "macro's slot word stays its macro id"
    );
    assert!(out
        .iter()
        .any(|d| matches!(d, ActionDebt::MacroSpell { id: 17, spell: 2 })));
    assert_eq!(actions.book.spells, BTreeSet::from([2]));
    let slot_events: Vec<_> = out
        .iter()
        .filter_map(|d| match d {
            ActionDebt::Signal {
                event: "ACTIONBAR_SLOT_CHANGED",
                args,
            } => Some(args.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        slot_events,
        [vec![ScriptValue::Int(1)], vec![ScriptValue::Int(1)]]
    );
}

#[test]
fn unlearn_clears_resolved_spell_item_and_macro_in_wire_slot_order() {
    let mut actions = Actions::default();
    let spells = tables();
    let p = player();
    let (tx, rx) = crossbeam_channel::unbounded();
    actions.book.spells.insert(1);
    for (slot, action, kind) in [
        (3, 1, ACTION_KIND_SPELL),
        (2, 17, ACTION_KIND_MACRO),
        (1, 90, ACTION_KIND_ITEM),
    ] {
        actions
            .slots
            .buttons
            .insert(slot, ActionButton { slot, action, kind });
    }
    let macros = HashMap::from([(
        17,
        MacroBinding {
            spell: 1,
            pet_book: true,
        },
    )]);
    let out = net::event(
        &mut actions,
        &SessionEvent::SpellRemoved { spell_id: 1 },
        Some(&spells),
        None,
        Some(&p),
        Some(&macros),
        &mut |entry| (entry == 90).then_some(1),
        &tx,
    )
    .unwrap();
    let wire: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetActionButton { button, packed } => Some((button, packed)),
            _ => None,
        })
        .collect();
    assert_eq!(wire, [(1, 0), (2, 0), (3, 0)]);
    assert!(actions.slots.buttons.is_empty());
    assert_eq!(
        events(&out)
            .iter()
            .filter(|&&e| e == "ACTIONBAR_SLOT_CHANGED")
            .count(),
        3
    );
}

#[test]
fn usable_cache_is_written_at_refresh_and_reactive_event_follows_bar_change() {
    let mut actions = Actions::default();
    let spells = tables();
    actions.slots.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: 2,
            kind: ACTION_KIND_SPELL,
        },
    );
    actions.reactive.learned(2, &spells.catalog);
    assert_eq!(
        actions.usable.get(&1),
        None,
        "the getter cache starts clear"
    );
    let out = actions.refresh_usable(None, false, |_, _| (true, false), true);
    assert_eq!(
        events(&out),
        [
            "ACTIONBAR_UPDATE_USABLE",
            "COMBAT_TEXT_UPDATE",
            "SPELL_UPDATE_USABLE"
        ]
    );
    assert_eq!(actions.usable.get(&1), Some(&(true, false)));
    assert_eq!(
        events(&actions.refresh_usable(None, false, |_, _| (true, false), true)),
        ["SPELL_UPDATE_USABLE"]
    );
    actions.slot_written(1, None, false, |_, _| (false, true));
    assert_eq!(actions.usable.get(&1), Some(&(false, true)));
    let out = actions.refresh_usable(None, false, |_, _| (false, false), false);
    assert_eq!(events(&out), ["ACTIONBAR_UPDATE_USABLE"]);
    assert!(actions.usable.is_empty());
}

#[test]
fn same_slot_write_sends_each_call_and_use_routes_the_current_word() {
    let mut slots = ActionSlots::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    for _ in 0..2 {
        assert!(slots
            .apply(ActionBarCall::Set { id: 1, packed: 2 }, &tx)
            .is_empty());
    }
    assert_eq!(rx.try_iter().count(), 2);
    let press = benilla_ui::script::ActionUse {
        action: 1,
        on_self: true,
        item_locks: vec![],
        may_cast: false,
    };
    assert_eq!(
        use_action(&slots, &press),
        UseRoute::Spell {
            spell: 2,
            on_self: true,
            may_cast: false,
            action_bar: true
        }
    );
    slots.apply(ActionBarCall::Set { id: 1, packed: 0 }, &tx);
    assert_eq!(use_action(&slots, &press), UseRoute::Empty);
}

#[test]
fn connected_resets_bar_tables_and_feed_pet_without_resetting_arrival_book_lists() {
    let mut actions = Actions::default();
    actions.book.spells.insert(2);
    actions.book.initial = vec![2, 2];
    actions.book.profession_order = vec![2, 2];
    actions.learned.skinning = Some(9);
    actions.learned.skin_player_corpse = Some(10);
    actions.learned.feed_pet = Some(11);
    let button = ActionButton {
        slot: 0,
        kind: ACTION_KIND_SPELL,
        action: 2,
    };
    actions.slots.buttons.insert(0, button);
    actions.slots.stage([button]);
    actions.usable.insert(1, (true, false));
    actions.counts.insert(1, 12);
    actions.reactive.learned(2, &tables().catalog);
    actions.game_entry();
    assert!(actions.slots.buttons.is_empty());
    assert!(!actions.slots.staged_unloaded());
    assert_eq!(actions.slots.staged.get(&0).map(|b| b.action), Some(2));
    assert!(actions.usable.is_empty());
    assert!(actions.counts.is_empty());
    assert_eq!(actions.reactive.ids().count(), 0);
    assert_eq!(actions.book.spells, BTreeSet::from([2]));
    assert_eq!(actions.book.initial, [2, 2]);
    assert_eq!(actions.book.profession_order, [2, 2]);
    assert_eq!(actions.learned.skinning, Some(9));
    assert_eq!(actions.learned.skin_player_corpse, Some(10));
    assert_eq!(actions.learned.feed_pet, None);
}

#[test]
fn actual_item_pairs_join_the_same_cache_before_reactive_and_spell_signals() {
    let mut actions = Actions::default();
    actions.slots.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: 40,
            kind: ACTION_KIND_ITEM,
        },
    );
    actions.reactive.learned(2, &tables().catalog);
    let mut item_reads = Vec::new();
    let out = actions.refresh_usable_with_items(
        None,
        false,
        |_, _| (true, false),
        |action, entry| {
            item_reads.push((action, entry));
            (false, true)
        },
        true,
    );
    assert_eq!(item_reads, [(1, 40)]);
    assert_eq!(actions.usable.get(&1), Some(&(false, true)));
    assert_eq!(
        events(&out),
        [
            "ACTIONBAR_UPDATE_USABLE",
            "COMBAT_TEXT_UPDATE",
            "SPELL_UPDATE_USABLE"
        ]
    );
    let out = actions.refresh_usable_with_items(
        None,
        false,
        |_, _| (true, false),
        |_, _| (false, true),
        false,
    );
    assert!(
        out.is_empty(),
        "cache-only refresh neither repeats an unchanged bar nor fires spell events"
    );
    let out = actions.refresh_usable_with_items(
        None,
        false,
        |_, _| (true, false),
        |_, _| (false, false),
        false,
    );
    assert_eq!(events(&out), ["ACTIONBAR_UPDATE_USABLE"]);
    assert!(actions.usable.is_empty());
}

#[test]
fn arrival_book_place_precedes_slot_load_and_form_edits_wait_for_tail() {
    let mut actions = Actions::default();
    actions.book.spells.insert(2);
    actions.book.forms = vec![2];
    actions.book.form_edits = Some(vec![forms::FormEdit::Unlearned { spell_id: 2 }]);
    actions.slots.stage([ActionButton {
        slot: 0,
        action: 2,
        kind: ACTION_KIND_SPELL,
    }]);
    assert_eq!(events(&net::arrival_book_ready()), ["SPELLS_CHANGED"]);
    assert!(
        actions.slots.buttons.is_empty(),
        "book and macro listeners still see the previous action table"
    );
    let out = net::arrival_slots(&mut actions);
    assert_eq!(actions.slots.button(1).map(|b| b.action), Some(2));
    assert_eq!(events(&out), ["ACTIONBAR_SLOT_CHANGED"]);
    assert_eq!(
        actions.book.forms,
        [2],
        "later packet form edits are not applied by the quiet slot pass"
    );
    net::arrival_form_edits(&mut actions, Some(&tables()), true);
    assert!(actions.book.forms.is_empty());
    assert!(
        actions.book.form_edits.is_some(),
        "a following pending arrival retains the edits"
    );
    net::arrival_form_edits(&mut actions, Some(&tables()), false);
    assert!(actions.book.form_edits.is_none());
}
