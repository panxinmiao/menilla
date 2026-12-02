use super::*;
fn kit(path: &str, effect: u32, tag: u16) -> KitDefinition {
    KitDefinition {
        stage: Stage::Precast,
        id: 7,
        animation_id: None,
        sound: None,
        shake: None,
        effects: vec![EffectBinding {
            stage: Stage::Precast,
            attachment: tag,
            effect_id: effect,
            path: path.into(),
        }],
        char_proc_slots: [None; 4],
    }
}
#[test]
fn same_slot_replacement_retires_old_pool_but_other_record_same_path_coexists() {
    let mut r = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    let owner = (Owner {
        guid: 1,
        allocation: 2,
    })
    .unbound();
    r.play(
        owner,
        10,
        kit("Spells\\A.mdx", 3, 15),
        false,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    r.play(
        owner,
        11,
        kit("Spells\\A.mdx", 4, 15),
        false,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    r.play(
        owner,
        12,
        kit("Spells\\A.mdx", 3, 15),
        false,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    assert!(r.instances[0].retiring);
    assert!(!r.instances[1].retiring);
    assert!(!r.instances[2].retiring);
}

#[test]
fn melee_blood_direct_model_follows_morph_tail_without_inventing_other_kit_channels() {
    let owner = Owner {
        guid: 1,
        allocation: 2,
    }
    .unbound();
    let effects = super::super::EffectsRuntime::default();
    let mut runtime = ClientSpellEffects::default();
    let mut morph = kit("Spells\\SameRecord.mdx", 33, 25);
    morph.stage = Stage::Impact;
    let blood = morph.effects[0].clone();
    runtime.queue(Command::MeleeBlood {
        owner,
        effect: blood.clone(),
    });
    assert!(runtime.requested_owners(&[]).contains(&owner));
    assert!(runtime.requested_tags().contains(&25));
    // This is the production post-aura resolver, after all packet cuts. Even
    // though the native blood request was queued before prepare's morph pass,
    // source producer order makes blood the final AddEffect slot replacement.
    runtime.resolve_post_aura(vec![(owner, 99, morph)], vec![(owner, blood)], 7., &effects);
    assert_eq!(runtime.instances.len(), 2);
    assert!(runtime.instances[0].retiring);
    assert_eq!(runtime.instances[0].spell, 99);
    assert!(!runtime.instances[1].retiring);
    assert_eq!(runtime.instances[1].spell, 0);
    assert_eq!(runtime.instances[1].owner, Some(owner));
    assert!(!runtime.instances[1].persistent);
    assert!(
        runtime.take_consequences().is_empty(),
        "blood has no animation, sound, shake, chain or CharProc kit legs"
    );
}
#[test]
fn go_reap_spares_aura_and_state_channel_but_cancels_pending_precast_without_model_resurrection() {
    let mut r = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    let owner = (Owner {
        guid: 1,
        allocation: 2,
    })
    .unbound();
    r.play(
        owner,
        10,
        kit("Spells\\A.mdx", 3, 15),
        true,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    let mut state = kit("Spells\\B.mdx", 4, 15);
    state.stage = Stage::State;
    state.effects[0].stage = Stage::State;
    r.play(
        owner,
        10,
        state,
        true,
        Class::Aura,
        false,
        0.,
        &effects,
        None,
    );
    r.reap(owner, 10, Class::Hold, false);
    assert!(r.instances[0].retiring);
    assert!(!r.instances[1].retiring);
    r.reap(owner, 10, Class::Aura, true);
    assert!(r.instances[1].retiring);
}

fn clock_model() -> kernel::Model {
    kernel::Model {
        path: "Spells\\Clock.mdx".into(),
        bounds: None,
        owner_reach: 0.,
        meshes: vec![],
        skeleton: Default::default(),
        globals: vec![],
        animations: vec![],
        idle_seq: None,
        emitters: vec![],
        ribbons: vec![],
    }
}
#[test]
fn hidden_parent_parks_pools_but_never_parks_model_clock_or_oneshot_expiry() {
    let owner = (Owner {
        guid: 7,
        allocation: 8,
    })
    .unbound();
    let mut scene = Scene::new();
    let root = scene.create_node();
    let actors = BTreeMap::from([(
        owner,
        ActorFrame {
            has_body: true,
            root,
            world: Mat4::IDENTITY,
            parent: Some(ParentFrame {
                alpha: 1.,
                visible: false,
            }),
            attachments: BTreeMap::from([(15, Mat4::IDENTITY)]),
            launch: Vec3::ZERO,
            chain_caster: Vec3::ZERO,
            chain_targets: Default::default(),
            release: Default::default(),
            defense_spans: [None; 2],
        },
    )]);
    let effects = super::super::EffectsRuntime::default();
    let mut r = ClientSpellEffects::default();
    let path = "Spells\\Clock.mdx";
    r.models.insert(key(path), Arc::new(clock_model()));
    r.play(
        owner,
        10,
        kit(path, 1, 15),
        true,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    r.draw(&actors, 0., 0., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    r.draw(&actors, 2., 2., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    assert_eq!(
        r.instances[0].age, 2.,
        "hidden parent does not pause the source model/global clock"
    );
    r.play(
        owner,
        11,
        kit(path, 2, 15),
        false,
        Class::Hold,
        false,
        2.,
        &effects,
        None,
    );
    r.draw(&actors, 2., 0., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    r.draw(&actors, 4., 2., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    assert!(
        r.instances.iter().all(|i| i.persistent),
        "culled one-shot still expires on its actual host lifetime"
    );
}

#[test]
fn hidden_owner_pool_parks_until_reaped_then_drains_without_the_dead_alpha_link() {
    use benilla_formats as bf;
    let owner = (Owner {
        guid: 7,
        allocation: 8,
    })
    .unbound();
    let mut scene = Scene::new();
    let root = scene.create_node();
    let mut actors = BTreeMap::from([(
        owner,
        ActorFrame {
            has_body: true,
            root,
            world: Mat4::IDENTITY,
            parent: Some(ParentFrame {
                alpha: 1.,
                visible: true,
            }),
            attachments: BTreeMap::from([(15, Mat4::IDENTITY)]),
            launch: Vec3::ZERO,
            chain_caster: Vec3::ZERO,
            chain_targets: Default::default(),
            release: Default::default(),
            defense_spans: [None; 2],
        },
    )]);
    let mut model = clock_model();
    model.emitters.push(kernel::Emitter {
        source: bf::ParticleEmitterDef {
            flags: 0,
            position: [0.; 3],
            bone: 0,
            shape: bf::ParticleShape::Plane,
            blend: bf::ParticleBlend::Alpha,
            lit: false,
            geometry_model: None,
            recursion_model: None,
            texture: Some("fixture.blp".into()),
            tile_rows: 1,
            tile_cols: 1,
            head_tail: 0,
            timing: bf::EmitTiming::constant(20.),
            params: bf::EmitParams::constant(bf::ParamsNow {
                lifespan: 0.2,
                ..Default::default()
            }),
            drag: 0.,
            tail_time: 0.,
            angular_velocity_min: [0.; 3],
            angular_velocity_max: [0.; 3],
            inherit_scale: 0.,
            follow_speed1: 0.,
            follow_scale1: 0.,
            follow_speed2: 0.,
            follow_scale2: 0.,
            twinkle_speed: 0.,
            twinkle_percent: 1.,
            twinkle_min: 0.,
            twinkle_max: 0.,
            spline: bf::SplineData::new(vec![]),
            spin: 0.,
            over_life: bf::OverLife {
                mid: 0.5,
                color: [[1.; 4]; 3],
                scale: [0.2; 3],
                head_cells: [bf::CellRamp::new(0, 0); 2],
                tail_cells: [bf::CellRamp::new(0, 0); 2],
                repeat: [1.; 2],
            },
        },
        texture: 0,
        geometry: None,
        children: vec![],
    });
    let effects = super::super::EffectsRuntime::default();
    let mut r = ClientSpellEffects::default();
    let path = "Spells\\Clock.mdx";
    r.models.insert(key(path), Arc::new(model));
    r.play(
        owner,
        10,
        kit(path, 1, 15),
        true,
        Class::Hold,
        false,
        0.,
        &effects,
        None,
    );
    r.draw(&actors, 0., 0., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    r.draw(&actors, 0.1, 0.1, None, Vec3::Z, Vec3::ZERO, None, &|_| {
        None
    })
    .unwrap();
    let pool = &r.instances[0].pools[0];
    assert!(!pool.particles.is_empty());
    let count = pool.particles.len();
    let particle_age = pool.particles[0].age;
    actors.get_mut(&owner).unwrap().parent = Some(ParentFrame {
        alpha: 0.,
        visible: false,
    });
    r.draw(&actors, 1.1, 1., None, Vec3::Z, Vec3::ZERO, None, &|_| None)
        .unwrap();
    assert_eq!(r.instances[0].pools[0].particles.len(), count);
    assert_eq!(r.instances[0].pools[0].particles[0].age, particle_age);
    r.reap(owner, 10, Class::Hold, true);
    assert!(r.instances[0].retiring);
    assert_eq!(r.instances[0].owner, None);
    assert_eq!(r.instances[0].alpha, 1.);
    r.draw(&actors, 1.4, 0.3, None, Vec3::Z, Vec3::ZERO, None, &|_| {
        None
    })
    .unwrap();
    assert!(
        r.instances.is_empty(),
        "source orphan pools must keep aging to empty after their alpha/visibility owner is gone"
    );
}

#[test]
fn authored_first_sequence_deadline_and_stand_hold_clock_are_distinct() {
    let clip = |anim_id, seq_index, duration| benilla_formats::ModelAnimation {
        anim_id,
        seq_index,
        start_ms: 0,
        end_ms: (duration * 1000.) as u32,
        duration,
        looping: false,
        move_speed: 0.,
        blend_time: 0.,
        bounds_center: [0.; 3],
        bounds_radius: 0.,
        bounds_min: [0.; 3],
        bounds_max: [0.; 3],
        frequency: 0,
        variation_next: None,
        min_replay: 0,
        max_replay: 0,
        bones: vec![],
        events: vec![],
    };
    let mut model = clock_model();
    model.animations = vec![clip(144, 0, 0.2), clip(0, 1, 2.)];
    assert_eq!(
        model.lifetime_span(),
        0.2,
        "source first_seq_span controls flash teardown"
    );
    assert_eq!(
        model.birth_span(),
        2.,
        "source Stand animation still owns the State to Hold handover"
    );
}

#[test]
fn physical_bank_rebind_keeps_post_cut_commands_and_rebases_from_original_local_textures() {
    let pixel = |v| FxTexture {
        width: 1,
        height: 1,
        rgba: vec![v, v, v, 255],
        mipmaps: vec![],
    };
    let ready = Prepared {
        model: None,
        paths: vec![String::new(), "Textures\\Beam.blp".into()],
        textures: vec![pixel(255), pixel(90)],
    };
    let mut r = ClientSpellEffects::default();
    r.request("Textures\\Beam.blp");
    let mut before = super::super::EffectsRuntime::default();
    before.merge_client_textures(
        &[String::new(), "Textures\\Old.blp".into()],
        &[pixel(255), pixel(10)],
    );
    r.bind_decoded(key("Textures\\Beam.blp"), &ready, &mut before);
    r.decoded.insert(key("Textures\\Beam.blp"), ready);
    assert_eq!(r.texture_ids[&key("Textures\\Beam.blp")], 2);
    r.queue(Command::Kit {
        owner: (Owner {
            guid: 1,
            allocation: 2,
        })
        .unbound(),
        spell: 10,
        kit: kit("Spells\\AfterCut.mdx", 3, 15),
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(7),
    });
    r.rebind_bank();
    assert_eq!(
        r.pending.len(),
        1,
        "physical replacement cannot consume a post-cut source command"
    );
    assert!(r.texture_ids.is_empty());
    let mut next = super::super::EffectsRuntime::default();
    next.merge_client_textures(
        &[
            String::new(),
            "Textures\\NewA.blp".into(),
            "Textures\\NewB.blp".into(),
        ],
        &[pixel(255), pixel(20), pixel(30)],
    );
    r.receive(&mut next);
    assert_eq!(
        r.texture_ids[&key("Textures\\Beam.blp")],
        3,
        "the same decoded BLP has a fresh index in the new world's bank"
    );
    assert_eq!(r.requested.len(), 1, "rebind does not repeat MPQ decoding");
    assert_eq!(r.pending.len(), 1);
}
#[test]
fn instant_hit_animation_is_prepared_before_the_driver_and_not_reemitted_by_render() {
    let target = (Owner {
        guid: 2,
        allocation: 3,
    })
    .unbound();
    let mut d = SpellVisualDefinition::default();
    d.spell_id = 10;
    d.speed = 0.;
    let mut impact = kit("unused", 1, 15);
    impact.effects.clear();
    impact.stage = Stage::Impact;
    impact.animation_id = Some(8);
    let mut state = impact.clone();
    state.stage = Stage::State;
    state.animation_id = Some(0);
    d.kits = vec![impact, state];
    let go = Go {
        at: Some(1),
        caster: None,
        definition: Arc::new(d),
        harmful: true,
        target_mask: 2,
        source: None,
        dest: None,
        hits: vec![target],
        misses: vec![],
        ammo_path: None,
        ammo_present: false,
    };
    let units = [Unit {
        owner: target,
        dead: false,
        position_wow: [0.; 3],
        auras: vec![],
        channel: 0,
        channel_object: None,
        channel_visual: None,
    }];
    let mut r = ClientSpellEffects::default();
    r.queue(Command::Go(go.clone()));
    r.prepare(&units);
    assert!(
        matches!(&r.take_consequences()[..],[Consequence::Animation{owner:a,intent:menilla_assets::spell_visual::AnimationIntent::Wound},Consequence::Animation{owner:b,intent:menilla_assets::spell_visual::AnimationIntent::Recompute(0)},Consequence::Wound(c)] if *a==target&&*b==target&&*c==target)
    );
    assert!(r.inline_prepared.contains(&0));
    r.go(
        go,
        &BTreeMap::new(),
        &units,
        0.,
        &super::super::EffectsRuntime::default(),
        true,
    );
    assert!(
        r.take_consequences().is_empty(),
        "render neither queues a second driver pass nor rearms an already consumed animation/trail"
    );
}

#[test]
fn morph_replay_animation_follows_aura_election_and_trail_arms_once_before_the_driver() {
    let owner = (Owner {
        guid: 1,
        allocation: 2,
    })
    .unbound();
    let mut state = kit("unused", 1, 15);
    state.effects.clear();
    state.stage = Stage::State;
    state.animation_id = Some(0);
    let aura = Arc::new(SpellVisualDefinition {
        spell_id: 10,
        kits: vec![state],
        ..Default::default()
    });
    let units = [Unit {
        owner,
        dead: false,
        position_wow: [0.; 3],
        auras: vec![aura],
        channel: 0,
        channel_object: None,
        channel_visual: None,
    }];
    let mut replay = kit("unused", 2, 15);
    replay.stage = Stage::Impact;
    replay.animation_id = Some(16);
    replay.effects.clear();
    replay.char_proc_slots[0] = Some(menilla_assets::spell_visual::CharProcDefinition {
        ty: 8,
        params: [0x00ff_0000 as f32, 0., 600., 100.],
    });
    let mut runtime = ClientSpellEffects::default();
    runtime.queue(Command::MorphReplay {
        owner,
        spell: 11,
        kit: replay,
    });
    runtime.prepare(&units);
    let consequences = runtime.take_consequences();
    assert!(
        matches!(&consequences[..], [Consequence::AuraBodyBegin{..}, Consequence::Animation{owner:o,
        intent:menilla_assets::spell_visual::AnimationIntent::Play(16)}] if *o == owner)
    );
    assert_eq!(runtime.trails.stats()["arms"], 1);
    runtime.prepare(&units);
    assert!(
        runtime.take_consequences().is_empty(),
        "one election/early pass per source frame"
    );
    assert_eq!(runtime.trails.stats()["arms"], 1);
}

#[test]
fn ordinary_cast_arms_only_the_first_source_trail_before_its_own_animation_edge() {
    let owner = (Owner {
        guid: 1,
        allocation: 2,
    })
    .unbound();
    let units = [Unit {
        owner,
        dead: false,
        position_wow: [0.; 3],
        auras: vec![],
        channel: 0,
        channel_object: None,
        channel_visual: None,
    }];
    let mut cast = kit("unused", 1, 15);
    cast.stage = Stage::Cast;
    cast.effects.clear();
    cast.animation_id = Some(17);
    for (slot, rgb) in [0xff0000, 0x00ff00].into_iter().enumerate() {
        cast.char_proc_slots[slot] = Some(menilla_assets::spell_visual::CharProcDefinition {
            ty: 8,
            params: [rgb as f32, 0., 600., 100.],
        });
    }
    let mut runtime = ClientSpellEffects::default();
    runtime.queue(Command::Kit {
        owner,
        spell: 10,
        kit: cast,
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(1),
    });
    runtime.prepare(&units);
    assert!(
        runtime.take_consequences().is_empty(),
        "the ordinary cast's animation remains session-owned"
    );
    let mut scene = Scene::new();
    let root = scene.create_node();
    let blade = |serial, x| super::super::weapon_trail::UnitFrame {
        owner,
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
    runtime
        .trails
        .after_animation(0, [blade(0, 0.)], Vec3::Z, Vec3::ZERO);
    runtime
        .trails
        .after_animation(16, [blade(1, 1.)], Vec3::Z, Vec3::ZERO);
    let drawn = runtime
        .trails
        .after_animation(32, [blade(1, 2.)], Vec3::Z, Vec3::ZERO);
    assert_eq!(drawn.batches.len(), 1);
    assert_eq!(
        drawn.batches[0].vertices[0].color[..3],
        [1., 0., 0.],
        "source trail_proc chooses the first valid slot, not a later overwrite"
    );
    assert_eq!(runtime.trails.stats()["arms"], 1);
}

#[test]
fn direct_loot_clocks_repeat_unit_stand_keep_corpse_loop_bit_and_reap_real_decay() {
    fn clip(id: u16, slot: usize, looping: bool) -> benilla_formats::ModelAnimation {
        benilla_formats::ModelAnimation {
            anim_id: id,
            seq_index: slot,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.,
            looping,
            move_speed: 0.,
            blend_time: 0.,
            bounds_center: [0.; 3],
            bounds_radius: 0.,
            bounds_min: [0.; 3],
            bounds_max: [1.; 3],
            frequency: 1,
            variation_next: None,
            min_replay: 0,
            max_replay: 0,
            bones: vec![],
            events: vec![],
        }
    }
    let mut scene = Scene::new();
    let logical = Owner {
        guid: 1,
        allocation: 2,
    };
    let unit = logical.at_entity(scene.create_node());
    let corpse = logical.at_entity(scene.create_node());
    let mut runtime = ClientSpellEffects::default();
    let effects = super::super::EffectsRuntime::default();
    let path = "Spells\\Clock.mdx";
    for (owner, is_unit) in [(unit, true), (corpse, false)] {
        runtime.resolve_loot(
            Command::LootSparkle {
                owner,
                effect: 11,
                path: path.into(),
                unit: is_unit,
                at: None,
            },
            0.,
            &effects,
        );
    }
    assert!(
        runtime.take_consequences().is_empty(),
        "direct AddEffect does not invent kit sound/animation/shake/procs"
    );
    let mut model = clock_model();
    model.animations = vec![clip(0, 0, false), clip(158, 1, true), clip(159, 2, false)];
    for (index, time) in [(0, 0.25), (1, 1.)] {
        let instance = &mut runtime.instances[index];
        assert_eq!(
            (
                instance.spell,
                instance.persistent,
                instance.class,
                instance.binding.attachment
            ),
            (u32::MAX, true, Class::Hold, 0x13)
        );
        let source = kernel::InstanceSource {
            object_clock: None,
            age: 1.25,
            duration: 1.,
            decay_age: None,
            stage: instance.stage,
            hold_birth: false,
        };
        let (sample, clock) = model.clock(&source);
        assert_eq!(sample.unwrap().anim_id, 0, "loot never hands over to Hold");
        assert!((clock - time).abs() < 0.0001);
        instance.attached = true;
    }
    runtime.models.insert(key(path), Arc::new(model));
    runtime.resolve_loot(
        Command::LootReap {
            owner: unit,
            at: None,
        },
        1.25,
        &effects,
    );
    assert_eq!(runtime.instances[0].decay, Some(0.));
    assert!(!runtime.instances[0].retiring);
    assert_eq!(
        runtime.instances[1].decay, None,
        "same allocation's other actual entity is independent"
    );
    runtime.rebuild_models(corpse, false, 1.25, &effects);
    assert!(
        runtime
            .instances
            .iter()
            .all(|instance| instance.owner != Some(corpse)),
        "display records rebuild drops loot; its dedicated producer must hang it again"
    );
}
