//! Reuse the native map fixture: source messages, real rendered body picking
//! and unmodified StockUi pointer records. No generated model or picked GUID.
use super::super::Client;
use crate::client::{tests::Harness, world_input};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent, messages::ObjectType};
use menilla_assets::surface_material::WowSurfaceMaterial;
use menilla_world::runtime::source_picking::PickKey;
use myth::prelude::*;
use std::time::Duration;
use winit::{
    dpi::PhysicalPosition,
    event::{DeviceId, ElementState, MouseButton, WindowEvent},
};

fn tags(client: &Client, engine: &Engine, guid: u64) -> Vec<u32> {
    let world = client.world.as_ref().unwrap();
    let scene = engine
        .scene_manager
        .get_scene(world.client_actor_scene_handle())
        .unwrap();
    let mut pending = vec![world.client_actor_entity(guid).unwrap()];
    let mut tags = vec![];
    while let Some(node) = pending.pop() {
        if let Some(view) = scene.node(node) {
            pending.extend_from_slice(view.children());
        }
        if let Some(mesh) = scene.mesh(node) {
            let material = engine.assets.materials.get(mesh.material).unwrap();
            if let Some(surface) = material
                .as_custom::<WowSurfaceMaterial>()
                .filter(|s| s.source_lighting_bindings().is_some())
            {
                tags.push(surface.source_tag());
            }
        }
    }
    assert!(
        !tags.is_empty(),
        "actual live actor owns source-lighting surfaces"
    );
    tags
}
pub(in crate::native) fn record(
    client: &mut Client,
    engine: &Engine,
    pixel: [f32; 2],
    event: WindowEvent,
) {
    let now = client.virtual_elapsed.as_secs_f32();
    let world = client.world.as_ref().unwrap();
    let ui = client.session.world_ui.as_mut().unwrap();
    let context = world_input::ClickContext {
        now,
        covering: false,
        inspect: false,
        frame_travel: Some([0.; 2]),
    };
    ui.on_event_with(&event, 1., |script, host, input| {
        world_input::dispatch(
            script,
            host,
            input,
            engine,
            world,
            &mut client.picking,
            Some(pixel),
            engine.size(),
            context,
            Some(&event),
        )
    });
    assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
}
pub(in crate::native) fn unit_pixel(
    client: &mut Client,
    engine: &Engine,
    guid: u64,
    position: [f32; 3],
) -> [f32; 2] {
    target_pixel(client, engine, PickKey::Unit(guid), position)
}

pub(in crate::native) fn target_pixel(
    client: &mut Client,
    engine: &Engine,
    key: PickKey,
    position: [f32; 3],
) -> [f32; 2] {
    let world = client.world.as_ref().unwrap();
    let projection = world.client_camera_projection(engine, engine.size()).unwrap();
    let ui = client.session.world_ui.as_ref().unwrap();
    [0.4, 0.8, 1.2, 1.5, 0.12].into_iter().find_map(|height| {
        let mut aim = position;
        aim[2] += height;
        let pixel = projection.screen_wow(aim)?;
        if ui.hit_test_pixel(pixel) {
            return None;
        }
        let hits = world_input::pointer::pick_at(engine, world, &ui.host, &mut client.picking, pixel)
            .unwrap()?;
        let hit = match key {
            PickKey::Unit(_) => hits.unit?,
            PickKey::Object(_) => hits.object?,
        };
        (hit.key == key && !hit.refused).then_some(pixel)
    }).expect("WorldFrame ray must reach the specified model")
}

pub(crate) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    step: fn(&mut Client, &mut Engine, &mut Duration),
) {
    const GUID: u64 = 0x711;
    let display = client.session.catalogs.create.body_display(1, 0).unwrap();
    let mut position = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap()
        .position;
    position[0] += 1.2;
    for event in [
        SessionEvent::ObjectCreate {
            guid: GUID,
            kind: EntityKind::Player,
            display_id: Some(display),
            position,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (0, GUID as u32),
                (2, 0x19),
                (4, 1f32.to_bits()),
                (22, 100),
                (28, 100),
                (34, 1),
                (35, 1),
                (36, 0x0101),
                (131, display),
                (132, display),
                (193, 0),
                (194, 2 << 24),
            ])
            .into_created(ObjectType::Player),
        },
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PlayerName {
            guid: GUID,
            name: "Pointerfixture".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    ] {
        harness.events.send(event).unwrap();
    }
    for _ in 0..8 {
        step(client, engine, elapsed);
        if client
            .world
            .as_ref()
            .unwrap()
            .client_actor_root(GUID)
            .is_some()
        {
            break;
        }
    }
    let pixel = unit_pixel(client, engine, GUID, position);
    client.cursor = Some(pixel);
    record(
        client,
        engine,
        pixel,
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(pixel[0] as f64, pixel[1] as f64),
        },
    );
    client.render(engine).unwrap();
    assert_eq!(client.pointer.facts.hovered.map(|o| o.guid), Some(GUID));
    assert!(
        tags(client, engine, GUID)
            .iter()
            .all(|tag| tag & 0x8000_0000 != 0)
    );
    assert!(
        tags(client, engine, 0x42)
            .iter()
            .all(|tag| tag & 0x8000_0000 == 0),
        "same authored model's unhovered self does not inherit the material flag"
    );
    for state in [ElementState::Pressed, ElementState::Released] {
        record(
            client,
            engine,
            pixel,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button: MouseButton::Left,
            },
        );
    }
    client.render(engine).unwrap();
    assert_eq!(
        client.pointer.facts.selected.map(|o| o.guid),
        Some(GUID),
        "stock press/release elected the canonical peer"
    );
    record(
        client,
        engine,
        pixel,
        WindowEvent::CursorLeft {
            device_id: DeviceId::dummy(),
        },
    );
    client.cursor = None;
    client.render(engine).unwrap();
    assert!(client.pointer.facts.hovered.is_none());
    assert_eq!(client.pointer.facts.selected.map(|o| o.guid), Some(GUID));
    assert!(
        tags(client, engine, GUID)
            .iter()
            .all(|tag| tag & 0x8000_0000 != 0),
        "hover leave preserves the independent target reason"
    );
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |script| script.run("ClearTarget()"))
        .unwrap();
    client.render(engine).unwrap();
    assert!(client.pointer.facts.selected.is_none());
    assert!(
        tags(client, engine, GUID)
            .iter()
            .all(|tag| tag & 0x8000_0000 == 0),
        "actual ClearTarget clears the final highlight reason"
    );
    harness
        .events
        .send(SessionEvent::ObjectDestroyed(GUID))
        .unwrap();
    step(client, engine, elapsed);
    assert!(client.pointer.facts.hovered.is_none());
    assert!(client.pointer.facts.selected.is_none());
}
