//! Live shadow CVar and the original multiply pass on a controlled terrain view.
use super::*;

#[test]
#[ignore = "requires original MPQs, headless GPU and MemoryNet"]
fn installed_native_blob_shadow_follows_shadowlod_on_original_terrain() {
    let (mut client, mut engine, mut elapsed, _, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "unit shadow in installed Elwynn",
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        shadow_vertices(&client, &engine) > 0,
        "the live player projects onto resident ADT"
    );

    let with_shadow = engine.renderer.readback_pixels().unwrap();
    set_shadow_lod(&mut client, 0);
    client.render(&mut engine).unwrap();
    assert_eq!(shadow_vertices(&client, &engine), 0);
    let without_shadow = engine.renderer.readback_pixels().unwrap();
    assert!(
        with_shadow
            .chunks_exact(4)
            .zip(without_shadow.chunks_exact(4))
            .any(|(a, b)| { a[..3].iter().zip(&b[..3]).all(|(x, y)| x <= y) && a[..3] != b[..3] }),
        "the original multiply draw must darken world pixels"
    );

    set_shadow_lod(&mut client, 1);
    client.render(&mut engine).unwrap();
    assert!(shadow_vertices(&client, &engine) > 0);
    assert_ne!(engine.renderer.readback_pixels().unwrap(), without_shadow);
}

fn set_shadow_lod(client: &mut Client, lod: i32) {
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run(&format!("SetCVar('shadowLOD', {lod})"))
        })
        .unwrap();
    assert_eq!(client.session.cvar("shadowLOD"), Some(lod.to_string()));
}

fn shadow_vertices(client: &Client, engine: &Engine) -> u64 {
    client.world.as_ref().unwrap().audit(engine)["environment"]["blob_shadow_vertices"]
        .as_u64()
        .unwrap()
}
