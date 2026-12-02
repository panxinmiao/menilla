use super::*;
use benilla_protocol::{
    EntityKind, ObjectFields, field::FIELD_GAMEOBJECT_STATE, messages::ObjectType,
};

// Map 36 gameobject spawn for entry 13965.
const DOOR: u64 = 0xF110_0000_0000_0072;
const CENTER: [f32; 3] = [-191.414, -457.446, 54.4391];
const FACING: f32 = 1.69297;
// Original realm's warrior save, on Rhahk'Zor's side of the Factory Door.
const WARRIOR_POSITION: [f32; 3] = [-193.73683, -450.8133, 54.46985];
const WARRIOR_FACING: f32 = 4.6005354;

fn factory_door(state: u32) -> SessionEvent {
    let mut fields = vec![
        (2, 0x21),
        (3, 13965),
        (4, 1f32.to_bits()),
        (8, 394),
        (9, 32),
        (12, 0.748955f32.to_bits()),
        (13, 0.662621f32.to_bits()),
        (15, CENTER[0].to_bits()),
        (16, CENTER[1].to_bits()),
        (17, CENTER[2].to_bits()),
        (18, FACING.to_bits()),
        (20, 114),
    ];
    if state != 0 {
        fields.push((FIELD_GAMEOBJECT_STATE, state));
    }
    SessionEvent::ObjectCreate {
        guid: DOOR,
        kind: EntityKind::GameObject,
        display_id: Some(394),
        position: CENTER,
        orientation: FACING,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::GameObject),
    }
}

fn enter_factory() -> (Client, Engine, Duration, Harness, SessionEvent) {
    transfer_fixture(Destination {
        map: 36,
        position: WARRIOR_POSITION,
        orientation: WARRIOR_FACING,
        label: "Deadmines Factory Door",
    })
}

fn spawn_door(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    wire: &Harness,
    state: u32,
) {
    wire.events.send(factory_door(state)).unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        client,
        engine,
        elapsed,
        "Factory Door published",
        |client| {
            client
                .world
                .as_ref()
                .is_some_and(|w| w.client_actor_root(DOOR).is_some() && w.client_pick_ready())
        },
    );
}

fn set_door_state(wire: &Harness, state: u32) {
    wire.events
        .send(SessionEvent::ObjectValues {
            guid: DOOR,
            fields: ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_STATE, state)]),
        })
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
}

fn advance(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration, frames: usize) {
    for _ in 0..frames {
        step(client, engine, elapsed);
    }
}

fn player_position(client: &Client) -> Vec3 {
    Vec3::from_array(
        client
            .session
            .objects()
            .object(0x42)
            .unwrap()
            .pose()
            .unwrap()
            .position,
    )
}

fn movement_key(client: &mut Client, key: &str, down: bool) {
    let ui = client.session.world_ui.as_mut().unwrap();
    assert!(
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding(key, down))
            .unwrap()
    );
}

#[test]
#[ignore = "requires the installed map 36 dungeon and stock Factory Door model; Metal, MemoryNet"]
fn installed_deadmines_factory_door_releases_the_blocked_warrior_on_the_wire_edge() {
    let (mut client, mut engine, mut elapsed, wire, _) = enter_factory();
    spawn_door(&mut client, &mut engine, &mut elapsed, &wire, 1);
    let root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(DOOR)
        .unwrap();
    let in_factory = |client: &Client| CENTER[1] - player_position(client).y;

    movement_key(&mut client, "MOVEFORWARD", true);
    advance(&mut client, &mut engine, &mut elapsed, 35);
    let blocked = in_factory(&client);
    advance(&mut client, &mut engine, &mut elapsed, 12);
    assert!(
        blocked < 0. && (in_factory(&client) - blocked).abs() < 0.1,
        "the ready door must stop continued movement on the boss side: {:?}",
        player_position(&client)
    );
    eprintln!(
        "Factory Door from {:?}, blocked {:?}",
        WARRIOR_POSITION,
        player_position(&client)
    );
    capture(&client, &mut engine, "deadmines-factory-door-blocked");

    set_door_state(&wire, 0);
    advance(&mut client, &mut engine, &mut elapsed, 35);
    movement_key(&mut client, "MOVEFORWARD", false);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        in_factory(&client) > 2.,
        "the same held movement must cross the open doorway: {:?}",
        player_position(&client)
    );
    eprintln!("Factory Door crossed {:?}", player_position(&client));
    capture(&client, &mut engine, "deadmines-factory-door-crossed");
    set_door_state(&wire, 1);
    movement_key(&mut client, "MOVEBACKWARD", true);
    advance(&mut client, &mut engine, &mut elapsed, 90);
    assert!(
        in_factory(&client) > 0.,
        "the reclosed door must block the return from inside: {:?}",
        player_position(&client)
    );
    set_door_state(&wire, 0);
    advance(&mut client, &mut engine, &mut elapsed, 65);
    movement_key(&mut client, "MOVEBACKWARD", false);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        in_factory(&client) < -2.,
        "a second opening must release the return walk"
    );
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(DOOR),
        Some(root)
    );
}

// Read the submitted scene twice at a frozen clock. Dropping only this door's
// mesh leaves isolates its actual pixels even when the room itself is animated.
pub(super) fn door_mask(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: Duration,
    guid: u64,
    eye: [f32; 3],
    aim: [f32; 3],
    label: &str,
) -> Vec<bool> {
    let world = client.world.as_mut().unwrap();
    let forward = (menilla_assets::wow_to_myth(aim) - menilla_assets::wow_to_myth(eye)).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let rotation = Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward));
    world.set_client_camera(engine, eye, rotation).unwrap();
    world.update_at(engine, 0., elapsed.as_secs_f64()).unwrap();
    engine.update(0.);
    let root = world.client_actor_root(guid).unwrap();
    let mask = mesh_pixel_mask(world, engine, root);
    eprintln!(
        "{label}: from {eye:?} looking at {aim:?}, GPU pixels {}",
        mask.iter().filter(|&&v| v).count()
    );
    client.render(engine).unwrap();
    capture(client, engine, label);
    mask
}

/// Compare three draws with the camera and model clocks held fixed. Filter
/// unstable pixels against the restored frame to isolate the selected mesh.
pub(super) fn mesh_pixel_mask(
    world: &mut WorldView,
    engine: &mut Engine,
    root: NodeHandle,
) -> Vec<bool> {
    let scene = engine.scene_manager.active_scene().unwrap();
    let mut leaves = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        let entry = scene.node(node).unwrap();
        pending.extend_from_slice(entry.children());
        if entry.visible && scene.mesh(node).is_some_and(|mesh| mesh.visible) {
            leaves.push(node);
        }
    }
    let mut draw = |visible: bool| {
        let scene = engine.scene_manager.active_scene_mut().unwrap();
        for &node in &leaves {
            scene.edit_node(node).set_visible(visible);
        }
        world.compose(engine).unwrap().0.render();
        engine.renderer.readback_pixels().unwrap()
    };
    let shown = draw(true);
    let hidden = draw(false);
    let restored = draw(true);
    shown
        .chunks_exact(4)
        .zip(hidden.chunks_exact(4))
        .zip(restored.chunks_exact(4))
        .map(|((a, b), c)| {
            (0..3).all(|i| a[i].abs_diff(c[i]) <= 2) && (0..3).any(|i| a[i].abs_diff(b[i]) > 8)
        })
        .collect()
}

#[test]
#[ignore = "requires the installed map 36 dungeon and Factory Door M2; Metal, MemoryNet"]
fn installed_deadmines_factory_door_shows_its_wire_pose_and_enters_already_open() {
    let (mut client, mut engine, mut elapsed, wire, _) = enter_factory();
    spawn_door(&mut client, &mut engine, &mut elapsed, &wire, 0);
    let owner = menilla_world::effects::client::Owner {
        guid: DOOR,
        allocation: client.session.objects().object(DOOR).unwrap().allocation,
    };
    let arm = client
        .world
        .as_ref()
        .unwrap()
        .client_gameobject_animation(owner)
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(arm.facts(), Some((0, Some(149))));
    let eye = [
        WARRIOR_POSITION[0],
        WARRIOR_POSITION[1] + 3.,
        WARRIOR_POSITION[2] + 2.2,
    ];
    let aim = [CENTER[0], CENTER[1], CENTER[2] + 2.6];
    let measure = |client: &mut Client, engine: &mut Engine, elapsed, label| {
        door_mask(client, engine, elapsed, DOOR, eye, aim, label)
    };
    let on_entry = measure(
        &mut client,
        &mut engine,
        elapsed,
        "deadmines-factory-door-on-entry",
    );
    set_door_state(&wire, 1);
    advance(&mut client, &mut engine, &mut elapsed, 90);
    assert_eq!(arm.facts(), Some((1, Some(147))));
    let closed = measure(
        &mut client,
        &mut engine,
        elapsed,
        "deadmines-factory-door-closed",
    );

    set_door_state(&wire, 0);
    advance(&mut client, &mut engine, &mut elapsed, 36);
    assert_eq!(arm.facts(), Some((0, Some(148))));
    let opening = measure(
        &mut client,
        &mut engine,
        elapsed,
        "deadmines-factory-door-opening",
    );
    advance(&mut client, &mut engine, &mut elapsed, 54);
    assert_eq!(arm.facts(), Some((0, Some(149))));
    let open = measure(
        &mut client,
        &mut engine,
        elapsed,
        "deadmines-factory-door-open",
    );
    let cleared = |mask: &[bool]| closed.iter().zip(mask).filter(|(c, o)| **c && !**o).count();
    let partial = cleared(&opening);
    let complete = cleared(&open);
    let at_entry = cleared(&on_entry);
    eprintln!(
        "Factory Door pixels uncovered from the closed pose: moving {partial}, open {complete}, already open {at_entry}"
    );
    assert!(
        partial > 100 && complete > partial && at_entry > partial,
        "the door must visibly swing out of the passage, including on re-entry"
    );

    wire.events
        .send(SessionEvent::ObjectDestroyed(DOOR))
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    spawn_door(&mut client, &mut engine, &mut elapsed, &wire, 0);
    movement_key(&mut client, "MOVEFORWARD", true);
    advance(&mut client, &mut engine, &mut elapsed, 60);
    movement_key(&mut client, "MOVEFORWARD", false);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        player_position(&client).y < CENTER[1] - 2.,
        "the warrior must pass the initially open door"
    );
}

#[test]
#[ignore = "requires installed Deadmines map, working lever model and stock UI; Metal, MemoryNet"]
fn installed_factory_lever_sends_use_and_moves_the_door_only_on_reply() {
    use super::world_tooltip::hover;
    use crate::native::pointer::installed_world::record;
    use menilla_session::ClientCommand;
    use menilla_world::runtime::source_picking::PickKey;
    use winit::event::{DeviceId, ElementState, MouseButton, WindowEvent};

    // VMaNGOS spawn 26188 runs OPEN_DOOR on 30533, behind Rhahk'Zor's gate.
    // The original realm returns a lockless BUTTON with a three-second reset.
    const LEVER: u64 = 0xf110_0000_0000_0000 | (101831 << 24) | 26188;
    const LEVER_AT: [f32; 3] = [-188.136, -460.313, 54.5591];
    let (mut client, mut engine, mut elapsed, wire, _) = transfer_fixture(Destination {
        map: 36,
        position: [-191.4, -461.3, 54.5],
        orientation: 0.294,
        label: "Factory lever on the far side of the gate",
    });
    spawn_door(&mut client, &mut engine, &mut elapsed, &wire, 1);
    wire.events
        .send(SessionEvent::ObjectCreate {
            guid: LEVER,
            kind: EntityKind::GameObject,
            display_id: Some(295),
            position: LEVER_AT,
            orientation: 1.72788,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 0x21),
                (3, 101831),
                (4, 1f32.to_bits()),
                (8, 295),
                (12, 0.760406f32.to_bits()),
                (13, 0.649448f32.to_bits()),
                (FIELD_GAMEOBJECT_STATE, 1),
                (15, LEVER_AT[0].to_bits()),
                (16, LEVER_AT[1].to_bits()),
                (17, LEVER_AT[2].to_bits()),
                (18, 1.72788f32.to_bits()),
                (21, 1),
            ])
            .into_created(ObjectType::GameObject),
        })
        .unwrap();
    let mut data = [0; 24];
    data[2] = 196608;
    wire.events
        .send(SessionEvent::GameObjectInfo {
            entry: 101831,
            type_id: 1,
            display_id: 295,
            name: "门轴".into(),
            data,
        })
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "lever on the wall",
        |c| {
            c.world
                .as_ref()
                .is_some_and(|w| w.client_actor_root(LEVER).is_some() && w.client_pick_ready())
        },
    );
    hover(
        &mut client,
        &mut engine,
        &mut elapsed,
        PickKey::Object(LEVER),
    );
    let tooltip: String = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .eval("return GameTooltipTextLeft1:GetText()")
        .unwrap();
    assert_eq!(tooltip, "门轴");
    assert_eq!(client.pointer.diagnostics()["picture"], "Interact");
    capture(&client, &mut engine, "factory-lever-hover");
    let state = |c: &Client, guid| {
        c.session
            .objects()
            .object(guid)
            .unwrap()
            .fields
            .gameobject_state()
    };
    let click = |client: &mut Client, engine: &Engine| {
        let pixel = client.cursor.unwrap();
        for state in [ElementState::Pressed, ElementState::Released] {
            record(
                client,
                engine,
                pixel,
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state,
                    button: MouseButton::Right,
                },
            );
        }
    };
    click(&mut client, &engine);
    step(&mut client, &mut engine, &mut elapsed);
    let uses = || {
        wire.commands
            .try_iter()
            .filter_map(|command| match command {
                ClientCommand::GameObjUse { guid } => Some(guid),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(uses(), [LEVER]);
    assert_eq!(state(&client, DOOR), Some(1));
    // The server puts the button in use and separately opens its associated door.
    wire.events
        .send(SessionEvent::ObjectValues {
            guid: LEVER,
            fields: ObjectFields::from_pairs(&[(9, 1), (FIELD_GAMEOBJECT_STATE, 0)]),
        })
        .unwrap();
    set_door_state(&wire, 0);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(state(&client, LEVER), Some(0));
    assert_eq!(state(&client, DOOR), Some(0));
    let arm = |guid| {
        let owner = menilla_world::effects::client::Owner {
            guid,
            allocation: client.session.objects().object(guid).unwrap().allocation,
        };
        client
            .world
            .as_ref()
            .unwrap()
            .client_gameobject_animation(owner)
            .unwrap()
    };
    let lever_arm = arm(LEVER);
    let door_arm = arm(DOOR);
    advance(&mut client, &mut engine, &mut elapsed, 90);
    assert_eq!(lever_arm.facts(), Some((0, Some(149))));
    assert_eq!(door_arm.facts(), Some((0, Some(149))));
    capture(&client, &mut engine, "factory-lever-used");
    // The button resets independently. A player can use it again with the gate open.
    wire.events
        .send(SessionEvent::ObjectValues {
            guid: LEVER,
            fields: ObjectFields::from_pairs(&[(9, 0), (FIELD_GAMEOBJECT_STATE, 1)]),
        })
        .unwrap();
    wire.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    advance(&mut client, &mut engine, &mut elapsed, 90);
    assert_eq!(lever_arm.facts(), Some((1, Some(147))));
    assert_eq!(door_arm.facts(), Some((0, Some(149))));
    hover(
        &mut client,
        &mut engine,
        &mut elapsed,
        PickKey::Object(LEVER),
    );
    assert!(uses().is_empty());
    click(&mut client, &engine);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(uses(), [LEVER]);
}
