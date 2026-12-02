//! Actual installed-map regressions on the existing channels-only native fixture.
use super::*;
use crate::client::tests::Harness;
use myth::renderer::graph::core::RdgRenderWorldSnapshot;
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
) -> bool {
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
    let started = Instant::now();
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
    let deadline = started + Duration::from_secs(180);
    let mut guarded_partial = 0;
    let mut first_submit = None;
    let mut progress_shown = false;
    loop {
        let world = client.world.as_ref().unwrap();
        let facts = world.client_load_facts();
        if client.frames > shown_frames && first_submit.is_none() {
            first_submit = Some((started.elapsed().as_millis(), facts.presentable));
        }
        if !progress_shown && client.cover.near_reload_visible() {
            assert!(client.present_held() && !client.cover.active);
            assert_eq!(client.picking.publication(), Some(old_pick));
            assert!(client.frames > shown_frames);
            assert!(engine.renderer.readback_pixels().unwrap() != shown);
            progress_shown = true;
        }
        if world.residency_key() == tile
            && facts.presentable
            && !client.session.controller().borrow().settling()
        {
            assert_eq!(
                client.motion.as_ref().map(|motion| motion.revision()),
                Some(world.client_collision_revision()),
                "the first ready frame must publish the destination's walking collision"
            );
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
    // The first revealed frame admits a fresh current-camera/current-publication query.
    step(client, engine, elapsed);
    assert!(!client.cover.near_reload_visible());
    assert!(client.world.as_ref().unwrap().client_pick_ready());
    assert_ne!(client.picking.publication(), Some(old_pick));
    eprintln!(
        "NATIVE_TRANSFER_PICK {} partial_guard_frames={guarded_partial}",
        destination.label
    );
    bound_body(client, engine);
    assert!(client.frames > shown_frames);
    let (first_submit_ms, first_submit_ready) =
        first_submit.unwrap_or_else(|| (started.elapsed().as_millis(), true));
    eprintln!(
        "NATIVE_NEAR_TIMING {} first_submit_ms={first_submit_ms} first_submit_ready={first_submit_ready} progress_shown={progress_shown} ready_ms={}",
        destination.label,
        started.elapsed().as_millis()
    );
    phase(client, "ready-near", destination);
    capture(client, engine, destination.label);
    progress_shown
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
    let started = Instant::now();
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
    let ack_elapsed = started.elapsed();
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
    eprintln!(
        "NATIVE_WORLDPORT_TIMING {} ack_ms={:.1} first_world_frame_ms={:.1}",
        destination.label,
        1000. * ack_elapsed.as_secs_f64(),
        1000. * started.elapsed().as_secs_f64(),
    );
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

const SHIP: u64 = 0xF120_0000_0000_0001;
const SHIP_ENTRY: u32 = 20808;
const SHIP_DISPLAY: u32 = 3015;

fn ship_create(sample: benilla_formats::TransportSample, progress: Option<u32>) -> SessionEvent {
    let [x, y, z, w] = Quat::from_rotation_z(sample.heading).to_array();
    SessionEvent::ObjectCreate {
        guid: SHIP,
        kind: benilla_protocol::EntityKind::GameObject,
        display_id: Some(SHIP_DISPLAY),
        position: sample.pos,
        orientation: sample.heading,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: progress.map(|progress_ms| benilla_protocol::TransportClock {
            progress_ms,
            arrived: None,
        }),
        transport: None,
        spline: None,
        fields: benilla_protocol::ObjectFields::from_pairs(&[
            (2, 0x21),
            (3, SHIP_ENTRY),
            (4, 1f32.to_bits()),
            (8, SHIP_DISPLAY),
            (9, 8),
            (10, x.to_bits()),
            (11, y.to_bits()),
            (12, z.to_bits()),
            (13, w.to_bits()),
            (14, 1),
            (21, 15),
        ])
        .into_created(benilla_protocol::messages::ObjectType::GameObject),
    }
}

fn ship_passenger(display: u32, local: [f32; 3], facing: f32) -> SessionEvent {
    let [x, y, z] = local;
    SessionEvent::ObjectCreate {
        guid: 0x42,
        kind: benilla_protocol::EntityKind::Player,
        display_id: Some(display),
        position: local,
        orientation: facing,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: Some(benilla_protocol::TransportPose {
            guid: SHIP,
            pos: benilla_protocol::wire::Vector3d { x, y, z },
            orientation: facing,
        }),
        spline: None,
        fields: benilla_protocol::ObjectFields::from_pairs(&[
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (34, 1),
            (36, 0x0101),
            (131, display),
            (132, display),
            (194, 2 << 24),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Player),
    }
}

fn ship_seat(chain: &mut Chain) -> [f32; 3] {
    let displays = benilla_formats::load_gameobject_catalog(chain).unwrap();
    let model = displays.model_path(SHIP_DISPLAY).unwrap();
    assert!(model.to_ascii_lowercase().ends_with("transportship.wmo"));
    let ship = menilla_assets::scene::PreparedWmo::read_permissive(chain, model).unwrap();
    let planes = ship.root.convex_volume();
    assert!(!planes.is_empty());
    // A point just above a broad, upward-facing physical face inside the MCVP
    // hull keeps the self-create on the authored deck while gravity resumes.
    ship.physical
        .indices
        .chunks_exact(3)
        .filter_map(|face| {
            let vertex = |i: usize| Vec3::from_array(ship.physical.positions[face[i] as usize]);
            let (a, b, c) = (vertex(0), vertex(1), vertex(2));
            let normal = (b - a).cross(c - a);
            let area = normal.length();
            let seat = ((a + b + c) / 3. + Vec3::Z * 0.05).to_array();
            (area > 1e-3
                && normal.z >= area * 0.95
                && seat[2] > 0.5
                && benilla_formats::point_in_convex_volume(planes, seat))
            .then_some((seat, area))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .expect("a walkable ship face inside the installed hull")
        .0
}

fn assert_waiting_for_ship_sample(client: &Client, allocation: u64, map: u32) {
    assert!(client.transports.arrival_pending());
    let objects = client.session.objects();
    let ship = objects.object(SHIP).expect("the same deck remains indexed");
    assert_eq!(ship.allocation, allocation);
    assert!(ship.motion.transport_awaiting_pose());
    assert!(ship.motion.anchor().is_none());
    assert!(objects.armed_transport_frame(SHIP).is_none());
    assert!(objects.object(0x42).is_none());
    let world = client.world.as_ref().expect("destination scene shell");
    assert_eq!(world.client_map_id(), map);
    assert!(
        client.loading.is_none(),
        "terrain demand has no resolved focus"
    );
    assert!(!world.client_load_facts().focus_resident);
    assert!(!world.client_presentable());
    assert!(client.cover.active);
    assert_eq!(client.cover.ready_frames, 0);
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_ratchet_booty_bay_worldport_waits_for_fresh_deck_sample() {
    use crate::client::world_input::pointer::tests::source_world_session;
    use menilla_session::{world::motion::move_flags, ClientCommand};

    const RATCHET_CLOCK: u32 = 70_000;
    const BOOTY_BAY_CLOCK: u32 = 236_000;
    const RELATIVE_FACING: f32 = 0.25;

    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut chain = Chain::open(&data).unwrap();
    let taxi = benilla_formats::load_taxi_path_nodes(&mut chain).unwrap();
    let route = benilla_formats::TransportTimetable::build(taxi.path(241).unwrap(), 30, 1).unwrap();
    assert_eq!(route.period_ms, 350_818);
    let ratchet = route.sample(RATCHET_CLOCK);
    let booty_bay = route.sample(BOOTY_BAY_CLOCK);
    assert_eq!((ratchet.map, booty_bay.map), (1, 0));
    assert!(!ratchet.moving() && !booty_bay.moving());
    let local = ship_seat(&mut chain);
    let carried_position = |sample: benilla_formats::TransportSample| {
        (Vec3::from_array(sample.pos)
            + Quat::from_rotation_z(sample.heading) * Vec3::from_array(local))
        .to_array()
    };
    let options = Options {
        data: Some(data.clone()),
        state: None,
        host: None,
        size: Some("512x384".into()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 1.,
    };
    // Reuse the actual committed Enter/stock FrameXML seam. Both transfers
    // below run through Client's real update and renderer submission loop.
    let (session, harness) = source_world_session(data, (512, 384));
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(512, 384, None)).unwrap();
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = client.session.ui_frame().elapsed;
    let send = |event| harness.events.send(event).unwrap();
    send(SessionEvent::Worldport {
        map_id: ratchet.map,
        position: carried_position(ratchet),
        orientation: ratchet.heading + RELATIVE_FACING,
        needs_ack: false,
    });
    send(ship_create(ratchet, Some(RATCHET_CLOCK)));
    send(ship_passenger(display, local, RELATIVE_FACING));
    send(SessionEvent::ObjectUpdateEnd);

    let mut queried = false;
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "Ratchet deck",
        |client| {
            for command in harness.commands.try_iter() {
                if matches!(
                    command,
                    ClientCommand::GameObjectQuery {
                        entry: SHIP_ENTRY,
                        guid: SHIP
                    }
                ) {
                    assert!(!std::mem::replace(&mut queried, true));
                    let mut fields = [0; 24];
                    fields[..3].copy_from_slice(&[241, 30, 1]);
                    send(SessionEvent::GameObjectInfo {
                        entry: SHIP_ENTRY,
                        type_id: 15,
                        display_id: SHIP_DISPLAY,
                        name: "Ratchet and Booty Bay".into(),
                        data: fields,
                    });
                }
                assert!(!matches!(command, ClientCommand::WorldportAck));
            }
            queried
                && client.session.arrived()
                && !client.session.controller().borrow().settling()
                && client.world.as_ref().is_some_and(|world| {
                    world.client_presentable()
                        && world.client_actor_root(SHIP).is_some()
                        && world.client_actor_root(0x42).is_some()
                })
                && client
                    .session
                    .objects()
                    .armed_transport_frame(SHIP)
                    .is_some()
        },
    );
    let (allocation, self_before) = {
        let objects = client.session.objects();
        let self_before = objects.object(0x42).unwrap();
        assert_eq!(self_before.motion.rider().unwrap().transport_guid, SHIP);
        (
            objects.object(SHIP).unwrap().allocation,
            self_before.allocation,
        )
    };
    let source_scene = client.world.as_ref().unwrap().client_actor_scene_handle();
    let source_pose = client.session.objects().object(0x42).unwrap().pose();
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEFORWARD", true))
            .unwrap();
    }
    assert!(client
        .session
        .controller()
        .borrow()
        .held(benilla_ui::script::HeldInput::MoveForward));
    // The source binding may synchronously send before NEW_WORLD arrives.
    harness.commands.try_iter().for_each(drop);
    send(SessionEvent::TransferPending {
        map_id: booty_bay.map,
        transport_entry: Some(SHIP_ENTRY),
        from_map: Some(ratchet.map),
    });
    send(SessionEvent::Worldport {
        map_id: booty_bay.map,
        position: local,
        orientation: RELATIVE_FACING,
        needs_ack: true,
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.cover.active);
    assert!(client.cover.showing_transport_route());
    assert_eq!(
        client.session.objects().object(0x42).unwrap().allocation,
        self_before
    );
    assert_eq!(
        client.session.objects().object(0x42).unwrap().pose(),
        source_pose
    );
    let outbound: Vec<_> = harness.commands.try_iter().collect();
    assert!(
        !outbound.iter().any(|command| matches!(
            command,
            ClientCommand::WorldportAck
                | ClientCommand::Move {
                    transport: None,
                    ..
                }
        )),
        "posted crossing sent {outbound:?}"
    );
    step(&mut client, &mut engine, &mut elapsed);
    assert_waiting_for_ship_sample(&client, allocation, booty_bay.map);
    assert_ne!(
        client.world.as_ref().unwrap().client_actor_scene_handle(),
        source_scene
    );
    assert_eq!(
        take_worldport_acks(&harness),
        1,
        "server insertion needs the early ACK"
    );
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEFORWARD", false))
            .unwrap();
    }

    // A same-GUID Create without the transport clock cannot enable sampling.
    send(ship_create(ratchet, None));
    send(SessionEvent::ObjectUpdateEnd);
    for _ in 0..3 {
        step(&mut client, &mut engine, &mut elapsed);
        assert_waiting_for_ship_sample(&client, allocation, booty_bay.map);
    }
    assert_eq!(take_worldport_acks(&harness), 0);

    // The world can recreate the rider before it refreshes the ship's clock.
    send(ship_passenger(display, local, RELATIVE_FACING));
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    send(SessionEvent::UnitMove {
        guid: 0x42,
        position: carried_position(booty_bay),
        orientation: booty_bay.heading + RELATIVE_FACING,
        flags: move_flags::ON_TRANSPORT | move_flags::FORWARD,
        pitch: 0.,
        time: 100,
        verb: benilla_protocol::RelayVerb::Pose,
        fall_time: 0,
        jump: None,
        transport: Some(benilla_protocol::TransportPose {
            guid: SHIP,
            pos: benilla_protocol::wire::Vector3d {
                x: local[0],
                y: local[1],
                z: local[2],
            },
            orientation: RELATIVE_FACING,
        }),
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.transports.arrival_pending());
    assert!(client.loading.is_none());
    assert!(client.cover.active);
    assert!(!harness.commands.try_iter().any(|command| matches!(
        command,
        ClientCommand::WorldportAck
            | ClientCommand::Move {
                transport: None,
                ..
            }
    )));

    send(ship_create(booty_bay, Some(BOOTY_BAY_CLOCK)));
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    assert!(!client.transports.arrival_pending());
    assert!(
        client.loading.is_some(),
        "the destination sample starts actual terrain loading"
    );
    assert!(client.cover.active);
    assert_eq!(client.cover.ready_frames, 0);
    {
        let objects = client.session.objects();
        let ship = objects.object(SHIP).unwrap();
        assert_eq!(ship.allocation, allocation);
        assert!(!ship.motion.transport_awaiting_pose());
        assert_eq!(ship.motion.anchor().unwrap().progress_ms, BOOTY_BAY_CLOCK);
        assert_eq!(ship.pose().unwrap().position, booty_bay.pos);
        assert!(objects.object(0x42).unwrap().allocation > self_before);
    }

    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "Booty Bay deck",
        |client| {
            client.session.arrived()
                && client.loading.is_none()
                && !client.cover.active
                && client.world.as_ref().is_some_and(|world| {
                    world.client_map_id() == booty_bay.map
                        && world.client_actor_root(SHIP).is_some()
                        && world.client_actor_root(0x42).is_some()
                })
        },
    );
    step(&mut client, &mut engine, &mut elapsed);
    bound_body(&client, &engine);
    {
        let objects = client.session.objects();
        let myself = objects.object(0x42).unwrap();
        let ship = objects.object(SHIP).unwrap();
        let pose = myself.pose().unwrap();
        assert!(myself.allocation > self_before);
        assert_eq!(ship.allocation, allocation);
        assert_eq!(myself.motion.rider().unwrap().transport_guid, SHIP);
        let expected = carried_position(booty_bay);
        assert!(Vec3::from_array(pose.position).distance(Vec3::from_array(expected)) < 1.);
        let world = client.world.as_ref().unwrap();
        assert!(world.client_transport_contains(&engine, SHIP, pose.position));
        let (x, y) = benilla_formats::world_to_tile(expected[0], expected[1]);
        assert_eq!(
            world.client_load_facts().focus_tile,
            Some((x as i32, y as i32))
        );
    }
    let mut rider_reported = false;
    for command in harness.commands.try_iter() {
        assert!(!matches!(command, ClientCommand::WorldportAck));
        rider_reported |= matches!(command, ClientCommand::Move { flags, transport: Some(ride), .. }
            if flags & move_flags::ON_TRANSPORT != 0 && ride.guid == SHIP);
    }
    assert!(
        rider_reported,
        "resumed movement uses the retained ship's wire tail"
    );
    capture(&client, &mut engine, "transport-booty-bay");
}

#[path = "gnomeregan_pack.rs"]
mod gnomeregan_pack;
#[path = "combat_route.rs"]
mod combat_route;
#[path = "lethal_swing.rs"]
mod lethal_swing;
#[path = "inspect.rs"]
mod inspect;
#[path = "npc_greeting.rs"]
mod npc_greeting;

// Keep the prepared model and world fixed while removing one published UI layer.
fn render_stock_pane_control(
    client: &mut Client,
    engine: &mut Engine,
    clear: impl FnOnce(&mut menilla_world::ui::StockUi<crate::client::ClientHost>),
) {
    let ui = client.session.world_ui.as_mut().expect("stock world UI");
    clear(ui);
    ui.rebuild();
    let previous_attempt = engine.renderer.latest_rdg_diagnostics().map(|d| d.attempt_id());
    let gamma = client.session.display_gamma();
    let result = client.publish_window_frame(engine, gamma, &[]).render();
    assert!(result.attempted && frame::submitted_since(engine, previous_attempt));
}

#[path = "dressup.rs"]
mod dressup;
#[path = "worn_display.rs"]
mod worn_display;
#[path = "tabard.rs"]
mod tabard;
#[path = "stable.rs"]
mod stable;
#[path = "world_map.rs"]
mod world_map;
#[path = "world_tooltip.rs"]
mod world_tooltip;
#[path = "raid_roster.rs"]
mod raid_roster;
#[path = "gameobject_animation.rs"]
mod gameobject_animation;
#[path = "deadmines_door.rs"]
mod deadmines_door;
#[path = "deadmines_exit.rs"]
mod deadmines_exit;
#[path = "deadmines_goblins.rs"]
mod deadmines_goblins;
#[path = "deadmines_powder.rs"]
mod deadmines_powder;
#[path = "door_model_visibility.rs"]
mod door_model_visibility;
#[path = "rookery_egg.rs"]
mod rookery_egg;
#[path = "missile_log.rs"]
mod missile_log;
#[path = "play_spell_visual.rs"]
mod play_spell_visual;
#[path = "ground_reticle.rs"]
mod ground_reticle;
#[path = "selection_ring.rs"]
mod selection_ring;
#[path = "weather.rs"]
mod weather;
#[path = "ghost_light.rs"]
mod ghost_light;
#[path = "water_foam.rs"]
mod water_foam;
#[path = "liquid_sound.rs"]
mod liquid_sound;
#[path = "exploration_sound.rs"]
mod exploration_sound;
#[path = "equip_sound.rs"]
mod equip_sound;
#[path = "coin_sound.rs"]
mod coin_sound;
#[path = "cursor_sound.rs"]
mod cursor_sound;
#[path = "merchant_cursor_sound.rs"]
mod merchant_cursor_sound;
#[path = "addon_media.rs"]
mod addon_media;
#[path = "blob_shadow.rs"]
mod blob_shadow;
#[path = "footprints.rs"]
mod footprints;

fn transfer_fixture(start: Destination) -> (Client, Engine, Duration, Harness, SessionEvent) {
    transfer_fixture_with_state(start, None)
}

fn transfer_fixture_with_state(
    start: Destination,
    state_home: Option<PathBuf>,
) -> (Client, Engine, Duration, Harness, SessionEvent) {
    transfer_fixture_with_initial_events(start, state_home, [])
}

fn transfer_fixture_with_initial_events(
    start: Destination,
    state_home: Option<PathBuf>,
    initial_events: impl IntoIterator<Item = SessionEvent>,
) -> (Client, Engine, Duration, Harness, SessionEvent) {
    transfer_fixture_at_size(start, state_home, initial_events, (512, 384))
}

fn transfer_fixture_at_size(
    start: Destination,
    state_home: Option<PathBuf>,
    initial_events: impl IntoIterator<Item = SessionEvent>,
    size: (u32, u32),
) -> (Client, Engine, Duration, Harness, SessionEvent) {
    use crate::client::world_input::pointer::tests::source_entry_session_with_state;
    use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};

    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    // Let the actual presenter consume entry and its first server position together.
    let (session, harness) =
        source_entry_session_with_state(data.clone(), size, state_home.clone());
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    let options = Options {
        data: Some(data),
        state: state_home,
        host: None,
        size: Some(format!("{}x{}", size.0, size.1)),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 1.,
    };
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(size.0, size.1, None)).unwrap();
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = client.session.ui_frame().elapsed;
    let send = |event| harness.events.send(event).unwrap();
    for event in initial_events {
        send(event);
    }
    send(SessionEvent::Worldport {
        map_id: start.map,
        position: start.position,
        orientation: start.orientation,
        needs_ack: false,
    });
    let create = SessionEvent::ObjectCreate {
        guid: 0x42,
        kind: EntityKind::Player,
        display_id: Some(display),
        position: start.position,
        orientation: start.orientation,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (34, 1),
            (35, 1),
            (36, 0x0101),
            (131, display),
            (132, display),
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    };
    send(create.clone());
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        start.label,
        |client| {
            client.session.arrived()
                && !client.cover.active
                && !client.session.controller().borrow().settling()
                && client.world.as_ref().is_some_and(|world| {
                    world.client_presentable() && world.client_actor_root(0x42).is_some()
                })
        },
    );
    (client, engine, elapsed, harness, create)
}

#[test]
#[ignore = "requires installed WoW 1.12.1 Data and a headless GPU; MemoryNet"]
fn installed_native_daylight_and_stock_clock_follow_server_time() {
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.49, 83.53],
        orientation: 0.,
        label: "Northshire daylight",
    };
    let (mut client, mut engine, mut elapsed, harness, _) =
        transfer_fixture_at_size(start, None, [], (960, 640));
    for (hour, minute, icon_left) in [(5, 29, 0.5), (5, 30, 0.), (20, 59, 0.), (21, 0, 0.5)] {
        harness
            .events
            .send(SessionEvent::GameTimeSet {
                time: benilla_protocol::WowTime {
                    hour,
                    minute,
                    ..benilla_protocol::WowTime::UNSET
                },
            })
            .unwrap();
        step(&mut client, &mut engine, &mut elapsed);
        let lit = client.world.as_ref().unwrap().consumed_world_time().unwrap();
        let ui = client.session.world_ui.as_mut().unwrap();
        let shown: (i32, i32, f64) = ui
            .script
            .hosted(&mut ui.host, |script| {
                script.eval("assert(GameTimeFrame:IsVisible()); local h,m=GetGameTime(); \
                             return h,m,(GameTimeTexture:GetTexCoord())")
            })
            .unwrap();
        assert_eq!(shown, (hour, minute, icon_left));
        assert_eq!(lit.minute, (hour * 60 + minute) as u32);
    }
    super::world_time_probe::verify(&mut client, &mut engine, &harness, &mut elapsed);
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_gnomeregan_back_door_near_teleport_resumes_walking() {
    use menilla_session::{ClientCommand, MoveKind};

    // GmToolEntrances.h: source-map destination of entrance trigger 523,
    // outside the instance. The real server issues a near teleport on map 0.
    let destination = Destination {
        map: 0,
        position: [-4858.97, 770.207, 241.805],
        orientation: 4.71239,
        label: "gm-gnomeregan-back-exterior",
    };
    let (mut client, mut engine, mut elapsed, harness, mut create) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "Elwynn before local teleport",
    });
    equip_before_worldport(&mut client, &mut engine, &mut elapsed, &harness, &mut create);
    let transfer_start = Instant::now();
    let progress_shown = same_map(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        destination,
        523,
    );
    assert!(progress_shown, "the slow outdoor reload should present progress");
    let ready_seconds = transfer_start.elapsed().as_secs_f32();

    let position = |client: &Client| {
        client
            .session
            .objects()
            .object(0x42)
            .unwrap()
            .pose()
            .unwrap()
            .position
    };
    let before = position(&client);
    let ground = client
        .world
        .as_ref()
        .unwrap()
        .client_ground_height(destination.position);
    assert!(Vec3::from_array(before).distance(Vec3::from_array(destination.position)) < 3.);
    harness.commands.try_iter().for_each(drop);
    // The server faces the player away from the trigger. Walk back toward
    // it for two yards at most, staying outside its 12-yard radius.
    for (pressed, frames) in [(true, 10), (false, 1)] {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEBACKWARD", pressed))
            .unwrap();
        for _ in 0..frames {
            step(&mut client, &mut engine, &mut elapsed);
        }
    }
    let after = position(&client);
    let delta = Vec3::from_array(after) - Vec3::from_array(before);
    eprintln!(
        "GNOMEREGAN_NEAR_WALK ready_seconds={ready_seconds:.3} ground={ground:?} before={before:?} after={after:?}"
    );
    assert!(
        delta.y > 0.25 && delta.z.abs() < 2.,
        "back entrance motion: {delta:?}"
    );
    let moves: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::Move { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert!(
        moves.contains(&MoveKind::StartBackward) && moves.contains(&MoveKind::Stop),
        "{moves:?}"
    );

    // Once the player touches trigger 523, the server transfers to the
    // distinct instance map and waits for the normal worldport ACK.
    worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &create,
        Destination {
            map: 90,
            position: [-733.636, 1.86838, -249.09],
            orientation: 3.14159,
            label: "gnomeregan-back-door-worldport",
        },
    );
}

#[test]
#[ignore = "requires installed read-only MPQs, a headless GPU and WOW_NOSOUND=1"]
fn installed_sound_cache_survives_aborted_and_same_map_transfers() {
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "sound cache before a transfer",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    // Presentation clears the audio loading gate on the first revealed frame.
    step(&mut client, &mut engine, &mut elapsed);
    client.audio.play_coin_sound();
    let coin = client.audio.cached_kit_clip(895).expect("decoded coin");
    let send = |event| harness.events.send(event).unwrap();
    send(SessionEvent::TransferPending {
        map_id: 1,
        transport_entry: None,
        from_map: None,
    });
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.audio.cached_kit_clip(895), Some(coin));
    send(SessionEvent::TransferAborted { reason: 1 });
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.audio.cached_kit_clip(895), Some(coin));

    for (map_id, position) in [(0, start.position), (1, [1814.99, -4419.23, -18.8151])] {
        send(SessionEvent::Worldport {
            map_id,
            position,
            orientation: 0.,
            needs_ack: true,
        });
        step(&mut client, &mut engine, &mut elapsed);
        step(&mut client, &mut engine, &mut elapsed);
        assert_eq!(client.world.as_ref().unwrap().client_map_id(), map_id);
        assert_eq!(
            client.audio.cached_kit_clip(895),
            (map_id == start.map).then_some(coin)
        );
    }
}

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and a headless GPU; channels only"]
fn installed_native_hearth_worldport_reveals_bound_destination() {
    let (mut client, mut engine, mut elapsed, harness, mut create) =
        transfer_fixture(Destination {
            map: 1,
            position: [1814.99, -4419.23, -18.8151],
            orientation: 1.91986,
            label: "Kalimdor before hearth worldport",
        });
    equip_before_worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &mut create,
    );
    worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &create,
        Destination {
            map: 0,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 1.25,
            label: "hearth-cross-map-homebind",
        },
    );
    let position = |client: &Client| {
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
    };
    let motion_phases = std::env::var("MENILLA_TEST_MOTION_PHASES").as_deref() == Ok("1");
    let before_walk = position(&client);
    let ui = client.session.world_ui.as_mut().unwrap();
    assert!(ui
        .script
        .hosted(&mut ui.host, |script| script
            .execute_binding("MOVEFORWARD", true))
        .unwrap());
    let mut frames = Vec::with_capacity(60);
    let mut render_work = motion_phases.then(|| Vec::with_capacity(60));
    for _ in 0..60 {
        let before = client.frames;
        let started = Instant::now();
        let timing = step_observed(&mut client, &mut engine, &mut elapsed);
        let frame_ms = started.elapsed().as_secs_f64() * 1000.;
        assert_eq!(client.frames, before + 1);
        let model_publication_ms = client.world.as_ref().unwrap().update_timings()[2]
            .1
            .as_secs_f64()
            * 1000.;
        let moved = (position(&client) - before_walk).truncate().length();
        frames.push([
            frame_ms,
            timing.native_update_ms,
            timing.engine_update_ms,
            timing.render_submit_ms,
            model_publication_ms,
            f64::from(moved),
        ]);
        if let Some(render_work) = &mut render_work {
            render_work.push(render_world_snapshot(&engine));
        }
    }
    let distance = (position(&client) - before_walk).truncate().length();
    let ui = client.session.world_ui.as_mut().unwrap();
    assert!(ui
        .script
        .hosted(&mut ui.host, |script| script
            .execute_binding("MOVEFORWARD", false))
        .unwrap());
    step(&mut client, &mut engine, &mut elapsed);
    let mut started = false;
    let mut stopped = false;
    for command in harness.commands.try_iter() {
        match command {
            menilla_session::ClientCommand::Move {
                kind: menilla_session::MoveKind::StartForward,
                ..
            } => started = true,
            menilla_session::ClientCommand::Move {
                kind: menilla_session::MoveKind::Stop,
                ..
            } => stopped = true,
            _ => {}
        }
    }
    eprintln!(
        "NATIVE_POST_HEARTH_WALK {}",
        serde_json::json!({
            "columns": ["frame_ms", "client_update_ms", "engine_update_ms", "render_submit_ms", "model_publication_ms", "distance_yd"],
            "samples": frames,
            "render_work": render_work.as_deref().map(render_world_rows),
            "walk_yd": distance,
            "wire_started": started,
            "wire_stopped": stopped,
        })
    );
    assert!(
        distance > 1. && started && stopped,
        "the landing trace must walk"
    );
    if motion_phases {
        record_resident_motion_phases(&mut client, &mut engine, &mut elapsed);
    }
}

fn render_world_snapshot(engine: &Engine) -> Option<RdgRenderWorldSnapshot> {
    engine
        .renderer
        .latest_rdg_diagnostics()
        .map(|frame| frame.render_world())
}

fn render_world_rows(snapshots: &[Option<RdgRenderWorldSnapshot>]) -> Vec<serde_json::Value> {
    snapshots
        .iter()
        .map(|snapshot| {
            snapshot.map_or(serde_json::Value::Null, |world| {
                serde_json::json!({
                    "rebuild":world.rebuild_reason().map(|reason| format!("{reason:?}")),
                    "examined":world.render_items_examined(),
                    "rebuilt":world.render_items_rebuilt(),
                    "mutations":world.mutation_count(),
                    "hierarchy_nodes_visited":world.hierarchy_nodes_visited(),
                })
            })
        })
        .collect()
}

fn record_resident_motion_phases(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration) {
    let pose = |client: &Client| client.session.objects().object(0x42).unwrap().pose().unwrap();
    for (phase, walking, turning) in [
        ("stand", false, false),
        ("resident_walk", true, false),
        ("turn", false, true),
    ] {
        let ui = client.session.world_ui.as_mut().unwrap();
        if walking {
            // Follow the proven outbound segment back after the scene settles.
            assert!(ui
                .script
                .hosted(&mut ui.host, |s| s.execute_binding("MOVEBACKWARD", true))
                .unwrap());
        }
        if turning {
            ui.script
                .hosted(&mut ui.host, |s| s.run("MouselookStart()"))
                .unwrap();
        }
        let before = pose(client);
        let samples = if walking { 60 } else { 120 };
        let mut frames = Vec::with_capacity(samples);
        let mut render_work = Vec::with_capacity(samples);
        for frame in 0..(30 + samples) {
            if turning {
                engine.input.inject_relative_mouse_motion(1.0, 0.0);
            }
            let start = Instant::now();
            let timing = step_observed(client, engine, elapsed);
            if frame >= 30 {
                frames.push([
                    start.elapsed().as_secs_f64() * 1000.,
                    timing.native_update_ms,
                    timing.engine_update_ms,
                    timing.render_submit_ms,
                    client.world.as_ref().unwrap().update_timings()[2]
                        .1
                        .as_secs_f64()
                        * 1000.,
                ]);
                render_work.push(render_world_snapshot(engine));
            }
        }
        let after = pose(client);
        let distance = (Vec3::from_array(after.position) - Vec3::from_array(before.position))
            .truncate()
            .length();
        let yaw_delta = after.orientation - before.orientation;
        let yaw_traveled = yaw_delta.sin().atan2(yaw_delta.cos()).abs();
        let ui = client.session.world_ui.as_mut().unwrap();
        if walking {
            assert!(distance > 1.0, "stock MOVEBACKWARD must move the actor");
            assert!(ui
                .script
                .hosted(&mut ui.host, |s| s.execute_binding("MOVEBACKWARD", false))
                .unwrap());
        }
        if turning {
            assert!(yaw_traveled > 0.05, "stock mouselook must turn the actor");
            ui.script
                .hosted(&mut ui.host, |s| s.run("MouselookStop()"))
                .unwrap();
        }
        eprintln!(
            "NATIVE_RESIDENT_MOTION {}",
            serde_json::json!({
                "phase": phase,
                "columns": ["frame_ms", "client_update_ms", "engine_update_ms", "render_submit_ms", "model_publication_ms"],
                "samples": frames,
                "render_work": render_world_rows(&render_work),
                "yaw_delta_rad": yaw_traveled,
                "walk_yd": distance,
            })
        );
    }
}

pub(super) fn exercise(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    harness: &Harness,
    create: SessionEvent,
) {
    world_tooltip::verify_pick_during_collision_publication(client, engine, elapsed, harness);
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
