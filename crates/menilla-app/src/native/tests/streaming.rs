//! Opt-in bounded streaming measurements in the existing installed native fixture.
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

fn scene_diagnostics_requested() -> bool {
    static REQUESTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REQUESTED.get_or_init(|| std::env::var("MENILLA_SCENE_PROFILE").as_deref() == Ok("1"))
}

#[cfg(feature = "scene-profile")]
fn private_scene_profiles(client: &Client) -> Vec<Value> {
    let mut profiles = client.portraits.scene_profiles();
    profiles.extend(client.glue.scene_profiles());
    if let Some(ui) = client.session.world_ui.as_ref() {
        let mut samples = ui.scene_profiles();
        for sample in &mut samples {
            sample["ui_domain"] = json!("world_ui");
        }
        profiles.extend(samples);
    }
    if let Some(ui) = client.session.glue.as_ref() {
        let mut samples = ui.scene_profiles();
        for sample in &mut samples {
            sample["ui_domain"] = json!("glue_ui");
        }
        profiles.extend(samples);
    }
    profiles.sort_by_key(|sample| sample["scene_id"].as_u64());
    profiles
}

#[cfg(feature = "scene-profile")]
fn scene_profile_summary(frames: &[Value]) -> Value {
    let mut sections = std::collections::BTreeMap::<String, Vec<f64>>::new();
    let mut callbacks = Vec::new();
    let mut updates = std::collections::BTreeMap::<String, usize>::new();
    for frame in frames {
        let profiles = &frame["scene_profile"];
        for sample in std::iter::once(&profiles["main_world"])
            .chain(profiles["private_scenes"].as_array().into_iter().flatten())
        {
            if sample["updated_this_frame"] != true {
                continue;
            }
            let kind = sample["owner_kind"].as_str().unwrap_or("unknown");
            *updates.entry(kind.to_owned()).or_default() += 1;
            if let Some(values) = sample["sections_ms"].as_object() {
                for (name, ms) in values {
                    sections
                        .entry(format!("{kind}/{name}"))
                        .or_default()
                        .push(ms.as_f64().unwrap());
                }
            }
            if sample["behavior_classes_sampled"] == true {
                callbacks.push(json!({"native_frame":frame["frame"],"scene_id":sample["scene_id"],
                    "owner_kind":kind,"update_serial":sample["update_serial"],"classes":sample["callback_classes"]}));
            }
        }
    }
    json!({"sections_ms":sections.into_iter().map(|(key,values)|(key,summary(&values))).collect::<std::collections::BTreeMap<_,_>>(),
        "observed_scene_updates":updates,"callback_samples":callbacks,
        "scope":"Only changed private-scene update serials count as work; retained last-completed samples are not repeated. Callback class samples occur every120 actual Scene updates and exclude scheduler transform refreshes; scene section totals include callbacks."})
}

/// Keep the actual source clocks fixed while pumping the real native loop.
/// Worker wall time and CPU submission time remain independently measured.
fn frame(client: &mut Client, engine: &mut Engine, elapsed: Duration) -> Value {
    frame_at(client, engine, elapsed, Duration::ZERO, 0.)
}

fn frame_at(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: Duration,
    real_delta: Duration,
    virtual_delta: f32,
) -> Value {
    let profile_before = client.profile.report();
    #[cfg(feature = "scene-profile")]
    let private_before = scene_diagnostics_requested().then(|| private_scene_profiles(client));
    let started = Instant::now();
    let previous = client.session.ui_frame();
    let ui_origin = previous.at - previous.elapsed;
    client
        .update(
            engine,
            crate::client::clock::UiFrame::unpaced(ui_origin + elapsed, elapsed, real_delta),
            virtual_delta,
            real_delta,
            true,
        )
        .unwrap();
    let update_ms = started.elapsed().as_secs_f64() * 1000.;
    let started_engine = Instant::now();
    engine.update(virtual_delta);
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
    let renderer = engine.renderer.latest_rdg_diagnostics().map(|d| {
        let world = d.render_world();
        json!({"renderer_frame":d.renderer_frame(),"outcome":format!("{:?}",d.outcome()),
            "executed_passes":d.executed_passes(),"hierarchy_full_traversal":world.hierarchy_full_traversal(),
            "mutation_count":world.mutation_count(),"hierarchy_nodes_visited":world.hierarchy_nodes_visited(),
            "hierarchy_nodes_updated":world.hierarchy_nodes_updated(),"render_item_count":world.render_item_count(),
            "render_items_examined":world.render_items_examined(),"render_items_updated":world.render_items_updated(),
            "render_items_rebuilt":world.render_items_rebuilt(),"shadow_casters_examined":world.shadow_casters_examined()})
    });
    #[cfg(feature = "rdg-profile")]
    let gpu_sample = engine.renderer.latest_rdg_gpu_timings().map(|sample| {
        json!({
            "renderer_frame":sample.renderer_frame(),"encoder_total_ms":sample.gpu_total_ms(),
            "upload_prefix_ms":sample.upload_prefix_ms(),"passes":sample.passes().iter().map(|pass|
                json!({"name":pass.name(),"milliseconds":pass.duration_ms()})).collect::<Vec<_>>()
        })
    });
    #[cfg(not(feature = "rdg-profile"))]
    let gpu_sample: Option<Value> = None;
    let world = client.world.as_ref().unwrap();
    let facts = world.client_load_facts();
    #[allow(unused_mut)]
    let mut result = json!({"frame":client.frames,"native_update_ms":update_ms,"engine_update_ms":engine_ms,
        "render_submit_ms":render_ms,"native_step_ms":frame_ms,"phases_ms":phases,"renderer":renderer,
        "last_completed_gpu_sample":gpu_sample,"residency":{"focus_tile":facts.focus_tile,
            "focus_resident":facts.focus_resident,"presentable":facts.presentable,"counters":facts.counters,
            "resident_tiles":world.stats().tiles,"terrain_chunks":world.stats().terrain_chunks,
            "window":world.residency_diagnostics(),
            "models":world.stats().models,"placements":world.stats().doodads+world.stats().wmos,
            "generation":world.stream_load_generation(),"stream":world.stream_load_progress(),
            "cover_active":client.cover.active,"controller_settling":client.session.controller().borrow().settling()}});
    #[cfg(feature = "scene-profile")]
    if let Some(before) = private_before {
        let mut main = engine
            .scene_manager
            .active_scene()
            .map(|scene| {
                menilla_world::presentation::preview::scene_profile_snapshot(scene, client.frames)
            })
            .unwrap_or(Value::Null);
        if main.is_object() {
            main["owner_kind"] = json!("main_world");
            main["updated_this_frame"] = json!(true); // this helper performs exactly one Engine::update
        }
        let mut private = private_scene_profiles(client);
        for sample in &mut private {
            let old = before
                .iter()
                .find(|old| old["scene_id"] == sample["scene_id"]);
            let updated = sample["update_serial"].as_u64().unwrap_or(0) > 0
                && old.is_none_or(|old| old["update_serial"] != sample["update_serial"]);
            sample["updated_this_frame"] = json!(updated);
        }
        result["scene_profile"] = json!({"main_world":main,"private_scenes":private,
            "scope":"Main world's latest simulation sample is read after render, which does not replace it. Private scene samples are last-completed; updated_this_frame compares serials from before client update through completed render."});
    }
    result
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
    finish_frames(client, started, initial_frame, frames)
}

fn finish_frames(
    client: &Client,
    started: Instant,
    initial_frame: u64,
    frames: Vec<Value>,
) -> Value {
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
    #[cfg(feature = "scene-profile")]
    let scene_summary = scene_diagnostics_requested().then(|| scene_profile_summary(&frames));
    let mut gpu_samples = std::collections::BTreeMap::new();
    for frame in &frames {
        let sample = &frame["last_completed_gpu_sample"];
        if let Some(id) = sample["renderer_frame"].as_u64() {
            gpu_samples.insert(id, sample.clone());
        }
    }
    let gpu_values = gpu_samples
        .values()
        .filter_map(|sample| sample["encoder_total_ms"].as_f64())
        .collect::<Vec<_>>();
    #[allow(unused_mut)]
    let mut result = json!({"wall_elapsed_ms":started.elapsed().as_secs_f64()*1000.,"frames_presented":client.frames-initial_frame,
        "milliseconds":stats,"profile_phases_ms":phase_values.into_iter().map(|(name,values)|(name,summary(&values))).collect::<std::collections::BTreeMap<_,_>>(),
        "gpu_scope":"asynchronously completed renderer frames, deduplicated by renderer_frame; not attributed to the observing CPU frame",
        "gpu_encoder_ms":summary(&gpu_values),"gpu_samples":gpu_samples.into_values().collect::<Vec<_>>(),
        "not_presentable_frames":frames.iter().filter(|frame|frame["residency"]["presentable"]==false).count(),
        "covered_frames":frames.iter().filter(|frame|frame["residency"]["cover_active"]==true).count(),
        "frames":frames,"world":client.world.as_ref().unwrap().client_progress()});
    #[cfg(feature = "scene-profile")]
    if let Some(summary) = scene_summary {
        result["scene_profile_summary"] = summary;
    }
    result
}

fn fixed_frames(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    count: usize,
    real_delta: Duration,
    virtual_delta: f32,
) -> Value {
    let started = Instant::now();
    let initial_frame = client.frames;
    let frames = (0..count)
        .map(|_| {
            *elapsed += real_delta;
            frame_at(client, engine, *elapsed, real_delta, virtual_delta)
        })
        .collect();
    finish_frames(client, started, initial_frame, frames)
}

fn teleport(harness: &Harness, position: [f32; 3], orientation: f32, counter: u32, health: u32) {
    harness
        .events
        .send(SessionEvent::Teleport {
            guid: 0x42,
            counter,
            position,
            orientation,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(22, health)]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
}

fn policy_leg(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: Duration,
    position: [f32; 3],
    orientation: f32,
    counter: u32,
    health: u32,
) -> Value {
    let target_tile = benilla_formats::world_to_tile(position[0], position[1]);
    let started = Instant::now();
    teleport(harness, position, orientation, counter, health);
    let mut ingress_ms = None;
    let mut ingress_while_pending = None;
    let measured = run_until(client, engine, elapsed, |client| {
        let world = client.world.as_ref().unwrap();
        let facts = world.client_load_facts();
        let ready =
            world.residency_key() == target_tile && facts.focus_resident && facts.presentable;
        if ingress_ms.is_none()
            && client
                .session
                .objects()
                .object(0x42)
                .unwrap()
                .fields
                .unit_health()
                == Some(health)
        {
            ingress_ms = Some(started.elapsed().as_secs_f64() * 1000.);
            // This is the actual observation on the ingress frame, not an
            // inference from the eventual number of streaming frames.
            ingress_while_pending = Some(!ready || facts.counters[2..].iter().any(|&n| n != 0));
        }
        ready
    });
    assert!(
        ingress_ms.is_some(),
        "canonical ingress must reach the shared session"
    );
    json!({"position":position,"tile":target_tile,
        "chunk":benilla_formats::world_to_chunk(position[0],position[1]),
        "canonical_health":health,"canonical_ingress_observed_ms":ingress_ms,
        "canonical_ingress_while_pending":ingress_while_pending,"measurement":measured})
}

/// Compare the same real frame loop before and after residency policy changes.
/// Only the ordinary input segment advances source clocks; streaming segments
/// hold them fixed so worker wall time cannot change gameplay outcomes.
pub(super) fn verify_policy(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
) {
    let Some(path) = std::env::var_os("MENILLA_POLICY_PROFILE").filter(|path| !path.is_empty())
    else {
        return;
    };
    assert!(
        !scene_diagnostics_requested() || cfg!(feature = "scene-profile"),
        "MENILLA_SCENE_PROFILE=1 requires --features scene-profile"
    );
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
    let original_health = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .fields
        .unit_health()
        .unwrap();
    let original_real = elapsed.as_secs_f64();
    let original_virtual = client.virtual_elapsed.as_secs_f64();
    let farclip = client
        .session
        .cvar("farclip")
        .unwrap()
        .parse::<f32>()
        .unwrap();
    assert_eq!(
        farclip, 350.,
        "compare the default upstream farclip rather than a reduced test distance"
    );
    let source_before = client.world.as_ref().unwrap().client_progress();

    // The existing profiler uses wall-time warmup. Pump the same fixed-source
    // loop if initial map loading happened to finish before that warmup.
    let warm_started = Instant::now();
    let mut warm_frames = 0;
    if client.profile.enabled() {
        loop {
            let report = client.profile.report();
            if report["elapsed_seconds"].as_f64().unwrap()
                >= report["warmup_seconds"].as_f64().unwrap() + 0.1
            {
                break;
            }
            assert!(warm_started.elapsed() < Duration::from_secs(12));
            frame(client, engine, *elapsed);
            warm_frames += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // P19 companion only: observe one real sparse callback-class sample.
    // Keep normal P18 input/60-frame segment unchanged and advance no source time.
    #[cfg(feature = "scene-profile")]
    let warm_scene_sample = scene_diagnostics_requested().then(|| {
        for _ in 0..=120 {
            let sampled = frame(client, engine, *elapsed);
            warm_frames += 1;
            if sampled["scene_profile"]["main_world"]["behavior_classes_sampled"] == true {
                return sampled["scene_profile"].clone();
            }
        }
        panic!("main Scene must produce its actual 120-update callback-class sample");
    });
    let warm_elapsed_ms = warm_started.elapsed().as_secs_f64() * 1000.;
    let stationary = fixed_frames(client, engine, elapsed, 60, Duration::ZERO, 0.);
    let before_walk = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEFORWARD", true))
            .unwrap();
    }
    let walking = fixed_frames(
        client,
        engine,
        elapsed,
        30,
        Duration::from_secs_f64(1. / 60.),
        1. / 60.,
    );
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEFORWARD", false))
            .unwrap();
    }
    // Publish the binding release without introducing extra source time.
    frame(client, engine, *elapsed);
    let after_walk = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
    let walked_yards = ((after_walk.position[0] - before_walk.position[0]).powi(2)
        + (after_walk.position[1] - before_walk.position[1]).powi(2))
    .sqrt();
    assert!(
        walked_yards > 0.1 && walked_yards < 8.,
        "ordinary controller movement: {before_walk:?} -> {after_walk:?}"
    );
    let streaming_real = elapsed.as_secs_f64();
    let streaming_virtual = client.virtual_elapsed.as_secs_f64();

    let from_tile = benilla_formats::world_to_tile(original.position[0], original.position[1]);
    assert!(from_tile.0 < 63);
    let (_, seam_y) = benilla_formats::tile_to_world(from_tile.0 + 1, from_tile.1);
    let seam_a = [original.position[0], seam_y + 2., original.position[2]];
    let seam_b = [original.position[0], seam_y - 2., original.position[2]];
    let approach = [
        original.position[0],
        seam_y + 2. + 2. * benilla_formats::CHUNK_SIZE,
        original.position[2],
    ];
    assert_eq!(
        benilla_formats::world_to_tile(seam_a[0], seam_a[1]),
        from_tile
    );
    assert_ne!(
        benilla_formats::world_to_tile(seam_b[0], seam_b[1]),
        from_tile
    );
    let mut chain = benilla_formats::Chain::open(&client.data).unwrap();
    let map = client.world.as_ref().unwrap().map_directory().to_owned();
    let index = benilla_formats::MapTiles::load(&mut chain, &map).unwrap();
    for point in [seam_a, seam_b] {
        assert_eq!(
            index.existing_in_radius(point[0], point[1], 0),
            vec![benilla_formats::world_to_tile(point[0], point[1])],
            "measured seam must exist in the actual WDT"
        );
    }
    teleport(harness, approach, original.orientation, 800, 90);
    let approach_measurement = fixed_frames(client, engine, elapsed, 90, Duration::ZERO, 0.);
    let setup_a = policy_leg(
        client,
        engine,
        harness,
        *elapsed,
        seam_a,
        original.orientation,
        801,
        89,
    );
    let a_to_b = policy_leg(
        client,
        engine,
        harness,
        *elapsed,
        seam_b,
        original.orientation,
        802,
        88,
    );
    let b_to_a = policy_leg(
        client,
        engine,
        harness,
        *elapsed,
        seam_a,
        original.orientation,
        803,
        87,
    );
    // The source window preloads both sides. These four-yard near warps are
    // resident seams, not fabricated cold requests or measurements of walking.
    for leg in [&a_to_b, &b_to_a] {
        assert_eq!(
            leg["canonical_ingress_while_pending"], false,
            "preloaded seam ingress has no resource publication debt"
        );
        assert!(
            leg["measurement"]["frames"].as_array().unwrap().iter().all(|frame|
                frame["residency"]["presentable"] == true && frame["residency"]["cover_active"] == false),
            "preloaded seam must stay presentable without a loading cover"
        );
    }
    assert_eq!(
        engine.scene_manager.active_handle(),
        scene,
        "seam crossings preserve the actual WorldView scene"
    );
    capture(client, engine, "policy-seam-return");
    let pixels = engine.renderer.readback_pixels().unwrap();
    let nonuniform = pixels
        .chunks_exact(4)
        .filter(|p| *p != &pixels[..4])
        .count();
    assert!(
        nonuniform > 24,
        "the actual measured scene must reach the GPU"
    );
    let restore = policy_leg(
        client,
        engine,
        harness,
        *elapsed,
        original.position,
        original.orientation,
        804,
        original_health,
    );
    assert_eq!(engine.scene_manager.active_handle(), scene);
    assert_eq!(elapsed.as_secs_f64(), streaming_real);
    assert_eq!(client.virtual_elapsed.as_secs_f64(), streaming_virtual);
    assert_eq!(
        client
            .session
            .objects()
            .object(0x42)
            .unwrap()
            .pose()
            .unwrap()
            .position,
        original.position
    );
    #[allow(unused_mut)]
    let mut report = json!({
        "scope":"same installed native MemoryNet fixture, source farclip window, one steady segment, ordinary MOVEFORWARD input and one preloaded four-yard near-warp seam A-to-B-to-A; real canonical health ingress and actual WorldView/renderer; seam is not a literal walking test or a cold demand; no OS-input, socket, cache-cold or unified FPS claim",
        "profile_enabled":client.profile.enabled(),"farclip":farclip,"source_before":source_before,
        "warmup":{"frames":warm_frames,"wall_elapsed_ms":warm_elapsed_ms},
        "residency_counter_order":["ready","total","colliders_pending","merge_pending","placements_pending","gx_pending"],
        "source_clocks":{"before_real":original_real,"before_virtual":original_virtual,
            "streaming_real":streaming_real,"streaming_virtual":streaming_virtual,
            "normal_movement_frames":30,"normal_real_delta_seconds":1./60.,"normal_virtual_delta_seconds":1./60.},
        "stationary":stationary,"walking":walking,"walked_yards":walked_yards,
        "walk_before":before_walk.position,"walk_after":after_walk.position,
        "approach_position":approach,"approach_chunk":benilla_formats::world_to_chunk(approach[0],approach[1]),
        "approach":approach_measurement,"setup_a":setup_a,"a_to_b":a_to_b,"b_to_a":b_to_a,
        "seam_crossing_yards":(seam_a[1]-seam_b[1]).abs(),"gpu_nonuniform_pixels":nonuniform,
        "restore":restore,"profile":client.profile.report()});
    #[cfg(feature = "scene-profile")]
    if let Some(sample) = warm_scene_sample {
        report["scene_profile_warmup_sample"] = sample;
        report["scene_profile_contract"] = json!({"flag":"MENILLA_SCENE_PROFILE=1","feature":"scene-profile",
            "source_time_advanced_by_extra_samples":false,"additional_warm_frames_upper_bound":121,
            "private_scene_accounting":"Serial-based actual updates; an unchanged retained sample contributes no phase cost.",
            "phase_relationship":"Scene section totals include callbacks. Callback-class records exclude scheduler matrix refreshes. Do not sum these overlapping measures or parent/child native phase intervals."});
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    eprintln!("NATIVE_POLICY_PROFILE {}", path.display());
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
    destination[1] -= benilla_formats::TILE_SIZE * 2.;
    let to_tile = benilla_formats::world_to_tile(destination[0], destination[1]);
    assert_ne!(from_tile, to_tile);
    assert_eq!(
        index.existing_in_radius(destination[0], destination[1], 0),
        vec![to_tile],
        "the source-window-exterior focus must exist in the actual WDT"
    );
    assert!(
        !client.world.as_ref().unwrap().residency_diagnostics()["resident"]
            .as_array()
            .unwrap()
            .contains(&json!(to_tile)),
        "the far-teleport leg must request actual new source residency"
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
    let mut boundary_ingress_while_pending = None;
    let boundary = run_until(client, engine, *elapsed, |client| {
        let world = client.world.as_ref().unwrap();
        let facts = world.client_load_facts();
        let ready = world.residency_key() == to_tile && facts.focus_resident && facts.presentable;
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
            boundary_ingress_while_pending = Some(!ready);
        }
        ready
    });
    assert_eq!(
        engine.scene_manager.active_handle(),
        scene,
        "far same-map demand preserves its WorldView scene"
    );
    assert!(boundary_ingress_ms.is_some());
    assert_eq!(
        boundary_ingress_while_pending, Some(true),
        "canonical packet ingress continues while the new far-teleport window is pending"
    );
    capture(client, engine, "stream-window-exterior-tile");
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
    let report = json!({"scope":"one actual installed native channel-transport fixture; cold appearance requests and one far same-map teleport beyond the initial source window; CPU update/engine/render submission, GPU existence and canonical ingress; not literal walking, no OS input, socket, filesystem-cache-cold or unified FPS claim",
        "source_before":source_before,"source_clock":virtual_clock,"real_clock":real_clock,
        "main_thread":std::thread::current().name(),"worker_threads":"runtime-owned; no thread attribution inferred from this host observer",
        "profile_enabled":client.profile.enabled(),"requested_human":{"race":1,"sex":1,"skin":1,"face":1,"hair_style":1,"hair_color":1,"display":female},
        "requested_wolf":{"display":903,"source":wolf.model_path},"cold":cold,"cold_actor_sources":cold_sources,
        "cold_ingress_observed_ms":ingress_ms,"ingress_while_body_pending":ingress_while_body_pending,
        "gpu_nonuniform_pixels":nonuniform,"from_tile":from_tile,"to_tile":to_tile,
        "boundary":boundary,"boundary_ingress_observed_ms":boundary_ingress_ms,
        "boundary_ingress_while_pending":boundary_ingress_while_pending,"restore":restore});
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    eprintln!("NATIVE_STREAM_PROFILE {}", path.display());
}
