//! Real shore audio across submersion, CVar changes and world transfer.
use super::*;

#[test]
#[ignore = "requires original MPQs, offline sound output and headless GPU; MemoryNet"]
fn installed_elwynn_shore_plays_the_authored_liquid_loop() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(Destination {
        map: 0,
        position: [-9495., -352., 59.66],
        orientation: 0.,
        label: "Elwynn riverbank",
    });
    let loops = |c: &Client| {
        c.audio
            .source_observed_channels()
            .into_iter()
            .filter(|(kit, ..)| (1111..=1114).contains(kit))
            .collect::<Vec<_>>()
    };
    for _ in 0..12 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    let channels = loops(&client);
    assert_eq!(
        channels.len(),
        1,
        "expected one spatial water loop along the Elwynn shore: {channels:?}"
    );
    assert!(channels[0].2.is_some());

    // The avatar stays on the bank. Move the real environment camera across
    // the authored Elwynn surface (Z 57.631) and resolve its ordinary audio frame.
    for (z, submerged) in [(55., true), (61., false)] {
        let world = client.world.as_mut().unwrap();
        world
            .set_client_camera(&mut engine, [-9502., -352., z], Quat::IDENTITY)
            .unwrap();
        world
            .update_at(&mut engine, 0., elapsed.as_secs_f64())
            .unwrap();
        let (frame, _) = client.zone_audio.frame(
            world,
            &client.session,
            &client.maps,
            elapsed.as_secs_f64(),
            false,
            false,
        );
        assert_eq!(frame.submerged, submerged);
        client
            .liquid_loops
            .frame(&mut client.audio, world, frame, 1. / 30.);
        client.audio.source_zone_frame(frame);
        assert_eq!(loops(&client).is_empty(), submerged);
        assert_eq!(
            client.audio.source_zone_diagnostics()["ambience_kit"].as_u64() == Some(4209),
            submerged,
            "the original Underwater ambience takes over at the same camera edge"
        );
    }

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| s.run("SetCVar('MapWaterSounds','0')"))
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        loops(&client).is_empty(),
        "MapWaterSounds=0 immediately stops the loop"
    );
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| s.run("SetCVar('MapWaterSounds','1')"))
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(loops(&client).len(), 1);

    harness
        .events
        .send(SessionEvent::TransferPending {
            map_id: 36,
            transport_entry: None,
            from_map: None,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: 36,
            position: [-14., -383., 62.],
            orientation: 0.,
            needs_ack: true,
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        loops(&client).is_empty(),
        "a worldport drops the previous map's shore emitter"
    );
}
