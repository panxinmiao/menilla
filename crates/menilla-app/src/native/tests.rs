use super::*;
use crate::client::tests::{character, transport};
use benilla_ui::script::{GlueNotice, GlueSignal};
use menilla_session::{CharRequest, ParkRequest};

#[path = "tests/loading.rs"]
mod loading_probe;
#[path = "tests/live_realm.rs"]
mod live_realm_probe;
#[path = "tests/morph.rs"]
mod morph_probe;
#[path = "tests/streaming.rs"]
mod streaming_probe;
#[path = "tests/transfer.rs"]
mod transfer_probe;
#[path = "tests/far_sight.rs"]
mod far_sight_probe;
#[path = "tests/combat_text.rs"]
mod world_text_probe;
#[path = "tests/cinematic.rs"]
mod cinematic_probe;
#[path = "tests/movie.rs"]
mod movie_probe;
#[path = "world_time.rs"]
mod world_time_probe;

fn step(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration) {
    step_with_clocks(
        client,
        engine,
        elapsed,
        Duration::from_secs_f64(1. / 30.),
        1. / 30.,
    );
}

fn step_with_clocks(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    real_delta: Duration,
    virtual_delta: f32,
) {
    step_with_clocks_core::<false>(client, engine, elapsed, real_delta, virtual_delta);
}

#[derive(Default)]
struct StepTimings {
    native_update_ms: f64,
    engine_update_ms: f64,
    render_submit_ms: f64,
}

// Only the cold-load observer adds phase clocks. All fixtures retain the same
// update/render order and validation through this shared core.
fn step_observed(client: &mut Client, engine: &mut Engine, elapsed: &mut Duration) -> StepTimings {
    step_with_clocks_core::<true>(
        client,
        engine,
        elapsed,
        Duration::from_secs_f64(1. / 30.),
        1. / 30.,
    )
}

fn step_with_clocks_core<const OBSERVE: bool>(
    client: &mut Client,
    engine: &mut Engine,
    elapsed: &mut Duration,
    real_delta: Duration,
    virtual_delta: f32,
) -> StepTimings {
    let started = Instant::now();
    let mut timings = StepTimings::default();
    *elapsed += real_delta;
    let previous = client.session.ui_frame();
    let ui_origin = previous.at - previous.elapsed;
    let update_started = OBSERVE.then(Instant::now);
    client
        .update(
            engine,
            crate::client::clock::UiFrame::unpaced(ui_origin + *elapsed, *elapsed, real_delta),
            virtual_delta,
            real_delta,
            true,
        )
        .unwrap();
    if let Some(started) = update_started {
        timings.native_update_ms = started.elapsed().as_secs_f64() * 1000.;
    }
    let engine_started = OBSERVE.then(Instant::now);
    engine.update(virtual_delta);
    if let Some(started) = engine_started {
        timings.engine_update_ms = started.elapsed().as_secs_f64() * 1000.;
    }
    let render_started = OBSERVE.then(Instant::now);
    client.render(engine).unwrap();
    if let Some(started) = render_started {
        timings.render_submit_ms = started.elapsed().as_secs_f64() * 1000.;
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "native fixture exceeded its 5 s frame budget: {:.1} ms; {}",
        started.elapsed().as_secs_f64() * 1000.,
        client.audit()
    );
    assert!(client.errors.is_empty(), "{:?}", client.errors);
    if let Some(ui) = client.session.active_ui_mut() {
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    timings
}
fn capture(client: &Client, engine: &mut Engine, name: &str) {
    let Some(folder) = std::env::var_os("MENILLA_NATIVE_EVIDENCE") else {
        return;
    };
    let path = PathBuf::from(folder).join(format!("menilla-native-{name}.png"));
    super::super::worldview::guard_output_path(&path, &client.data).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let size = engine.size();
    image::save_buffer(
        &path,
        &engine.renderer.readback_pixels().unwrap(),
        size.0,
        size.1,
        image::ColorType::Rgba8,
    )
    .unwrap();
    let mut audit = client.audit();
    if let Some(world) = &client.world {
        audit["self_materials"] = world.client_actor_material_diagnostics(engine, 0x42);
    }
    std::fs::write(
        path.with_extension("json"),
        serde_json::to_vec_pretty(&audit).unwrap(),
    )
    .unwrap();
}

/// One diagnostic draw of the same body/atlas/UV/camera/clock without lighting.
/// Restore even when capture fails; this never changes production source law.
fn capture_self_unlit_control(client: &mut Client, engine: &mut Engine) {
    struct RestoreFlags(Vec<(std::sync::Arc<myth::resources::Material>, Vec4)>);
    impl Drop for RestoreFlags {
        fn drop(&mut self) {
            for (material, flags) in &self.0 {
                material
                    .as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()
                    .unwrap()
                    .set_model_flags(*flags);
            }
        }
    }
    let root = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(0x42)
        .unwrap();
    let scene = engine.scene_manager.active_scene().unwrap();
    let mut pending = vec![root];
    let mut handles = std::collections::BTreeSet::new();
    while let Some(node) = pending.pop() {
        if let Some(view) = scene.node(node) {
            pending.extend_from_slice(view.children());
        }
        if let Some(mesh) = scene.mesh(node) {
            handles.insert(mesh.material);
        }
    }
    let restored = RestoreFlags(
        handles
            .into_iter()
            .filter_map(|handle| {
                let material = engine.assets.materials.get(handle)?;
                let surface =
                    material.as_custom::<menilla_assets::surface_material::WowSurfaceMaterial>()?;
                let flags = surface.model_flags();
                surface.set_model_flags(Vec4::new(flags.x, flags.y, flags.z, 1.));
                Some((material, flags))
            })
            .collect(),
    );
    assert!(
        !restored.0.is_empty(),
        "the actual self surfaces must be present"
    );
    client.render(engine).unwrap();
    capture(client, engine, "world-self-unlit-control");
    drop(restored);
}

/// One real GPU/client composition across source Glue, covered entry and logout.
/// Incoming messages use the existing channel transport, never a live account.
#[test]
#[ignore = "requires MYTH_WOW_DATA and a GPU; channels-only transport"]
fn installed_native_glue_cover_world_and_logout_use_one_presentation_loop() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let options = Options {
        data: Some(data.clone()),
        state: None,
        host: None,
        size: Some("960x640".into()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 1.,
    };
    let mut session_options = NativeSessionOptions::new(data, (960, 640));
    session_options.environment.capture = true;
    for notice in GlueNotice::ALL {
        session_options
            .cvars
            .insert(notice.cvar().into(), "1".into());
    }
    session_options
        .cvars
        .insert("realmName".into(), "Alpha".into());
    let (io, harness) = transport();
    let session = NativeSession::with_io(session_options, io).unwrap();
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(960, 640, None)).unwrap();
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = Duration::ZERO;
    for _ in 0..30 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(client.frames >= 3);
    capture(&client, &mut engine, "login");
    {
        let ui = client.session.glue.as_mut().unwrap();
        ui.script.hosted(&mut ui.host,|s|s.run("AccountLoginAccountEdit:SetText('probe') AccountLoginPasswordEdit:SetText('synthetic') AccountLoginLoginButton:Click()")).unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    assert!(harness.login.try_recv().is_ok());
    let realm = benilla_protocol::RealmInfo {
        name: "Alpha".into(),
        address: "127.0.0.1:8085".into(),
        realm_type: 0,
        flags: 0,
        population: 1.,
        characters: 1,
        category: 1,
        id: 0,
    };
    harness
        .events
        .send(SessionEvent::RealmList {
            realms: vec![realm.clone()],
            failed: false,
            emptied: None,
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    harness
        .events
        .send(SessionEvent::WorldAuthenticated {
            realm: realm.clone(),
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    for _ in 0..90 {
        step(&mut client, &mut engine, &mut elapsed);
        if harness
            .park
            .try_iter()
            .any(|r| matches!(r, ParkRequest::Char(CharRequest::Enumerate)))
        {
            break;
        }
    }
    assert_eq!(client.session.state, ClientState::CharSelect);
    harness
        .events
        .send(SessionEvent::CharacterList {
            characters: vec![character()],
            realm: Some(realm.clone()),
            cause: benilla_protocol::RosterCause::Asked,
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    for _ in 0..30 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(
        client
            .session
            .glue
            .as_ref()
            .unwrap()
            .script
            .glue_standing_guid(),
        Some(0x42)
    );
    capture(&client, &mut engine, "select");
    client
        .session
        .glue
        .as_mut()
        .unwrap()
        .script
        .fire_glue_signal(GlueSignal::Screen("charcreate"));
    for _ in 0..30 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(client
        .session
        .glue
        .as_ref()
        .unwrap()
        .script
        .glue_create_look()
        .is_some());
    capture(&client, &mut engine, "create");
    client
        .session
        .glue
        .as_mut()
        .unwrap()
        .script
        .fire_glue_signal(GlueSignal::Screen("charselect"));
    let mut asked = false;
    for _ in 0..90 {
        step(&mut client, &mut engine, &mut elapsed);
        if harness
            .park
            .try_iter()
            .any(|r| matches!(r, ParkRequest::Char(CharRequest::Enumerate)))
        {
            asked = true;
            break;
        }
    }
    assert!(
        asked,
        "returning from creation asks for the server roster again"
    );
    harness
        .events
        .send(SessionEvent::CharacterList {
            characters: vec![character()],
            realm: Some(realm),
            cause: benilla_protocol::RosterCause::Asked,
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    for _ in 0..30 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    {
        let ui = client.session.glue.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| {
                s.run("CharSelectEnterWorldButton:Click()")
            })
            .unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    assert!(harness
        .park
        .try_iter()
        .any(|r| matches!(r, ParkRequest::Char(CharRequest::Enter(0x42)))));
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: 0x42,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.cover.active);
    assert!(client.session.world_ui.is_none());
    assert_eq!(client.cover.presented, 1);
    capture(&client, &mut engine, "cover");
    let empty_cover = engine.renderer.readback_pixels().unwrap();
    let position = [-8949.95, -132.49, 83.53];
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: 0,
            position,
            orientation: 0.,
            needs_ack: false,
        })
        .unwrap();
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (2, 0x19),
        (4, 1.0f32.to_bits()),
        (22, 100),
        (28, 100),
        (34, 1),
        (36, 0x0101),
        (131, display),
        (132, display),
        (193, 0),
        (194, 2 << 24),
    ])
    .into_created(benilla_protocol::messages::ObjectType::Player);
    let mut create = SessionEvent::ObjectCreate {
        guid: 0x42,
        kind: benilla_protocol::EntityKind::Player,
        display_id: Some(display),
        position,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields,
    };
    harness.events.send(create.clone()).unwrap();
    // Destination objects and a landing may follow the header in this same
    // pump, before its WorldFxCut FIFO is consumed by the native presenter.
    const ENTRY_FALLER: u64 = 0x7f1;
    let mut faller = create.clone();
    let mut landing_position = position;
    landing_position[0] += 3.;
    if let SessionEvent::ObjectCreate {
        guid,
        position,
        mover,
        ..
    } = &mut faller
    {
        *guid = ENTRY_FALLER;
        *position = landing_position;
        position[2] += 20.;
        *mover = Some(benilla_protocol::MoverState {
            flags: menilla_session::world::motion::move_flags::FALLING,
            pitch: 0.,
            time: 0,
            fall_time: 0,
            jump: None,
        });
    }
    harness.events.send(faller).unwrap();
    harness
        .events
        .send(SessionEvent::UnitMove {
            guid: ENTRY_FALLER,
            position: landing_position,
            orientation: 0.,
            flags: 0,
            pitch: 0.,
            time: 0,
            verb: benilla_protocol::RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: None,
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(
        client.session.world_ui.is_none(),
        "the second cover submission still precedes blocking UI work"
    );
    loading_probe::until(
        &mut client,
        &mut engine,
        &mut elapsed,
        "loading",
        Some(&harness),
        Some(&empty_cover),
        |client| client.world.is_some() && client.loading.is_none() && !client.cover.active,
    );
    assert!(client.world.is_some());
    assert!(client.session.arrived());
    assert_eq!(
        client.hard_landings.diagnostics()["predicted_kits"].as_u64(),
        Some(1),
        "destination landing survives the old header's delayed FX cut in the same pump"
    );
    harness
        .events
        .send(SessionEvent::ObjectDestroyed(ENTRY_FALLER))
        .unwrap();
    assert!(
        !client.cover.active,
        "actual world readiness released the cover"
    );
    // Dismissal follows the third cover submission. Present the actual world
    // before taking its pixels; the just-submitted image still is the cover.
    for _ in 0..2 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    streaming_probe::verify_policy(&mut client, &mut engine, &harness, &mut elapsed);
    if std::env::var_os("MENILLA_POLICY_PROFILE").is_some_and(|path| !path.is_empty()) {
        return;
    }
    streaming_probe::verify(&mut client, &mut engine, &harness, &mut elapsed);
    if std::env::var_os("MENILLA_STREAM_PROFILE").is_some_and(|path| !path.is_empty()) {
        // This opt-in segment keeps source clocks fixed while real worker and
        // device time passes. Later finite-voice gameplay probes have their own
        // full, normally clocked run with this flag absent.
        return;
    }
    {
        let ui = client.session.world_ui.as_ref().unwrap();
        let chat = ui.script.eval::<String>(r#"
          local t=ChatFrame1Background
          local r,g,b,a=t:GetVertexColor()
          local n,s,cr,cg,cb,ca,sh=GetChatWindowInfo(1)
          return string.format('texture=%s vertex=(%s,%s,%s,%s) alpha=%s stored=(%s,%s,%s,%s) shown=%s',
            tostring(t:GetTexture()),tostring(r),tostring(g),tostring(b),tostring(a),tostring(t:GetAlpha()),
            tostring(cr),tostring(cg),tostring(cb),tostring(ca),tostring(sh))
        "#);
        println!("NATIVE_CHAT_DIAGNOSTICS {chat:?}");
        for q in ui
            .script
            .extract()
            .into_iter()
            .filter(|q| ui.script.quad_owner_name(q.target).as_deref() == Some("ChatFrame1"))
        {
            println!("NATIVE_CHAT_QUAD alpha={} content={:?}", q.alpha, q.content);
        }
    }
    capture(&client, &mut engine, "world");
    let previous_gpu_mode = engine.renderer.settings().gpu_driven;
    engine
        .renderer
        .set_gpu_driven_mode(myth::render::GpuDrivenMode::Off);
    client.render(&mut engine).unwrap();
    capture(&client, &mut engine, "world-direct-control");
    engine.renderer.set_gpu_driven_mode(previous_gpu_mode);
    capture_self_unlit_control(&mut client, &mut engine);
    world_time_probe::verify(&mut client, &mut engine, &harness, &mut elapsed);
    world_text_probe::verify(&mut client, &mut engine, &harness, &mut elapsed, &create);
    morph_probe::verify(&mut client, &mut engine, &harness, &mut elapsed);
    pointer::installed_world::verify(&mut client, &mut engine, &harness, &mut elapsed, step);
    death_loot::installed_world::verify(&mut client, &mut engine, &harness, &mut elapsed, step);
    combat_fx::installed_world::verify(&mut client, &mut engine, &harness, &mut elapsed, step);
    // The stock Lua input reaches the same body which publishes to rendering
    // and the wire. It must advance against the installed map's real collision.
    harness.commands.try_iter().for_each(drop);
    let before = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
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
    for _ in 0..10 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.execute_binding("MOVEFORWARD", false))
            .unwrap();
    }
    assert!(!client
        .session
        .controller()
        .borrow()
        .held(benilla_ui::script::HeldInput::MoveForward));
    step(&mut client, &mut engine, &mut elapsed);
    let after = client
        .session
        .objects()
        .object(0x42)
        .unwrap()
        .pose()
        .unwrap();
    let distance = ((after.position[0] - before.position[0]).powi(2)
        + (after.position[1] - before.position[1]).powi(2))
    .sqrt();
    assert!(
        distance > 1. && distance < 3.,
        "real body motion: {before:?} -> {after:?}, {distance}"
    );
    let moves: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|c| match c {
            menilla_session::ClientCommand::Move { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        moves
            .iter()
            .filter(|k| **k == menilla_session::MoveKind::StartForward)
            .count(),
        1,
        "{moves:?}"
    );
    assert!(
        moves.contains(&menilla_session::MoveKind::Stop),
        "{moves:?}"
    );
    capture(&client, &mut engine, "movement");

    let music_probe = zone_audio::installed_world::Probe::begin(
        &mut client,
        &mut engine,
        &harness,
        &mut elapsed,
        step,
    );

    // An announced transfer covers the retained world immediately. A refusal
    // releases that cover through real old-world readiness without loading a VM.
    let before_transfer_vm = client.session.world_ui.as_ref().unwrap().script.session();
    let before_transfer_warm = client.resident_gx_prewarm_completed_scene;
    assert_eq!(
        before_transfer_warm,
        Some(client.world.as_ref().unwrap().client_actor_scene_handle())
    );
    client
        .session
        .world_ui
        .as_mut()
        .unwrap()
        .script
        .run(
            r#"
        transfer_updates=0 local p=CreateFrame('Frame')
        p:SetScript('OnUpdate',function() transfer_updates=transfer_updates+1 end)
    "#,
        )
        .unwrap();
    harness
        .events
        .send(SessionEvent::TransferPending {
            map_id: 0,
            transport_entry: None,
            from_map: None,
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.cover.active);
    music_probe.covered(&client);
    assert!(client.session.objects().object(0x42).is_some());
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<u32>("return transfer_updates")
            .unwrap(),
        0
    );
    harness
        .events
        .send(SessionEvent::TransferAborted { reason: 0 })
        .unwrap();
    for _ in 0..4 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(!client.cover.active);
    assert_eq!(
        client.resident_gx_prewarm_completed_scene,
        before_transfer_warm
    );
    assert!(!client.world.as_ref().unwrap().resident_gx_prewarm_status().requested,
        "a refused transfer reuses the completed initial submission, without restarting resident warm work");
    music_probe.playing(&client);
    assert_eq!(
        client.session.world_ui.as_ref().unwrap().script.session(),
        before_transfer_vm
    );
    assert!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<u32>("return transfer_updates")
            .unwrap()
            > 0
    );

    transfer_probe::equip_before_worldport(
        &mut client,
        &mut engine,
        &mut elapsed,
        &harness,
        &mut create,
    );
    // NEW_WORLD posts the load. Leave observers see the old player on the
    // next tick, then ACK is released by actual residency before new creation.
    let vm = client.session.world_ui.as_ref().unwrap().script.session();
    client.camera.rig_mut().set_orbit_degrees(75., 20., 12.);
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.run(r#"transfer_leave_count=0 transfer_old_player=false
            local p=CreateFrame('Frame') p:RegisterEvent('PLAYER_LEAVING_WORLD')
            p:SetScript('OnEvent',function() transfer_leave_count=transfer_leave_count+1 transfer_old_player=UnitExists('player') and true or false end)"#).unwrap();
    }
    harness
        .events
        .send(SessionEvent::Worldport {
            map_id: 0,
            position,
            orientation: 0.75,
            needs_ack: true,
        })
        .unwrap();
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.session.objects().object(0x42).is_some());
    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<u32>("return transfer_leave_count")
            .unwrap(),
        0
    );
    step(&mut client, &mut engine, &mut elapsed);
    assert!(client.cover.active);
    music_probe.covered(&client);
    assert!(client.session.objects().object(0x42).is_none());
    let port_camera = client.camera.rig().stats();
    assert!((client.camera.rig().facing_yaw() - 0.75).abs() < 0.0001);
    assert!((port_camera["pitch_degrees"].as_f64().unwrap() - 20.).abs() < 0.0001);
    assert_eq!(port_camera["target_distance"].as_f64(), Some(12.));
    let mut ack = false;
    loading_probe::until(
        &mut client,
        &mut engine,
        &mut elapsed,
        "worldport-loading",
        None,
        None,
        |_client| {
            ack |= transfer_probe::take_worldport_acks(&harness) > 0;
            ack
        },
    );
    assert!(
        ack,
        "source residency/backstop must acknowledge without waiting for the new self-create"
    );
    // The pinned source permits the reload-ceiling ACK before residency. ACK
    // does not dismiss the cover or turn an unfinished demand into ready data.
    if client.loading.is_some() {
        assert!(client.cover.active);
        assert!(!client.world.as_ref().unwrap().client_presentable());
    }
    capture(&client, &mut engine, "worldport-ack");
    assert!(client.session.objects().object(0x42).is_none());
    let ui = client.session.world_ui.as_ref().unwrap();
    assert_eq!(
        ui.script.session(),
        vm,
        "worldport retains the existing FrameXML VM"
    );
    assert_eq!(
        ui.script
            .eval::<u32>("return transfer_leave_count")
            .unwrap(),
        1
    );
    assert!(ui
        .script
        .eval::<bool>("return transfer_old_player")
        .unwrap());
    harness.events.send(create.clone()).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    loading_probe::until(
        &mut client,
        &mut engine,
        &mut elapsed,
        "worldport-after-ack-loading",
        None,
        None,
        |client| {
            client.session.arrived()
                && !client.cover.active
                && client.session.objects().object(0x42).is_some_and(|object| {
                    client.portraits.live_player_face(0x42, object.allocation)
                })
        },
    );
    for _ in 0..2 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(client.session.arrived());
    assert!(!client.cover.active);
    assert_ne!(
        client.resident_gx_prewarm_completed_scene,
        before_transfer_warm
    );
    assert_eq!(
        client.resident_gx_prewarm_completed_scene,
        Some(client.world.as_ref().unwrap().client_actor_scene_handle()),
        "the replacement scene must complete its own covered warm submission"
    );
    transfer_probe::equipped_ready(&client, &engine, &harness);
    music_probe.finish(&mut client, &mut engine, &harness, &mut elapsed, step);
    capture(&client, &mut engine, "worldport");
    transfer_probe::exercise(&mut client, &mut engine, &mut elapsed, &harness, create);
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run("Logout()"))
            .unwrap();
    }
    assert!(
        harness
            .commands
            .try_iter()
            .any(|c| matches!(c, menilla_session::ClientCommand::Logout)),
        "the stock verb sends before Lua returns"
    );
    harness
        .events
        .send(SessionEvent::LogoutResponse {
            reason: 0,
            instant: true,
        })
        .unwrap();
    harness.events.send(SessionEvent::LoggedOut).unwrap();
    for _ in 0..3 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert!(client.world.is_none());
    assert!(client.session.world_ui.is_none());
    assert!(client.session.objects().objects().next().is_none());
    assert_eq!(client.session.state, ClientState::CharSelect);
    capture(&client, &mut engine, "logout");
    client.session.shutdown().unwrap();
    client.session.shutdown().unwrap();
    assert_eq!(
        harness
            .park
            .try_iter()
            .filter(|r| matches!(r, ParkRequest::Realm(menilla_session::RealmRequest::Close)))
            .count(),
        1,
        "native close tail is idempotent"
    );
}
