//! Live stock target selection and the original ring in the retained world compositor.
use super::*;
use benilla_protocol::ObjectFields;

#[test]
#[ignore = "requires original MPQs, headless GPU and MemoryNet"]
fn installed_native_target_ring_projects_and_releases_a_live_selection() {
    const TARGET: u64 = 0x43;
    let (mut client, mut engine, mut elapsed, harness, mut target) =
        transfer_fixture(Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.,
            label: "selection ring in Elwynn",
        });
    let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        ..
    } = &mut target
    else {
        unreachable!()
    };
    *guid = TARGET;
    position[0] += 5.;
    fields.merge(ObjectFields::from_pairs(&[(0, TARGET as u32), (1, 0)]));
    let send = |event| harness.events.send(event).unwrap();
    send(target);
    send(SessionEvent::ObjectUpdateEnd);
    send(SessionEvent::PlayerName {
        guid: TARGET,
        name: "Ring target".into(),
        race: 1,
        class: 1,
        gender: 0,
    });
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "selection ring target body",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(TARGET)
                .is_some()
        },
    );
    assert_eq!(ring_vertices(&client, &engine), 0);

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run(
                "TargetByName('Ring target', true); assert(UnitName('target') == 'Ring target')",
            )
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        ring_vertices(&client, &engine) > 0,
        "selected feet must project onto installed ADT"
    );

    // Isolate the ring on the same scene, camera and clock, excluding all UI
    // selection changes and leaving any other world passes in place.
    let world = client.world.as_mut().unwrap();
    world.compose(&mut engine).unwrap().0.render();
    let with_ring = engine.renderer.readback_pixels().unwrap();
    world.present_client_target_ring(&engine, None, 0).unwrap();
    world.compose(&mut engine).unwrap().0.render();
    let without_ring = engine.renderer.readback_pixels().unwrap();
    assert_ne!(
        with_ring, without_ring,
        "original additive ring must reach world pixels"
    );

    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        ring_vertices(&client, &engine) > 0,
        "the live selection seats it again"
    );
    send(SessionEvent::ObjectDestroyed(TARGET));
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        ring_vertices(&client, &engine),
        0,
        "a retiring visual cannot retain the ring"
    );
}

fn ring_vertices(client: &Client, engine: &Engine) -> u64 {
    client.world.as_ref().unwrap().audit(engine)["environment"]["target_ring_vertices"]
        .as_u64()
        .unwrap()
}
