//! MemoryNet weather packets through the actual native lighting and precipitation owners.
use super::*;

fn weather(kind: u32, grade: f32, sound_id: u32, instant: bool) -> SessionEvent {
    SessionEvent::Weather {
        weather_type: kind,
        grade,
        sound_id,
        instant,
    }
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_weather_keeps_early_packets_and_ramps_on_the_real_clock() {
    assert!(
        std::env::var_os("WOW_WEATHER").is_none(),
        "the scripted override masks server weather"
    );
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture_with_initial_events(
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "Elwynn server weather",
        },
        None,
        [weather(1, 0.25, 8533, true)],
    );
    let environment = |client: &Client, engine: &Engine| {
        client.world.as_ref().unwrap().audit(engine)["environment"].clone()
    };
    let storm = |client: &Client| {
        client
            .world
            .as_ref()
            .unwrap()
            .resolved_lighting()
            .unwrap()
            .clouds
            .storm_bcc
    };
    let entered = environment(&client, &engine);
    assert_eq!(entered["weather_state"]["effect_kind"], "Rain");
    assert_eq!(entered["weather_state"]["intensity"], 0.25);
    assert_eq!(entered["weather_state"]["sky_density"], 0.25);
    assert_eq!(entered["weather_state"]["effect_density"], 0.);
    assert_eq!(storm(&client), 1.);
    assert_eq!(client.zone_audio.diagnostics()["weather_bed"], 8533);

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run("SetCVar('weatherDensity','2')")
        })
        .unwrap();
    for event in [weather(1, 0.85, 8534, true), weather(1, 0.35, 8535, false)] {
        harness.events.send(event).unwrap();
    }
    // A preceding stall is not part of a transition received in this frame.
    step_with_clocks(
        &mut client,
        &mut engine,
        &mut elapsed,
        Duration::from_secs(4),
        1. / 30.,
    );
    let epoch = environment(&client, &engine);
    let intensity =
        |sample: &serde_json::Value| sample["weather_state"]["intensity"].as_f64().unwrap();
    assert!((intensity(&epoch) - 0.85).abs() < 1e-6, "{epoch}");
    assert_eq!(epoch["weather_state"]["quality"], 2);
    assert_eq!(
        epoch["weather_state"]["cut_seq"],
        entered["weather_state"]["cut_seq"]
    );
    assert_eq!(client.zone_audio.diagnostics()["weather_bed"], 8535);

    step_with_clocks(
        &mut client,
        &mut engine,
        &mut elapsed,
        Duration::from_millis(2500),
        1. / 30.,
    );
    let halfway = environment(&client, &engine);
    let expected = 0.85 - 0.50 * (2.5 / 4.99);
    assert!((intensity(&halfway) - expected).abs() < 2e-5, "{halfway}");
    assert!(
        halfway["weather"]["rain"].as_u64().unwrap()
            + halfway["weather"]["rain_pending"].as_u64().unwrap()
            > 0,
        "the actual installed precipitation pool must consume the packet: {halfway}"
    );

    harness.events.send(weather(0, 1., 0, true)).unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    let cleared = environment(&client, &engine);
    assert_eq!(cleared["weather_state"]["effect_kind"], "Fine");
    assert_eq!(cleared["weather_state"]["effect_density"], 0.);
    assert_eq!(cleared["weather_state"]["sky_density"], 0.);
    assert_eq!(cleared["weather_state"]["cut_seq"], 2);
    assert_eq!(storm(&client), 0.);
    assert_eq!(client.zone_audio.diagnostics()["weather_bed"], 0);
}
