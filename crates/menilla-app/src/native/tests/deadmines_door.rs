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
    let mask: Vec<bool> = shown
        .chunks_exact(4)
        .zip(hidden.chunks_exact(4))
        .zip(restored.chunks_exact(4))
        .map(|((a, b), c)| {
            (0..3).all(|i| a[i].abs_diff(c[i]) <= 2) && (0..3).any(|i| a[i].abs_diff(b[i]) > 8)
        })
        .collect();
    eprintln!(
        "{label}: from {eye:?} looking at {aim:?}, source mesh leaves {}, GPU pixels {}",
        leaves.len(),
        mask.iter().filter(|&&v| v).count()
    );
    client.render(engine).unwrap();
    capture(client, engine, label);
    mask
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
