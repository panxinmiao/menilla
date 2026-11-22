//! Independently executed pinned function outputs, generated without this crate.
use super::*;
use serde_json::Value;
fn vec3(v: &Value) -> Vec3 {
    Vec3::new(
        v[0].as_f64().unwrap() as f32,
        v[1].as_f64().unwrap() as f32,
        v[2].as_f64().unwrap() as f32,
    )
}
fn float(v: &Value, key: &str) -> f32 {
    v[key].as_f64().unwrap() as f32
}
fn bits(v: &Value) -> Vec<u32> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_u64().unwrap() as u32)
        .collect()
}
fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/blob_shadow/reference.json"
    ))
    .unwrap()
}
#[test]
fn clipped_faces_and_uv_ramp_match_executed_pinned_source() {
    for c in fixture()["clip_cases"].as_array().unwrap() {
        let f = &c["frame"];
        let f = DecalFrame {
            center: vec3(&f["center"]),
            sin: float(f, "sin"),
            cos: float(f, "cos"),
            min_x: float(f, "min_x"),
            max_x: float(f, "max_x"),
            min_z: float(f, "min_z"),
            max_z: float(f, "max_z"),
            min_y: float(f, "min_y"),
            max_y: float(f, "max_y"),
        };
        let (p, n) = decal::clip_to_frame(std::array::from_fn(|i| vec3(&c["triangle"][i])), &f);
        let mut actual = Vec::new();
        for p in &p[..n] {
            actual.extend(p.to_array().map(f32::to_bits));
            let (x, z) = f.in_frame(*p);
            actual.extend(f.rect_uv(x, z).map(f32::to_bits));
            actual.push(shadow_ramp((p.y - f.center.y - f.min_y) / (f.max_y - f.min_y)).to_bits());
        }
        assert_eq!(actual, bits(&c["expected_bits"]), "{}", c["name"]);
    }
}
#[test]
fn clamped_rotated_frames_ramps_and_cache_match_executed_source() {
    let data = fixture();
    for c in data["frame_cases"].as_array().unwrap() {
        let s = float(c, "scale").max(0.);
        let clamp = |v: &Value| vec3(v).clamp(Vec3::splat(-5.), Vec3::splat(5.)) * s;
        let f = projection_frame(
            vec3(&c["feet"]),
            Quat::from_rotation_y(float(c, "yaw")),
            clamp(&c["min"]),
            clamp(&c["max"]),
        );
        assert_eq!(
            [f.min_x, f.max_x, f.min_z, f.max_z, f.min_y, f.max_y]
                .map(f32::to_bits)
                .to_vec(),
            bits(&c["expected_bits"])
        );
    }
    for c in data["ramp_cases"].as_array().unwrap() {
        assert_eq!(
            shadow_ramp(float(c, "u")).to_bits(),
            c["expected_bits"].as_u64().unwrap() as u32
        );
    }
    for c in data["cache_cases"].as_array().unwrap() {
        let a = ShadowKey::default();
        let mut b = ShadowKey::default();
        let v = float(c, "value");
        match c["field"].as_str().unwrap() {
            "x" => b.feet.x = v,
            "alpha" => b.alpha = v,
            "minx" => b.box_min.x = v,
            // The pinned source keys receiver changes by count; the host uses a revision.
            "surfaces" => b.receiver_revision = v as u64,
            "yaw" => b.rotation = Quat::from_rotation_y(v),
            _ => panic!(),
        };
        assert_eq!(
            key_changed(&a, &b),
            c["expected"].as_bool().unwrap(),
            "{}",
            c["name"]
        );
    }
}
