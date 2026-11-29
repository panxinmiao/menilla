//! Source foam over the original Elwynn water with a live streamed mover.
use super::*;
use benilla_protocol::ObjectFields;

#[test]
#[ignore = "requires original MPQs, headless GPU and MemoryNet"]
fn installed_native_water_foam_uses_wet_cells_and_the_live_ripple_command() {
    const TARGET: u64 = 0x43;
    const FEET: [f32; 3] = [-9502., -352., 56.5]; // Authored water at 57.631; ground at 51.55.
    let (mut client, mut engine, mut elapsed, harness, mut remote) =
        transfer_fixture(Destination {
            map: 0,
            position: [-9486., -352., 59.66],
            orientation: std::f32::consts::PI,
            label: "Elwynn river foam",
        });
    let SessionEvent::ObjectCreate {
        guid,
        position,
        speeds,
        fields,
        ..
    } = &mut remote
    else {
        unreachable!();
    };
    *guid = TARGET;
    *position = FEET;
    *speeds = Some(benilla_protocol::MoveSpeeds {
        walk: 2.5,
        run: 7.,
        run_back: 4.5,
        swim: 4.722222,
        swim_back: 2.5,
        turn_rate: std::f32::consts::PI,
    });
    fields.merge(ObjectFields::from_pairs(&[(0, TARGET as u32), (1, 0)]));
    let send = |event| harness.events.send(event).unwrap();
    send(remote);
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        foam(&client, &engine)["rings"].as_u64().unwrap() > 0,
        "{}",
        foam(&client, &engine)
    );

    send(SessionEvent::UnitMove {
        guid: TARGET,
        position: FEET,
        orientation: 0.,
        flags: 1 | menilla_session::world::motion::move_flags::SWIMMING,
        pitch: 0.,
        time: 1000,
        verb: benilla_protocol::RelayVerb::Pose,
        fall_time: 0,
        jump: None,
        transport: None,
    });
    for _ in 0..24 {
        step(&mut client, &mut engine, &mut elapsed);
        if foam(&client, &engine)["wakes"].as_u64().unwrap() > 0 {
            break;
        }
    }
    let published = foam(&client, &engine);
    assert!(published["wakes"].as_u64().unwrap() > 0, "{published}");
    assert!(published["vertices"].as_u64().unwrap() > 0, "{published}");

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run("ConsoleExec('waterRipples 0')")
        })
        .unwrap();
    assert_eq!(client.session.source_world_options().water_ripples, 0);
    // Age by a few animation ticks so the source alpha ramp is nonzero.
    for _ in 0..4 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(foam(&client, &engine)["emitted"], published["emitted"]);

    let now = client.virtual_elapsed.as_secs_f32();
    let world = client.world.as_mut().unwrap();
    let eye = [-9493., -356., 61.5];
    let target = [-9500., -352., 57.63];
    let forward =
        (menilla_assets::wow_to_myth(target) - menilla_assets::wow_to_myth(eye)).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let rotation = Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward));
    world.set_client_camera(&mut engine, eye, rotation).unwrap();
    world
        .update_at(&mut engine, 0., elapsed.as_secs_f64())
        .unwrap();
    engine.update(0.);
    crate::native::water_feedback::frame(
        world, &engine, &client.session, now, 0.,
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        || {},
    );
    world.compose(&mut engine).unwrap().0.render();
    let foamed = engine.renderer.readback_pixels().unwrap();
    // Age only the effect records. The camera, liquid and all model poses stay fixed.
    world.present_client_water_feedback(
        &engine,
        [],
        now + 1.,
        0.,
        client.session.source_world_options(),
    );
    world.compose(&mut engine).unwrap().0.render();
    let plain = engine.renderer.readback_pixels().unwrap();
    assert_eq!(foam(&client, &engine)["vertices"], 0);
    assert!(
        foamed != plain,
        "the original foam stencil must reach water pixels"
    );
}

fn foam(client: &Client, engine: &Engine) -> serde_json::Value {
    client.world.as_ref().unwrap().audit(engine)["environment"]["water_foam"].clone()
}
