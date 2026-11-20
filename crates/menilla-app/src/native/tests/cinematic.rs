//! Installed Native command, FrameXML, camera, streamed focus and GPU overlay fixture.
use super::*;
use crate::client::tests::Harness;
use menilla_session::ClientCommand;

pub(super) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
) {
    let mut chain = Chain::open(&client.data).unwrap();
    let catalog = benilla_formats::load_cinematics(&mut chain).unwrap();
    let row = catalog.shots(41)[0];
    let shot = benilla_formats::CinematicPath::load(&mut chain, row).unwrap();
    let eye = shot.sample(0).eye;
    let body = |client: &Client| {
        client
            .session
            .objects()
            .object(0x42)
            .unwrap()
            .pose()
            .unwrap()
            .position
    };
    let original = body(client);
    assert!(Vec3::from(eye).distance(Vec3::from(original)) > 30.);

    harness.commands.try_iter().for_each(drop);
    harness
        .events
        .send(SessionEvent::CinematicTriggered { cinematic_id: 41 })
        .unwrap();
    for _ in 0..30 {
        if client.cinematic.playing() {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(client.cinematic.playing() && client.cinematic.waits_for_residency());
    assert!(
        Vec3::from(client.world.as_ref().unwrap().camera_wow()).distance(Vec3::from(eye)) < 0.02
    );
    assert!(client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval::<bool>("return InCinematic() == 1 and CinematicFrame:IsShown() == 1")
        .unwrap());
    assert!(harness
        .commands
        .try_iter()
        .all(|c| !matches!(c, ClientCommand::NextCinematicCamera)));
    let black = engine.renderer.readback_pixels().unwrap();
    assert!(
        black
            .chunks_exact(4)
            .all(|p| p[..3].iter().all(|&v| v <= 1)),
        "far shot first presents at full black"
    );

    let wait_stream = |client: &mut Client, engine: &mut Engine, elapsed: &mut Duration| {
        let until = Instant::now() + Duration::from_secs(120);
        while client.cinematic.waits_for_residency() {
            assert!(
                Instant::now() < until,
                "cinematic stream did not become presentable: {}",
                client.audit()
            );
            // Give the real worker time without advancing the source six-second ceiling.
            step_with_clocks(client, engine, elapsed, Duration::from_millis(33), 0.);
        }
    };
    wait_stream(client, engine, elapsed);
    assert_eq!(
        harness
            .commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::NextCinematicCamera))
            .count(),
        1
    );
    assert!(
        client.cinematic.narration_voice().is_some(),
        "installed Dwarf narration starts after shot residency"
    );
    for _ in 0..15 {
        step(client, engine, elapsed);
    }
    assert!(
        Vec3::from(client.world.as_ref().unwrap().camera_wow()).distance(Vec3::from(eye)) > 0.1
    );
    let flight = engine.renderer.readback_pixels().unwrap();
    assert_ne!(
        flight, black,
        "authored flight follows the black transition"
    );
    assert_eq!(body(client), original);

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.run("StopCinematic()"))
        .unwrap();
    for _ in 0..30 {
        if !client.cinematic.playing() {
            break;
        }
        step(client, engine, elapsed);
    }
    assert!(!client.cinematic.playing());
    assert!(client.cinematic.narration_voice().is_none());
    assert!(client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval::<bool>("return InCinematic() ~= 1")
        .unwrap());
    assert_eq!(
        harness
            .commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::CompleteCinematic))
            .count(),
        1
    );
    wait_stream(client, engine, elapsed);
    for _ in 0..10 {
        step(client, engine, elapsed);
    }
    assert!(
        Vec3::from(client.world.as_ref().unwrap().camera_wow()).distance(Vec3::from(original))
            < 30.
    );
    assert!(harness
        .commands
        .try_iter()
        .all(|c| !matches!(c, ClientCommand::CompleteCinematic)));
    eprintln!(
        "NATIVE_CINEMATIC_PROBE verified stock shot, GPU black, narration and exact completion"
    );
}
