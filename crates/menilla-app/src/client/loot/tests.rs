//! Source cell/callback contracts; installed stock-UI composition is root-owned.
use super::*;
use benilla_protocol::messages::{loot_type, slot_type};
fn item(slot: u8, id: u32) -> LootItem {
    LootItem {
        slot,
        item_id: id,
        count: 1,
        display_info_id: 5,
        random_property_id: 0,
        slot_type: slot_type::ALLOW_LOOT,
    }
}
#[test]
fn fixed_coin_layout_keeps_gaps_and_close_keeps_rows_but_getter_count_zero() {
    let mut l = LootState::default();
    l.open(
        7,
        loot_type::CORPSE,
        123,
        vec![item(9, 2589), item(3, 2592)],
    );
    l.signals_fired();
    assert!(matches!(l.window.action_at(1), Some(LootAction::Money)));
    assert!(matches!(
        l.window.action_at(2),
        Some(LootAction::Item { wire_slot: 9, .. })
    ));
    assert!(l.clear_money());
    assert!(l.window.coin_slot);
    assert!(l.window.action_at(1).is_none());
    assert_eq!(l.window.count(), 3);
    assert!(l.remove_slot(9));
    assert_eq!(l.window.count(), 3);
    assert!(l.window.action_at(2).is_none());
    assert_eq!(l.window.row_of(3), Some(3));
    l.clear();
    assert_eq!(l.window.count(), 0);
    assert!(
        matches!(
            l.window.action_at(3),
            Some(LootAction::Item { wire_slot: 3, .. })
        ),
        "the dispatcher does not ask for a source"
    );
}
#[test]
fn a_negative_money_cell_keeps_the_row_but_has_no_coins_to_take() {
    let mut loot = LootState::default();
    loot.open(7, loot_type::CORPSE, u32::MAX, vec![item(0, 2589)]);
    assert!(loot.window.coin_slot);
    assert!(loot.window.action_at(1).is_none());
    assert!(matches!(
        loot.window.action_at(2),
        Some(LootAction::Item { .. })
    ));
}
#[test]
fn copier_waits_for_real_template_answers_and_cleared_row_releases_source_deviation() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut items = Items::default();
    let mut l = LootState::default();
    l.open(7, 1, 0, vec![item(9, 2589), item(3, 2592)]);
    l.ask_rows(&items, &tx);
    assert!(l.copier_waits());
    assert_eq!(
        rx.try_iter()
            .filter(|c| matches!(c, ClientCommand::ItemQuery { .. }))
            .count(),
        2
    );
    assert!(l.remove_slot(9));
    items.event(&SessionEvent::ItemTemplate {
        entry: 2592,
        info: None,
    });
    l.row_answered(&items);
    assert!(!l.copier_waits());
    assert!(l.steps.iter().any(|(_, s)| matches!(s, Step::CopierEnd(_))));
    let count = l.steps.len();
    l.row_answered(&items);
    assert_eq!(l.steps.len(), count, "the callback ends the copier once");
}
#[test]
fn stale_response_releases_packet_guid_and_drops_whatever_latch_was_held() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut latch = LootLatch(Some(4));
    let mut l = LootState::default();
    assert!(!admit_response(8, 1, &mut latch, &mut l, &tx));
    assert_eq!(latch.0, None);
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::LootRelease { guid: 8 })
    ));
    assert!(!admit_response(8, 1, &mut latch, &mut l, &tx));
    assert!(admit_response(8, 3, &mut latch, &mut l, &tx));
}
#[test]
fn close_item_source_orders_two_unlocks_around_release_and_keeps_bind_stash() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let source = 0x4000_0000_0000_0007;
    let mut l = LootState::default();
    let mut latch = LootLatch(Some(source));
    l.open(source, 1, 0, vec![item(2, 1)]);
    l.signals_fired();
    l.pending_bind_confirm = Some(1);
    assert_eq!(
        close_interaction(&mut l, &mut latch, Some(&tx), None),
        Some(source)
    );
    assert!(rx.is_empty());
    assert_eq!(latch.0, None);
    assert_eq!(l.source(), None);
    assert_eq!(l.pending_bind_confirm, Some(1));
    assert!(matches!(l.pop(Until::all()).unwrap().1,Step::Unlock(g,true,_)if g==source));
    assert!(matches!(l.pop(Until::all()).unwrap().1,Step::Release(g)if g==source));
    assert!(matches!(l.pop(Until::all()).unwrap().1,Step::Unlock(g,true,_)if g==source));
    assert!(matches!(l.pop(Until::all()).unwrap().1, Step::Closed(_)));
}
#[test]
fn movement_keeps_item_or_nonempty_disenchant_but_full_close_owes_sweep() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut l = LootState::default();
    let mut latch = LootLatch(Some(7));
    l.open(7, 4, 0, vec![item(0, 1)]);
    l.signals_fired();
    assert!(move_start_keeps(&l, 7));
    end_loot_window(&mut l, &mut latch, &tx, None);
    assert_eq!(l.source(), Some(7));
    assert_eq!(latch.0, Some(7));
    assert!(l.sweep_owed);
    assert!(rx.is_empty());
    assert!(matches!(l.pop(Until::all()).unwrap().1, Step::Sweep));
    l.window.loot_type = 1;
    assert!(move_start_keeps(&l, 0x4000_0000_0000_0007));
    assert!(!move_start_keeps(&l, 7));
}
#[test]
fn master_candidates_and_negative_money_refusal_arms_keep_source_cells() {
    let mut l = LootState::default();
    l.set_master_candidates(&[3, 9], &GroupState::default());
    l.open(7, 1, 0, vec![]);
    l.clear();
    assert_eq!(l.master_candidate(0), Some(3));
    assert_eq!(l.master_candidate(1), Some(9));
    assert_eq!(l.master_candidate(40), None);
    assert!(!loot_refusal(10).releases);
    assert!(!loot_refusal(12).releases);
    assert!(loot_refusal(255).releases);
    let vm = UiScript::new().unwrap();
    vm.run("GOLD='Gold';SILVER='Silver';COPPER='Copper';LOOT_MONEY_SPLIT='share %s'")
        .unwrap();
    assert_eq!(
        calls::share_line(&vm, u32::MAX),
        Some("share -1 Copper".into())
    );
}
