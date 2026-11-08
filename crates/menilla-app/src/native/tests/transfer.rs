//! Actual installed-map regressions on the existing channels-only native fixture.
use super::*;
use crate::client::tests::Harness;
const EQUIPMENT: [u32; 2] = [6116, 55];
fn committed_equipment(world: &WorldView) -> bool {
    world
        .client_actor_portrait_worn(0x42)
        .is_some_and(|(worn, _, _)| {
            // This reads the published decoded body's worn visuals, not descriptor
            // entries. Compatible redress intentionally preserves the old root.
            worn[3] == 12648 && worn[6] == 9929
        })
}

/// Visual fields read from the actual local item_template rows, without art.
/// Bootstrap only through observed ItemQuery -> ItemTemplate packet events.
pub(super) fn equip_before_worldport(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    create: &mut SessionEvent,
) {
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (260 + 12 * 4, EQUIPMENT[0]),
        (260 + 12 * 7, EQUIPMENT[1]),
    ]);
    if let SessionEvent::ObjectCreate {
        fields: template, ..
    } = create
    {
        template.merge(fields.clone());
    }
    harness.commands.try_iter().for_each(drop);
    harness
        .events
        .send(SessionEvent::ObjectValues { guid: 0x42, fields })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    let mut answered = std::collections::BTreeSet::new();
    wait(
        client,
        engine,
        elapsed,
        "equipment-query-and-reply",
        |client| {
            for command in harness.commands.try_iter() {
                if let menilla_session::ClientCommand::ItemQuery { entry, .. } = command {
                    if EQUIPMENT.contains(&entry) && answered.insert(entry) {
                        let mut info = crate::client::tests::item_info("cached starter equipment");
                        info.class = 4;
                        info.material = 7;
                        (info.display_info_id, info.subclass, info.inventory_type) =
                            if entry == 6116 {
                                (12648, 1, 20)
                            } else {
                                (9929, 0, 8)
                            };
                        harness
                            .events
                            .send(SessionEvent::ItemTemplate {
                                entry,
                                info: Some(Box::new(info)),
                            })
                            .unwrap();
                    }
                }
            }
            answered.len() == EQUIPMENT.len()
                && client.world.as_ref().is_some_and(|world| {
                    world.pending_client_items().is_empty()
                        && world.client_actor_root(0x42).is_some()
                        && committed_equipment(world)
                })
        },
    );
    wait(
        client,
        engine,
        elapsed,
        "equipment-current-portrait",
        |client| {
            client.world.as_ref().is_some_and(|world| {
                client.session.objects().object(0x42).is_some_and(|object| {
                    client.portraits.live_player_face_recipe(
                        0x42,
                        object.allocation,
                        world.client_actor_portrait(0x42).unwrap().key,
                    )
                })
            })
        },
    );
    equipped_ready(client, engine, harness);
}
pub(super) fn equipped_ready(client: &Client, engine: &Engine, harness: &Harness) {
    bound_body(client, engine);
    assert!(client
        .world
        .as_ref()
        .unwrap()
        .pending_client_items()
        .is_empty());
    let allocation = client.session.objects().object(0x42).unwrap().allocation;
    let world = client.world.as_ref().unwrap();
    assert!(
        committed_equipment(world),
        "actual decoded body retains the queried robe and boots after map replacement"
    );
    assert!(
        client.portraits.live_player_face_recipe(
            0x42,
            allocation,
            world.client_actor_portrait(0x42).unwrap().key
        ),
        "real portrait binds the current player's allocation"
    );
    for command in harness.commands.try_iter() {
        assert!(
            !matches!(command, menilla_session::ClientCommand::ItemQuery { entry, .. } if EQUIPMENT.contains(&entry)),
            "completed item templates must not be queried again across WorldView replacement"
        );
    }
}
pub(super) fn take_worldport_acks(harness: &Harness) -> usize {
    let mut acks = 0;
    for command in harness.commands.try_iter() {
        match command {
            menilla_session::ClientCommand::ItemQuery { entry, .. }
                if EQUIPMENT.contains(&entry) =>
            {
                panic!("new scene must use the completed source item cache without another query")
            }
            menilla_session::ClientCommand::WorldportAck => acks += 1,
            _ => {}
        }
    }
    acks
}

fn wait(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    label: &str,
    mut ready: impl FnMut(&Client) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !ready(client) {
        assert!(Instant::now() < deadline, "{label}: {}", client.audit());
        step(client, engine, elapsed);
    }
}
fn bound_body(client: &Client, engine: &Engine) {
    let world = client.world.as_ref().unwrap();
    let root = world.client_actor_root(0x42).expect("self body attached");
    let entity = world.client_actor_entity(0x42).expect("actual self entity");
    let scene = engine
        .scene_manager
        .active_scene()
        .expect("world scene active");
    assert!(
        scene.node(entity).is_some() && scene.node(root).is_some(),
        "player nodes belong to the current scene"
    );
    assert!(
        world.client_prepared_body_world().is_some(),
        "map has resident walking collision"
    );
    assert!(world.client_presentable());
    assert_eq!(client.session.objects().active_player(), Some(0x42));
    assert_eq!(client.session.objects().mover(), Some(0x42));
    assert!(!client.session.controller().borrow().settling());
    let pose = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
    let expected = menilla_assets::wow_to_myth(pose.position)
        - menilla_assets::wow_to_myth(world.origin_wow());
    let actual = Vec3::from(
        world
            .client_actor_entity_world(engine, entity)
            .unwrap()
            .translation,
    );
    assert!(
        (actual - expected).length() < 0.01,
        "render entity and canonical player retain the same destination"
    );
}

#[derive(Clone, Copy)]
struct Destination {
    map: u32,
    position: [f32; 3],
    orientation: f32,
    label: &'static str,
}
fn phase(client: &Client, phase: &str, destination: Destination) {
    let actual_pose = client.session.objects().object(0x42).and_then(|r| r.pose());
    eprintln!(
        "NATIVE_TRANSFER_PHASE {phase} {} map={} position={:?} actual_pose={actual_pose:?} {}",
        destination.label,
        destination.map,
        destination.position,
        crate::client::transfer_trace::context(&client.session, client.world.as_ref())
    );
}
fn same_map(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    destination: Destination,
    counter: u32,
) {
    phase(client, "begin-near", destination);
    // The original failure required a real cursor: a cursor-less fixture never
    // entered the hover picker while streaming replaced its resident snapshot.
    client.cursor = Some([engine.size().0 as f32 * 0.5, engine.size().1 as f32 * 0.5]);
    step(client, engine, elapsed);
    let old_pick = client
        .picking
        .publication()
        .expect("actual pre-teleport cursor pick");
    let shown = engine.renderer.readback_pixels().unwrap();
    let shown_frames = client.frames;
    let tile = benilla_formats::world_to_tile(destination.position[0], destination.position[1]);
    let old_scene = engine.scene_manager.active_handle();
    let old_allocation = client.session.objects().object(0x42).unwrap().allocation;
    let old_entity = client.world.as_ref().unwrap().client_actor_entity(0x42);
    harness.commands.try_iter().for_each(drop);
    harness
        .events
        .send(SessionEvent::Teleport {
            guid: 0x42,
            counter,
            position: destination.position,
            orientation: destination.orientation,
        })
        .unwrap();
    step(client, engine, elapsed);
    assert!(
        client.present_held(),
        "far teleport consumes the source same-map present hold"
    );
    assert_eq!(
        client.frames, shown_frames,
        "a held frame must not submit/present a replacement"
    );
    assert_eq!(
        engine.renderer.readback_pixels().unwrap(),
        shown,
        "the window keeps its actual last presented image"
    );
    assert_eq!(engine.scene_manager.active_handle(), old_scene);
    assert_eq!(
        client.session.objects().object(0x42).unwrap().allocation,
        old_allocation
    );
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_entity(0x42),
        old_entity
    );
    assert_eq!(harness.commands.try_iter().filter(|c| matches!(c, menilla_session::ClientCommand::TeleportAck { guid: 0x42, counter: n } if *n == counter)).count(), 1);
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut guarded_partial = 0;
    loop {
        let world = client.world.as_ref().unwrap();
        let facts = world.client_load_facts();
        if world.residency_key() == tile
            && facts.presentable
            && !client.session.controller().borrow().settling()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{}: {}",
            destination.label,
            client.audit()
        );
        if !world.client_pick_ready() && facts.counters[0] > 0 && !facts.presentable {
            let before = client.pointer.diagnostics();
            client
                .pointer
                .frame(
                    engine,
                    Some(world),
                    client.session.active_ui_mut(),
                    &mut client.picking,
                    client.cursor,
                    false,
                    false,
                    true,
                )
                .expect("partial publication holds the actual pointer query");
            assert_eq!(
                client.picking.publication(),
                Some(old_pick),
                "a partial stream cannot fabricate a new pick stamp"
            );
            assert_eq!(
                client.pointer.diagnostics(),
                before,
                "old shown hover/cursor facts remain unchanged"
            );
            guarded_partial += 1;
        }
        step(client, engine, elapsed);
    }
    assert!(
        guarded_partial > 0,
        "the actual destination exercised partially published resident geometry"
    );
    // The first revealed frame admits a fresh current-camera/current-publication query.
    step(client, engine, elapsed);
    assert!(client.world.as_ref().unwrap().client_pick_ready());
    assert_ne!(client.picking.publication(), Some(old_pick));
    eprintln!(
        "NATIVE_TRANSFER_PICK {} partial_guard_frames={guarded_partial}",
        destination.label
    );
    bound_body(client, engine);
    phase(client, "ready-near", destination);
    capture(client, engine, destination.label);
}
fn worldport(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    template: &SessionEvent,
    destination: Destination,
) {
    phase(client, "begin-worldport", destination);
    let old_allocation = client.session.objects().object(0x42).unwrap().allocation;
    let old_scene = engine.scene_manager.active_handle();
    harness.commands.try_iter().for_each(drop);
    harness
        .events
        .send(SessionEvent::TransferPending {
            map_id: destination.map,
            transport_entry: None,
            from_map: None,
        })
        .unwrap();
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: destination.map,
            position: destination.position,
            orientation: destination.orientation,
            needs_ack: true,
        })
        .unwrap();
    step(client, engine, elapsed);
    assert_eq!(
        client.session.objects().object(0x42).unwrap().allocation,
        old_allocation,
        "posted load retains the old self through leave observers"
    );
    step(client, engine, elapsed);
    assert!(client.session.objects().object(0x42).is_none());
    assert!(client.cover.active);
    assert_ne!(engine.scene_manager.active_handle(), old_scene);
    let mut acks = 0;
    wait(client, engine, elapsed, destination.label, |_| {
        acks += take_worldport_acks(harness);
        acks > 0
    });
    assert_eq!(acks, 1, "world insertion follows exactly one ACK");
    assert!(
        client.session.objects().object(0x42).is_none(),
        "ACK must not wait for the server's following self-create"
    );
    phase(client, "ack-before-create", destination);
    let mut create = template.clone();
    if let SessionEvent::ObjectCreate {
        position,
        orientation,
        ..
    } = &mut create
    {
        *position = destination.position;
        *orientation = destination.orientation;
    }
    harness.events.send(create).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    wait(client, engine, elapsed, destination.label, |client| {
        client.session.arrived()
            && !client.cover.active
            && client
                .world
                .as_ref()
                .is_some_and(|world| world.client_actor_root(0x42).is_some())
            && client
                .session
                .objects()
                .object(0x42)
                .is_some_and(|object| client.portraits.live_player_face(0x42, object.allocation))
    });
    // Dismissal follows submission of the last cover; render the first revealed world.
    step(client, engine, elapsed);
    assert!(client.session.objects().object(0x42).unwrap().allocation > old_allocation);
    bound_body(client, engine);
    equipped_ready(client, engine, harness);
    assert_eq!(
        client.world.as_ref().unwrap().client_map_id(),
        destination.map
    );
    phase(client, "ready-worldport", destination);
    capture(client, engine, destination.label);
}

pub(super) fn exercise(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    create: SessionEvent,
) {
    // Exact exterior destinations in the deployed server's GmToolEntrances.h:
    // GmTool::Teleport uses sourceMap (0/1), not the row's instance label.
    for (counter, destination) in [
        (
            17,
            Destination {
                map: 0,
                position: [-11208.7, 1675.9, 24.5733],
                orientation: 4.71239,
                label: "gm-deadmines-exterior",
            },
        ),
        (
            18,
            Destination {
                map: 0,
                position: [-8766.11, 845.499, 87.9952],
                orientation: 3.83972,
                label: "gm-stockade-exterior",
            },
        ),
    ] {
        same_map(client, engine, elapsed, harness, destination, counter);
    }
    worldport(
        client,
        engine,
        elapsed,
        harness,
        &create,
        Destination {
            map: 1,
            position: [1814.99, -4419.23, -18.8151],
            orientation: 1.91986,
            label: "gm-ragefire-exterior",
        },
    );
    // Read-only character_homebind for the reported guid17 on the original server.
    let home = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 1.25,
        label: "hearth-cross-map-homebind",
    };
    worldport(client, engine, elapsed, harness, &create, home);
    if std::env::var("MENILLA_TRANSFER_GLOBAL_WMO").as_deref() == Ok("1") {
        worldport(
            client,
            engine,
            elapsed,
            harness,
            &create,
            Destination {
                map: 34,
                position: [54.23, 0.28, -18.34],
                orientation: 1.25,
                label: "stockade-global-wmo",
            },
        );
        assert!(client.world.as_ref().unwrap().is_one_object_map());
        worldport(client, engine, elapsed, harness, &create, home);
    }
}
