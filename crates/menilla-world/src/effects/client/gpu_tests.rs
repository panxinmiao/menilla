//! Installed-data GPU proof of the generic CEffect/CMissile host. The test
//! routes the same authored definitions/commands as Native; it is not a login,
//! server damage simulation or a whole-map rendering acceptance test.
use super::*;
use menilla_assets::{
    SharedSceneClock,
    appearance::client::{self, ClientAppearanceRequest},
    material_animation::ModelAnimationKind,
    source_attachments::{Endpoint, SourceEndpoints},
    spell_visual::SourceSpellCatalog,
};
use myth::{
    renderer::{
        RenderPath,
        graph::core::{GraphBlackboard, HookStage},
    },
    resources::AntiAliasingMode,
};
use std::time::{Duration, Instant};
const SIZE: u32 = 192;

fn actors(
    engine: &Engine,
    roots: &[(RenderOwner, NodeHandle)],
    endpoints: &SourceEndpoints,
    defs: &[Arc<SpellVisualDefinition>],
) -> BTreeMap<RenderOwner, ActorFrame> {
    let scene = engine.scene_manager.active_scene().unwrap();
    let mut tags: BTreeSet<_> = defs
        .iter()
        .flat_map(|d| {
            d.bindings
                .iter()
                .map(|b| b.attachment)
                .chain(d.missile_attach)
        })
        .collect();
    tags.extend([15, 16, 19]);
    roots
        .iter()
        .map(|&(owner, root)| {
            let world = Mat4::from(scene.world_transform(root).unwrap());
            let attachments = tags
                .iter()
                .filter(|&&t| t != benilla_formats::WORLD_EFFECT_TAG)
                .map(|&t| {
                    (
                        t,
                        endpoints
                            .sample(scene, root, Endpoint::Spell(t))
                            .unwrap()
                            .matrix,
                    )
                })
                .collect();
            let launch = endpoints
                .sample(scene, root, Endpoint::MissileLaunch)
                .unwrap()
                .matrix
                .w_axis
                .truncate();
            (
                owner,
                ActorFrame {
                    has_body: true,
                    root,
                    world,
                    parent: ParentFrame::from_scene(scene, root, 1.),
                    attachments,
                    launch,
                    chain_caster: endpoints
                        .sample(scene, root, Endpoint::ChainCaster)
                        .unwrap()
                        .matrix
                        .w_axis
                        .truncate(),
                    chain_targets: tags
                        .iter()
                        .copied()
                        .chain([34])
                        .map(|tag| {
                            (
                                tag,
                                endpoints
                                    .sample(scene, root, Endpoint::ChainTarget(Some(tag)))
                                    .unwrap()
                                    .matrix
                                    .w_axis
                                    .truncate(),
                            )
                        })
                        .collect(),
                    defense_spans: [None; 2],
                    release: crate::runtime::actor_pose::MissileReleaseFrame {
                        owner: Some(root),
                        fallback: Some(launch),
                        ..Default::default()
                    },
                },
            )
        })
        .collect()
}
fn render(
    engine: &mut Engine,
    effects: &mut super::super::EffectsRuntime,
    runtime: &mut ClientSpellEffects,
    chain: Arc<Chain>,
    actors: &BTreeMap<RenderOwner, ActorFrame>,
    units: &[Unit],
    now: f64,
    dt: f32,
) -> Vec<u8> {
    render_with_routing(
        engine, effects, runtime, chain, actors, units, now, dt, None,
    )
}
fn render_with_routing(
    engine: &mut Engine,
    effects: &mut super::super::EffectsRuntime,
    runtime: &mut ClientSpellEffects,
    chain: Arc<Chain>,
    actors: &BTreeMap<RenderOwner, ActorFrame>,
    units: &[Unit],
    now: f64,
    dt: f32,
    routing: Option<&kernel::routing::RoutingFrame<'_>>,
) -> Vec<u8> {
    engine.update(dt);
    let scene = engine.scene_manager.active_scene().unwrap();
    let (transform, camera) = scene.main_camera_bundle().unwrap();
    let eye = transform.position;
    let target = eye + transform.rotation * Vec3::NEG_Z;
    let vp = camera
        .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
            transform.rotation,
            eye,
        ))
        .unwrap();
    effects.begin_deferred_frame();
    effects.prepare_frame(vp, eye, target, None);
    runtime
        .frame(
            chain,
            effects,
            units,
            actors,
            now,
            dt,
            routing,
            eye,
            target,
            None,
            &|_| None,
        )
        .unwrap();
    effects.finish_deferred_frame();
    assert_eq!(
        effects.frame_publications, 1,
        "one final source draw heap upload per frame"
    );
    engine
        .compose_frame()
        .unwrap()
        .add_custom_pass(HookStage::BeforePostProcess, |graph, bb| {
            let (mut color, mut depth) = (bb.scene_color.unwrap(), bb.scene_depth);
            let (far, near) = effects.passes();
            for pass in [far, near] {
                let paint = pass.capture_paint();
                (color, depth) = pass
                    .wire_published_gamma_hdr(paint, graph, color, depth)
                    .expect("shared source HDR/depth");
            }
            GraphBlackboard {
                scene_color: Some(color),
                scene_depth: depth,
                ..bb
            }
        })
        .render();
    engine.readback_pixels().unwrap()
}
fn delta(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 4))
        .count()
}
fn save(name: &str, pixels: &[u8]) {
    let Ok(directory) = std::env::var("MENILLA_SPELL_FX_EVIDENCE") else {
        return;
    };
    let directory = std::path::Path::new(&directory);
    std::fs::create_dir_all(directory).unwrap();
    let mut ppm = format!("P6\n{SIZE} {SIZE}\n255\n").into_bytes();
    for p in pixels.chunks_exact(4) {
        ppm.extend_from_slice(&p[..3]);
    }
    std::fs::write(directory.join(format!("{name}.ppm")), ppm).unwrap();
}
#[test]
#[ignore = "requires installed read-only WoW MPQs and a native headless GPU"]
fn installed_generic_spell_host_draws_authored_precast_aura_missile_and_impact() {
    let data = benilla_formats::wow_data().expect("installed WoW MPQ Data");
    let mut chain = Chain::open(&data).unwrap();
    let catalog = SourceSpellCatalog::load(&mut chain).unwrap();
    let fire = catalog.resolve(133, None).unwrap();
    let armor = catalog.resolve(168, None).unwrap();
    assert!(fire.speed > 0. && fire.missile_path.is_some());
    assert!(
        fire.kit(Stage::Precast)
            .is_some_and(|k| !k.effects.is_empty())
    );
    // Frost Armor's actual visual may be a cast-only flash: occupancy never
    // invents a permanent armor model. Pick an authored state for that lane.
    let shield = catalog.resolve(17, None).unwrap();
    assert!(
        shield
            .kit(Stage::State)
            .is_some_and(|k| !k.effects.is_empty())
    );
    let lightning = catalog.resolve(421, None).unwrap();
    let drain = catalog.resolve(689, None).unwrap();
    let blizzard = catalog.resolve(10, None).unwrap();
    assert!(
        blizzard.shard.is_some(),
        "actual DynamicObject type-9 area kit"
    );
    let levelup = catalog
        .visuals()
        .hardcoded_effect("HARDCODED Unit Level Up")
        .map(|(id, path)| (id, path.to_owned()))
        .expect("actual named level-up effect");
    let blood_table = benilla_formats::load_blood_catalog(&mut chain).unwrap();
    let creature_table = benilla_formats::load_creature_catalog(&mut chain).unwrap();
    let display = benilla_formats::CharCreateCatalog::load(&mut chain)
        .unwrap()
        .body_display(1, 0)
        .unwrap();
    let blood_request = super::super::blood::BloodRequest {
        victim: 1,
        display,
        victim_position: Vec3::ZERO,
        victim_rotation: Quat::IDENTITY,
        attacker_position: Some(Vec3::NEG_Z),
        damage: 12.,
        connected: true,
        crushing: false,
    };
    let blood = super::super::blood::resolve_with_catalog(
        &blood_table,
        &creature_table,
        catalog.visuals(),
        2,
        blood_request,
    )
    .expect("actual Human blood record");
    assert!(
        super::super::blood::resolve_with_catalog(
            &blood_table,
            &creature_table,
            catalog.visuals(),
            0,
            blood_request
        )
        .is_none(),
        "source violence0 refuses the blood model"
    );
    let body = client::prepare(
        &mut chain,
        r"Character\Human\Male\HumanMale.mdx",
        &ClientAppearanceRequest {
            race: 1,
            sex: 0,
            sheath: 1,
            ..Default::default()
        },
    )
    .unwrap()
    .decoded;
    let rig = body.source_rig.as_ref().unwrap();
    let path = benilla_formats::m2_file_name(body.metadata["source_m2"].as_str().unwrap()).unwrap();
    let endpoints = SourceEndpoints::read(&chain.read(&path).unwrap(), &rig.skeleton).unwrap();
    let chain = Arc::new(chain);
    let mut engine = Engine::new(
        RendererInitConfig::default(),
        RendererSettings {
            path: RenderPath::HighFidelity,
            ..Default::default()
        },
    );
    pollster::block_on(engine.init_headless(SIZE, SIZE, None)).unwrap();
    let published = menilla_assets::publish_decoded_appearance(
        &engine.assets,
        "real Human Mage spell host",
        &body,
    )
    .unwrap();
    let clock = SharedSceneClock::default();
    let scene = engine.scene_manager.create_active();
    crate::presentation::SourceGammaPresentation::configure_tone_mapping(scene);
    scene.bloom.set_enabled(false);
    scene.ssao.set_enabled(false);
    scene.ssgi.set_enabled(false);
    scene.ssr.set_enabled(false);
    scene.ssss.set_enabled(false);
    scene.set_background_color(0., 0., 0.);
    let mut lens = Camera::new_perspective(45., 1., 0.1);
    lens.set_aa_mode(AntiAliasingMode::None);
    let camera = scene.add_camera(lens);
    scene
        .edit_node(camera)
        .set_position(3., 2.2, 7.)
        .look_at(Vec3::new(1.5, 1., 0.));
    scene.active_camera = Some(camera);
    let owner = (Owner {
        guid: 1,
        allocation: 10,
    })
    .at_entity(scene.create_node());
    let target = (Owner {
        guid: 2,
        allocation: 11,
    })
    .at_entity(scene.create_node());
    scene.push_root_node(owner.entity.unwrap());
    scene.push_root_node(target.entity.unwrap());
    let mut roots = Vec::new();
    for (who, x) in [(owner, 0.), (target, 3.)] {
        let root = scene.instantiate(
            engine
                .assets
                .prefabs
                .get(published.handle)
                .unwrap()
                .as_ref(),
        );
        let entity = who.entity.unwrap();
        scene.attach(root, entity);
        scene.edit_node(entity).set_position(x, 0., 0.);
        published
            .attach_runtime(
                scene,
                &engine.assets,
                root,
                camera,
                clock.clone(),
                ModelAnimationKind::Unit,
            )
            .unwrap();
        roots.push((who, root));
    }
    engine.update(0.);
    let definitions = [
        fire.clone(),
        armor.clone(),
        shield.clone(),
        lightning.clone(),
        drain.clone(),
        blizzard.clone(),
    ];
    let frames = actors(&engine, &roots, &endpoints, &definitions);
    let mut units = vec![
        Unit {
            owner,
            dead: false,
            position_wow: [0.; 3],
            auras: vec![],
            channel: 0,
            channel_object: None,
            channel_visual: None,
        },
        Unit {
            owner: target,
            dead: false,
            position_wow: [0., -3., 0.],
            auras: vec![],
            channel: 0,
            channel_object: None,
            channel_visual: None,
        },
    ];
    let mut effects = super::super::EffectsRuntime::default();
    let mut runtime = ClientSpellEffects::default();
    for definition in &definitions {
        for kit in &definition.kits {
            if let Some(proc) = kit.chain_proc() {
                let effect = catalog
                    .visuals()
                    .chain_effect(proc.effect_id)
                    .unwrap()
                    .clone();
                runtime.request(&effect.texture);
                runtime.configure_chain(
                    definition.spell_id,
                    proc,
                    effect,
                    definition.missile_attach,
                );
            }
        }
    }
    runtime.request(&blood.effect.path);
    runtime.request(&levelup.1);
    runtime.request(&blizzard.shard.as_ref().unwrap().path);
    // Start the real CPU worker before requesting the authored beam texture.
    runtime.warm(chain.clone(), definitions);
    let start = Instant::now();
    while runtime.models.len() + runtime.texture_ids.len() + runtime.failed.len()
        < runtime.requested.len()
    {
        runtime.receive(&mut effects);
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "MPQ FX worker bounded: {}",
            runtime.diagnostics()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        runtime.failed.is_empty(),
        "authored M2 load errors: {:?}",
        runtime.failed
    );
    let model_event_inventory: Vec<_> = runtime
        .models
        .values()
        .map(|model| {
            serde_json::json!({
                "path":model.path,
                "sequences":model.animations.iter().map(|clip|serde_json::json!({
                    "anim_id":clip.anim_id,"seq_index":clip.seq_index,"duration":clip.duration,
                    "events":clip.events.iter().map(|event|serde_json::json!({
                        "ident":String::from_utf8_lossy(&event.ident),"data":event.data,
                        "time":event.time,"bone":event.bone,"position":event.position
                    })).collect::<Vec<_>>()
                })).collect::<Vec<_>>()
            })
        })
        .collect();
    eprintln!(
        "installed_effect_model_events={}",
        serde_json::to_string(&model_event_inventory).unwrap()
    );
    if let Some(directory) = std::env::var_os("MENILLA_SPELL_FX_EVIDENCE") {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            std::path::Path::new(&directory).join("model-event-inventory.json"),
            serde_json::to_vec_pretty(&model_event_inventory).unwrap(),
        )
        .unwrap();
    }
    let baseline = render(
        &mut engine,
        &mut effects,
        &mut runtime,
        chain.clone(),
        &frames,
        &units,
        0.,
        0.,
    );
    save("baseline", &baseline);
    runtime.queue(Command::Kit {
        owner,
        spell: 133,
        kit: fire.kit(Stage::Precast).unwrap().clone(),
        persistent: true,
        class: Class::Hold,
        follow_root: false,
        at: Some(1),
    });
    let mut now = 0.;
    let mut precast = baseline.clone();
    let mut precast_delta = 0;
    for _ in 0..24 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > precast_delta {
            precast_delta = d;
            precast = pixels;
        }
    }
    assert!(
        precast_delta > 24,
        "real precast reaches GPU pixels: {precast_delta} {}",
        runtime.diagnostics()
    );
    save("precast", &precast);
    runtime.queue(Command::Reap {
        owner,
        spell: 133,
        force: false,
        class: Class::Hold,
        at: None,
    });
    runtime.queue(Command::StopSound {
        owner,
        spell: Some(133),
        at: Some(2),
    });
    runtime.queue(Command::Kit {
        owner,
        spell: 133,
        kit: fire.kit(Stage::Cast).unwrap().clone(),
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(2),
    });
    runtime.queue(Command::Go(Go {
        at: Some(2),
        caster: Some(owner),
        definition: fire.clone(),
        harmful: true,
        target_mask: 2,
        source: None,
        dest: None,
        hits: vec![target],
        misses: vec![],
        ammo_path: None,
        ammo_present: false,
    }));
    let mut saw_flight = false;
    let mut saw_impact = false;
    let mut saw_missile_draw = false;
    let mut saw_impact_draw = false;
    let mut flight_delta = 0;
    let mut impact_delta = 0;
    let mut arrival_tick = None;
    let mut impact_tick = None;
    for tick in 0..100 {
        let pending_arrival = !runtime.arrivals.is_empty();
        now += 1. / 120.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 120.,
        );
        if !runtime.flight_inputs.is_empty() {
            saw_flight = true;
            saw_missile_draw |= runtime
                .flight_models
                .values()
                .any(|s| runtime.drawn_serials.contains(s));
            let d = delta(&baseline, &pixels);
            if d > flight_delta {
                flight_delta = d;
                save("missile", &pixels);
            }
        }
        let events = runtime.take_consequences();
        if !runtime.arrivals.is_empty() {
            assert!(!pending_arrival);
            arrival_tick = Some(tick);
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, Consequence::MissileStop { .. }))
            );
            assert!(
                !runtime.instances.iter().any(|i| i.stage == Stage::Impact),
                "physical arrival only hands off a message, before any authored impact attachment"
            );
        }
        if events
            .iter()
            .any(|e| matches!(e,Consequence::PriorAnimation { owner, intent: menilla_assets::spell_visual::AnimationIntent::Wound } if *owner==target))
        {
            assert!(pending_arrival);
            impact_tick = Some(tick);
            saw_impact = true;
        }
        if saw_impact {
            saw_impact_draw |= runtime
                .instances
                .iter()
                .any(|i| i.stage == Stage::Impact && runtime.drawn_serials.contains(&i.serial));
            let d = delta(&baseline, &pixels);
            if d > impact_delta {
                impact_delta = d;
                save("impact", &pixels);
            }
        }
    }
    assert!(
        saw_flight,
        "source cast-release fallback launches actual flight"
    );
    assert!(
        saw_impact,
        "actual flight arrival emits its next-frame impact without a damage timer"
    );
    assert_eq!(
        impact_tick,
        arrival_tick.map(|tick| tick + 1),
        "the real installed missile hands its entire impact presentation to exactly the next reader pass"
    );
    assert!(
        saw_missile_draw && saw_impact_draw,
        "actual authored missile/impact each contributed their own draw group"
    );
    assert!(
        flight_delta > 24 && impact_delta > 24,
        "authored flight/impact GPU delta {flight_delta}/{impact_delta}"
    );
    runtime.clear();
    let armor_cast_effects = armor.kit(Stage::Cast).map_or(0, |k| k.effects.len());
    if let Some(kit) = armor.kit(Stage::Cast) {
        runtime.queue(Command::Kit {
            owner,
            spell: 168,
            kit: kit.clone(),
            persistent: false,
            class: Class::Hold,
            follow_root: false,
            at: Some(3),
        });
    }
    let mut armor_cast_delta = 0;
    for _ in 0..30 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > armor_cast_delta {
            armor_cast_delta = d;
            save("frost-armor-cast", &pixels);
        }
    }
    if armor_cast_effects > 0 {
        assert!(
            armor_cast_delta > 24,
            "168's authored transient cast M2 reaches GPU"
        );
    } else {
        assert!(
            runtime.instances.is_empty(),
            "an empty authored cast does not acquire a synthetic model"
        );
    }
    runtime.clear();
    units[0].auras.push(shield.clone());
    let mut aura_delta = 0;
    for _ in 0..30 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > aura_delta {
            aura_delta = d;
            save("aura", &pixels);
        }
    }
    assert!(
        aura_delta > 24,
        "actual state aura M2 reaches GPU: {aura_delta}"
    );
    units[0].auras.clear();
    for _ in 0..180 {
        now += 1. / 60.;
        render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
    }
    assert!(
        runtime
            .instances
            .iter()
            .all(|i| i.retiring || i.class != Class::Aura),
        "field removal reaps the source state kit"
    );
    runtime.clear();
    runtime.queue(Command::Kit {
        owner,
        spell: 421,
        kit: lightning.kit(Stage::Cast).unwrap().clone(),
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(4),
    });
    runtime.queue(Command::Go(Go {
        at: Some(3),
        caster: Some(owner),
        definition: lightning.clone(),
        harmful: true,
        target_mask: 2,
        source: None,
        dest: None,
        hits: vec![target],
        misses: vec![],
        ammo_path: None,
        ammo_present: false,
    }));
    let mut chain_delta = 0;
    let mut chain_draw = false;
    for _ in 0..20 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        chain_draw |= runtime
            .chains
            .serial
            .is_some_and(|s| runtime.drawn_serials.contains(&s));
        let d = delta(&baseline, &pixels);
        if d > chain_delta {
            chain_delta = d;
            save("chain-cast", &pixels);
        }
    }
    assert!(
        chain_draw && chain_delta > 24,
        "actual SpellChainEffects row/BLP contributes its own GPU draw"
    );
    runtime.clear();
    units[0].channel = 689;
    units[0].channel_object = Some(target);
    runtime.queue(Command::Kit {
        owner,
        spell: 689,
        kit: drain.kit(Stage::Channel).unwrap().clone(),
        persistent: true,
        class: Class::Hold,
        follow_root: false,
        at: Some(5),
    });
    let mut channel_delta = 0;
    for _ in 0..30 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > channel_delta {
            channel_delta = d;
            save("chain-channel", &pixels);
        }
    }
    assert_eq!(
        runtime.chains.runtime.len(),
        1,
        "descriptor channel-object fallback arms one persistent beam"
    );
    assert!(channel_delta > 24);
    units[0].channel = 0;
    units[0].channel_object = None;
    runtime.queue(Command::Reap {
        owner,
        spell: 689,
        force: true,
        class: Class::Hold,
        at: None,
    });
    render(
        &mut engine,
        &mut effects,
        &mut runtime,
        chain.clone(),
        &frames,
        &units,
        now,
        0.,
    );
    assert!(
        runtime.chains.runtime.is_empty(),
        "the real channel reap stops its flagged beam"
    );
    runtime.clear();
    runtime.queue(Command::Kit {
        owner,
        spell: 0,
        kit: KitDefinition {
            stage: Stage::Impact,
            id: 0,
            animation_id: None,
            sound: None,
            shake: None,
            effects: vec![EffectBinding {
                stage: Stage::Impact,
                attachment: blood.attachment,
                effect_id: blood.effect.effect_id,
                path: blood.effect.path.clone(),
            }],
            char_proc_slots: [None; 4],
        },
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: None,
    });
    let mut blood_delta = 0;
    let mut blood_draw = false;
    for _ in 0..30 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        blood_draw |= runtime.instances.iter().any(|i| {
            i.binding.effect_id == blood.effect.effect_id
                && runtime.drawn_serials.contains(&i.serial)
        });
        let d = delta(&baseline, &pixels);
        if d > blood_delta {
            blood_delta = d;
            save("blood-contact", &pixels);
        }
    }
    assert!(
        blood_draw && blood_delta > 8,
        "actual source blood AddEffect has its own visible GPU contribution: {blood_delta}"
    );
    runtime.clear();
    let dynamic_owner = (Owner {
        guid: 3,
        allocation: 12,
    })
    .at_entity(
        engine
            .scene_manager
            .active_scene_mut()
            .unwrap()
            .create_node(),
    );
    runtime.set_dynamic_frames(
        vec![dynamic::DynamicFrame {
            owner: dynamic_owner,
            position: Vec3::new(1.5, 0., 0.),
            facing: 0.,
            radius: 2.,
            definition: Some(blizzard.clone()),
        }],
        Some(2),
    );
    let mut dynamic_delta = 0;
    let mut shard_draw = false;
    for _ in 0..90 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        shard_draw |= runtime
            .instances
            .iter()
            .any(|i| i.stage == Stage::Shard && runtime.drawn_serials.contains(&i.serial));
        let d = delta(&baseline, &pixels);
        if d > dynamic_delta {
            dynamic_delta = d;
            save("dynamic-area-shards", &pixels);
        }
    }
    assert!(
        shard_draw && dynamic_delta > 24,
        "real type-9 shard M2 contributes its own GPU draw: {dynamic_delta}"
    );
    runtime.set_dynamic_frames(vec![], Some(2));
    render(
        &mut engine,
        &mut effects,
        &mut runtime,
        chain.clone(),
        &frames,
        &units,
        now,
        0.,
    );
    assert!(
        runtime.dynamic_models.is_empty(),
        "removed canonical DynamicObject ends its owned area model"
    );
    let source_ends = runtime.take_consequences();
    assert!(
        source_ends
            .iter()
            .any(|e| matches!(e,Consequence::AreaSoundStop(o) if *o==dynamic_owner)),
        "actual anchor destruction emits the source 3s area-loop stop"
    );
    runtime.clear();
    let levelup_sound_key = runtime.models[&key(&levelup.1)]
        .clip(0)
        .expect("level-up Stand")
        .events
        .iter()
        .find(|e| e.ident == *b"$SND" && e.data != 0)
        .copied()
        .expect("real level-up M2 authors a SND key in its opening sequence");
    runtime.queue(Command::Kit {
        owner,
        spell: 0,
        kit: KitDefinition {
            stage: Stage::Impact,
            id: 0,
            animation_id: None,
            sound: None,
            shake: None,
            effects: vec![EffectBinding {
                stage: Stage::Impact,
                attachment: 19,
                effect_id: levelup.0,
                path: levelup.1.clone(),
            }],
            char_proc_slots: [None; 4],
        },
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(9),
    });
    let mut levelup_delta = 0;
    let mut levelup_sound = false;
    let mut levelup_sound_count = 0;
    let mut prior_levelup_age = 0.;
    for _ in 0..45 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > levelup_delta {
            levelup_delta = d;
            save("level-up", &pixels);
        }
        let age = runtime
            .instances
            .iter()
            .find(|instance| key(&instance.binding.path) == key(&levelup.1))
            .expect("level-up model is still in its actual opening span")
            .age;
        let sound_keys = runtime
            .take_consequences()
            .iter()
            .filter(|effect|matches!(effect,Consequence::ModelSoundEvent{ident,kit,..} if *ident==levelup_sound_key.ident&&*kit==levelup_sound_key.data))
            .count();
        if age < levelup_sound_key.time {
            assert_eq!(sound_keys, 0, "no sound before the actual authored key");
        }
        if sound_keys != 0 {
            assert!(
                prior_levelup_age <= levelup_sound_key.time && levelup_sound_key.time <= age,
                "generic reader must ring at the real M2 crossing, not at spawn"
            );
        }
        levelup_sound_count += sound_keys;
        levelup_sound |= sound_keys != 0;
        prior_levelup_age = age;
    }
    assert!(
        levelup_sound && levelup_delta > 24,
        "actual named model draws and its authored SND reaches the generic reader"
    );
    assert_eq!(levelup_sound_count, 1, "one actual opening key rings once");
    // A physical new world's texture bank starts empty while the real packet
    // cut has already admitted this next cast. Rebind must keep that command.
    runtime.clear();
    runtime.queue(Command::Kit {
        owner,
        spell: 133,
        kit: fire.kit(Stage::Precast).unwrap().clone(),
        persistent: true,
        class: Class::Hold,
        follow_root: false,
        at: Some(10),
    });
    let requested = runtime.requested.len();
    let decoded = runtime.decoded.len();
    runtime.rebind_bank();
    assert_eq!(runtime.pending.len(), 1);
    effects = super::super::EffectsRuntime::default();
    let mut rebound_delta = 0;
    for _ in 0..24 {
        now += 1. / 60.;
        let pixels = render(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
        );
        let d = delta(&baseline, &pixels);
        if d > rebound_delta {
            rebound_delta = d;
            save("post-cut-bank-rebind", &pixels);
        }
    }
    assert!(
        rebound_delta > 24,
        "post-cut cast draws from newly remapped real BLPs"
    );
    assert_eq!(runtime.requested.len(), requested);
    assert_eq!(
        runtime.decoded.len(),
        decoded,
        "bank replacement performs no second MPQ decode"
    );
    // Keep GPU vertices/camera local just like the actual WorldView, but sample
    // rooms and frusta at the original Northshire-scale absolute coordinates.
    // The prior zero-origin/unrouted fixture cannot detect this native seam.
    runtime.clear();
    let routed_origin_wow = [-8894.9, -64.3797, 86.2095];
    let routed_origin = menilla_assets::wow_to_myth(routed_origin_wow);
    runtime.origin = routed_origin;
    effects.set_source_origin(routed_origin);
    let mut routed_environment = menilla_assets::source_wmo_portal::PreparedEnvironment::new(
        Arc::new(menilla_assets::environment_data::RegionEnvironment::default()),
    )
    .unwrap();
    let scene = engine.scene_manager.active_scene().unwrap();
    let (transform, lens) = scene.main_camera_bundle().unwrap();
    let absolute_eye = transform.position + routed_origin;
    let absolute_clip = lens
        .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
            transform.rotation,
            absolute_eye,
        ))
        .unwrap();
    let routed_verdict = routed_environment
        .sample(menilla_assets::source_wmo_portal::CameraQuery {
            eye_wow: menilla_assets::myth_to_wow(absolute_eye),
            rotation: transform.rotation,
            clip_from_world: absolute_clip,
            projection: menilla_assets::source_liquid::CameraProjection::Other,
        })
        .unwrap();
    let routed = super::render::routing_frame(
        &routed_environment,
        &routed_verdict,
        lens,
        transform.rotation,
        transform.position,
        routed_origin,
    )
    .unwrap();
    let routed_control = render_with_routing(
        &mut engine,
        &mut effects,
        &mut runtime,
        chain.clone(),
        &frames,
        &units,
        now,
        0.,
        Some(&routed),
    );
    save("nonzero-origin-routing-control", &routed_control);
    runtime.queue(Command::Kit {
        owner,
        spell: 133,
        kit: fire.kit(Stage::Precast).unwrap().clone(),
        persistent: true,
        class: Class::Hold,
        follow_root: false,
        at: Some(11),
    });
    let mut routed_precast_delta = 0;
    let mut routed_precast_draw = false;
    for _ in 0..24 {
        now += 1. / 60.;
        let pixels = render_with_routing(
            &mut engine,
            &mut effects,
            &mut runtime,
            chain.clone(),
            &frames,
            &units,
            now,
            1. / 60.,
            Some(&routed),
        );
        routed_precast_draw |= runtime.instances.iter().any(|instance| {
            instance.stage == Stage::Precast && runtime.drawn_serials.contains(&instance.serial)
        });
        let changed = delta(&routed_control, &pixels);
        if changed > routed_precast_delta {
            routed_precast_delta = changed;
            save("nonzero-origin-routing-precast", &pixels);
        }
    }
    assert!(
        routed_precast_draw && routed_precast_delta > 24,
        "authored Fireball precast survives actual native room/frustum routing at nonzero origin: {routed_precast_delta}"
    );
    runtime.queue(Command::Release(owner));
    runtime.queue(Command::Release(target));
    render(
        &mut engine,
        &mut effects,
        &mut runtime,
        chain,
        &frames,
        &units,
        now,
        0.,
    );
    assert!(
        runtime.instances.iter().all(|i| i.owner.is_none()),
        "allocation release frees every owned model"
    );
    if let Ok(directory) = std::env::var("MENILLA_SPELL_FX_EVIDENCE") {
        std::fs::write(std::path::Path::new(&directory).join("spell-fx-evidence.json"),serde_json::to_vec_pretty(&serde_json::json!({"source":"installed Spell/SpellVisual/SpellVisualKit/SpellVisualEffectName/M2/BLP","scope":"generic host with actual Human model attachments and shared source HDR GPU pass; includes native room/frustum routing at Northshire-scale origin; no network login or whole-map assertion","samples":[133,168,17,421,689,10],"precast_changed_pixels":precast_delta,"missile_changed_pixels":flight_delta,"impact_changed_pixels":impact_delta,"aura_changed_pixels":aura_delta,"levelup_changed_pixels":levelup_delta,"levelup_authored_snd":levelup_sound,"levelup_authored_snd_time":levelup_sound_key.time,"levelup_authored_snd_kit":levelup_sound_key.data,"levelup_snd_crossings":levelup_sound_count,"post_cut_bank_rebind_changed_pixels":rebound_delta,"nonzero_origin_routing_changed_pixels":routed_precast_delta,"nonzero_origin_routing_origin_wow":routed_origin_wow,"dynamic_shards_changed_pixels":dynamic_delta,"blood_changed_pixels":blood_delta,"chain_cast_changed_pixels":chain_delta,"chain_channel_changed_pixels":channel_delta,"frost_armor_cast_effects":armor_cast_effects,"frost_armor_cast_changed_pixels":armor_cast_delta,"saw_actual_flight":saw_flight,"saw_actual_arrival":saw_impact,"runtime":runtime.diagnostics(),"effects":effects.stats()})).unwrap()).unwrap();
    }
}
