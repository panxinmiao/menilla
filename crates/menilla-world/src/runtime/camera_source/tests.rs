//! Compared with an independently executed frozen upstream seat/controller.
use super::*;
struct FractionCollision(Option<f32>);
impl CameraCollision for FractionCollision {
    fn cast_camera(&self, _: Vec3, movement: Vec3, _: bool) -> Option<f32> {
        self.0.map(|f| movement.length() * f)
    }
    fn ray_body(&self, _: Vec3, _: Vec3, _: f32) -> Option<f32> {
        None
    }
}

#[test]
fn timed_saved_view_channels_land_together_and_save_targets_during_motion() {
    let mut rig = CameraRig::default();
    rig.set_orbit_degrees(0., 0., 5.);
    rig.seed_saved_views(&|name| (name == "cameraYawC").then(|| "60.0".to_owned()));
    rig.set_follow_input(CameraFollowInput {
        enabled: true,
        ..Default::default()
    });
    assert_eq!(
        rig.select_saved_view(3, 0.),
        Some(("cameraView", "3".to_owned()))
    );
    let subject = CameraSubject {
        feet: Vec3::ZERO,
        pivot_height: Some(2.),
        movement: Default::default(),
        nearclip: 0.1,
        surface_y: None,
    };
    let half = (13.88 - 5.) / 8.33 * 0.5;
    rig.update_subject(subject, half, &FractionCollision(None));
    assert!((rig.distance - 9.44).abs() < 1e-4);
    assert!((rig.pitch.to_degrees() + 15.).abs() < 1e-4);
    assert!((rig.yaw.to_degrees() - 30.).abs() < 1e-4);
    let mut saved = rig
        .save_view(2, 0.)
        .into_iter()
        .map(|(_, v)| v.parse::<f32>().unwrap());
    assert!((saved.next().unwrap() - 13.88).abs() < 1e-4);
    assert!((saved.next().unwrap() - 30.).abs() < 1e-4);
    assert!((saved.next().unwrap() - 60.).abs() < 1e-4);
    rig.update_subject(subject, half, &FractionCollision(None));
    assert!((rig.distance - 13.88).abs() < 1e-4);
    assert!((rig.pitch.to_degrees() + 30.).abs() < 1e-4);
    assert!((rig.yaw.to_degrees() - 60.).abs() < 1e-4);
}

#[test]
fn camera_view_keyboard_axes_take_source_speed_and_stop_after_the_release_tick() {
    let mut rig = CameraRig::default();
    rig.set_orbit_degrees(0., 0., 10.);
    let subject = CameraSubject {
        feet: Vec3::ZERO,
        pivot_height: Some(2.),
        movement: Default::default(),
        nearclip: 0.1,
        surface_y: None,
    };
    for axis in [0, 2, 5] {
        rig.keyboard_camera_axis(axis, true);
    }
    rig.update_subject(subject, 0.1, &FractionCollision(None));
    assert_eq!((rig.distance, rig.pitch, rig.yaw), (10., 0., 0.));
    rig.update_subject(subject, 0.1, &FractionCollision(None));
    assert!((rig.distance - 9.167).abs() < 1e-4);
    assert!((rig.pitch.to_degrees() - 2.25).abs() < 1e-4);
    assert!((rig.yaw.to_degrees() - 18.).abs() < 1e-4);
    for axis in [0, 2, 5] {
        rig.keyboard_camera_axis(axis, false);
    }
    rig.update_subject(subject, 0.1, &FractionCollision(None));
    assert!((rig.distance - 8.334).abs() < 1e-4);
    assert!((rig.pitch.to_degrees() - 4.5).abs() < 1e-4);
    assert!((rig.yaw.to_degrees() - 36.).abs() < 1e-4);
    let ended = (rig.distance, rig.pitch, rig.yaw);
    rig.update_subject(subject, 0.1, &FractionCollision(None));
    assert_eq!((rig.distance, rig.pitch, rig.yaw), ended);
}

#[test]
fn remote_subject_sweeps_from_its_standing_pivot_and_keeps_orbit_yaw() {
    use std::cell::Cell;

    #[derive(Default)]
    struct BoomProbe(Cell<Vec3>);
    impl CameraCollision for BoomProbe {
        fn cast_camera(&self, from: Vec3, _: Vec3, _: bool) -> Option<f32> {
            self.0.set(from);
            None
        }
        fn ray_body(&self, _: Vec3, _: Vec3, _: f32) -> Option<f32> {
            None
        }
    }

    let mut rig = CameraRig::default();
    rig.set_orbit_degrees(15., 20., 8.);
    rig.sync_cvars(&|key| (key == "cameraSmoothStyle").then(|| "2".into()));
    let yaw = rig.facing_yaw();
    let feet = Vec3::new(73., 21., -48.);
    let probe = BoomProbe::default();
    rig.set_follow_input(CameraFollowInput {
        facing: 1.5,
        command: follow_cmd::FORWARD,
        enabled: true,
        ..Default::default()
    });
    let pose = rig.update_remote_subject(
        CameraSubject {
            feet,
            pivot_height: Some(2.5),
            movement: Default::default(),
            nearclip: 0.1,
            surface_y: None,
        },
        0.5,
        &probe,
    );
    assert_eq!(probe.0.get(), feet + Vec3::Y * 2.5);
    assert_eq!(pose.pivot, probe.0.get());
    assert_eq!(rig.facing_yaw(), yaw);
    assert_eq!(rig.self_fade_alpha, 1.);
}

#[test]
fn independent_source_camera_channels_and_seat_match_810_updates() {
    let data: serde_json::Value = serde_json::from_str(include_str!("reference.json")).unwrap();
    let mut count = 0;
    for case in data["cases"].as_array().unwrap() {
        let mut rig = CameraRig::default();
        rig.options.bobbing = case["bob"].as_bool().unwrap();
        rig.options.terrain_tilt = case["tilt"].as_bool().unwrap();
        for (index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
            let f = |k: &str| frame[k].as_f64().unwrap() as f32;
            let opt = |k: &str| frame[k].as_f64().map(|v| v as f32);
            rig.apply_input(CameraInput {
                drag_pixels: serde_json::from_value(frame["drag"].clone()).unwrap(),
                zoom_steps: f("zoom"),
                reset: false,
            });
            let pose = rig.update_subject(
                CameraSubject {
                    feet: Vec3::from_array(serde_json::from_value(frame["feet"].clone()).unwrap()),
                    pivot_height: Some(f("height")),
                    nearclip: f("near"),
                    surface_y: opt("water"),
                    movement: SubjectState {
                        move_flags: frame["flags"].as_u64().unwrap() as u32,
                        command: frame["command"].as_u64().unwrap() as u32,
                        speed: f("speed"),
                        ..Default::default()
                    },
                },
                f("dt"),
                &FractionCollision(opt("clip")),
            );
            let actual = [
                pose.eye.x,
                pose.eye.y,
                pose.eye.z,
                pose.rotation.x,
                pose.rotation.y,
                pose.rotation.z,
                pose.rotation.w,
                rig.collision_distance,
                rig.self_fade_alpha,
                rig.pivot.channel.probe().0,
                rig.smart_pivot.bias(),
                rig.distance,
            ];
            for (component, (got, bits)) in actual
                .into_iter()
                .zip(frame["expected_bits"].as_array().unwrap())
                .enumerate()
            {
                let expected = f32::from_bits(bits.as_u64().unwrap() as u32);
                assert!(
                    (got - expected).abs() <= 2e-6,
                    "{} frame {index} component {component}: {got:?} != {expected:?}",
                    case["name"]
                );
            }
            count += 1;
        }
    }
    assert_eq!(count, 810);
}

/// The pinned631 camera_saved reload contract: restore the saved target arm,
/// remove the old orbit offset, and build fresh height/follow channels while
/// retaining the user's actual pitch and source CVar interpretation.
#[test]
fn ui_reload_rebuilds_at_saved_targets_and_the_same_raw_player_aim() {
    let mut rig = CameraRig::default();
    rig.sync_cvars(&|key| {
        match key {
            "cameraYawMoveSpeed" => Some("240"),
            "cameraDistanceMax" => Some("30"),
            "cameraDistanceMaxFactor" => Some("1.5"),
            "cameraSmoothStyle" => Some("2"),
            "cameraYawSmoothSpeed" => Some("220"),
            _ => None,
        }
        .map(str::to_owned)
    });
    rig.yaw = 1.5;
    rig.pitch = 0.25;
    rig.distance = 3.;
    rig.target_distance = 8.;
    rig.collision_distance = 2.;
    rig.pivot.advance(Some(1.), 0.);
    rig.pivot.advance(Some(3.), 0.05);
    // Real look mode's sticky latch must die with the camera, rather than
    // surviving a generic reset_source_follow's flight cancellation.
    rig.apply_source_look_edge(true);
    let travel = rig.click_travel([2., 3.]);
    rig.rebuild_ui_camera(0.5);
    assert_eq!((rig.yaw, rig.pitch), (0.5, 0.25));
    assert_eq!(
        (rig.distance, rig.target_distance, rig.collision_distance),
        (8., 8., 8.)
    );
    assert_eq!(rig.click_travel([2., 3.]), travel);
    assert_eq!(rig.zoom_limit, 45.);
    // New pivot height snaps to the actual subject on its first seat; the old
    // camera's in-flight 1->3 interpolation must not move the new world frame.
    let subject = CameraSubject {
        feet: Vec3::ZERO,
        pivot_height: Some(2.5),
        movement: SubjectState::default(),
        nearclip: 0.1,
        surface_y: None,
    };
    rig.set_follow_input(CameraFollowInput {
        facing: 0.5,
        enabled: true,
        ..Default::default()
    });
    assert_eq!(
        rig.update_subject(subject, 0., &EmptyCollision).pivot.y,
        2.5
    );
    // A new movement edge can arm source yaw return after reload. The old
    // sticky latch would prevent this, and a settings reset would use 180deg/s.
    rig.yaw = 1.5;
    rig.set_follow_input(CameraFollowInput {
        facing: 0.5,
        command: follow_command::FORWARD,
        enabled: true,
        ..Default::default()
    });
    rig.update_subject(subject, 0.2, &EmptyCollision);
    assert!(rig.yaw < 1.5);
    assert_eq!(rig.source_follow.stats()["yaw_speed_degrees"], 220.);
}
