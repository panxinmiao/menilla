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
