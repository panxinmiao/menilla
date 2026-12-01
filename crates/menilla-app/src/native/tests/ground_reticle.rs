//! Original spell rows, terrain and reticle textures through the native host and GPU.
use super::*;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_ground_spell_reticle_uses_live_pointer_and_cancels() {
    const FLAMESTRIKE: u32 = 2120;
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "ground targeting in Elwynn",
    });
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[
                (23, 1000),
                (29, 1000),
                (34, 60),
                (36, 0x0801),
            ]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    harness
        .events
        .send(SessionEvent::SpellBook {
            spell_ids: vec![FLAMESTRIKE],
            cooldowns: Vec::new(),
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);

    let name = client
        .session
        .catalogs
        .spells
        .as_ref()
        .unwrap()
        .catalog
        .get(FLAMESTRIKE)
        .unwrap()
        .name
        .clone();
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| {
            script.lua().globals().set("ReticleSpell", name)?;
            script.run("CastSpellByName(ReticleSpell); assert(SpellIsTargeting())")
        })
        .unwrap();

    let (width, height) = engine.size();
    let mut ground = None;
    for v in [0.65, 0.62, 0.58, 0.52, 0.48] {
        let pixel = [width as f32 * 0.50, height as f32 * v];
        if client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .hit_test_pixel(pixel)
        {
            continue;
        }
        client.cursor = Some(pixel);
        step(&mut client, &mut engine, &mut elapsed);
        if let Some(preview) = client.pointer.facts.reticle.filter(|p| p.acceptable) {
            ground = Some((pixel, preview));
            break;
        }
    }
    let (pixel, preview) = ground.expect("a world mouse ray hits actual terrain in cast range");
    assert_eq!(preview.radius, 5., "SpellRadius.dbc Flamestrike footprint");
    assert_eq!(client.pointer.facts.stem, "Cast");
    let green = engine.renderer.readback_pixels().unwrap();

    // Replay just the composition on the same world and camera to isolate
    // the original texture and actual pipeline from moving world content.
    let world = client.world.as_mut().unwrap();
    world.present_ground_reticle(&engine, &client.picking, None);
    client.render(&mut engine).unwrap();
    let plain = engine.renderer.readback_pixels().unwrap();
    assert_ne!(
        green, plain,
        "the acceptable source decal must reach GPU pixels"
    );

    let world = client.world.as_mut().unwrap();
    let mut red_preview = preview;
    red_preview.acceptable = false;
    world.present_ground_reticle(&engine, &client.picking, Some(red_preview));
    client.render(&mut engine).unwrap();
    let red = engine.renderer.readback_pixels().unwrap();
    assert_ne!(
        red, plain,
        "the range refusal uses the smaller source decal"
    );
    assert_ne!(
        red, green,
        "the two source texture states render differently"
    );

    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.run("SpellStopTargeting()"))
        .unwrap();
    client.cursor = Some(pixel);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.pointer.facts.reticle.is_none());
    assert!(
        !harness.commands.try_iter().any(|cmd| matches!(
            cmd,
            menilla_session::ClientCommand::CastSpell { .. }
                | menilla_session::ClientCommand::CastSpellAtSource { .. }
                | menilla_session::ClientCommand::CastSpellAtDest { .. }
        )),
        "hover must never send a cast",
    );

    // The pet's own version of Flamestrike takes the same terrain ray through
    // WorldFrame and sends a destination in server coordinates with its GUID.
    use benilla_protocol::messages::{UseItemTarget, PET_ACT_DISABLED};
    use menilla_session::ClientCommand;
    use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent};
    const PET_FLAMESTRIKE: u32 = 11829;
    let pet = crate::client::tests::send_active_pet(
        &client.session,
        &harness,
        [-8949.95, -136., 83.53],
        &[(u32::from(PET_ACT_DISABLED) << 24) | PET_FLAMESTRIKE],
    );
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run("CastPetAction(1); assert(SpellIsTargeting())")
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    let reticle = client
        .pointer
        .facts
        .reticle
        .expect("pet spell shows its ground target");
    assert!(
        reticle.acceptable,
        "the pet is within range of the highlighted terrain"
    );
    let projection = client
        .world
        .as_ref()
        .unwrap()
        .client_camera_projection(&engine, engine.size())
        .unwrap();
    let expected = menilla_assets::myth_to_wow(reticle.point + projection.origin);
    crate::native::pointer::installed_world::record(
        &mut client,
        &engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(f64::from(pixel[0]), f64::from(pixel[1])),
        },
    );
    for state in [ElementState::Pressed, ElementState::Released] {
        crate::native::pointer::installed_world::record(
            &mut client,
            &engine,
            pixel,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            },
        );
    }
    let casts: Vec<_> = harness
        .commands
        .try_iter()
        .filter(|command| {
            matches!(
                command,
                ClientCommand::PetCastSpell { .. }
                    | ClientCommand::PetAction { .. }
                    | ClientCommand::CastSpell { .. }
                    | ClientCommand::CastSpellAtDest { .. }
                    | ClientCommand::CastSpellAtSource { .. }
            )
        })
        .collect();
    assert!(
        matches!(casts.as_slice(), [ClientCommand::PetCastSpell {
        caster_guid, spell_id: PET_FLAMESTRIKE, target: UseItemTarget::Dest(hit)
    }] if *caster_guid == pet && hit.iter().zip(expected).all(|(a,b)| (a-b).abs() < 0.01)),
        "pet cast at the displayed ground point {expected:?}: {casts:?}"
    );
}
