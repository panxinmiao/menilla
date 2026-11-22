//! Installed native combat on either side of a cross-map hearthstone arrival.
use super::*;
use benilla_protocol::{
    messages::{AttackerState, ObjectType},
    EntityKind, ObjectFields,
};
use menilla_session::{ClientCommand, MoveKind};

const PLAYER: u64 = 0x42;
const FRAMES: usize = 96;
const HITS: [usize; 3] = [6, 38, 70];

// Stand just east of the back-door pack fixture's first spawn so the
// player can approach the group without changing the dungeon geometry.
const GNOMEREGAN: Destination = Destination {
    map: 90,
    position: [-756.346, 52.8884, -256.668],
    orientation: std::f32::consts::PI,
    label: "Gnomeregan back-door pack room",
};
const ELWYNN: Destination = Destination {
    map: 0,
    position: [-8949.95, -132.493, 83.5312],
    orientation: 1.25,
    label: "Gnomeregan to Elwynn homebind",
};

struct Enemy {
    entry: u32,
    display: u32,
    position: [f32; 3],
}

fn equip_warrior(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    create: &mut SessionEvent,
) {
    const SWORD: u32 = 2496;
    const DISPLAY: u32 = 2398;
    equip_before_worldport(client, engine, elapsed, harness, create);
    let fields = ObjectFields::from_pairs(&[(34, 70), (260 + 12 * 15, SWORD)]);
    if let SessionEvent::ObjectCreate {
        fields: template, ..
    } = create
    {
        template.merge(fields.clone());
    }
    let send = |event| harness.events.send(event).unwrap();
    send(SessionEvent::ObjectValues {
        guid: PLAYER,
        fields,
    });
    send(SessionEvent::ObjectUpdateEnd);
    let mut answered = false;
    wait(
        client,
        engine,
        elapsed,
        "warrior has his main-hand model",
        |client| {
            for command in harness.commands.try_iter() {
                if !answered && matches!(command, ClientCommand::ItemQuery { entry: SWORD, .. }) {
                    let mut info = crate::client::tests::item_info("Raider Shortsword");
                    info.class = 2;
                    info.subclass = 7;
                    info.display_info_id = DISPLAY;
                    info.inventory_type = 21;
                    info.sheath = 3;
                    send(SessionEvent::ItemTemplate {
                        entry: SWORD,
                        info: Some(Box::new(info)),
                    });
                    answered = true;
                }
            }
            answered
                && client
                    .world
                    .as_ref()
                    .unwrap()
                    .client_actor_portrait(PLAYER)
                    .and_then(|portrait| {
                        portrait.decoded.metadata["appearance"]["equipment"][15]["display"].as_u64()
                    })
                    == Some(u64::from(DISPLAY))
        },
    );
    step(client, engine, elapsed);
}

fn detailed() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MENILLA_TEST_COMBAT_DIAGNOSTICS").is_some())
}

fn sample(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration) -> [f64; 5] {
    if detailed() {
        client.profile.begin_current_frame();
    }
    let before = client.frames;
    let started = Instant::now();
    let timing = step_observed(client, engine, elapsed);
    let frame_ms = started.elapsed().as_secs_f64() * 1000.;
    assert_eq!(client.frames, before + 1);
    let publication_ms = client.world.as_ref().unwrap().update_timings()[2]
        .1
        .as_secs_f64()
        * 1000.;
    [
        frame_ms,
        timing.native_update_ms,
        timing.engine_update_ms,
        timing.render_submit_ms,
        publication_ms,
    ]
}

fn report(
    phase: &str,
    client: &Client,
    frames: &[[f64; 5]],
    rebuilds: &[Option<RdgRenderWorldSnapshot>],
    event_frames: &[usize],
) {
    let pose = client
        .session
        .objects()
        .object(PLAYER)
        .unwrap()
        .pose()
        .unwrap();
    eprintln!(
        "NATIVE_COMBAT_ROUTE {}",
        serde_json::json!({
            "phase": phase,
            "columns": ["frame_ms", "client_update_ms", "engine_update_ms", "render_submit_ms", "model_publication_ms"],
            "samples": frames,
            "render_work": render_world_rows(rebuilds),
            "impact_frames": event_frames,
            "map": client.world.as_ref().unwrap().client_map_id(),
            "position": pose.position,
            "orientation": pose.orientation,
        })
    );
}

fn record_diagnostics(
    client: &mut Client,
    _engine: &Engine,
    frame: usize,
    sample: [f64; 5],
    impact: bool,
    rows: &mut Vec<serde_json::Value>,
) {
    if !detailed() {
        return;
    }
    let current_stages = client.profile.take_current_frame();
    if !(impact || sample[0] > 15.) {
        return;
    }
    let app_ms = current_stages
        .into_iter()
        .map(|(name, ns)| (name, ns as f64 / 1e6))
        .collect::<std::collections::BTreeMap<_, _>>();
    let row = serde_json::json!({
        "frame": frame,
        "frame_ms": sample[0],
        "submit_ms": sample[3],
        "impact": impact,
        "app_ms": app_ms,
    });
    #[cfg(feature = "rdg-profile")]
    let row = {
        let mut row = with_rdg_diagnostics(_engine, row);
        let pick = client.picking.envelope_diagnostics();
        row["pick"] = serde_json::json!({
            "serial": pick.query_serial,
            "roots": pick.query_root_count,
            "roots_changed": pick.roots_changed,
            "native_fallback": pick.native_owned_fallback,
            "cold_static_attachments": pick.published_attach_cold,
            "static_batches": pick.published_batches,
            "static_batch_rejects": pick.published_rejects,
            "setup_ms": pick.setup_ns as f64 / 1e6,
            "entity_casts_ms": pick.entity_casts_ns as f64 / 1e6,
            "world_occlusion_ms": pick.world_occlusion_ns as f64 / 1e6,
            "published_occlusion_ms": pick.published_occlusion_ns as f64 / 1e6,
        });
        row
    };
    rows.push(row);
}

#[cfg(feature = "rdg-profile")]
fn with_rdg_diagnostics(engine: &Engine, mut row: serde_json::Value) -> serde_json::Value {
    use myth::renderer::graph::core::{RdgDetailPhase, RdgFramePhase};

    let Some(rdg) = engine.renderer.latest_rdg_diagnostics() else {
        return row;
    };
    let phases = RdgFramePhase::ALL.map(|phase| {
        (
            format!("{phase:?}"),
            rdg.phase_elapsed_ns(phase) as f64 / 1e6,
        )
    });
    let details = RdgDetailPhase::ALL.map(|phase| {
        (
            format!("{phase:?}"),
            rdg.detail_elapsed_ns(phase) as f64 / 1e6,
        )
    });
    row["rdg_ms"] = serde_json::json!(phases
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>());
    row["rdg_detail_ms"] = serde_json::json!(details
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>());
    row
}

fn report_diagnostics(phase: &str, rows: Vec<serde_json::Value>) {
    if !rows.is_empty() {
        eprintln!(
            "NATIVE_COMBAT_ROUTE_RDG {}",
            serde_json::json!({"phase": phase, "rows": rows})
        );
    }
}

fn combat(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    phase: &str,
    enemies: [Enemy; 3],
) {
    let guids = std::array::from_fn::<_, 3, _>(|i| {
        0xf130_0000_0000_0000 | (u64::from(enemies[i].entry) << 24) | (i as u64 + 1)
    });
    let send = |event| harness.events.send(event).unwrap();
    for (enemy, guid) in enemies.into_iter().zip(guids) {
        send(SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: Some(enemy.display),
            position: enemy.position,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, guid as u32),
                (1, (guid >> 32) as u32),
                (2, 0x9),
                (3, enemy.entry),
                (4, 1f32.to_bits()),
                (22, 100),
                (28, 100),
                (34, 10),
                (131, enemy.display),
                (132, enemy.display),
            ])
            .into_created(ObjectType::Unit),
        });
    }
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        client,
        engine,
        elapsed,
        "combat targets have published rigs",
        |client| {
            let world = client.world.as_ref().unwrap();
            guids
                .iter()
                .all(|&guid| world.client_actor_root(guid).is_some())
        },
    );
    // Actor publication can precede the first nonzero appear-fade sample.
    // These load/appearance frames sit outside the settled combat samples.
    let visible = |client: &Client, engine: &Engine, guid| {
        let world = client.world.as_ref().unwrap();
        let scene = engine.scene_manager.active_scene().unwrap();
        let mut nodes = vec![world.client_actor_root(guid).unwrap()];
        while let Some(handle) = nodes.pop() {
            let node = scene.node(handle).unwrap();
            if node.visible && scene.mesh(handle).is_some_and(|mesh| mesh.visible) {
                return true;
            }
            nodes.extend_from_slice(node.children());
        }
        false
    };
    for _ in 0..90 {
        if guids.iter().all(|&guid| visible(client, engine, guid)) {
            break;
        }
        step(client, engine, elapsed);
    }
    for guid in guids {
        assert!(
            visible(client, engine, guid),
            "{phase} creature {guid:x} has no visible leaves after appearance"
        );
    }
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run("SetCVar('CombatDamage','1')")
        })
        .unwrap();

    let accepted = |client: &Client| {
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_animation_diagnostics(PLAYER)
            .unwrap()["accepted_casts"]
            .as_u64()
            .unwrap()
    };
    let baseline = accepted(client);
    let mut hits = 0;
    let mut frames = Vec::with_capacity(FRAMES);
    let mut rebuilds = Vec::with_capacity(FRAMES);
    let mut diagnostics = Vec::new();
    for frame in 0..FRAMES {
        if let Some(index) = HITS.iter().position(|&hit| hit == frame) {
            let victim = guids[index];
            send(SessionEvent::AttackStart {
                attacker: PLAYER,
                victim,
            });
            send(SessionEvent::AttackerState(AttackerState {
                attacker: PLAYER,
                victim,
                hit_info: 2,
                damage: 1800,
                victim_state: 1,
                absorb: 0,
                resist: 0,
                blocked: 0,
                melee_spell_id: 0,
                school: 0,
            }));
            send(SessionEvent::ObjectValues {
                guid: victim,
                fields: ObjectFields::from_pairs(&[(22, 0), (143, 1)]),
            });
            send(SessionEvent::ObjectUpdateEnd);
            send(SessionEvent::AttackStop {
                attacker: PLAYER,
                victim,
            });
            hits += 1;
        }
        let timing = sample(client, engine, elapsed);
        record_diagnostics(
            client,
            engine,
            frame,
            timing,
            HITS.contains(&frame),
            &mut diagnostics,
        );
        frames.push(timing);
        rebuilds.push(render_world_snapshot(engine));
    }
    report_diagnostics(phase, diagnostics);
    assert_eq!(hits, guids.len());
    assert_eq!(accepted(client), baseline + guids.len() as u64);
    for guid in guids {
        assert!(client
            .session
            .objects()
            .object(guid)
            .unwrap()
            .fields
            .unit_is_dead());
    }
    report(phase, client, &frames, &rebuilds, &HITS);
}

fn walk(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration, harness: &Harness) {
    let position = |client: &Client| {
        Vec3::from_array(
            client
                .session
                .objects()
                .object(PLAYER)
                .unwrap()
                .pose()
                .unwrap()
                .position,
        )
    };
    let before = position(client);
    let input = |client: &mut Client, pressed| {
        let ui = client.session.world_ui.as_mut().unwrap();
        assert!(ui
            .script
            .hosted(&mut ui.host, |script| script
                .execute_binding("MOVEFORWARD", pressed))
            .unwrap());
    };
    harness.commands.try_iter().for_each(drop);
    input(client, true);
    let mut frames = Vec::with_capacity(60);
    let mut rebuilds = Vec::with_capacity(60);
    let mut diagnostics = Vec::new();
    for _ in 0..60 {
        let timing = sample(client, engine, elapsed);
        record_diagnostics(
            client,
            engine,
            frames.len(),
            timing,
            false,
            &mut diagnostics,
        );
        frames.push(timing);
        rebuilds.push(render_world_snapshot(engine));
    }
    report_diagnostics("hearth-arrival-walk", diagnostics);
    input(client, false);
    step(client, engine, elapsed);
    let moves: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::Move { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert!(moves.contains(&MoveKind::StartForward) && moves.contains(&MoveKind::Stop));
    let distance = (position(client) - before).truncate().length();
    assert!(distance > 1., "Elwynn walk moved {distance}");
    report("hearth-arrival-walk", client, &frames, &rebuilds, &[]);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_warrior_gnomeregan_hearth_elwynn_frame_times() {
    let size = std::env::var("MENILLA_TEST_COMBAT_SIZE")
        .map(|size| {
            let (width, height) = size.split_once('x').expect("expected WIDTHxHEIGHT");
            (
                width.parse::<u32>().unwrap(),
                height.parse::<u32>().unwrap(),
            )
        })
        .unwrap_or((1440, 900));
    eprintln!("NATIVE_COMBAT_ROUTE_SIZE {}x{}", size.0, size.1);
    let (mut client, mut engine, mut elapsed, harness, mut create) =
        transfer_fixture_at_size(GNOMEREGAN, None, [], size);
    equip_warrior(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &mut create,
    );
    let (x, y) = engine.size();
    client.cursor = Some([x as f32 * 0.5, y as f32 * 0.5]);
    combat(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        "gnomeregan-combat",
        [
            Enemy {
                entry: 6226,
                display: 6890,
                position: [-758.346, 52.8884, -256.668],
            },
            Enemy {
                entry: 6233,
                display: 6978,
                position: [-766.442, 53.0244, -256.694],
            },
            Enemy {
                entry: 6224,
                display: 6936,
                position: [-760.483, 56.4322, -257.402],
            },
        ],
    );
    worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &create,
        ELWYNN,
    );
    walk(&mut client, &mut engine, &mut elapsed, &harness);

    let pose = client
        .session
        .objects()
        .object(PLAYER)
        .unwrap()
        .pose()
        .unwrap();
    let world = client.world.as_ref().unwrap();
    let enemies = [[2.5f32, -1.2f32], [3.5, 0.], [4.5, 1.2]].map(|[ahead, side]| {
        let (sin, cos) = pose.orientation.sin_cos();
        let mut position = [
            pose.position[0] + cos * ahead - sin * side,
            pose.position[1] + sin * ahead + cos * side,
            pose.position[2],
        ];
        // The walking query returns rebased Myth Y while a server spawn
        // carries absolute WoW Z.
        position[2] = world
            .client_ground_height(position)
            .expect("resident Elwynn ground")
            + world.origin_wow()[2];
        assert!((position[2] - pose.position[2]).abs() < 4., "{position:?}");
        Enemy {
            // The local server's creature_template row for Elwynn's Timber Wolf.
            entry: 69,
            display: 604,
            position,
        }
    });
    combat(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        "elwynn-combat",
        enemies,
    );
}
