use super::*;
use benilla_formats::{LightCatalog, Submersion};
use benilla_protocol::{
    field::{FIELD_PLAYER_FLAGS, FIELD_UNIT_HEALTH},
    ObjectFields,
};

#[test]
#[ignore = "requires installed Northshire and Metal/GPU; MemoryNet"]
fn installed_ghost_light_sky_and_death_pass_follow_the_player_flag() {
    let (mut client, mut engine, mut elapsed, wire, mut create) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Northshire ghost light",
    });
    let catalog = LightCatalog::load(client.world.as_mut().unwrap().chain_mut()).unwrap();
    let flags = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .fields
        .player_flags();
    let update = |health, player_flags| {
        wire.events
            .send(SessionEvent::ObjectValues {
                guid: 0x42,
                fields: ObjectFields::from_pairs(&[
                    (FIELD_UNIT_HEALTH, health),
                    (FIELD_PLAYER_FLAGS, player_flags),
                ]),
            })
            .unwrap();
        wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    };
    let verify = |client: &Client, engine: &Engine, ghost: bool, death_fx: bool| {
        let world = client.world.as_ref().unwrap();
        let map = world.client_map_id();
        let eye = world.camera_wow();
        let time = world.consumed_world_time().unwrap().minute * 2;
        let expected = catalog.sample_blended(map, eye, time, false, Submersion::Dry, ghost);
        let lighting = world.resolved_lighting().unwrap();
        assert_eq!(
            lighting.ambient, expected.ambient,
            "ambient for ghost={ghost}"
        );
        assert_eq!(lighting.diffuse, expected.sun_diffuse);
        assert_eq!(lighting.scene_fog.color, expected.fog_color);
        let publication = world.environment_publication_diagnostics(engine).unwrap();
        assert_eq!(
            publication["ffx_uniform"][1].as_f64(),
            Some(if death_fx { 1. } else { 0. })
        );
        let sky = ghost.then(|| catalog.ghost_skybox(map, eye).unwrap());
        assert_eq!(publication["visible_skybox"].as_str(), sky);
    };
    let lua = |client: &mut Client, code| {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| s.run(code)).unwrap();
    };
    // The fixture dismisses its loading cover after submitting the last covered frame.
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, false, false);
    capture(&client, &mut engine, "northshire-alive");
    update(0, flags);
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, false, false);
    lua(
        &mut client,
        "StaticPopup_OnClick(assert(StaticPopup_FindVisible('DEATH')), 1)",
    );
    step(&mut client, &mut engine, &mut elapsed);
    assert!(wire
        .commands
        .try_iter()
        .any(|cmd| matches!(cmd, menilla_session::ClientCommand::RepopRequest)));
    update(1, flags | 0x10);
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, true, true);
    capture(&client, &mut engine, "northshire-ghost");
    lua(&mut client, "SetCVar('ffxDeath', '0')");
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, true, false);
    capture(&client, &mut engine, "northshire-ghost-death-pass-off");
    lua(&mut client, "SetCVar('ffxDeath', '1'); SetCVar('ffx', '0')");
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, true, false);
    lua(&mut client, "SetCVar('ffx', '1'); SetCVar('ffxGlow', '0')");
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, true, true);
    lua(&mut client, "SetCVar('ffxGlow', '1')");
    update(100, flags);
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, false, false);
    // Cross continents while ghosted. The new SelfPlayer is created alive.
    equip_before_worldport(&mut client, &mut engine, &mut elapsed, &wire, &mut create);
    update(1, flags | 0x10);
    step(&mut client, &mut engine, &mut elapsed);
    verify(&client, &engine, true, true);
    worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &wire,
        &create,
        Destination {
            map: 1,
            position: [-618.518, -4251.67, 38.718],
            orientation: 0.,
            label: "durotar-alive-after-ghost-worldport",
        },
    );
    verify(&client, &engine, false, false);
}
