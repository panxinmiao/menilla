//! Stock world clicks and merchant windows meet the installed character voice in the mixer.
use super::*;
use crate::{
    native::pointer::installed_world,
    sound::source_channels::{SourceLatch, SourceSoundOwner},
};
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use menilla_session::ClientCommand;
use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent};

pub(super) const NPC: u64 = 0xf130_0000_2600_0001;
const PLAYER_POSITION: [f32; 3] = [-8949.95, -132.493, 83.5312];
// CreatureDisplayInfo 793 references NPCSounds 50 in the 5875 installation.
const HELLO: u32 = 5977;
const GOODBYE: u32 = 5978;
const ANNOYED: u32 = 5979;

fn click(client: &mut Client, engine: &Engine, pixel: [f32; 2], button: MouseButton) {
    for state in [ElementState::Pressed, ElementState::Released] {
        installed_world::record(
            client,
            engine,
            pixel,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button,
            },
        );
    }
}

fn greetings(client: &Client, engine: &Engine) -> Vec<u32> {
    let world = client.world.as_ref().unwrap();
    let owner = world
        .client_actor_entity(NPC)
        .map(|entity| SourceSoundOwner {
            scene: world.client_actor_scene_handle(),
            entity,
        });
    client
        .audio
        .source_observed_channels()
        .into_iter()
        .filter_map(|(kit, _, position, latch, source)| {
            if latch != SourceLatch::Greeting {
                return None;
            }
            assert_eq!(source, owner);
            let actual = world
                .client_actor_entity_world(engine, owner.unwrap().entity)
                .unwrap()
                .translation;
            assert!((Vec3::from(position.unwrap()) - Vec3::from(actual)).length() < 0.01);
            Some(kit)
        })
        .collect()
}

fn finish_line(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration) {
    let frames = client.audio.status().sample_rate as usize * 8;
    let pcm = client.audio.capture_model_pcm(frames).unwrap();
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.0001));
    step(client, engine, elapsed);
    assert!(greetings(client, engine).is_empty());
}

pub(super) fn merchant_fixture() -> (Client, Engine, Duration, Harness, [f32; 3]) {
    let start = Destination {
        map: 0,
        position: PLAYER_POSITION,
        orientation: 0.,
        label: "Northshire merchant voices",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    let [x, y, z] = start.position;
    let position = [x + 2., y + 1.5, z];
    let send = |event| harness.events.send(event).unwrap();
    send(SessionEvent::ObjectCreate {
        guid: NPC,
        kind: EntityKind::Unit,
        display_id: Some(793),
        position,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (0, NPC as u32),
            (1, (NPC >> 32) as u32),
            (2, 9),
            (3, 38),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (34, 5),
            (35, 14),
            (131, 793),
            (132, 793),
            (147, 4),
        ])
        .into_created(ObjectType::Unit),
    });
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "merchant model",
        |client| {
            client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(NPC)
                .is_some()
        },
    );
    (client, engine, elapsed, harness, position)
}

#[test]
#[ignore = "requires installed Northshire, stock FrameXML and a headless GPU; MemoryNet"]
fn installed_item_on_model_selects_the_npc_and_ground_confirms_deletion() {
    const ITEM: u64 = ((benilla_protocol::guid::HIGH_ITEM as u64) << 48) | 0x711;
    const ENTRY: u32 = 2589;
    let (mut client, mut engine, mut elapsed, harness, position) = merchant_fixture();
    for event in [
        SessionEvent::ItemTemplate {
            entry: ENTRY,
            info: Some(Box::new(crate::client::tests::item_info("Linen Cloth"))),
        },
        SessionEvent::ItemCreate {
            guid: ITEM,
            container: false,
            fields: ObjectFields::from_pairs(&[
                (0, ITEM as u32),
                (1, (ITEM >> 32) as u32),
                (2, 3),
                (3, ENTRY),
                (6, 0x42),
                (8, 0x42),
                (14, 1),
            ])
            .into_created(ObjectType::Item),
        },
        SessionEvent::ObjectValues {
            guid: 0x42,
            fields: ObjectFields::from_pairs(&[(532, ITEM as u32), (533, (ITEM >> 32) as u32)]),
        },
        SessionEvent::ObjectUpdateEnd,
    ] {
        harness.events.send(event).unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run(
                r#"
        local watch = CreateFrame("Frame")
        watch:RegisterEvent("DELETE_ITEM_CONFIRM")
        DropConfirms = 0
        watch:SetScript("OnEvent", function() DropConfirms = DropConfirms + 1 end)
        PickupContainerItem(0, 1)
        assert(CursorHasItem() and not UnitExists("target"))
    "#,
            )
        })
        .unwrap();
    let target = installed_world::unit_pixel(&mut client, &engine, NPC, position);
    let (w, h) = engine.size();
    let ground = [w as f32 * 0.5, h as f32 * 0.63];
    let world = client.world.as_ref().unwrap();
    let ground_ray = world
        .client_pick_screen(&engine, &mut client.picking, ground, (w, h), [], |_| None)
        .unwrap();
    assert!(ground_ray.world_distance.is_some());
    for (pixel, expected_confirms) in [(target, 0), (ground, 1)] {
        client.cursor = Some(pixel);
        installed_world::record(
            &mut client,
            &engine,
            pixel,
            WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position: winit::dpi::PhysicalPosition::new(
                    f64::from(pixel[0]),
                    f64::from(pixel[1]),
                ),
            },
        );
        click(&mut client, &engine, pixel, MouseButton::Left);
        step(&mut client, &mut engine, &mut elapsed);
        let ui = client.session.world_ui.as_mut().unwrap();
        let (held, confirms) = ui
            .script
            .hosted(&mut ui.host, |s| {
                s.eval::<(bool, i32)>("return CursorHasItem() == 1, DropConfirms")
            })
            .unwrap();
        let selected = client.pointer.facts.selected.map(|r| r.guid);
        eprintln!("Northshire click {pixel:?}: selected={selected:?} held={held} delete_confirms={confirms}");
        assert_eq!(
            (selected, held, confirms),
            (Some(NPC), true, expected_confirms)
        );
        capture(
            &client,
            &mut engine,
            if expected_confirms == 0 {
                "item-click-model"
            } else {
                "item-click-ground"
            },
        );
    }
    assert!(!harness
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::DestroyItem { .. })));
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA, WOW_NOSOUND=1, and headless Metal/GPU; MemoryNet"]
fn installed_npc_click_cycle_and_vendor_greetings_play_at_the_speaker() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let (mut client, mut engine, mut elapsed, harness, position) = merchant_fixture();
    let [x, y, z] = PLAYER_POSITION;
    let send = |event| harness.events.send(event).unwrap();
    let pixel = installed_world::unit_pixel(&mut client, &engine, NPC, position);
    client.cursor = Some(pixel);
    installed_world::record(
        &mut client,
        &engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(f64::from(pixel[0]), f64::from(pixel[1])),
        },
    );
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.pointer.facts.hovered.map(|o| o.guid), Some(NPC));
    assert!(greetings(&client, &engine).is_empty());
    click(&mut client, &engine, pixel, MouseButton::Left);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.pointer.facts.selected.map(|o| o.guid), Some(NPC));
    assert!(
        greetings(&client, &engine).is_empty(),
        "a hostile target cannot greet"
    );
    send(SessionEvent::ObjectValues {
        guid: NPC,
        fields: ObjectFields::from_pairs(&[(35, 11)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    for expected in [HELLO, HELLO, HELLO, HELLO, HELLO, ANNOYED] {
        click(&mut client, &engine, pixel, MouseButton::Left);
        step(&mut client, &mut engine, &mut elapsed);
        assert_eq!(client.pointer.facts.selected.map(|o| o.guid), Some(NPC));
        assert_eq!(greetings(&client, &engine), [expected], "select greeting");
        // Clicking again during the voice neither overlaps it nor consumes the next take.
        click(&mut client, &engine, pixel, MouseButton::Left);
        step(&mut client, &mut engine, &mut elapsed);
        assert_eq!(greetings(&client, &engine), [expected]);
        finish_line(&mut client, &mut engine, &mut elapsed);
    }

    click(&mut client, &engine, pixel, MouseButton::Right);
    assert!(harness
        .commands
        .try_iter()
        .any(|c| matches!(c, ClientCommand::ListInventory { guid: NPC })));
    send(SessionEvent::VendorInventory {
        vendor: NPC,
        items: vec![],
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval::<bool>("return MerchantFrame:IsVisible() and true or false")
        .unwrap());
    assert_eq!(greetings(&client, &engine), [HELLO], "vendor opens");
    finish_line(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run("HideUIPanel(MerchantFrame); assert(not MerchantFrame:IsVisible())")
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(greetings(&client, &engine), [GOODBYE], "vendor closes");
    finish_line(&mut client, &mut engine, &mut elapsed);
    click(&mut client, &engine, pixel, MouseButton::Left);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        greetings(&client, &engine),
        [HELLO],
        "window resets the click sequence"
    );
    finish_line(&mut client, &mut engine, &mut elapsed);
    send(SessionEvent::VendorInventory {
        vendor: NPC,
        items: vec![],
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(greetings(&client, &engine), [HELLO]);
    finish_line(&mut client, &mut engine, &mut elapsed);
    send(SessionEvent::ObjectMove {
        guid: NPC,
        position: [x + 12., y, z],
        orientation: 0.,
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert!(!client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval::<bool>("return MerchantFrame:IsVisible() and true or false")
        .unwrap());
    assert!(
        greetings(&client, &engine).is_empty(),
        "leaving interaction range is silent"
    );
    send(SessionEvent::ObjectMove {
        guid: NPC,
        position,
        orientation: 0.,
    });
    send(SessionEvent::VendorInventory {
        vendor: NPC,
        items: vec![],
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(greetings(&client, &engine), [HELLO]);
    let entity = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_entity(NPC)
        .unwrap();
    send(SessionEvent::ObjectDestroyed(NPC));
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    // The GUID leaves the index first. The old scene entity still owns its voice while fading.
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "NPC retired",
        |client| {
            !client
                .world
                .as_ref()
                .unwrap()
                .contains_client_actor_entity(entity)
        },
    );
    assert!(
        greetings(&client, &engine).is_empty(),
        "despawn releases the speaking voice"
    );
}
