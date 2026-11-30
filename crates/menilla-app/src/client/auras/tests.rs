use super::notices::AuraFieldNotice;
use super::*;
use crate::client::{
    actions::{PlayerActions, Spells},
    names::NameCache,
    relations::LiveRelations,
    reputations::Reputations,
};
use benilla_formats::{SpellCatalog, SpellDisplay, SpellDuration, SpellDurationCatalog};
use benilla_protocol::{
    messages::{ObjectType, PartyMemberStatsInfo},
    EntityKind, ObjectFields, SessionEvent,
};
use benilla_ui::script::{CallHost, CallTail, ScriptCall, UiScript, UnitAuraList};
use menilla_session::{world::ObjectWorld, ClientCommand};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const ME: u64 = 7;
const OTHER: u64 = 8;
fn spells(rows: impl IntoIterator<Item = SpellDisplay>) -> Spells {
    let mut s = Spells::empty_for_tests();
    s.catalog = SpellCatalog::from_displays(rows.into_iter().map(|d| (d.id, d)).collect());
    s.durations = SpellDurationCatalog::from_rows([(
        1,
        SpellDuration {
            base_ms: 60_000,
            per_level_ms: 0,
            max_ms: 60_000,
        },
    )]);
    s
}
fn spell(id: u32) -> SpellDisplay {
    SpellDisplay {
        id,
        name: format!("Aura{id}"),
        icon: Some(format!("Spell_{id}")),
        duration_index: 1,
        ..Default::default()
    }
}
fn create(objects: &mut ObjectWorld, guid: u64, fields: &[(u16, u32)]) {
    let player = guid == ME;
    let mut values = vec![
        (2, if player { 0x19 } else { 9 }),
        (22, 100),
        (28, 100),
        (46, if player { 0x0800_0008 } else { 0x0800_0000 }),
    ];
    values.extend_from_slice(fields);
    objects.apply(&SessionEvent::ObjectCreate {
        guid,
        kind: if player {
            EntityKind::Player
        } else {
            EntityKind::Unit
        },
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&values).into_created(if player {
            ObjectType::Player
        } else {
            ObjectType::Unit
        }),
    });
}
fn objects() -> ObjectWorld {
    let mut o = ObjectWorld::default();
    o.begin(ME);
    create(&mut o, ME, &[]);
    o.apply(&SessionEvent::ObjectUpdateEnd);
    o
}
fn change(o: &mut ObjectWorld, guid: u64, fields: &[(u16, u32)]) -> Vec<AuraFieldNotice> {
    o.apply(&SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(fields),
    });
    o.apply(&SessionEvent::ObjectUpdateEnd)
        .unwrap()
        .iter()
        .flat_map(|n| field_notices(n, o))
        .collect()
}
fn list(
    o: &ObjectWorld,
    guid: u64,
    s: &Spells,
    book: &PlayerActions,
    records: &HashMap<u64, PartyMemberStatsInfo>,
) -> UnitAuraList {
    let names = NameCache::default();
    let reps = Reputations::default();
    let rel = LiveRelations {
        objects: o,
        names: &names,
        factions: None,
        reputations: &reps,
        roster: None,
        self_guid: o.self_guid(),
    };
    let live = AuraLive {
        objects: o,
        views: AuraViews {
            spells: Some(s),
            book: Some(book),
            pet: None,
        },
        relations: &rel,
        records: Some(records),
        durations: &AuraDurations::default(),
        clock: None,
    };
    let mut result = UnitAuraList::default();
    live.read(guid, &mut |source| {
        if let Some(source) = source {
            result.buffs_visible = source.buffs_visible();
            source.find(&mut |a| {
                result.auras.push(a.state());
                false
            });
        }
    });
    result
}

#[test]
fn cache_retains_arrival_order_and_initial_flags_level_while_live_slots_read_current_values() {
    let s = spells([spell(100), spell(200), spell(300)]);
    let mut cache = PlayerAuraCache::default();
    let first = ObjectFields::from_pairs(&[(48, 200), (95, 0x90), (101, 60 << 8), (113, 2 << 8)]);
    assert_eq!(cache.rebuild(&first, Some(&s), 1.).auras[0].count, 3);
    let second = ObjectFields::from_pairs(&[
        (47, 100),
        (48, 200),
        (95, 0x89),
        (101, 40 | (55 << 8)),
        (113, 4 | (5 << 8)),
    ]);
    let cached = cache.rebuild(&second, Some(&s), 2.).auras;
    assert_eq!(
        cached.iter().map(|a| a.spell_id).collect::<Vec<_>>(),
        [200, 100]
    );
    assert_eq!(
        (cached[0].count, cached[0].level, cached[0].cancelable),
        (6, 60, true)
    );
    let mut o = objects();
    create(&mut o, OTHER, &second.raw_fields().collect::<Vec<_>>());
    o.apply(&SessionEvent::ObjectUpdateEnd);
    let current = list(&o, OTHER, &s, &PlayerActions::default(), &HashMap::new()).auras;
    assert_eq!(
        current.iter().map(|a| a.spell_id).collect::<Vec<_>>(),
        [100, 200]
    );
    assert_eq!(
        (current[1].count, current[1].level, current[1].cancelable),
        (6, 55, false)
    );
    let replaced = ObjectFields::from_pairs(&[(47, 100), (48, 300), (95, 0x99)]);
    assert_eq!(
        cache
            .rebuild(&replaced, Some(&s), 3.)
            .auras
            .iter()
            .map(|a| a.spell_id)
            .collect::<Vec<_>>(),
        [100, 300]
    );
}

#[test]
fn hidden_and_tracking_spells_take_no_cache_position_and_last_tracking_slot_wins() {
    let hidden = SpellDisplay {
        attributes: 0x80,
        ..spell(100)
    };
    let track = |id, kind| SpellDisplay {
        effect_apply_aura: [kind, 0, 0],
        ..spell(id)
    };
    let s = spells([hidden, track(200, 44), track(300, 45), spell(400)]);
    let f = ObjectFields::from_pairs(&[(47, 100), (48, 200), (49, 400), (50, 300), (95, 0x9999)]);
    let mut cache = PlayerAuraCache::default();
    let snapshot = cache.rebuild(&f, Some(&s), 0.);
    assert_eq!(
        snapshot
            .auras
            .iter()
            .map(|a| a.spell_id)
            .collect::<Vec<_>>(),
        [400]
    );
    assert_eq!(snapshot.tracking.unwrap().spell_id, 300);
    let miss = cache.rebuild(
        &ObjectFields::from_pairs(&[(47, 999_999), (95, 9)]),
        Some(&s),
        1.,
    );
    assert!(
        miss.auras[0].until_cancelled_unknown,
        "retain pinned catalog-miss deviation"
    );
}

#[test]
fn duration_arrives_before_slots_survives_worldport_and_maps_the_exact_clock_pair() {
    use crate::client::clock::{UiClockReading, UiFrame};
    let mut auras = Auras::default();
    let mut o = objects();
    assert!(auras.event(
        &SessionEvent::AuraDuration {
            slot: 0,
            remaining_ms: 300_000
        },
        90.
    ));
    let at = Instant::now();
    let frame = UiFrame::unpaced(
        at,
        Duration::from_millis(100_016),
        Duration::from_millis(16),
    );
    let before = AuraClock {
        frame,
        reading: UiClockReading {
            anchor: at - Duration::from_millis(16),
            ui_now: 100.,
        },
    };
    let after = AuraClock {
        frame,
        reading: UiClockReading {
            anchor: at,
            ui_now: 100.016,
        },
    };
    assert!(
        (auras
            .durations
            .expiry(0, before.stamp_now(), before.reading.ui_now)
            - 390.)
            .abs()
            < 1e-9
    );
    assert!(
        (auras
            .durations
            .expiry(0, after.stamp_now(), after.reading.ui_now)
            - 390.)
            .abs()
            < 1e-9
    );
    change(&mut o, ME, &[(47, 100), (95, 9)]);
    assert_eq!(
        auras
            .player
            .enter_world(&o, None, 100.)
            .unwrap()
            .auras
            .len(),
        1
    );
    o.world_load();
    assert!(auras.player.enter_world(&o, None, 101.).is_none());
    assert_eq!(auras.durations.expiry(0, 101., 101.), 390.);
    auras.tear_down(None);
    assert_eq!(auras.durations.expiry(0, 101., 101.), 0.);
    let mut durations = AuraDurations::default();
    durations.set(0, 1000, 0.);
    durations.set(0, -1, 1.);
    assert_eq!(durations.expiry(0, 1., 1.), 0.);
    durations.set(0, i32::MIN, 5.);
    assert_eq!(durations.expiry(0, 5., 5.), 5. + 2_147_483.648);
}

#[test]
fn live_roster_member_and_pet_slots_supply_only_received_spell_ids_and_no_object_properties() {
    let o = objects();
    let s = spells([spell(100), spell(200)]);
    let book = PlayerActions::default();
    let mut records = HashMap::from([(
        OTHER,
        PartyMemberStatsInfo {
            status: Some(1),
            auras: Some(vec![(0, 100)]),
            auras_negative: Some(vec![(32, 200)]),
            pet_guid: Some(9),
            pet_auras: Some(vec![(1, 100)]),
            ..Default::default()
        },
    )]);
    let member = list(&o, OTHER, &s, &book, &records);
    assert!(member.buffs_visible);
    assert_eq!(
        member
            .auras
            .iter()
            .map(|a| (a.spell_id, a.count, a.level, a.cancelable, a.duration))
            .collect::<Vec<_>>(),
        [(100, 1, 0, false, 0.), (200, 1, 0, false, 0.)]
    );
    assert_eq!(list(&o, 9, &s, &book, &records).auras[0].slot, 1);
    records.get_mut(&OTHER).unwrap().status = Some(0);
    assert!(list(&o, OTHER, &s, &book, &records).auras.is_empty());
    // A held descriptor supersedes an offline roster record and has its own gate.
    let mut o = o;
    create(&mut o, OTHER, &[(47, 200), (95, 9)]);
    o.apply(&SessionEvent::ObjectUpdateEnd);
    assert_eq!(list(&o, OTHER, &s, &book, &records).auras[0].spell_id, 200);
}

#[test]
fn raid_and_vision_filters_read_the_current_book_and_player_descriptor() {
    let visible = spell(100);
    let self_only = SpellDisplay {
        effect_implicit_target_a: [1, 0, 0],
        ..spell(200)
    };
    let dispel = SpellDisplay {
        dispel: 1,
        ..spell(300)
    };
    let vision = SpellDisplay {
        required_aura_vision: 2,
        ..spell(400)
    };
    let s = spells([visible, self_only, dispel, vision]);
    let mut book = PlayerActions::default();
    let mut o = objects();
    create(
        &mut o,
        OTHER,
        &[
            (47, 100),
            (48, 200),
            (49, 400),
            (79, 300),
            (95, 0x999),
            (99, 8),
        ],
    );
    o.apply(&SessionEvent::ObjectUpdateEnd);
    let read = list(&o, OTHER, &s, &book, &HashMap::new());
    assert!(read.auras.iter().all(|a| !a.raid_listed));
    assert!(read.auras[2].vision_hidden);
    book.spells.extend([100, 200, 400]);
    book.dispels.push(1);
    let read = list(&o, OTHER, &s, &book, &HashMap::new());
    assert_eq!(
        read.auras.iter().map(|a| a.raid_listed).collect::<Vec<_>>(),
        [true, false, true, true]
    );
    // protocol fields/mod.rs: FIELD_PLAYER_FIELD_BYTES2=1260, read by
    // ObjectFields::player_aura_vision; the private field is not a public constant.
    change(&mut o, ME, &[(1260, 2 << 8)]);
    assert!(!list(&o, OTHER, &s, &book, &HashMap::new()).auras[2].vision_hidden);
}

#[test]
fn helpful_gate_preserves_all_slots_for_the_tooltip_and_detect_magic_opens_it() {
    let mut o = objects();
    create(
        &mut o,
        OTHER,
        &[(46, 0), (47, 100), (79, 200), (95, 9), (99, 8)],
    );
    o.apply(&SessionEvent::ObjectUpdateEnd);
    let s = spells([spell(100), spell(200)]);
    let book = PlayerActions::default();
    let records = HashMap::new();
    let read = list(&o, OTHER, &s, &book, &records);
    assert!(
        !read.buffs_visible,
        "neutral with no faction catalog is not assistable"
    );
    assert_eq!(
        read.auras
            .iter()
            .map(|a| (a.spell_id, a.helpful))
            .collect::<Vec<_>>(),
        [(100, true), (200, false)]
    );
    change(&mut o, OTHER, &[(46, 0x0800_0000)]);
    assert!(list(&o, OTHER, &s, &book, &records).buffs_visible);
}

#[test]
fn permanent_row_scaling_and_non_cancelable_area_override_have_distinct_cache_results() {
    let timed = SpellDuration {
        base_ms: 60_000,
        per_level_ms: 0,
        max_ms: 60_000,
    };
    let permanent = SpellDuration {
        base_ms: -1,
        per_level_ms: 0,
        max_ms: -1,
    };
    let scaling = SpellDuration {
        base_ms: -100,
        per_level_ms: 100,
        max_ms: 60_000,
    };
    let ordinary = spell(100);
    let area = SpellDisplay {
        effects: [0x23, 0, 0],
        ..spell(200)
    };
    use super::live::until_cancelled;
    assert_eq!(
        until_cancelled(Some(&ordinary), Some(&timed), true),
        Some(false)
    );
    assert_eq!(
        until_cancelled(Some(&ordinary), Some(&permanent), true),
        Some(true)
    );
    assert_eq!(
        until_cancelled(Some(&ordinary), Some(&scaling), true),
        Some(false)
    );
    assert_eq!(until_cancelled(Some(&ordinary), None, true), Some(true));
    assert_eq!(
        until_cancelled(Some(&area), Some(&timed), false),
        Some(true)
    );
    assert_eq!(
        until_cancelled(Some(&area), Some(&timed), true),
        Some(false)
    );
    assert_eq!(until_cancelled(None, None, true), None);
}

#[test]
fn overlapping_watchers_keep_type_bridge_player_and_applications_places() {
    let mut o = objects();
    let notices = change(&mut o, ME, &[(47, 100), (95, 9)]);
    assert!(matches!(
        notices.as_slice(),
        [
            AuraFieldNotice {
                object_watch: false,
                notice: AuraNotice::Watch(_),
                ..
            },
            AuraFieldNotice {
                notice: AuraNotice::Unit { bridge: true, .. },
                ..
            },
            AuraFieldNotice {
                notice: AuraNotice::PlayerRebuild,
                ..
            }
        ]
    ));
    let notices = change(&mut o, ME, &[(113, 2)]);
    assert!(matches!(
        notices.as_slice(),
        [
            AuraFieldNotice {
                range_start: 47,
                notice: AuraNotice::PlayerRebuild,
                ..
            },
            AuraFieldNotice {
                range_start: 113,
                notice: AuraNotice::Unit { bridge: true, .. },
                ..
            }
        ]
    ));
    // The low slot was visited unchanged; the range callback still belongs here.
    let notices = change(&mut o, ME, &[(47, 100), (48, 200), (95, 0x99)]);
    let AuraNotice::Watch(watch) = &notices[0].notice else {
        panic!("range callback first")
    };
    assert_eq!(
        (watch.old[0], watch.new[0], watch.old[1], watch.new[1]),
        (100, 100, 0, 200)
    );
    assert_eq!(watch.allocation, o.object(ME).unwrap().allocation);
}

#[test]
fn removed_bridge_keeps_player_rebuild_and_type_aura_visibility_signal() {
    let mut o = objects();
    assert!(o.hold(ME));
    o.apply(&SessionEvent::ObjectDestroyed(ME));
    o.unhold(ME);
    let notices = change(&mut o, ME, &[(47, 100), (95, 9), (46, 0x8)]);
    assert!(matches!(
        notices[0].notice,
        AuraNotice::Unit { bridge: false, .. }
    ));
    assert!(notices
        .iter()
        .any(|n| matches!(n.notice, AuraNotice::PlayerRebuild)));
    assert!(!notices
        .iter()
        .any(|n| matches!(n.notice, AuraNotice::Unit { bridge: true, .. })));
}

#[test]
fn cancel_keeps_unit_edits_gate_event_and_actual_packet_as_separate_ordered_legs() {
    let o = objects();
    let (tx, rx) = crossbeam_channel::unbounded();
    let cancel = AuraCancel {
        objects: &o,
        catalog: None,
        commands: &tx,
    };
    let mut effects = Vec::new();
    cancel.end_on_player(2584, |e| effects.push(e));
    assert!(matches!(
        effects.as_slice(),
        [
            CancelEffect::EndPrecast {
                spell_id: 2584,
                tail: true,
                ..
            },
            CancelEffect::StopSpellKits { spell_id: 2584, .. }
        ]
    ));
    assert_eq!(
        cancel.passes_far_sight(
            2584,
            |_| panic!("not a farsight spell"),
            |e| effects.push(e)
        ),
        CancelGate::Pass {
            spirit_healer_event: true
        }
    );
    assert!(
        rx.is_empty(),
        "the packet waits for the caller's synchronous event listeners"
    );
    cancel.send(2584, |e| effects.push(e));
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::CancelAura { spell_id: 2584 }
    ));
    let s = spells([SpellDisplay {
        attributes_ex: 0x2000,
        ..spell(100)
    }]);
    let cancel = AuraCancel {
        objects: &o,
        catalog: Some(&s.catalog),
        commands: &tx,
    };
    assert_eq!(
        cancel.passes_far_sight(100, |_| None, |e| effects.push(e)),
        CancelGate::UnboundFarSight
    );
    assert!(matches!(
        effects.last(),
        Some(CancelEffect::FarSightUnbound { spell_id: 100, .. })
    ));
    assert_eq!(
        cancel.passes_far_sight(100, |_| Some(true), |_| {}),
        CancelGate::Blocked
    );
    assert_eq!(
        cancel.passes_far_sight(100, |_| Some(false), |_| {}),
        CancelGate::Pass {
            spirit_healer_event: false
        }
    );
    assert!(rx.is_empty());
}

#[test]
fn actual_lua_cache_reader_polls_late_duration_and_cancel_sends_inside_the_call() {
    struct Host {
        durations: AuraDurations,
        objects: ObjectWorld,
        tx: crossbeam_channel::Sender<ClientCommand>,
        edits: Vec<CancelEffect>,
    }
    impl CallHost for Host {
        fn apply(&mut self, _: &mut UiScript, call: ScriptCall) -> Option<CallTail> {
            let ScriptCall::Aura(benilla_ui::script::AuraCall::Cancel(id)) = call else {
                return None;
            };
            let cancel = AuraCancel {
                objects: &self.objects,
                catalog: None,
                commands: &self.tx,
            };
            cancel.end_on_player(id, |effect| self.edits.push(effect));
            assert_eq!(
                cancel.passes_far_sight(id, |_| panic!("ordinary aura"), |_| {}),
                CancelGate::Pass {
                    spirit_healer_event: false
                }
            );
            cancel.send(id, |e| panic!("{e:?}"));
            Some(Box::new(|_| {}))
        }
        fn read_live(&mut self, ask: &mut benilla_ui::script::live::LiveAsk<'_>) -> bool {
            ask.answer(|q: &benilla_ui::script::PlayerBuffExpiry| {
                Some(self.durations.expiry(q.slot, 10., 10.))
            })
        }
    }
    let s = spells([spell(100)]);
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut host = Host {
        durations: AuraDurations::default(),
        objects: objects(),
        tx,
        edits: Vec::new(),
    };
    let mut script = UiScript::new().unwrap();
    script.set_now(10.);
    let mut cache = PlayerAuraCache::default();
    cache
        .rebuild(
            &ObjectFields::from_pairs(&[(47, 100), (95, 9)]),
            Some(&s),
            10.,
        )
        .publish(&mut script, Publish::Entry);
    let first: f64 = script
        .hosted(&mut host, |script| {
            script.eval("return GetPlayerBuffTimeLeft(0)")
        })
        .unwrap();
    assert_eq!(first, 0.);
    host.durations.set(0, 60_000, 10.);
    let (left, count): (f64, u8) = script
        .hosted(&mut host, |script| {
            script.eval(
                "CancelPlayerBuff(0);return GetPlayerBuffTimeLeft(0),GetPlayerBuffApplications(0)",
            )
        })
        .unwrap();
    assert_eq!((left, count), (60., 1));
    assert!(matches!(
        host.edits.as_slice(),
        [
            CancelEffect::EndPrecast { spell_id: 100, .. },
            CancelEffect::StopSpellKits { spell_id: 100, .. }
        ]
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        ClientCommand::CancelAura { spell_id: 100 }
    ));
    assert!(
        rx.is_empty(),
        "cancel does not optimistically remove the cached aura"
    );
}

#[test]
fn body_nodes_are_head_owned_and_removal_resumes_the_older_tint_rate_and_cubic_alpha() {
    use visual::{install, reap, AuraNode as N, AuraNodes};
    let mut n = AuraNodes::new(1.);
    install(
        &mut n,
        100,
        &[N::Alpha(0.5), N::Tint([1, 2, 3]), N::AnimRate(0.)],
        0.,
    );
    assert_eq!(n.tick(0.5), 0.9375);
    assert_eq!(n.head_anim_rate(), Some(0.));
    install(
        &mut n,
        200,
        &[N::Alpha(0.2), N::Tint([4, 5, 6]), N::AnimRate(0.5)],
        0.5,
    );
    assert_eq!(n.head_tint(), Some([4, 5, 6]));
    assert!((n.tick(1.5) - 0.2).abs() < 1e-6);
    reap(&mut n, 200, 1.5);
    assert_eq!(n.head_tint(), Some([1, 2, 3]));
    assert_eq!(n.head_anim_rate(), Some(0.));
    assert_eq!(n.tick(2.5), 0.5);
    reap(&mut n, 100, 2.5);
    assert_eq!(n.tick(3.5), 1.);
    assert!(!n.translucent());
}
