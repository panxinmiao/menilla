use super::super::actions::Spells;
use super::*;
use benilla_formats::{RangeUnit, SpellCatalog, SpellDisplay};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields, SessionEvent};
use menilla_session::{world::ObjectWorld, ClientCommand};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
fn world() -> ObjectWorld {
    let mut world = ObjectWorld::default();
    world.begin(42);
    world
        .apply(&SessionEvent::ObjectCreate {
            guid: 42,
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
            fields: ObjectFields::from_pairs(&[
                (2, 0x19),
                (22, 100),
                (23, 100),
                (28, 100),
                (34, 1),
                (36, 0x0801),
                (46, 8),
                (145, 1f32.to_bits()),
            ])
            .into_created(ObjectType::Player),
        })
        .unwrap();
    world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    world
}
fn spells() -> Spells {
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(
        1000,
        SpellDisplay {
            id: 1000,
            name: "Instant".into(),
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        },
    )]));
    spells
}
fn context<'a>(objects: &'a ObjectWorld, spells: &'a Spells) -> ladder::CastContext<'a> {
    ladder::CastContext {
        spells: Some(spells),
        objects,
        actor: Some(42),
        caster: validator::CasterState {
            fields: &objects.object(42).unwrap().fields,
            guid: Some(42),
            active: true,
            stand_state: 0,
            sheathe_state: 0,
            move_flags: 0,
            daytime: true,
            outdoors: true,
        },
        selection: None,
        auto_self_cast: true,
        engaged: false,
        loot_guid: None,
        permitted: true,
        level: SpellLevel::Known(0),
        knows: &|_| false,
        standing: &|_| 0,
        pet_learn: &|_, _| None,
        inventory_refusal: &|_| None,
        unit_bind: &|_, _, _| None,
        range_caster: RangeUnit::still(1.5),
        range_unit: &|_| None,
        report_reaches: &|_, reason, _| reason != 0x17,
        precast_resolves: &|_, _| false,
        item_record: &|_| None,
    }
}
#[test]
fn an_instant_sends_past_the_arm_and_only_then_arms_its_gcd() {
    let world = world();
    let spells = spells();
    let context = context(&world, &spells);
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    let mut stage = state
        .start_attempt(1000, false, &context, &tx, now)
        .unwrap();
    assert!(rx.is_empty());
    assert!(matches!(stage, ladder::CastStage::Arm(_)));
    stage = state.resume(stage, &context, &tx).unwrap();
    assert!(rx.is_empty());
    stage = state.resume(stage, &context, &tx).unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::CastSpell {
            spell_id: 1000,
            target: None
        })
    ));
    assert_eq!(
        state
            .cooldowns
            .info(1000, 0, spells.catalog.get(1000), now)
            .remaining_ms,
        0
    );
    state.resume(stage, &context, &tx);
    assert_eq!(
        state
            .cooldowns
            .info(
                1000,
                0,
                spells.catalog.get(1000),
                now + Duration::from_millis(10)
            )
            .remaining_ms,
        1490
    );
    assert_eq!(
        state.pending.current(),
        Some(1000),
        "an instant waits for the actual result"
    );
    state.event(
        &SessionEvent::CastResult {
            spell_id: 1000,
            success: true,
            reason: None,
            arg: None,
        },
        &world,
        Some(&spells),
        None,
        &tx,
        now,
        false,
        &|_, _| false,
    );
    assert!(state.slot().is_none());
    assert!(state
        .take_effects()
        .iter()
        .any(|(_, e)| matches!(e, SpellEffect::Bar(CastBarEdge::Stop))));
}

#[test]
fn a_ranged_cast_requests_the_players_sheath_after_the_send() {
    let mut world = world();
    let entry = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2 + 12 * 17;
    world
        .apply(&super::super::inventory_integration_tests::values(42, &[(entry, 2504)]))
        .unwrap();
    world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    assert_eq!(world.object(42).unwrap().fields.player_visible_item_entry(17), Some(2504));
    let mut spells = spells();
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(
        1000,
        SpellDisplay {
            id: 1000,
            attributes: 0x2,
            ..Default::default()
        },
    )]));
    let ctx = context(&world, &spells);
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stage = state.start_attempt(1000, false, &ctx, &tx, Instant::now());
    while let Some(current) = stage {
        if matches!(current, ladder::CastStage::Sent { .. }) {
            assert!(matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id: 1000, .. })));
            assert!(!state.take_effects().iter().any(|(_, effect)| {
                matches!(effect, SpellEffect::RangedSheath { .. })
            }));
            state.resume(current, &ctx, &tx);
            assert!(state.take_effects().iter().any(|(_, effect)| {
                matches!(effect, SpellEffect::RangedSheath { unit: 42 })
            }));
            return;
        }
        stage = state.resume(current, &ctx, &tx);
    }
    panic!("the ranged spell failed before sending");
}
#[test]
fn a_listener_cancel_before_send_clears_the_record_without_a_cast_or_gcd() {
    let world = world();
    let spells = spells();
    let context = context(&world, &spells);
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    let arm = state
        .start_attempt(1000, false, &context, &tx, now)
        .unwrap();
    state.cancel(false, true, 0x1c, &tx);
    let mut next = Some(arm);
    for _ in 0..8 {
        next = next.and_then(|stage| state.resume(stage, &context, &tx));
        if next.is_none() {
            break;
        }
    }
    assert!(rx
        .try_iter()
        .all(|c| !matches!(c, ClientCommand::CastSpell { .. })));
    assert_eq!(
        state
            .cooldowns
            .info(1000, 0, spells.catalog.get(1000), now)
            .remaining_ms,
        0
    );
}
#[test]
fn a_targeting_cancel_restores_the_strike_save_and_reports_keep_nested_marks() {
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    state.push(78, Held::Strike);
    state.pending.fill_record();
    state.pending.fill_record_spell(1000);
    state.push(
        1000,
        Held::Cast {
            item_flags: None,
            item: None,
        },
    );
    state.pending.clear_if(1000);
    state
        .targeting
        .enter_as(1000, CastCommit::Spell, 0x100, true);
    let mark = state.effect_mark();
    state.cancel(true, true, 0x1c, &tx);
    assert!(matches!(state.slot(), Some(Inflight::Strike(78))));
    assert!(rx.is_empty(), "active cursor clear sends no cancel");
    let inner = state.take_effects_since(mark);
    assert!(inner
        .iter()
        .any(|(_, e)| matches!(e, SpellEffect::Bar(CastBarEdge::Failed))));
    assert_eq!(
        state.take_effects().len(),
        2,
        "the inner drain leaves the earlier pushes for their owner"
    );
}

/// Starts the ordinary ladder with no candidate so its actual word reaches the cursor.
fn arm_unit_cursor(
    state: &mut SpellState,
    world: &ObjectWorld,
    spells: &Spells,
    tx: &crossbeam_channel::Sender<ClientCommand>,
    now: Instant,
) {
    let mut ctx = context(world, spells);
    ctx.auto_self_cast = false;
    let mut next = state.start_attempt(1000, false, &ctx, tx, now);
    for _ in 0..8 {
        next = next.and_then(|stage| state.resume(stage, &ctx, tx));
        if next.is_none() {
            break;
        }
    }
    assert!(next.is_none());
    assert!(state.targeting.active());
}
#[test]
fn unit_cursor_binds_its_real_record_then_sends_after_the_signal() {
    let world = world();
    let mut spells = spells();
    let row = SpellDisplay {
        id: 1000,
        name: "Instant".into(),
        targets: 2,
        start_recovery_category: 133,
        start_recovery_ms: 1500,
        ..Default::default()
    };
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(1000, row)]));
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    arm_unit_cursor(&mut state, &world, &spells, &tx, now);
    let bind = |def: Option<&SpellDisplay>, word, guid| {
        targeting::unit_bind(
            def,
            word,
            &targeting::UnitBindFacts {
                fields: world.object(guid).map(|o| &o.fields),
                creature_type: 0,
                is_caster: guid == 42,
                in_party: false,
                in_group: false,
                assistable: guid == 42,
                attackable: false,
            },
        )
    };
    let mut ctx = context(&world, &spells);
    ctx.unit_bind = &bind;
    assert!(state.can_target_cursor(42, &ctx));
    assert!(state.bind_cursor(42, false, &ctx, &tx, now).is_none());
    assert!(
        state.targeting.active(),
        "permission failure consumes only the click"
    );
    let send = state.bind_cursor(42, true, &ctx, &tx, now).unwrap();
    assert!(!state.targeting.active());
    assert!(
        rx.is_empty(),
        "BindTarget's Changed listeners run before SendCast"
    );
    let sent = state.resume(send, &ctx, &tx).unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::CastSpell {
            spell_id: 1000,
            target: Some(42),
        })
    ));
    assert_eq!(
        state
            .cooldowns
            .info(1000, 0, spells.catalog.get(1000), now)
            .remaining_ms,
        0
    );
    assert!(state.resume(sent, &ctx, &tx).is_none());
    assert_eq!(
        state
            .cooldowns
            .info(1000, 0, spells.catalog.get(1000), now)
            .remaining_ms,
        1500
    );
}
#[test]
fn a_partial_unit_cursor_keeps_its_word_and_mask_without_a_signal() {
    let world = world();
    let mut spells = spells();
    let row = SpellDisplay {
        id: 1000,
        name: "Instant".into(),
        targets: 0x8002,
        start_recovery_category: 133,
        start_recovery_ms: 1500,
        ..Default::default()
    };
    spells.catalog = SpellCatalog::from_displays(HashMap::from([(1000, row)]));
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    arm_unit_cursor(&mut state, &world, &spells, &tx, now);
    state.take_effects();
    let bind = |def: Option<&SpellDisplay>, word, guid| {
        targeting::unit_bind(
            def,
            word,
            &targeting::UnitBindFacts {
                fields: world.object(guid).map(|o| &o.fields),
                creature_type: 0,
                is_caster: guid == 42,
                in_party: false,
                in_group: false,
                assistable: guid == 42,
                attackable: false,
            },
        )
    };
    let mut ctx = context(&world, &spells);
    ctx.unit_bind = &bind;
    assert!(state.bind_cursor(42, true, &ctx, &tx, now).is_none());
    assert_eq!(state.targeting.pending().map(|(_, _, w)| w), Some(0x8000));
    assert_eq!(state.pending.record_mask(), 2);
    assert_eq!(state.pending.record_target(), Some(42));
    assert!(
        state.take_effects().is_empty(),
        "a partial bind is not a signal"
    );
    assert!(rx.is_empty());
}

#[test]
fn a_write_only_cooldown_head_does_not_hide_the_other_lists_admitted_signal() {
    let mut state = SpellState::default();
    let row = SpellDisplay {
        id: 1000,
        recovery_ms: 10_000,
        ..Default::default()
    };
    let cd = benilla_protocol::messages::SpellCooldown {
        spell_id: 1000,
        item_id: 0,
        category: 0,
        spell_cd_ms: 5_000,
        category_cd_ms: 0,
    };
    state.cooldowns.seed_initial(
        &cd,
        Some(&row),
        None,
        &state.modifiers,
        CategoryPad::for_list(false, None),
        Instant::now(),
    );
    state.pet_cooldowns.flush_item_leg();
    state.cooldowns.flush();
    let first = state.next_cooldown_signal(lanes::Until::all()).unwrap();
    assert_eq!(first.1, Signal::Pair);
    assert_eq!(
        state.cooldowns.record_count(),
        1,
        "the earlier player's write is visible inside the pet signal"
    );
    let second = state.next_cooldown_signal(lanes::Until::all()).unwrap();
    let third = state.next_cooldown_signal(lanes::Until::all()).unwrap();
    assert_eq!((second.1, third.1), (Signal::Pet, Signal::Pair));
    assert!(
        first.0 < second.0 && second.0 < third.0,
        "signals from both lists retain source order, even across a write-only head"
    );
    assert!(state.next_cooldown_signal(lanes::Until::all()).is_none());
}

#[test]
fn local_reaping_uses_the_records_player_caster_and_not_reaped_attribute() {
    let (tx, _) = crossbeam_channel::unbounded();
    let mut state = SpellState::default();
    state.pending.fill_record();
    state.pending.fill_record_spell(1000);
    state.push(
        1000,
        Held::Cast {
            item_flags: None,
            item: None,
        },
    );
    state.set_precast(42, 1000, None);
    state.take_effects();
    state.cancel_reaping(false, false, 0x1c, None, Some(42), &tx);
    assert!(state.take_effects().iter().any(|(_, e)| matches!(
        e,
        SpellEffect::AbortCasting {
            unit: 42,
            spell_id: 1000
        }
    )));
    let catalog = SpellCatalog::from_displays(HashMap::from([(
        1000,
        SpellDisplay {
            id: 1000,
            attributes_ex: 4,
            ..Default::default()
        },
    )]));
    state.pending.fill_record();
    state.pending.fill_record_spell(1000);
    state.push(
        1000,
        Held::Cast {
            item_flags: None,
            item: None,
        },
    );
    state.set_precast(42, 1000, catalog.get(1000));
    state.take_effects();
    state.cancel_reaping(false, false, 0x1c, Some(&catalog), Some(42), &tx);
    assert!(!state
        .take_effects()
        .iter()
        .any(|(_, e)| matches!(e, SpellEffect::AbortCasting { .. })));
    assert!(
        state.precasts.contains_key(&42),
        "ATTR_EX_NOT_REAPED preserves the unit's cast"
    );
    state.pending.fill_unit_record();
    state.pending.fill_record_spell(1000);
    state.push(
        1000,
        Held::Cast {
            item_flags: None,
            item: None,
        },
    );
    state.take_effects();
    state.cancel_reaping(false, false, 0x1c, None, Some(42), &tx);
    assert!(
        !state
            .take_effects()
            .iter()
            .any(|(_, e)| matches!(e, SpellEffect::AbortCasting { .. })),
        "a unit-caster record cannot reap the player's presentation"
    );
}

#[test]
fn attack_effect_short_circuits_after_permission_and_dead_before_every_cast_rung() {
    let mut world = world();
    let mut tables = spells();
    tables.catalog = SpellCatalog::from_displays(HashMap::from([(
        1000,
        SpellDisplay {
            id: 1000,
            effects: [78, 0, 0],
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        },
    )]));
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    state.pending.fill_record();
    state.pending.fill_record_spell(2000);
    state.push(
        2000,
        Held::Cast {
            item_flags: None,
            item: None,
        },
    );
    state.targeting.arm_word(2000, CastCommit::Spell, 2);
    let refuse_inventory = |_: &SpellDisplay| -> Option<(u8, Option<u32>)> {
        panic!("Attack must never consult inventory")
    };
    let mut ctx = context(&world, &tables);
    ctx.inventory_refusal = &refuse_inventory;
    ctx.permitted = false;
    assert!(state
        .start_attempt(1000, false, &ctx, &tx, Instant::now())
        .is_none());
    ctx.permitted = true;
    ctx.loot_guid = Some(42);
    assert!(matches!(
        state.start_attempt(1000, false, &ctx, &tx, Instant::now()),
        Some(ladder::CastStage::AttackToggle)
    ));
    assert_eq!(state.pending.record_spell(), 2000);
    assert!(state.targeting.active());
    assert!(rx.is_empty());
    drop(ctx);
    world
        .apply(&SessionEvent::ObjectValues {
            guid: 42,
            fields: ObjectFields::from_pairs(&[(22, 0)]),
        })
        .unwrap();
    world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    let ctx = context(&world, &tables);
    assert!(
        matches!(
            state.start_attempt(1000, false, &ctx, &tx, Instant::now()),
            Some(ladder::CastStage::Refused { reason: 0x13, .. })
        ),
        "the dead rung precedes Attack's toggle"
    );
    assert!(rx.is_empty());
}

#[test]
fn consumable_commit_skips_spell_power_and_preserves_item_opcode_ordinal_without_a_slot() {
    use benilla_protocol::messages::{ItemUseSpell, UseItemTarget};
    let mut world = world();
    world
        .apply(&SessionEvent::ItemCreate {
            guid: 503,
            container: false,
            fields: ObjectFields::from_pairs(&[(2, 3), (3, 77), (14, 2)])
                .into_created(ObjectType::Item),
        })
        .unwrap();
    let mut tables = spells();
    tables.catalog = SpellCatalog::from_displays(HashMap::from([(
        1000,
        SpellDisplay {
            id: 1000,
            mana_cost: 10_000,
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        },
    )]));
    let mut record = crate::client::item_use::tests::info("Consumable");
    record.flags = 0;
    record.use_spell = Some(ItemUseSpell {
        spell_id: 1000,
        cooldown_ms: 10_000,
        category: 9,
        category_cooldown_ms: 10_000,
    });
    let lookup = |id| if id == 77 { Some(&record) } else { None };
    let mut ctx = context(&world, &tables);
    ctx.item_record = &lookup;
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    let commit = CastCommit::Item {
        bag_index: 255,
        slot: 23,
        entry: 77,
        guid: Some(503),
        spell_index: 3,
        on_object: None,
    };
    let mut next = state.start_commit_attempt(1000, commit, false, &ctx, &tx, now);
    assert!(
        state.slot().is_none(),
        "ITEM_FLAG_PLAYERCAST clear never claims the slot"
    );
    for _ in 0..8 {
        next = next.and_then(|s| state.resume(s, &ctx, &tx));
        if next.is_none() {
            break;
        }
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::UseItem {
            bag_index: 255,
            slot: 23,
            spell_index: 3,
            target: UseItemTarget::SelfImplicit
        })
    ));
    assert!(rx.is_empty());
    assert_eq!(world.object(42).unwrap().fields.unit_power(0), Some(100));
    assert_eq!(
        world.object(503).unwrap().fields.item_stack_count(),
        Some(2),
        "only server fields consume stacks"
    );
}
#[test]
fn cached_item_go_uses_the_real_item_mask_for_items_and_containers() {
    use crate::client::casting_inventory::CastingInventory;
    use benilla_protocol::messages::ItemSpellEntry;
    for container in [false, true] {
        let mut world = world();
        world
            .apply(&SessionEvent::ItemCreate {
                guid: 503,
                container,
                fields: ObjectFields::from_pairs(&[
                    (2, if container { 7 } else { 3 }),
                    (3, 77),
                    (14, 2),
                    (16, u32::MAX),
                ])
                .into_created(if container {
                    ObjectType::Container
                } else {
                    ObjectType::Item
                }),
            })
            .unwrap();
        let fields = &world.object(503).unwrap().fields;
        assert!(fields.is_item());
        assert_eq!(fields.object_type(), Some(ObjectType::Object));
        let tables = spells();
        let mut items = CastingInventory::default();
        let mut record = crate::client::item_use::tests::info("Cached item");
        record.spells.push(ItemSpellEntry {
            index: 3,
            spell_id: 1000,
            // GO searches every spell block, regardless of its trigger.
            trigger: 1,
            charges: -1,
            cooldown_ms: 120_000,
            category: 4,
            category_cooldown_ms: 120_000,
        });
        items.event(&SessionEvent::ItemTemplate {
            entry: 77,
            info: Some(Box::new(record)),
        });
        let mut state = SpellState::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        let now = Instant::now();
        state.event(
            &SessionEvent::SpellGo {
                caster: 42,
                spell_id: 1000,
                cast_flags: 0,
                hits: vec![42],
                misses: vec![],
                target: Some(42),
                go_target: None,
                target_mask: 2,
                source: None,
                dest: None,
                ammo_display_id: None,
                item_caster: Some(503),
                unit_caster: 42,
            },
            &world,
            Some(&tables),
            Some(&items),
            &tx,
            now,
            false,
            &|_, _| false,
        );
        assert!(
            rx.is_empty(),
            "a cached GO must not ask another item record"
        );
        let read = state.cooldowns.info_item(
            1000,
            77,
            4,
            tables.catalog.get(1000),
            now + Duration::from_millis(500),
        );
        assert_eq!((read.remaining_ms, read.duration_ms), (119_500, 120_000));
        assert!(read.enabled);
        assert_eq!(
            world.object(503).unwrap().fields.item_stack_count(),
            Some(2)
        );
    }
}
#[test]
fn item_go_template_callback_uses_original_go_time_and_real_item_spell_block() {
    use crate::client::{casting_inventory::CastingInventory, query_cache::Ask};
    use benilla_protocol::messages::ItemSpellEntry;
    let mut world = world();
    world
        .apply(&SessionEvent::ItemCreate {
            guid: 503,
            container: false,
            fields: ObjectFields::from_pairs(&[(2, 3), (3, 77), (14, 2)])
                .into_created(ObjectType::Item),
        })
        .unwrap();
    let tables = spells();
    let mut items = CastingInventory::default();
    let mut state = SpellState::default();
    let (tx, rx) = crossbeam_channel::unbounded();
    let now = Instant::now();
    state.event(
        &SessionEvent::SpellGo {
            caster: 42,
            spell_id: 1000,
            cast_flags: 0,
            hits: vec![42],
            misses: vec![],
            target: Some(42),
            go_target: None,
            target_mask: 2,
            source: None,
            dest: None,
            ammo_display_id: None,
            item_caster: Some(503),
            unit_caster: 42,
        },
        &world,
        Some(&tables),
        Some(&items),
        &tx,
        now,
        false,
        &|_, _| false,
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(ClientCommand::ItemQuery {
            entry: 77,
            guid: 503
        })
    ));
    let mut record = crate::client::item_use::tests::info("Late item");
    record.spells.push(ItemSpellEntry {
        index: 3,
        spell_id: 1000,
        trigger: 0,
        charges: -1,
        cooldown_ms: 10_000,
        category: 9,
        category_cooldown_ms: 10_000,
    });
    assert!(items.event(&SessionEvent::ItemTemplate {
        entry: 77,
        info: Some(Box::new(record))
    }));
    let landed = items.take_landed();
    assert_eq!(landed.len(), 1);
    state
        .cooldowns
        .item_record_landed(landed[0].entry, items.template(77, 0, Ask::Read), |id| {
            tables.catalog.get(id)
        });
    assert_eq!(
        state
            .cooldowns
            .info_item(
                1000,
                77,
                9,
                tables.catalog.get(1000),
                now + Duration::from_millis(500)
            )
            .remaining_ms,
        9500,
        "callback arrival must not restart the GO cooldown"
    );
}
