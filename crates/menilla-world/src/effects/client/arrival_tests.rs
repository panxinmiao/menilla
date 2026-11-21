//! Behavioral source reader/writer phase proofs, using the actual visual flight.
use super::*;
use menilla_assets::spell_visual::{AnimationIntent as I, CharProcDefinition};
const CASTER: RenderOwner = (Owner {
    guid: 1,
    allocation: 11,
})
.unbound();
const VICTIM: RenderOwner = (Owner {
    guid: 2,
    allocation: 22,
})
.unbound();
fn definition() -> Arc<SpellVisualDefinition> {
    Arc::new(SpellVisualDefinition {
        spell_id: 133,
        has_visual: true,
        speed: 10.,
        missile_gate: 1,
        kits: vec![
            KitDefinition {
                id: 1,
                stage: Stage::Impact,
                animation_id: Some(16),
                sound: Some(70),
                shake: Some(80),
                effects: vec![EffectBinding {
                    stage: Stage::Impact,
                    attachment: 15,
                    effect_id: 9,
                    path: "Spells\\Arrival.mdx".into(),
                }],
                char_proc_slots: [
                    Some(CharProcDefinition {
                        ty: 8,
                        params: [0xff0000 as f32, 0., 600., 100.],
                    }),
                    Some(CharProcDefinition {
                        ty: 12,
                        params: [1., 1., 1., 0.],
                    }),
                    None,
                    None,
                ],
            },
            KitDefinition {
                id: 2,
                stage: Stage::State,
                animation_id: Some(0),
                sound: Some(71),
                shake: None,
                effects: vec![],
                char_proc_slots: [None; 4],
            },
            KitDefinition {
                id: 3,
                stage: Stage::Area,
                animation_id: None,
                sound: Some(72),
                shake: Some(81),
                effects: vec![],
                char_proc_slots: [None; 4],
            },
        ],
        ..Default::default()
    })
}

#[test]
fn discrete_push_precedes_prior_arrival_in_driver_trail_and_unstamped_model_producers() {
    let mut r = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    let d = definition();
    let mut push = d.kit(Stage::Impact).unwrap().clone();
    push.stage = Stage::Precast; // the producer must enforce source DISCRETE.
    push.animation_id = Some(17);
    push.sound = Some(90);
    push.char_proc_slots[0].as_mut().unwrap().params[0] = 0x0000ff as f32;
    r.arrivals.push(routing::Arrival::Unit {
        owner: VICTIM,
        definition: d.clone(),
        wound: true,
    });
    r.queue(Command::KitPush {
        owner: VICTIM,
        kit: push.clone(),
        at: None,
    });
    r.prepare_at(&units(), 2.);
    let prefix = r.take_consequences();
    let animation: Vec<_> = prefix
        .iter()
        .filter_map(|c| match c {
            Consequence::PriorAnimation { intent, .. } => Some(*intent),
            _ => None,
        })
        .collect();
    assert_eq!(
        animation,
        [I::Play(17), I::Wound, I::Play(16), I::Recompute(0)]
    );
    assert!(matches!(
        prefix.iter().find(|c| matches!(
            c,
            Consequence::KitPushSound { .. } | Consequence::ArrivalSound { .. }
        )),
        Some(Consequence::KitPushSound { kit: 90, .. })
    ));
    assert_eq!(
        r.chains.plays.iter().map(|p| p.1).collect::<Vec<_>>(),
        [0, 133],
        "source chain producers keep push before impact"
    );
    assert_eq!(r.trails.stats()["arms"], 2);
    let mut scene = Scene::new();
    let root = scene.create_node();
    let blade = |serial, x| super::super::weapon_trail::UnitFrame {
        owner: VICTIM,
        animation_start_serial: serial,
        visible: true,
        ambient: [1.; 3],
        props: vec![crate::runtime::source_equipment::EquippedProp {
            root,
            index: 0,
            hand: 0,
            display: 100,
            bottom: Vec3::new(x, 0., 0.),
            top: Vec3::new(x, 1., 0.),
        }],
    };
    r.trails
        .after_animation(0, [blade(0, 0.)], Vec3::Z, Vec3::ZERO);
    r.trails
        .after_animation(16, [blade(1, 1.)], Vec3::Z, Vec3::ZERO);
    let ribbon = r
        .trails
        .after_animation(32, [blade(1, 2.)], Vec3::Z, Vec3::ZERO);
    assert_eq!(
        ribbon.batches[0].vertices[0].color[..3],
        [1., 0., 0.],
        "later arrival overwrote early push trail before the actual driver edge"
    );
    let mut channel = d.kit(Stage::Impact).unwrap().clone();
    channel.stage = Stage::Channel;
    channel.sound = None;
    channel.animation_id = None;
    channel.shake = None;
    channel.char_proc_slots = [None; 4];
    let mut aura = channel.clone();
    aura.stage = Stage::State;
    let aura = Arc::new(SpellVisualDefinition {
        spell_id: 701,
        kits: vec![aura],
        ..Default::default()
    });
    let mut live = units();
    live[1].auras.push(aura);
    let edge = super::super::aura_state::AuraEvent::Begin(super::super::aura_state::AuraKey {
        owner: VICTIM,
        spell_id: 701,
    });
    r.resolve_unstamped_with_loot(
        vec![(VICTIM, push)],
        vec![Command::Kit {
            owner: VICTIM,
            spell: 300,
            kit: channel,
            persistent: true,
            class: Class::Hold,
            follow_root: false,
            at: None,
        }],
        vec![],
        vec![edge],
        &live,
        &BTreeMap::new(),
        2.,
        &effects,
    );
    assert_eq!(
        r.instances.iter().map(|i| i.spell).collect::<Vec<_>>(),
        [0, 133, 300, 701]
    );
    assert_eq!(r.instances[0].stage, Stage::Cast);
    assert!(!r.instances[0].persistent && !r.instances[0].follow_root);
    assert!(r.instances.iter().take(3).all(|i| i.retiring));
    assert!(
        !r.instances[3].retiring,
        "same source slot finally belongs to the later aura producer"
    );
    assert_eq!(
        r.trails.stats()["arms"],
        2,
        "model tail cannot rearm a consumed trail"
    );
    assert_eq!(
        r.chains.plays.len(),
        2,
        "model tail cannot dispatch its chain twice"
    );
    assert!(
        r.take_consequences().iter().all(|c| !matches!(
            c,
            Consequence::KitPushSound { .. }
                | Consequence::PriorAnimation { .. }
                | Consequence::Animation { .. }
                | Consequence::Shake { .. }
        )),
        "every prepared push/arrival inline leg executes once"
    );
}
fn units() -> Vec<Unit> {
    [CASTER, VICTIM]
        .into_iter()
        .map(|owner| Unit {
            owner,
            dead: false,
            position_wow: menilla_assets::myth_to_wow(if owner == CASTER {
                Vec3::ZERO
            } else {
                Vec3::X * 10.
            }),
            auras: vec![],
            channel: 0,
            channel_object: None,
            channel_visual: None,
        })
        .collect()
}
fn actors() -> BTreeMap<RenderOwner, ActorFrame> {
    let mut scene = Scene::new();
    [CASTER, VICTIM]
        .into_iter()
        .map(|owner| {
            let at = if owner == CASTER {
                Vec3::ZERO
            } else {
                Vec3::X * 10.
            };
            (
                owner,
                ActorFrame {
                    has_body: true,
                    root: scene.create_node(),
                    world: Mat4::from_translation(at),
                    parent: None,
                    attachments: Default::default(),
                    launch: at,
                    chain_caster: at,
                    chain_targets: Default::default(),
                    release: Default::default(),
                    defense_spans: [None; 2],
                },
            )
        })
        .collect()
}
fn go(definition: Arc<SpellVisualDefinition>) -> Go {
    Go {
        at: Some(10),
        caster: Some(CASTER),
        definition,
        harmful: true,
        target_mask: 2,
        source: None,
        dest: None,
        hits: vec![VICTIM],
        misses: vec![],
        ammo_path: None,
        ammo_present: false,
    }
}
fn launch(runtime: &mut ClientSpellEffects) {
    runtime.go(
        go(definition()),
        &actors(),
        &units(),
        0.,
        &super::super::EffectsRuntime::default(),
        false,
    );
    assert_eq!(runtime.flight_inputs.len(), 1);
    runtime.take_consequences();
}
#[test]
fn pending_missile_release_samples_the_live_unit_aim_and_attachment() {
    let effects = super::super::EffectsRuntime::default();
    let live = units();
    for waits_for_marker in [true, false] {
        let mut r = ClientSpellEffects::default();
        let mut spell = definition();
        let visual = Arc::make_mut(&mut spell);
        visual.missile_attach = Some(13);
        visual.kits.push(KitDefinition {
            id: 4,
            stage: Stage::Cast,
            animation_id: Some(17),
            sound: None,
            shake: None,
            effects: vec![],
            char_proc_slots: [None; 4],
        });
        let mut cast = go(spell);
        cast.hits.clear();
        cast.misses.push((VICTIM, 2, 0));
        let mut frame = actors();
        let caster = frame.get_mut(&CASTER).unwrap();
        caster.release.owner = waits_for_marker.then_some(caster.root);
        r.go(cast, &frame, &live, 0., &effects, false);
        assert!(r.flights.is_empty());

        // Render samples a new actor set after the original GO has left the
        // command queue. The target may have moved before the release marker.
        let wanted = r.requested_owners(&live);
        frame.retain(|owner, _| wanted.contains(owner));
        assert!(r.requested_tags().contains(&13));
        let eye = Vec3::new(13., 2., 1.);
        let target = frame
            .get_mut(&VICTIM)
            .expect("the pending volley keeps its exact target in the pose sample");
        target.attachments.insert(13, Mat4::from_translation(eye));
        if waits_for_marker {
            frame
                .get_mut(&CASTER)
                .unwrap()
                .release
                .markers
                .push(Vec3::ZERO);
        }

        r.advance_flights(&frame, &live, 0.05, 0.05, &effects);
        let (&flight, _) = r.flight_inputs.first_key_value().expect("volley launched");
        assert_eq!(r.flights.get(&flight).unwrap().source.last_target, eye);
        assert!(r
            .take_consequences()
            .iter()
            .all(|effect| !matches!(effect, Consequence::Miss { .. })));
        r.advance_flights(&frame, &live, 2., 2., &effects);
        assert!(r.take_consequences().iter().any(|effect| matches!(
            effect,
            Consequence::Miss {
                caster: CASTER,
                target: VICTIM,
                spell: 133,
                code: 2,
            }
        )));
    }
}

#[test]
fn actual_arrival_hands_all_presentation_to_next_prepare_then_models_to_cut_tail() {
    let mut r = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    launch(&mut r);
    r.advance_flights(&actors(), &units(), 1., 1., &effects);
    assert!(r.flights.is_empty());
    let actual = r.take_consequences();
    assert!(
        actual
            .iter()
            .any(|e| matches!(e, Consequence::MissileStop { .. }))
    );
    assert!(actual.iter().all(|e| matches!(
        e,
        Consequence::MissileMove { .. } | Consequence::MissileStop { .. }
    )));
    assert_eq!(r.arrivals.len(), 1);
    assert!(r.instances.is_empty());
    assert_eq!(r.trails.stats()["arms"], 0);
    r.prepare_at(&units(), 2.);
    let edges = r.take_consequences();
    assert!(matches!(
        &edges[0],
        Consequence::PriorAnimation {
            owner: VICTIM,
            intent: I::Wound
        }
    ));
    assert!(edges.iter().any(|e| matches!(
        e,
        Consequence::PriorAnimation {
            owner: VICTIM,
            intent: I::Play(16)
        }
    )));
    assert!(edges.iter().any(|e| matches!(
        e,
        Consequence::PriorAnimation {
            owner: VICTIM,
            intent: I::Recompute(0)
        }
    )));
    assert_eq!(
        edges
            .iter()
            .filter(|e| matches!(e, Consequence::ArrivalSound { .. }))
            .count(),
        2
    );
    assert!(
        edges
            .iter()
            .any(|e| matches!(e, Consequence::Shake { group: 80, .. }))
    );
    assert_eq!(r.trails.stats()["arms"], 1);
    assert_eq!(r.chains.plays.len(), 1);
    r.chains.reap(VICTIM, None);
    assert_eq!(
        r.chains.plays.len(),
        1,
        "source dispatches new plays after all current rebuild/reap cuts"
    );
    assert!(
        r.instances.is_empty(),
        "the driver prefix does not attach models to the old body"
    );
    r.resolve_arrivals(2., &effects);
    assert_eq!(r.instances.len(), 1);
    assert_eq!(r.instances[0].stage, Stage::Impact);
    assert_eq!(r.instances[0].queued, 2.);
    assert!(
        r.take_consequences().is_empty(),
        "late resolution repeats no sound/animation/shake/chain/trail"
    );
    assert_eq!(r.trails.stats()["arms"], 1);
    assert_eq!(r.chains.plays.len(), 1);
    r.resolve_arrivals(2., &effects);
    assert_eq!(r.instances.len(), 1);
}
#[test]
fn arrival_owner_release_cut_and_guid_reuse_cancel_but_departed_caster_spares_live_victim() {
    for mode in 0..5 {
        let mut r = ClientSpellEffects::default();
        launch(&mut r);
        r.advance_flights(
            &actors(),
            &units(),
            1.,
            1.,
            &super::super::EffectsRuntime::default(),
        );
        r.take_consequences();
        let mut live = units();
        match mode {
            0 => r.clear(),
            1 => r.queue(Command::Release(VICTIM)),
            2 => live[1].owner.owner.allocation += 1,
            3 => r.queue(Command::ReleaseGuid {
                guid: VICTIM.guid,
                allocation: Some(VICTIM.allocation),
                at: Some(20),
            }),
            _ => {
                live.retain(|u| u.owner != CASTER);
                r.queue(Command::Release(CASTER));
            }
        }
        r.prepare_at(&live, 2.);
        assert_eq!(
            r.take_consequences()
                .iter()
                .any(|e| matches!(e, Consequence::ArrivalSound { .. })),
            mode == 4
        );
        assert_eq!(r.arrival_tail.len(), usize::from(mode == 4));
    }
}
#[test]
fn actual_ground_arrival_defers_sound_shake_and_hit_in_fifo_without_wound() {
    let mut r = ClientSpellEffects::default();
    let mut g = go(definition());
    g.target_mask = 0x40;
    g.dest = Some(menilla_assets::myth_to_wow(Vec3::X * 10.));
    let effects = super::super::EffectsRuntime::default();
    r.go(g, &actors(), &units(), 0., &effects, false);
    r.take_consequences();
    r.advance_flights(&actors(), &units(), 1., 1., &effects);
    let actual = r.take_consequences();
    assert!(
        actual
            .iter()
            .any(|e| matches!(e, Consequence::MissileStop { .. }))
    );
    assert!(actual.iter().all(|e| matches!(
        e,
        Consequence::MissileMove { .. } | Consequence::MissileStop { .. }
    )));
    assert!(matches!(
        r.arrivals.as_slice(),
        [
            routing::Arrival::Ground { .. },
            routing::Arrival::Unit { wound: false, .. }
        ]
    ));
    r.prepare_at(&units(), 2.);
    let edges = r.take_consequences();
    assert!(matches!(edges[0], Consequence::Shake { group: 81, .. }));
    assert!(matches!(
        edges[1],
        Consequence::ArrivalSoundAt { kit: 72, .. }
    ));
    assert!(!edges.iter().any(|e| matches!(
        e,
        Consequence::PriorAnimation {
            intent: I::Wound,
            ..
        }
    )));
}
#[test]
fn live_target_with_pending_body_keeps_unit_aim_but_actual_departure_lands_on_caster() {
    for departed in [false, true] {
        let mut r = ClientSpellEffects::default();
        launch(&mut r);
        let mut frames = actors();
        frames.remove(&VICTIM);
        let mut live = units();
        if departed {
            live.retain(|u| u.owner != VICTIM);
        }
        r.advance_flights(
            &frames,
            &live,
            1.,
            1.,
            &super::super::EffectsRuntime::default(),
        );
        assert!(if departed {
            matches!(
                r.arrivals.as_slice(),
                [routing::Arrival::Ground { owner: CASTER, .. }]
            )
        } else {
            matches!(
                r.arrivals.as_slice(),
                [routing::Arrival::Unit { owner: VICTIM, .. }]
            )
        });
    }
}
#[test]
fn instant_hit_stays_in_this_frame_and_retains_go_packet_place() {
    let mut d = (*definition()).clone();
    d.speed = 0.;
    let mut r = ClientSpellEffects::default();
    let g = go(Arc::new(d));
    r.queue(Command::Go(g.clone()));
    r.prepare_at(&units(), 1.);
    assert!(
        r.take_consequences()
            .iter()
            .any(|e| matches!(e, Consequence::Wound(VICTIM)))
    );
    r.go(
        g,
        &actors(),
        &units(),
        1.,
        &super::super::EffectsRuntime::default(),
        true,
    );
    assert!(r.arrivals.is_empty() && r.arrival_tail.is_empty());
    assert_eq!(r.instances.len(), 1);
    assert!(
        r.take_consequences()
            .iter()
            .any(|e| matches!(e, Consequence::KitSound { at: Some(10), .. }))
    );
}

#[test]
fn channel_clear_and_replacement_cut_prior_arrival_before_new_channel_and_aura_models() {
    use super::super::aura_state::{AuraEvent, AuraKey};
    for replacement in [false, true] {
        let mut r = ClientSpellEffects::default();
        let effects = super::super::EffectsRuntime::default();
        let mut d = (*definition()).clone();
        let state = d.kits.iter_mut().find(|k| k.stage == Stage::State).unwrap();
        state.effects.push(EffectBinding {
            stage: Stage::State,
            attachment: 20,
            effect_id: 90,
            path: "Spells\\HeldAura.mdx".into(),
        });
        let d = Arc::new(d);
        let mut live = units();
        live[1].auras.push(d.clone());
        r.auras.sync(live.iter().flat_map(aura_facts));
        r.play(
            VICTIM,
            d.spell_id,
            d.kit(Stage::State).unwrap().clone(),
            true,
            Class::Aura,
            false,
            0.,
            &effects,
            None,
        );
        let held = r.instances[0].serial;
        let mut old_channel = d.kit(Stage::State).unwrap().clone();
        old_channel.stage = Stage::Channel;
        old_channel.effects = vec![EffectBinding {
            stage: Stage::Channel,
            attachment: 23,
            effect_id: 93,
            path: "Spells\\OldChannel.mdx".into(),
        }];
        r.play(
            VICTIM,
            d.spell_id,
            old_channel,
            true,
            Class::Hold,
            false,
            0.,
            &effects,
            None,
        );
        let old_channel = r.instances[1].serial;
        r.go(go(d.clone()), &actors(), &live, 0., &effects, false);
        r.take_consequences();
        r.advance_flights(&actors(), &live, 1., 1., &effects);
        r.take_consequences();
        assert_eq!(r.arrivals.len(), 1);

        let aura = Arc::new(SpellVisualDefinition {
            spell_id: 701,
            kits: vec![KitDefinition {
                id: 4,
                stage: Stage::State,
                animation_id: None,
                sound: Some(74),
                shake: None,
                effects: vec![EffectBinding {
                    stage: Stage::State,
                    attachment: 21,
                    effect_id: 91,
                    path: "Spells\\NewAura.mdx".into(),
                }],
                char_proc_slots: [None; 4],
            }],
            ..Default::default()
        });
        live[1].auras.push(aura);
        r.prepare_at(&live, 2.);
        let mut edges = r.take_consequences();
        let mut tail = vec![Command::ChannelCut {
            owner: VICTIM,
            stop_spell: (!replacement).then_some(d.spell_id),
            reap_spell: Some(d.spell_id),
        }];
        if replacement {
            tail.push(Command::Kit {
                owner: VICTIM,
                spell: 300,
                kit: KitDefinition {
                    id: 5,
                    stage: Stage::Channel,
                    animation_id: None,
                    sound: Some(73),
                    shake: None,
                    effects: vec![EffectBinding {
                        stage: Stage::Channel,
                        attachment: 22,
                        effect_id: 92,
                        path: "Spells\\NewChannel.mdx".into(),
                    }],
                    char_proc_slots: [None; 4],
                },
                persistent: true,
                class: Class::Hold,
                follow_root: false,
                at: None,
            });
        }
        let aura_tail = std::mem::take(&mut r.aura_edges);
        assert!(matches!(
            aura_tail.as_slice(),
            [AuraEvent::Begin(AuraKey {
                owner: VICTIM,
                spell_id: 701
            })]
        ));
        r.resolve_unstamped_before_morph(tail, aura_tail, &live, &BTreeMap::new(), 2., &effects);
        edges.extend(r.take_consequences());

        let impact = r
            .instances
            .iter()
            .find(|i| i.stage == Stage::Impact)
            .unwrap();
        assert!(
            !impact.retiring,
            "source force-reap spares the prior impact's nonpersistent OneShot"
        );
        assert!(
            r.instances
                .iter()
                .find(|i| i.serial == old_channel)
                .unwrap()
                .retiring,
            "channel force-reap ends the previous persistent Hold"
        );
        assert!(
            !r.instances
                .iter()
                .find(|i| i.serial == held)
                .unwrap()
                .retiring,
            "channel Hold reap must spare the same spell's held Aura models"
        );
        let new_aura = r.instances.iter().find(|i| i.spell == 701).unwrap();
        assert!(!new_aura.retiring && new_aura.serial > impact.serial);
        if replacement {
            let channel = r.instances.iter().find(|i| i.spell == 300).unwrap();
            assert!(
                !channel.retiring
                    && channel.serial > impact.serial
                    && channel.serial < new_aura.serial,
                "new channel follows its old-spell cut and precedes the unstamped aura watch"
            );
        }
        let sounds: Vec<_> = edges
            .iter()
            .filter_map(|e| match e {
                Consequence::ArrivalSound { spell, .. } => Some((0, Some(*spell))),
                Consequence::ChannelStopSound { spell, .. } => Some((1, *spell)),
                Consequence::KitSound {
                    producer: KitSoundProducer::Channel,
                    spell,
                    ..
                } => Some((2, Some(*spell))),
                Consequence::KitSound {
                    producer: KitSoundProducer::Aura,
                    spell,
                    ..
                } => Some((3, Some(*spell))),
                _ => None,
            })
            .collect();
        let mut expected = vec![
            (0, Some(133)),
            (0, Some(133)),
            (1, (!replacement).then_some(133)),
        ];
        if replacement {
            expected.push((2, Some(300)));
        }
        expected.push((3, Some(701)));
        assert_eq!(
            sounds, expected,
            "all channel stop/play sound facts retain source producer FIFO"
        );
    }
}
#[test]
fn reflection_and_miss_stay_on_actual_tick_even_when_live_caster_body_is_pending() {
    let mut r = ClientSpellEffects::default();
    let mut g = go(definition());
    g.hits.clear();
    g.misses.push((VICTIM, 11, 0));
    let effects = super::super::EffectsRuntime::default();
    r.go(g, &actors(), &units(), 0., &effects, false);
    r.take_consequences();
    let mut frames = actors();
    frames.remove(&CASTER);
    r.advance_flights(&frames, &units(), 1., 1., &effects);
    let actual = r.take_consequences();
    assert!(
        actual
            .iter()
            .any(|e| matches!(e, Consequence::MissileStop { .. }))
    );
    assert!(
        actual
            .iter()
            .any(|e| matches!(e, Consequence::Miss { code: 11, .. }))
    );
    assert!(
        !r.flights.is_empty(),
        "reflection retains its actual missile identity and base endpoint without a model root"
    );
    assert!(r.arrivals.is_empty());
    r.advance_flights(&frames, &units(), 3., 2., &effects);
    assert!(matches!(
        r.arrivals.as_slice(),
        [routing::Arrival::Unit {
            owner: CASTER,
            wound: true,
            ..
        }]
    ));
}
#[test]
fn ground_subject_cancel_preserves_its_independent_live_hit_and_late_release_clears_ready_tail() {
    let mut r = ClientSpellEffects::default();
    let mut g = go(definition());
    g.target_mask = 0x40;
    g.dest = Some(menilla_assets::myth_to_wow(Vec3::X * 10.));
    r.go(
        g,
        &actors(),
        &units(),
        0.,
        &super::super::EffectsRuntime::default(),
        false,
    );
    r.advance_flights(
        &actors(),
        &units(),
        1.,
        1.,
        &super::super::EffectsRuntime::default(),
    );
    r.take_consequences();
    r.queue(Command::Release(CASTER));
    r.prepare_at(&units(), 2.);
    assert!(
        r.take_consequences()
            .iter()
            .all(|e| !matches!(e, Consequence::ArrivalSoundAt { .. }))
    );
    assert!(matches!(
        r.arrival_tail.as_slice(),
        [routing::Arrival::Unit { owner: VICTIM, .. }]
    ));
    r.queue(Command::Release(VICTIM));
    r.resolve_arrivals(2., &super::super::EffectsRuntime::default());
    assert!(r.instances.is_empty());
}
