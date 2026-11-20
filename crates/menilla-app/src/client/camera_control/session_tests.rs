use super::super::{
    casting_integration_tests::{lua, pump, send, setup_with_state, ENEMY, ME},
    control::ControlEffect,
    HostAction, NativeSession,
};
use benilla_protocol::{ObjectFields, SessionEvent};
use std::{fs, time::Duration};

#[test]
#[ignore = "requires installed MPQs and a temporary profile outside the installation"]
fn installed_character_camera_file_and_spyglass_follow_the_native_session() {
    let home = std::env::temp_dir().join(format!(
        "menilla-camera-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let folder = home.join("camera");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("Realm-Nativeprobe.txt");
    fs::write(
        &path,
        "cameraDistance 8.125000\r\nCAMERAPITCH 12.500000\r\n",
    )
    .unwrap();
    let (mut session, harness, mut elapsed) = setup_with_state(Some(home.clone()));
    let camera = session.camera_rig();
    let (distance, pitch) = camera.borrow().persistent_pose();
    assert_eq!(distance, 8.125);
    assert!((pitch - 12.5).abs() < 1e-4);

    session.control_effects(vec![ControlEffect::CameraSeat {
        facing: 0.6,
        pitch: Some(-0.45),
    }]);
    assert!(session
        .shared
        .borrow()
        .actions
        .iter()
        .any(|action| matches!(
            action,
            HostAction::Control(ControlEffect::CameraSeat { pitch: Some(pitch), .. })
                if (*pitch + 12.5_f32.to_radians()).abs() < 1e-5
        )));
    assert!(session.login_camera_pitch.is_none());

    let aura = |session: &mut NativeSession, elapsed: &mut Duration, guid, active| {
        send(
            &harness,
            SessionEvent::ObjectValues {
                guid,
                fields: ObjectFields::from_pairs(&[
                    (47, if active { 12883 } else { 0 }),
                    (95, if active { 8 } else { 0 }),
                ]),
            },
        );
        send(&harness, SessionEvent::ObjectUpdateEnd);
        pump(session, elapsed);
    };
    aura(&mut session, &mut elapsed, ENEMY, true);
    assert!(!camera.borrow().scope_active());
    aura(&mut session, &mut elapsed, ME, true);
    assert_eq!(camera.borrow().scope_fov_scale(), 1. / 6.);
    lua::<()>(
        &mut session,
        "SetView(5); assert(tonumber(GetCVar('cameraView')) == 0)",
    );

    session.rebuild_camera_view_state(0.);
    pump(&mut session, &mut elapsed);
    assert_eq!(camera.borrow().scope_fov_scale(), 1.);
    aura(&mut session, &mut elapsed, ME, false);
    aura(&mut session, &mut elapsed, ME, true);
    assert!(camera.borrow().scope_active());
    aura(&mut session, &mut elapsed, ME, false);
    assert_eq!(camera.borrow().scope_fov_scale(), 1.);
    assert_eq!(session.cvar("cameraView").as_deref(), Some("1"));
    assert!(!harness
        .commands
        .try_iter()
        .any(|command| matches!(command, menilla_session::ClientCommand::FarSight { .. })));

    camera.borrow_mut().set_orbit_degrees(50., 21.25, 9.);
    send(&harness, SessionEvent::LoggedOut);
    pump(&mut session, &mut elapsed);
    let saved = fs::read_to_string(&path).unwrap();
    assert_eq!(saved.lines().next(), Some("cameraDistance 9.000000"));
    let (distance, pitch) = super::parse_pose(&saved);
    assert_eq!(distance, Some(9.));
    assert!((pitch.unwrap() - 21.25).abs() < 1e-4);
    session.shutdown().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), saved);
    assert_eq!(home.parent(), Some(std::env::temp_dir().as_path()));
    fs::remove_dir_all(home).unwrap();
}
