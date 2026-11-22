//! Original authored left/right keys through the native movement and print pass.
use super::*;
use benilla_protocol::ObjectFields;

#[test]
#[ignore = "requires original MPQs, headless GPU and MemoryNet"]
fn installed_native_authored_footplants_project_on_snow_and_expire() {
    const TARGET: u64 = 0x43;
    // A flat patch outside Kharanos whose GroundEffectTexture resolves to Snow.
    let start = Destination {
        map: 0,
        position: [-5595.89, -513.48, 401.56027],
        orientation: 0.,
        label: "footprints near Kharanos",
    };
    let (mut client, mut engine, mut elapsed, harness, mut remote) = transfer_fixture(start);
    let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        speeds,
        ..
    } = &mut remote
    else {
        unreachable!();
    };
    *guid = TARGET;
    // Remote observers use the LIVING speeds. The local character fixture
    // owns a separate mover and deliberately lacks these wire values.
    *speeds = Some(benilla_protocol::MoveSpeeds {
        walk: 2.5,
        run: 7.,
        run_back: 4.5,
        swim: 4.722222,
        swim_back: 2.5,
        turn_rate: std::f32::consts::PI,
    });
    position[0] += 2.;
    let feet = *position;
    fields.merge(ObjectFields::from_pairs(&[(0, TARGET as u32), (1, 0)]));
    let send = |event| harness.events.send(event).unwrap();
    send(remote);
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "footprint actor body",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(TARGET)
                .is_some()
        },
    );
    let actor = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_live_entity(TARGET)
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(footprints(&client, &engine)["spawned"], 0);
    send(SessionEvent::UnitMove {
        guid: TARGET,
        position: feet,
        orientation: 0.,
        flags: 1,
        pitch: 0.,
        time: 1000,
        verb: benilla_protocol::RelayVerb::Pose,
        fall_time: 0,
        jump: None,
        transport: None,
    });
    for _ in 0..54 {
        step(&mut client, &mut engine, &mut elapsed);
        if footprints(&client, &engine)["spawned"].as_u64().unwrap() >= 2 {
            break;
        }
    }
    let data = footprints(&client, &engine);
    for key in [*b"$RR0", *b"$RL0"] {
        assert!(
            client.model_events.authored_marker_count(actor.entity, key) > 0,
            "missing actual {key:?} crossing; motion={:?}, driver={}, prints={data}",
            client
                .session
                .objects()
                .object(TARGET)
                .map(|object| object.animation_motion()),
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_animation_diagnostics(TARGET)
                .unwrap_or_default()
        );
    }
    assert!(data["shared"].as_u64().unwrap() >= 2, "{data}");
    assert_eq!(data["own"], 0);
    assert_eq!(data["last_shared_ink"][0], 1, "{data}");
    assert_eq!(
        data["last_shared_ink"][1]
            .as_str()
            .unwrap()
            .to_ascii_lowercase(),
        "textures\\footsteps\\basefootprint",
        "{data}"
    );
    assert!(data["vertices"].as_u64().unwrap() > 0, "{data}");

    // The authored stamp is only a third of a yard wide. Frame that actual
    // fired point from close by, then keep the camera and poses fixed.
    let now = client.virtual_elapsed.as_secs_f32();
    let world = client.world.as_mut().unwrap();
    let last = serde_json::from_value::<[f32; 3]>(data["last_shared_point"].clone()).unwrap();
    let anchor = Vec3::from(last);
    let eye = anchor + Vec3::new(0.3, 2.6, 0.4);
    let forward = (anchor - eye).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let rotation = Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward));
    let origin = menilla_assets::wow_to_myth(world.origin_wow());
    world
        .set_client_camera(
            &mut engine,
            menilla_assets::myth_to_wow(origin + eye),
            rotation,
        )
        .unwrap();
    world
        .update_at(&mut engine, 0., elapsed.as_secs_f64())
        .unwrap();
    // Leave the projected marks resident and remove the actors from this
    // render-only control, so the actual walking model cannot cover its ink.
    let own = world.client_actor_live_entity(0x42).unwrap().entity;
    let scene = engine.scene_manager.active_scene_mut().unwrap();
    scene.edit_node(actor.entity).set_visible(false);
    scene.edit_node(own).set_visible(false);
    engine.update(0.);
    world
        .present_client_footprints(&engine, vec![], now)
        .unwrap();
    assert!(
        world.audit(&engine)["environment"]["footprints"]["vertices"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert!(
        world
            .client_camera_projection(&engine, engine.size())
            .unwrap()
            .screen_wow(menilla_assets::myth_to_wow(origin + anchor))
            .is_some()
    );
    world.compose(&mut engine).unwrap().0.render();
    let printed = engine.renderer.readback_pixels().unwrap();
    let draw = world.audit(&engine)["environment"]["footprints"]["pass"].clone();
    assert!(draw["draws"].as_u64().unwrap() > 0, "{draw}");
    assert!(draw["textures_uploaded"].as_u64().unwrap() > 0, "{draw}");
    assert_eq!(draw["source_gamma_hdr_submitted"], true, "{draw}");
    assert_eq!(draw["rejected_batches"], 0, "{draw}");
    world
        .present_client_footprints(&engine, vec![], now + 6.1)
        .unwrap();
    world.compose(&mut engine).unwrap().0.render();
    let clear = engine.renderer.readback_pixels().unwrap();
    assert_eq!(footprints(&client, &engine)["vertices"], 0);
    assert!(
        printed != clear,
        "the original ink must alter world pixels near the authored point {last:?}; draw={draw}"
    );
}

fn footprints(client: &Client, engine: &Engine) -> serde_json::Value {
    client.world.as_ref().unwrap().audit(engine)["environment"]["footprints"].clone()
}
