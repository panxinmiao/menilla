//! Behavioral source cache, strategy and lock checks; no fixture renderer or server.
use super::*;
use benilla_formats::{LockSlot, SpellDisplay, LOCK_KEY_ITEM, LOCK_KEY_SKILL};
use lock::{GoFacts, LockOutcome};
#[test]
fn creates_ask_once_by_descriptor_entry_and_refusal_reopens_the_next_spawn() {
    let cache = GameObjectTemplates::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let f = test_fields(7);
    cache.request_at_create(0xf110000000000002, &f, &tx);
    cache.request_at_create(99, &f, &tx);
    let sent: Vec<_> = rx.try_iter().collect();
    assert!(matches!(
        sent.as_slice(),
        [ClientCommand::GameObjectQuery {
            entry: 7,
            guid: 0xf110000000000002
        }]
    ));
    let mut cache = cache;
    cache.refuse(7);
    assert!(cache.is_unknown(7));
    cache.request_at_create(100, &f, &tx);
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::GameObjectQuery {
            entry: 7,
            guid: 100
        }
    ));
    cache.insert(7, 3, "Chest".into(), &[0; 24]);
    cache.request_at_create(101, &f, &tx);
    assert!(rx.try_recv().is_err());
}
#[test]
fn semantics_follow_descriptor_type_not_the_reply_type() {
    let mut c = GameObjectTemplates::default();
    let data = std::array::from_fn(|i| 100 + i as i32);
    c.insert(7, 0, "Door".into(), &data);
    let t = c.of(&test_typed_fields(7, 0)).unwrap();
    assert_eq!(t.lock_id, 101);
    assert_eq!(t.column(&test_typed_fields(7, 0), GoColumn::AutoClose), 102);
    assert_eq!(
        t.column(&test_typed_fields(7, 3), GoColumn::NotInCombat),
        112
    );
    assert_eq!(
        t.column(&test_typed_fields(7, 3), GoColumn::NoDamageImmune),
        0
    );
}
#[test]
fn tooltip_eligibility_is_distinct_from_highlight_and_quest_activation_is_received() {
    let o = strategy::GoOverrides::default();
    assert!(strategy::mouseover_eligible(8, 0, 0, None, None, o));
    let anvil = ObjectFields::from_pairs(&[(21, 8)]);
    assert!(!strategy::go_highlightable(&anvil, None, o));
    assert!(!strategy::mouseover_eligible(11, 0, 0, None, None, o));
    assert!(!strategy::mouseover_eligible(5, 0, 0, Some(false), None, o));
    // Field indices come from the protocol constants, not from an invented visual state.
    const FIELD_GAMEOBJECT_FLAGS: u16 = 9;
    const FIELD_GAMEOBJECT_DYN_FLAGS: u16 = 19;
    let chest = |flags, dynflags| {
        ObjectFields::from_pairs(&[
            (21, 3),
            (FIELD_GAMEOBJECT_FLAGS, flags),
            (FIELD_GAMEOBJECT_DYN_FLAGS, dynflags),
        ])
    };
    assert!(!strategy::go_highlightable(&chest(4, 0), None, o));
    assert!(strategy::go_highlightable(&chest(4, 1), None, o));
    assert!(!strategy::go_highlightable(&chest(1, 1), None, o));
    let trap = ObjectFields::from_pairs(&[(21, 6)]);
    assert!(strategy::go_highlightable(&trap, Some(1), o));
    assert!(!strategy::go_highlightable(&trap, Some(3), o));
}
#[test]
fn key_gate_uses_real_keyring_item_and_a_gated_slot_remains_a_real_lock() {
    let mut objects = ObjectWorld::default();
    objects
        .apply(&SessionEvent::ItemCreate {
            guid: 123,
            container: false,
            fields: ObjectFields::from_pairs(&[(2, 3), (3, 700), (14, 1)])
                .into_created(ObjectType::Item),
        })
        .unwrap();
    let me = ObjectFields::from_pairs(&[(2, 0x19), (648, 123)]);
    let go = GoFacts {
        state: benilla_formats::GO_STATE_READY,
        flag_locked: true,
        level: 20,
    };
    let mut matched = None;
    let slot = LockSlot {
        key_type: LOCK_KEY_ITEM,
        index: 700,
        skill: 0,
        action: 1,
    };
    assert_eq!(
        lock::resolve_lock(
            &[slot],
            &[],
            None,
            None,
            Some(&me),
            &objects,
            go,
            &mut matched
        ),
        LockOutcome::OpenByKey(700)
    );
    let gated = LockSlot { action: 0, ..slot };
    assert_eq!(
        lock::resolve_lock(
            &[gated],
            &[],
            None,
            None,
            Some(&me),
            &objects,
            go,
            &mut matched
        ),
        LockOutcome::Unmet
    );
    assert_eq!(
        lock::resolve_lock(
            &[LockSlot::default()],
            &[],
            None,
            None,
            None,
            &objects,
            go,
            &mut matched
        ),
        LockOutcome::Unlocked
    );
    assert_eq!(lock::required_skill(&slot, 20), 100);
}
#[test]
fn targeting_checks_lock_type_and_action_without_testing_opener_skill() {
    let spell = SpellDisplay {
        effects: [0x21, 0, 0],
        effect_misc_value: [1, 0, 0],
        ..Default::default()
    };
    let slot = LockSlot {
        key_type: LOCK_KEY_SKILL,
        index: 1,
        skill: 9999,
        action: 1,
    };
    let go = GoFacts {
        state: 1,
        flag_locked: true,
        level: 1,
    };
    assert!(lock::spell_opens_lock(&[slot], &spell, go, None));
    assert!(!lock::spell_opens_lock(
        &[LockSlot { action: 0, ..slot }],
        &spell,
        go,
        None
    ));
    assert!(!lock::spell_opens_lock(&[], &spell, go, None));
    assert!(strategy::go_in_reach(f32::NAN, 3, None));
    assert!(!strategy::go_in_reach(9., 7, None));
    assert!(!strategy::go_in_reach(f32::NAN, 7, None));
}
#[test]
fn npc_ladder_uses_accepted_status_priority_and_vendor_cursor_fork() {
    use npc::{ServiceAction as B, ServiceArm as A};
    assert_eq!(npc::service_arm(7, None), Some(A::Gossip));
    assert_eq!(npc::service_arm(6, None), Some(A::Vendor));
    assert_eq!(npc::service_arm(6, Some(1)), Some(A::Vendor));
    assert_eq!(npc::service_arm(6, Some(2)), Some(A::Questgiver));
    assert_eq!(npc::service_arm(0x4000, None), None);
    assert!(matches!(
        npc::service_action(A::Vendor, 9, false, None),
        B::Send(ClientCommand::ListInventory { guid: 9 })
    ));
    assert!(matches!(
        npc::service_action(A::Vendor, 9, false, Some(7)),
        B::SellFromCursor(ClientCommand::SellItem {
            vendor: 9,
            item_guid: 7,
            count: 0
        })
    ));
    let mut statuses = npc::QuestStatuses::default();
    let npc = ((benilla_protocol::guid::HIGH_UNIT as u64) << 48) | 1;
    statuses.event(&SessionEvent::QuestGiverStatus { npc, status: 2 });
    assert_eq!(statuses.status(npc), Some(2));
    statuses.event(&SessionEvent::QuestGiverStatus {
        npc: 0xf110000000000001,
        status: 6,
    });
    assert_eq!(statuses.status(0xf110000000000001), None);
    statuses.retain_statuses(|_| false);
    assert_eq!(statuses.status(npc), None);
}

#[test]
fn player_gate_preserves_door_first_then_dead_and_lock_row_mount_bypass() {
    use strategy::{GoUse, PlayerRefusal, ResolvedState};
    let mounted = ObjectFields::from_pairs(&[(2, 0x19), (22, 100), (133, 49)]);
    let go = test_typed_fields(7, 3);
    let use_at = |has_lock_row| GoUse {
        me: &mounted,
        control_lost: false,
        forms: None,
        go: &go,
        state: ResolvedState::descriptor(&go),
        template: None,
        has_lock_row,
    };
    assert_eq!(
        strategy::go_player_refusal(&use_at(false)),
        Some(PlayerRefusal::Mounted)
    );
    assert_eq!(strategy::go_player_refusal(&use_at(true)), None);
    let forms = [(1, 0x70), (17, 0x7)]
        .into_iter()
        .map(|(id, flags)| {
            (
                id,
                benilla_formats::ShapeshiftForm {
                    flags,
                    ..Default::default()
                },
            )
        })
        .collect();
    for (form, expected) in [(1, Some(PlayerRefusal::Shapeshifted)), (17, None)] {
        let player = ObjectFields::from_pairs(&[(2, 0x19), (22, 100), (138, form << 16)]);
        let input = GoUse {
            me: &player,
            forms: Some(&forms),
            ..use_at(false)
        };
        assert_eq!(strategy::go_player_refusal(&input), expected);
    }
    let dead = ObjectFields::from_pairs(&[(2, 0x19), (22, 0)]);
    let door = test_typed_fields(8, 0);
    let mut cache = GameObjectTemplates::default();
    let mut data = [0; 24];
    data[2] = 30;
    cache.insert(8, 0, "Door".into(), &data);
    let input = GoUse {
        me: &dead,
        control_lost: true,
        forms: None,
        go: &door,
        state: ResolvedState::descriptor(&door),
        template: cache.of(&door),
        has_lock_row: false,
    };
    assert_eq!(
        strategy::go_player_refusal(&input),
        Some(PlayerRefusal::Moving)
    );
    let mut data = [0; 24];
    data[2] = 0;
    cache.insert(8, 0, "Door".into(), &data);
    let input = GoUse {
        me: &dead,
        control_lost: true,
        forms: None,
        go: &door,
        state: ResolvedState::descriptor(&door),
        template: cache.of(&door),
        has_lock_row: false,
    };
    assert_eq!(
        strategy::go_player_refusal(&input),
        Some(PlayerRefusal::Dead)
    );
}
