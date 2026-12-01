//! Packet/frame branches in the existing installed native world fixture.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use crate::client::tests::Harness;
use benilla_formats::{LightCatalog, Submersion};
use benilla_protocol::WowTime;
use menilla_assets::model_lighting::daynight;
use menilla_world::environment::ffx::{self, FfxGlow, FfxInput, FfxSwitches, GlueFfx};
use menilla_world::runtime::source_world_time::WorldTime;
use serde_json::{json, Value};

struct Observed {
    time: WorldTime,
    eye: [f32; 3],
    sun: Vec3,
    moon02: Vec3,
    facts: Value,
}

fn time(hour: i32, minute: i32, day: i32) -> WowTime {
    WowTime {
        minute,
        hour,
        weekday: (day - 17).rem_euclid(7),
        day,
        month: 9,
        year: 26,
        spare: 0,
    }
}

fn vec3(value: &Value) -> Vec3 {
    let values = value.as_array().expect("published three-component vector");
    assert_eq!(values.len(), 3);
    Vec3::new(
        values[0].as_f64().unwrap() as f32,
        values[1].as_f64().unwrap() as f32,
        values[2].as_f64().unwrap() as f32,
    )
}

fn close(actual: Vec3, expected: Vec3, tolerance: f32, label: &str) {
    assert!(
        (actual - expected).length() < tolerance,
        "{label}: actual={actual:?}, expected={expected:?}"
    );
}

/// Inspect completed publication, actual actor surfaces and actual sky nodes.
/// The expected band sample independently reads the installed source catalog at
/// the world's real map/camera and the consumed integer half-minute coordinate.
fn observe(client: &Client, engine: &Engine, catalog: &LightCatalog) -> Observed {
    let world = client.world.as_ref().unwrap();
    let time = world
        .consumed_world_time()
        .expect("completed light publication");
    assert_eq!(time, client.session.world_time_snapshot());
    assert!(time.live, "these samples must come from real time messages");
    let eye = world.camera_wow();
    let audit = world.audit(engine);
    assert_eq!(audit["camera_room"]["liquid"].as_str(), Some("Dry"));
    let light = world.resolved_lighting().unwrap();
    assert_eq!(light.clouds.storm_bcc, 0.);
    let expected = catalog.sample_blended(
        world.client_map_id(),
        eye,
        time.minute * 2,
        false,
        Submersion::Dry,
        false,
    );
    let materials = world.client_actor_material_diagnostics(engine, 0x42);
    let parts = materials["parts"].as_array().unwrap();
    assert!(
        !parts.is_empty(),
        "the real self model must own actual surfaces"
    );
    assert!(parts
        .iter()
        .any(|part| part["source_enabled"].as_u64() == Some(1)));
    for (row, expected) in [expected.ambient, expected.sun_diffuse, expected.sun_color]
        .into_iter()
        .enumerate()
    {
        let row = [0, 1, 3][row];
        let values = materials["light_header"][row].as_array().unwrap();
        close(
            Vec3::new(
                values[0].as_f64().unwrap() as f32,
                values[1].as_f64().unwrap() as f32,
                values[2].as_f64().unwrap() as f32,
            ),
            Vec3::from_array(expected),
            1e-5,
            "actual actor light header versus installed Light.dbc",
        );
    }
    let publication = world.environment_publication_diagnostics(engine).unwrap();
    let celestial = publication["celestial"].as_array().unwrap();
    let body = |name: &str| {
        celestial
            .iter()
            .find(|part| part["body"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("actual source sky body {name} is missing"))
    };
    let eye_local =
        menilla_assets::wow_to_myth(eye) - menilla_assets::wow_to_myth(world.origin_wow());
    let sun = (vec3(&body("sun")["position"]) - eye_local).normalize();
    let moon02 = (vec3(&body("moon02")["position"]) - eye_local).normalize();
    close(
        sun,
        light.sky.celestial_dir.normalize(),
        5e-5,
        "published sun position",
    );
    close(
        moon02,
        daynight::moon02_state(time.day).0.normalize(),
        5e-5,
        "published calendar moon02 position",
    );
    Observed {
        time,
        eye,
        sun,
        moon02,
        facts: json!({
            "consumed":{"minute":time.minute,"minute_f":time.minute_f,"day":time.day,"live":time.live},
            "map":world.client_map_id(),"eye_wow":eye,"materials":materials,
            "direct_dbc":{"ambient":expected.ambient,"diffuse":expected.sun_diffuse,"spec":expected.sun_color},
            "publication":publication,
        }),
    }
}

/// Read the one submitted frame after a real-time stall. The existing pure FFX
/// resolver supplies phase expectations; no second world tick/render is run.
fn observe_clock_split(client: &Client, engine: &Engine, previous_ffx_frames: u64) -> Value {
    let world = client.world.as_ref().unwrap();
    let audit = world.audit(engine);
    let real_seconds = client.session.ui_frame().elapsed.as_secs_f64();
    let virtual_seconds = client.virtual_elapsed.as_secs_f64();
    assert!(real_seconds - virtual_seconds > 1.9);
    for actual in [
        audit["source_seconds"].as_f64().unwrap(),
        audit["environment"]["animation_seconds"].as_f64().unwrap(),
    ] {
        assert!(
            (actual - virtual_seconds).abs() < 1e-8,
            "actual model/environment animation clock must retain the virtual step"
        );
    }
    for actual in [
        audit["environment_seconds"].as_f64().unwrap(),
        audit["environment"]["source_seconds"].as_f64().unwrap(),
    ] {
        assert!(
            (actual - real_seconds).abs() < 1e-8,
            "actual atmosphere/weather publication must retain the real clock"
        );
    }
    assert_eq!(
        audit["environment"]["ffx_frames"].as_u64(),
        Some(previous_ffx_frames + 1),
        "the controlled frame submits exactly one actual world FFX pass"
    );
    let publication = world.environment_publication_diagnostics(engine).unwrap();
    let actual_uniform = publication["ffx_uniform"].as_array().unwrap();
    let virtual_ms = (virtual_seconds * 1000.) as u64;
    let real_ms = (real_seconds * 1000.) as u64;
    let input = FfxInput {
        view: FfxGlow::WORLD,
        world_live: true,
        zone_glow: world.zone_glow(),
        glue: GlueFfx::default(),
        ghost: false,
        drunk_fraction: 0.,
        eye_liquid: Some(Submersion::Dry),
        elapsed_ms: virtual_ms,
        switches: FfxSwitches::default(),
        dither: false,
    };
    let virtual_ffx = ffx::frame(input);
    let real_ffx = ffx::frame(FfxInput {
        elapsed_ms: real_ms,
        ..input
    });
    for phase in [4, 5] {
        let actual = actual_uniform[phase].as_f64().unwrap() as f32;
        assert!(
            (actual - virtual_ffx.uniform[phase]).abs() < 1e-7,
            "submitted FFX phase {phase} must use the actual virtual render clock"
        );
        assert!(
            (actual - real_ffx.uniform[phase]).abs() > 0.01,
            "submitted FFX phase {phase} must differ from the stalled real-clock phase"
        );
    }
    let liquids = publication["liquid"].as_array().unwrap();
    for material in liquids {
        let actual = material["runtime"][0].as_f64().unwrap() as f32;
        assert!(
            (actual - virtual_seconds as f32).abs() < 1e-4,
            "actual resident liquid runtime must use the virtual render clock"
        );
        assert!(
            (actual - real_seconds as f32).abs() > 1.9,
            "actual resident liquid runtime must differ from the stalled real clock"
        );
    }
    json!({
        "real_seconds":real_seconds,"virtual_seconds":virtual_seconds,
        "real_ms":real_ms,"virtual_ms":virtual_ms,
        "actual_world_animation_seconds":audit["source_seconds"],
        "actual_world_environment_seconds":audit["environment_seconds"],
        "actual_atmosphere":audit["environment"],
        "actual_uniform":publication["ffx_uniform"],
        "expected_virtual_uniform":virtual_ffx.uniform,"wrong_real_uniform":real_ffx.uniform,
        "actual_liquid_materials":liquids,
        "liquid_scope":if liquids.is_empty() {
            "No liquid materials in this resident fixture: no liquid-runtime assertion claimed."
        } else { "Actual resident liquid material runtime assertions passed." },
    })
}

pub(super) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
) {
    assert!(!client.cover.active && client.loading.is_none());
    let initial_frames = client.frames;
    let catalog = LightCatalog::load(client.world.as_mut().unwrap().chain_mut()).unwrap();
    let minimum_scale = f32::from_bits(0x3c88_8889);
    harness
        .events
        .send(SessionEvent::TimeSpeed {
            time: time(12, 0, 17),
            speed: minimum_scale,
        })
        .unwrap();
    step(client, engine, elapsed);
    let noon = observe(client, engine, &catalog);
    assert_eq!(noon.time.minute, 720);
    let noon_pixels = engine.renderer.readback_pixels().unwrap();
    capture(client, engine, "world-time-noon");

    harness
        .events
        .send(SessionEvent::GameTimeSet {
            time: time(0, 0, 17),
        })
        .unwrap();
    step(client, engine, elapsed);
    let night = observe(client, engine, &catalog);
    assert_eq!(night.time.minute, 0);
    let night_pixels = engine.renderer.readback_pixels().unwrap();
    capture(client, engine, "world-time-night");
    let changed_pixels = noon_pixels
        .chunks_exact(4)
        .zip(night_pixels.chunks_exact(4))
        .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) > 8))
        .count();
    assert!(
        changed_pixels > 1000,
        "real noon/night lighting must reach native GPU pixels ({changed_pixels})"
    );
    assert_ne!(
        noon.facts["materials"]["light_header"],
        night.facts["materials"]["light_header"]
    );

    // Away from the sun's authored noon plateau: two fractional samples must
    // move its actual scene node within one integer Light.dbc minute. Source
    // TimeSpeed/Set retain the accumulated fraction, so that minute need not
    // still be the packet's 10:00 after the ordinary frame tick.
    let glide_rate = 6.;
    harness
        .events
        .send(SessionEvent::TimeSpeed {
            time: time(10, 0, 17),
            speed: glide_rate,
        })
        .unwrap();
    step(client, engine, elapsed);
    let mut glide_a = observe(client, engine, &catalog);
    let mut glide_extra_frames = 0;
    let (glide_a, glide_b) = loop {
        step(client, engine, elapsed);
        let next = observe(client, engine, &catalog);
        // The published phase can trail the retained fraction by one 0.2-minute
        // frame. Leave room for that frame and the subsequent slow clock ticks.
        if glide_a.time.minute == next.time.minute
            && next.time.minute_f - (next.time.minute as f32) < 0.7
        {
            break (glide_a, next);
        }
        assert!(glide_extra_frames < 4,
            "ordinary frames must expose a fractional pair within one integer minute");
        glide_extra_frames += 1;
        glide_a = next;
    };
    assert!(glide_b.time.minute_f - glide_a.time.minute_f > 0.19);
    assert!(
        (glide_b.sun - glide_a.sun).length() > 1e-5,
        "fractional server phase must move the actual sun within one integer minute"
    );

    // Set retains its accumulated fraction. Slow the actual clock and send the
    // observed integer minute on the next date, retaining its lighting phase.
    harness
        .events
        .send(SessionEvent::GameSpeedSet {
            speed: minimum_scale,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::GameTimeSet {
            time: time((glide_b.time.minute / 60) as i32, (glide_b.time.minute % 60) as i32, 18),
        })
        .unwrap();
    step(client, engine, elapsed);
    let calendar = observe(client, engine, &catalog);
    assert_eq!(calendar.time.minute, glide_b.time.minute);
    // Source publishes f64(day_count) + f64(phase:f32). Ingress Set anchors the
    // held fraction before tick_frame adds this frame's dt * rate. The phase
    // query at that same tick still has zero elapsed since the new anchor.
    // Until another whole minute reanchors it, the held fraction can lead the
    // published phase by one high-rate frame, plus millisecond quantization.
    // The calendar Set preserves that fraction even after the rate is slowed.
    let calendar_day_delta = calendar.time.day - glide_b.time.day;
    let calendar_phase_delta =
        (f64::from(calendar.time.minute_f) - f64::from(glide_b.time.minute_f)) / 1440.;
    let calendar_civil_delta = calendar_day_delta - calendar_phase_delta;
    let frame_seconds = client.session.ui_frame().delta.as_secs_f64();
    let tick_slop_minutes = f64::from(glide_rate) * 0.001
        + 4. * f64::from(f32::EPSILON) * 1440.;
    let reanchor_bounds_minutes = [
        -tick_slop_minutes,
        f64::from(glide_rate + minimum_scale) * frame_seconds + tick_slop_minutes,
    ];
    let calendar_shift = json!({
        "before_day":glide_b.time.day,"after_day":calendar.time.day,
        "before_minute_f":glide_b.time.minute_f,"after_minute_f":calendar.time.minute_f,
        "day_delta":calendar_day_delta,"phase_delta_days":calendar_phase_delta,
        "civil_day_delta":calendar_civil_delta,
        "frame_seconds":frame_seconds,"reanchor_bounds_minutes":reanchor_bounds_minutes,
    });
    eprintln!("NATIVE_WORLD_TIME_CALENDAR {calendar_shift}");
    // Bound the source reanchor in game minutes; independently require exactly
    // one civil day at the published f32 phase precision below.
    assert!((reanchor_bounds_minutes[0]..=reanchor_bounds_minutes[1])
        .contains(&(calendar_phase_delta * 1440.)),
        "calendar set must retain the source fraction within one ordinary frame: {calendar_shift}");
    assert!((calendar_civil_delta - 1.).abs() < 4. * f64::from(f32::EPSILON),
        "calendar set must advance one civil day at source phase precision: {calendar_shift}");
    assert!(
        (calendar.moon02 - glide_b.moon02).length() > 0.1,
        "same-hour calendar date change must reach the actual moon02 transform"
    );
    let actual_moon02 = calendar.facts["publication"]["celestial"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["body"].as_str() == Some("moon02"))
        .unwrap();
    let tint = actual_moon02["material"]["tint"].as_array().unwrap();
    assert!(
        tint[..3]
            .iter()
            .all(|component| component.as_f64() == Some(0.)),
        "the source calendar test does not invent a visible second moon"
    );

    let server_minute = calendar.time.minute + 1;
    harness
        .events
        .send(SessionEvent::GameTimeUpdate {
            time: time((server_minute / 60) as i32, (server_minute % 60) as i32, 18),
        })
        .unwrap();
    step(client, engine, elapsed);
    let synced = observe(client, engine, &catalog);
    assert_eq!(synced.time.minute, server_minute);

    let previous_ffx_frames = client.world.as_ref().unwrap().audit(engine)["environment"]
        ["ffx_frames"]
        .as_u64()
        .unwrap();
    step_with_clocks(client, engine, elapsed, Duration::from_secs(2), 1. / 30.);
    let stalled = observe(client, engine, &catalog);
    let clock_split = observe_clock_split(client, engine, previous_ffx_frames);

    // Subsequent native probes retain a live server clock at noon; no session,
    // source UI/FX clocks, camera or actual world ownership is reset.
    harness
        .events
        .send(SessionEvent::TimeSpeed {
            time: time(12, 0, 17),
            speed: minimum_scale,
        })
        .unwrap();
    step(client, engine, elapsed);
    let restored = observe(client, engine, &catalog);
    assert_eq!(restored.time.minute, 720);
    assert_eq!(client.frames - initial_frames, 8 + glide_extra_frames);
    let observations = [
        &noon, &night, &glide_a, &glide_b, &calendar, &synced, &stalled, &restored,
    ];
    // Only the two image reads need the same observation point. The later
    // real-time stall deliberately lets the source camera follow continue;
    // each numeric observation already samples its own actual eye above.
    let mut max_camera_drift_yards = 0.0f32;
    for sample in observations {
        let drift = (Vec3::from_array(sample.eye) - Vec3::from_array(noon.eye)).length();
        assert!(drift.is_finite(), "clock observation camera must be finite");
        max_camera_drift_yards = max_camera_drift_yards.max(drift);
    }
    let noon_night_camera_drift_yards =
        (Vec3::from_array(noon.eye) - Vec3::from_array(night.eye)).length();
    assert!(
        noon_night_camera_drift_yards <= 0.02,
        "noon/night image pair must retain its observation point: {noon_night_camera_drift_yards}"
    );
    if let Some(folder) = std::env::var_os("MENILLA_NATIVE_EVIDENCE") {
        let path = PathBuf::from(folder).join("menilla-native-world-time.json");
        super::super::super::worldview::guard_output_path(&path, &client.data).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_vec_pretty(&json!({
            "scope":"same installed native world; noon/night image observation point within 0.02 yards; other numeric observations use their actual camera; real time-message ingress, actual actor light headers, celestial scene transforms and GPU pixels; channels-only transport",
            "frames":client.frames-initial_frames,"fractional_glide_extra_frames":glide_extra_frames,
            "changed_noon_night_pixels":changed_pixels,
            "max_camera_drift_yards":max_camera_drift_yards,
            "noon_night_camera_drift_yards":noon_night_camera_drift_yards,
            "camera_scope":"The noon/night image pair is bounded to 0.02 yards. Later natural follow, including the real-time stall, is recorded rather than frozen. Each observation independently samples Light.dbc at its actual eye; no bit-exact camera invariance is claimed.",
            "noon":noon.facts,"night":night.facts,"glide_before":glide_a.facts,
            "glide_after":glide_b.facts,"calendar":calendar.facts,"calendar_shift":calendar_shift,
            "sync":synced.facts,
            "stalled":stalled.facts,"clock_split":clock_split,"restored":restored.facts,
            "limits":"No external realm, OS input, physical audio device or complete environmental-subsystem acceptance. moon02 retains its source black tint rather than asserting visible moon02 pixels."
        })).unwrap()).unwrap();
    }
}
