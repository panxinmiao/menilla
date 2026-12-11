use super::*;

#[test]
fn static_opaque_only_matches_source_occludes_pick() {
    use benilla_formats::ModelBlend;
    assert!(occludes_pick(true, ModelBlend::Opaque));
    assert!(!occludes_pick(false, ModelBlend::Opaque));
    assert!(!occludes_pick(true, ModelBlend::AlphaTest));
    assert!(!occludes_pick(true, ModelBlend::Blend));
}

#[test]
fn sphere_gate_keeps_tangent_hits_and_bypasses_absent_bounds() {
    let origin = Vec3::ZERO;
    let direction = Vec3::Z;
    assert!(sphere_admits(origin, direction, Vec3::new(1., 0., 4.), 1.));
    assert!(!sphere_admits(
        origin,
        direction,
        Vec3::new(0., 0., -4.),
        1.
    ));
    assert!(!sphere_admits(origin, direction, Vec3::new(2., 0., 4.), 1.));
    assert!(sphere_admits(origin, direction, Vec3::new(2., 0., 4.), 0.));
}
