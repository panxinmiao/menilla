use super::*;
use crate::client::world_input::pointer::tests::source_world_session;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
use menilla_session::ClientCommand;

#[test]
#[ignore = "requires installed read-only MYTH_WOW_DATA and headless GPU; MemoryNet"]
fn installed_native_camera_orbits_far_sight_and_returns_to_the_body() {
    const ME: u64 = 0x42;
    const REMOTE: u64 = 0xf100_0000_0000_3431;
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let (session, harness) = source_world_session(data.clone(), (512, 384));
    let display = session.catalogs.create.body_display(1, 0).unwrap();
    let options = Options {
        data: Some(data),
        state: None,
        host: None,
        size: Some("512x384".into()),
        fullscreen: false,
        silent: true,
        capture: None,
        seconds: 1.,
        check: 1.,
    };
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(512, 384, None)).unwrap();
    let mut client = Client::with_session(&mut engine, &options, session).unwrap();
    let mut elapsed = client.session.ui_frame().elapsed;
    let send = |event| harness.events.send(event).unwrap();
    let feet = [-8949.95, -132.49, 83.53];
    send(SessionEvent::Worldport {
        map_id: 0,
        position: feet,
        orientation: 0.,
        needs_ack: false,
    });
    send(SessionEvent::ObjectCreate {
        guid: ME,
        kind: EntityKind::Player,
        display_id: Some(display),
        position: feet,
        orientation: 0.,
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
    });
    send(SessionEvent::ObjectUpdateEnd);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !client.session.arrived() || client.cover.active {
        assert!(Instant::now() < deadline, "{}", client.audit());
        step(&mut client, &mut engine, &mut elapsed);
    }

    let eye = |client: &Client| Vec3::from_array(client.world.as_ref().unwrap().camera_wow());
    let eye_before = eye(&client);
    let remote = [feet[0] + 48., feet[1], feet[2]];
    send(SessionEvent::ObjectCreate {
        guid: REMOTE,
        kind: EntityKind::DynamicObject,
        display_id: None,
        position: remote,
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[(2, 0x41)]).into_created(ObjectType::DynamicObject),
    });
    send(SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(712, REMOTE as u32), (713, (REMOTE >> 32) as u32)]),
    });
    send(SessionEvent::ObjectUpdateEnd);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.session.camera_subject(), Some((REMOTE, true)));
    // Stream publication may rebase the local scene while moving the focus.
    let delta = eye(&client) - eye_before;
    let view_delta = Vec3::from_array(remote) - Vec3::from_array(feet);
    assert!(delta.dot(view_delta.normalize()) > 35., "{delta:?}");
    assert_eq!(client.session.objects().mover(), Some(ME));
    let outbound: Vec<_> = harness.commands.try_iter().collect();
    assert_eq!(
        outbound
            .iter()
            .filter(|c| matches!(c, ClientCommand::FarSight { engage: true }))
            .count(),
        1
    );
    assert!(engine
        .renderer
        .latest_rdg_diagnostics()
        .is_some_and(|diagnostics| diagnostics.queue_submitted()));

    send(SessionEvent::FarSightCleared);
    step(&mut client, &mut engine, &mut elapsed);
    assert_eq!(client.session.camera_subject(), Some((ME, false)));
    let eye_after = eye(&client);
    let body = Vec3::from_array(client.session.camera_focus_pose().unwrap().position);
    // The boom resumes against live collision. Its interpolated length can
    // differ from the old frame while the followed body is already correct.
    assert!(
        eye_after.distance(body) < 20. && eye_after.distance(Vec3::from_array(remote)) > 30.,
        "eye {eye_after:?}, body {body:?}, remote {remote:?}"
    );
    assert_eq!(
        harness
            .commands
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::FarSight { engage: false }))
            .count(),
        1
    );
    if std::env::var("MENILLA_NATIVE_CINEMATIC_PROBE").as_deref() == Ok("1") {
        super::cinematic_probe::verify(&mut client, &mut engine, &mut elapsed, &harness);
    }
}
