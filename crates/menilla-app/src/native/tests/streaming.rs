//! One opt-in cold-actor and adjacent-tile segment in the existing native fixture.
use super::*;
use crate::client::tests::Harness;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use serde_json::{json, Value};

const HUMAN: u64 = 0x7f10;
const WOLF: u64 = 0x7f11;

fn summary(values: &[f64]) -> Value {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    json!({"count":sorted.len(),"mean":sorted.iter().sum::<f64>() / sorted.len().max(1) as f64,
        "p50":sorted.get(sorted.len()/2),"p95":sorted.get((sorted.len()*95/100).min(sorted.len().saturating_sub(1))),
        "max":sorted.last()})
}

/// Keep the actual source clocks fixed while pumping the real native loop.
/// Worker wall time and CPU submission time remain independently measured.
fn frame(client: &mut Client, engine: &mut Engine, elapsed: Duration) -> Value {
    let profile_before = client.profile.report();
    let started = Instant::now();
    let previous = client.session.ui_frame();
    let ui_origin = previous.at - previous.elapsed;
    client
        .update(
            engine,
            crate::client::clock::UiFrame::unpaced(ui_origin + elapsed, elapsed, Duration::ZERO),
            0.,
            Duration::ZERO,
            true,
        )
        .unwrap();
    let update_ms = started.elapsed().as_secs_f64() * 1000.;
    let started_engine = Instant::now();
    engine.update(0.);
    let engine_ms = started_engine.elapsed().as_secs_f64() * 1000.;
    let started_render = Instant::now();
    client.render(engine).unwrap();
    let render_ms = started_render.elapsed().as_secs_f64() * 1000.;
    let frame_ms = started.elapsed().as_secs_f64() * 1000.;
    assert!(client.errors.is_empty(), "{:?}", client.errors);
    let after = client.profile.report();
    let mut phases = serde_json::Map::new();
    if let Some(stages) = after["stages_ms"].as_object() {
        for (name, stage) in stages {
            let before = &profile_before["stages_ms"][name];
            let count = stage["count"].as_u64().unwrap_or(0);
            let old_count = before["count"].as_u64().unwrap_or(0);
            if count > old_count {
                let total = stage["mean"].as_f64().unwrap_or(0.) * count as f64;
                let old_total = before["mean"].as_f64().unwrap_or(0.) * old_count as f64;
                phases.insert(name.clone(), json!(total - old_total));
            }
        }
    }
    json!({"frame":client.frames,"native_update_ms":update_ms,"engine_update_ms":engine_ms,
        "render_submit_ms":render_ms,"native_step_ms":frame_ms,"phases_ms":phases})
}

fn run_until(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: Duration,
    mut ready: impl FnMut(&Client) -> bool,
) -> Value {
    let started = Instant::now();
    let initial_frame = client.frames;
    let mut frames = Vec::new();
    loop {
        assert!(
            started.elapsed() < Duration::from_secs(180),
            "stream probe failed to settle: {}",
            client.audit()
        );
        frames.push(frame(client, engine, elapsed));
        if ready(client) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut stats = serde_json::Map::new();
    for name in [
        "native_update_ms",
        "engine_update_ms",
        "render_submit_ms",
        "native_step_ms",
    ] {
        stats.insert(
            name.into(),
            summary(
                &frames
                    .iter()
                    .map(|f| f[name].as_f64().unwrap())
                    .collect::<Vec<_>>(),
            ),
        );
    }
    let mut phase_values = std::collections::BTreeMap::<String, Vec<f64>>::new();
    for f in &frames {
        for (name, value) in f["phases_ms"].as_object().unwrap() {
            phase_values
                .entry(name.clone())
                .or_default()
                .push(value.as_f64().unwrap());
        }
    }
    json!({"wall_elapsed_ms":started.elapsed().as_secs_f64()*1000.,"frames_presented":client.frames-initial_frame,
        "milliseconds":stats,"profile_phases_ms":phase_values.into_iter().map(|(name,values)|(name,summary(&values))).collect::<std::collections::BTreeMap<_,_>>(),
        "frames":frames,"world":client.world.as_ref().unwrap().client_progress()})
}

pub(super) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
) {
    let Some(path) = std::env::var_os("MENILLA_STREAM_PROFILE") else {
        return;
    };
    let path = PathBuf::from(path);
    super::super::super::worldview::guard_output_path(&path, &client.data).unwrap();
    let scene = engine.scene_manager.active_handle();
    let original = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
    let position = original.position;
    let orientation = original.orientation;
    let female = client.session.catalogs.create.body_display(1, 1).unwrap();
    let wolf = client.session.catalogs.creatures.model(903).unwrap();
    assert!(wolf
        .model_path
        .eq_ignore_ascii_case("Creature\\Wolf\\Wolf.mdx"));
    let source_before = client.world.as_ref().unwrap().client_progress();
    let virtual_clock = source_before["virtual_seconds"].clone();
    let real_clock = elapsed.as_secs_f64();
    let cold_started = Instant::now();
    for (guid, kind, display, bytes0, appearance, offset) in [
        (
            HUMAN,
            EntityKind::Player,
            female,
            0x0001_0101,
            0x0101_0101,
            3.,
        ),
        (WOLF, EntityKind::Unit, 903, 0x0100, 0, -3.),
    ] {
        let mut at = position;
        at[1] += offset;
        harness
            .events
            .send(SessionEvent::ObjectCreate {
                guid,
                kind,
                display_id: Some(display),
                position: at,
                orientation,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[
                    (0, guid as u32),
                    (2, if kind == EntityKind::Player { 0x19 } else { 9 }),
                    (4, 1f32.to_bits()),
                    (22, 100),
                    (28, 100),
                    (34, 1),
                    (36, bytes0),
                    (131, display),
                    (132, display),
                    (193, appearance),
                    (194, 0),
                ])
                .into_created(if kind == EntityKind::Player {
                    ObjectType::Player
                } else {
                    ObjectType::Unit
                }),
            })
            .unwrap();
    }
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(22, 76)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let mut ingress_ms = None;
    let mut ingress_while_body_pending = false;
    let cold = run_until(client, engine, *elapsed, |client| {
        let world = client.world.as_ref().unwrap();
        let ready = [HUMAN, WOLF]
            .iter()
            .all(|&guid| world.client_actor_root(guid).is_some());
        if ingress_ms.is_none()
            && client
                .session
                .objects()
                .object(0x42)
                .unwrap()
                .fields
                .unit_health()
                == Some(76)
        {
            ingress_ms = Some(cold_started.elapsed().as_secs_f64() * 1000.);
            ingress_while_body_pending = !ready;
        }
        ready
    });
    assert!(
        ingress_ms.is_some(),
        "canonical ingress must pump during cold publication"
    );
    let cold_sources = client.world.as_ref().unwrap().client_progress()["actor_sources"].clone();
    for guid in [HUMAN, WOLF] {
        assert!(
            cold_sources
                .as_array()
                .unwrap()
                .iter()
                .any(|source| source["guid"].as_u64() == Some(guid)),
            "actual decoded source must be retained"
        );
        assert!(
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_model(guid)
                .unwrap()
                .drawable_batches
                > 0
        );
    }
    capture(client, engine, "stream-cold-actors");
    let pixels = engine.renderer.readback_pixels().unwrap();
    let nonuniform = pixels
        .chunks_exact(4)
        .filter(|p| *p != &pixels[..4])
        .count();
    assert!(nonuniform > 24, "actual scene must reach the GPU");
    let (map, from_tile) = {
        let world = client.world.as_ref().unwrap();
        (world.map_directory().to_owned(), world.residency_key())
    };
    let mut chain = benilla_formats::Chain::open(&client.data).unwrap();
    let index = benilla_formats::MapTiles::load(&mut chain, &map).unwrap();
    let mut destination = position;
    destination[1] -= benilla_formats::TILE_SIZE;
    let to_tile = benilla_formats::world_to_tile(destination[0], destination[1]);
    assert_ne!(from_tile, to_tile);
    assert_eq!(
        index.existing_in_radius(destination[0], destination[1], 0),
        vec![to_tile],
        "the single adjacent demand must exist in the actual WDT"
    );
    harness
        .events
        .send(SessionEvent::Teleport {
            guid: 0x42,
            counter: 700,
            position: destination,
            orientation,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(22, 75)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let boundary_started = Instant::now();
    let mut boundary_ingress_ms = None;
    let boundary = run_until(client, engine, *elapsed, |client| {
        if boundary_ingress_ms.is_none()
            && client
                .session
                .objects()
                .object(0x42)
                .unwrap()
                .fields
                .unit_health()
                == Some(75)
        {
            boundary_ingress_ms = Some(boundary_started.elapsed().as_secs_f64() * 1000.);
        }
        let world = client.world.as_ref().unwrap();
        let facts = world.client_load_facts();
        world.residency_key() == to_tile && facts.focus_resident && facts.presentable
    });
    assert_eq!(
        engine.scene_manager.active_handle(),
        scene,
        "ordinary boundary preserves its WorldView scene"
    );
    assert!(boundary_ingress_ms.is_some());
    capture(client, engine, "stream-adjacent-tile");
    harness
        .events
        .send(SessionEvent::Teleport {
            guid: 0x42,
            counter: 701,
            position,
            orientation,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(22, 100)]),
        })
        .unwrap();
    for guid in [HUMAN, WOLF] {
        harness
            .events
            .send(SessionEvent::ObjectDestroyed(guid))
            .unwrap();
    }
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let restore = run_until(client, engine, *elapsed, |client| {
        let world = client.world.as_ref().unwrap();
        world.residency_key() == from_tile
            && world.client_load_facts().presentable
            && [HUMAN, WOLF]
                .iter()
                .all(|&guid| client.session.objects().object(guid).is_none())
    });
    let report = json!({"scope":"one actual installed native channel-transport fixture; cold appearance requests and one same-scene adjacent-tile boundary; CPU update/engine/render submission, GPU existence and canonical ingress; no OS input, socket, filesystem-cache-cold or unified FPS claim",
        "source_before":source_before,"source_clock":virtual_clock,"real_clock":real_clock,
        "main_thread":std::thread::current().name(),"worker_threads":"runtime-owned; no thread attribution inferred from this host observer",
        "profile_enabled":client.profile.enabled(),"requested_human":{"race":1,"sex":1,"skin":1,"face":1,"hair_style":1,"hair_color":1,"display":female},
        "requested_wolf":{"display":903,"source":wolf.model_path},"cold":cold,"cold_actor_sources":cold_sources,
        "cold_ingress_observed_ms":ingress_ms,"ingress_while_body_pending":ingress_while_body_pending,
        "gpu_nonuniform_pixels":nonuniform,"from_tile":from_tile,"to_tile":to_tile,
        "boundary":boundary,"boundary_ingress_observed_ms":boundary_ingress_ms,"restore":restore});
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    eprintln!("NATIVE_STREAM_PROFILE {}", path.display());
}
