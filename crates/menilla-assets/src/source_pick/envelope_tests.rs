use super::PickEnvelope;
use crate::source_pick::{ray_posed_mesh, ray_submesh, PickMesh};
use glam::{Affine3A, Mat4, Vec3, Vec4};

fn triangle() -> PickMesh {
    PickMesh {
        positions: vec![[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]],
        normals: vec![[1., 0., 0.]; 3],
        joints: vec![[0; 4]; 3],
        weights: vec![[1., 0., 0., 0.]; 3],
        indices: vec![0, 1, 2],
    }
}

#[test]
fn current_affine_pose_hits_far_outside_bind_space_without_normalizing_weights() {
    let mut mesh = triangle();
    mesh.weights.fill([2., 0., 0., 0.]);
    let pose = Mat4::from_cols(
        Vec4::new(2., 0., 0., 0.),
        Vec4::new(0.5, 1., 0., 0.),
        Vec4::Z,
        Vec4::new(10., -3., 5., 1.),
    );
    let bounds = PickEnvelope::new((&mesh).into());
    let origin = Vec3::new(20., -6., 0.);
    assert_eq!(
        ray_posed_mesh(&mesh, &[pose], origin, Vec3::Z, false),
        Some(10.)
    );
    assert!(bounds.admits_posed(&[pose], origin, Vec3::Z, false));
    let miss = Vec3::new(-1000., -6., 0.);
    assert_eq!(ray_posed_mesh(&mesh, &[pose], miss, Vec3::Z, false), None);
    assert!(!bounds.admits_posed(&[pose], miss, Vec3::Z, false));
}

#[test]
fn reflected_sheared_bone_intervals_keep_raw_and_normal_inflated_hits() {
    let mut mesh = triangle();
    mesh.joints.fill([0, 1, 0, 0]);
    mesh.weights.fill([0.25, 0.75, 0., 0.]);
    let palette = [
        Mat4::from_cols(
            Vec4::new(-2., 0., 0., 0.),
            Vec4::new(-0.5, 2., 0., 0.),
            Vec4::Z,
            Vec4::new(-12., -4., 5., 1.),
        ),
        Mat4::from_cols(
            Vec4::new(-1., 0., 0., 0.),
            Vec4::new(0.5, 3., 0., 0.),
            Vec4::Z,
            Vec4::new(-10., -2., 7., 1.),
        ),
    ];
    let bounds = PickEnvelope::new((&mesh).into());
    let raw = Vec3::new(-10.5, -2.5, 0.);
    let halo = Vec3::new(-11.75, -2.5, 0.);
    assert!((ray_posed_mesh(&mesh, &palette, raw, Vec3::Z, false).unwrap() - 6.5).abs() < 1e-5);
    assert!(bounds.admits_posed(&palette, raw, Vec3::Z, false));
    assert_eq!(ray_posed_mesh(&mesh, &palette, halo, Vec3::Z, false), None);
    assert!((ray_posed_mesh(&mesh, &palette, halo, Vec3::Z, true).unwrap() - 6.5).abs() < 1e-5);
    assert!(bounds.admits_posed(&palette, halo, Vec3::Z, true));
    let miss = Vec3::new(-100., -2.5, 0.);
    assert!(!bounds.admits_posed(&palette, miss, Vec3::Z, false));
    assert!(!bounds.admits_posed(&palette, miss, Vec3::Z, true));
}

#[test]
fn unequal_weight_sums_scale_negative_coordinates_and_zero_sums_keep_origin() {
    let mut mesh = triangle();
    mesh.weights = vec![[0.5, 0., 0., 0.], [2., 0., 0., 0.], [1., 0., 0., 0.]];
    let pose = Mat4::from_translation(Vec3::new(-20., 0., 5.));
    let origin = Vec3::new(-68.5 / 3., -0.5, 0.);
    let hit = ray_posed_mesh(&mesh, &[pose], origin, Vec3::Z, false).unwrap();
    assert!((hit - 17.5 / 3.).abs() < 1e-4);
    assert!(PickEnvelope::new((&mesh).into()).admits_posed(&[pose], origin, Vec3::Z, false));

    mesh.positions = vec![[999.; 3], [1., 0., 2.], [0., 1., 2.]];
    mesh.weights = vec![[0.; 4], [1., 0., 0., 0.], [1., 0., 0., 0.]];
    let origin = Vec3::new(0.25, 0.25, -1.);
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], origin, Vec3::Z, false),
        Some(2.)
    );
    assert!(PickEnvelope::new((&mesh).into()).admits_posed(
        &[Mat4::IDENTITY],
        origin,
        Vec3::Z,
        false
    ));
}

#[test]
fn rigid_and_skin_halos_use_distinct_bounds_but_a_box_is_never_a_surface() {
    let mesh = triangle();
    let bounds = PickEnvelope::new((&mesh).into());
    let origin = Vec3::new(1.25, 0., -1.);
    assert!(!bounds.admits_posed(&[Mat4::IDENTITY], origin, Vec3::Z, false));
    assert!(bounds.admits_posed(&[Mat4::IDENTITY], origin, Vec3::Z, true));
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], origin, Vec3::Z, true),
        Some(1.)
    );
    let world = Affine3A::from_translation(Vec3::new(4., 2., 3.));
    let origin = world.transform_point3(origin);
    assert!(!bounds.admits_rigid(world, origin, Vec3::Z, false));
    assert!(bounds.admits_rigid(world, origin, Vec3::Z, true));
    assert_eq!(ray_submesh(&mesh, world, origin, Vec3::Z, true), Some(1.));
    let gap = Vec3::new(0.9, 0.9, -1.);
    assert!(bounds.admits_posed(&[Mat4::IDENTITY], gap, Vec3::Z, false));
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], gap, Vec3::Z, false),
        None
    );
}

#[test]
fn separate_large_position_normal_products_and_matrix_cancellation_cannot_hide_hits() {
    let h = 100_000_000.;
    let mut halo = triangle();
    halo.positions = vec![[h, h, 0.], [h + 8., h, 0.], [h, h + 8., 0.]];
    halo.normals.fill([-h, -h, 2.]);
    let origin = Vec3::new(2., 2., -1.);
    assert_eq!(
        ray_posed_mesh(&halo, &[Mat4::IDENTITY], origin, Vec3::Z, true),
        Some(3.)
    );
    assert!(PickEnvelope::new((&halo).into()).admits_posed(
        &[Mat4::IDENTITY],
        origin,
        Vec3::Z,
        true
    ));

    // Each bone owns just one source point, so a raw AABB cannot hide the
    // cancellation behind unrelated corners. Mixing matrices before the dot
    // is not distributive in f32. Keep every actual triangle hit across SIMD
    // evaluation orders, without assuming a particular rounding residual.
    let a = 16_777_216.;
    let mut mesh = triangle();
    mesh.positions = vec![[3., 1., 0.], [6., 2., 0.], [3., 1., 1.]];
    mesh.joints = vec![[0, 1, 0, 0], [2, 3, 0, 0], [4, 5, 0, 0]];
    mesh.weights.fill([0.1, 0.9, 0., 0.]);
    let mut palette = Vec::new();
    for x in [0., 128., 0.] {
        for scale in [1., 3.] {
            palette.push(Mat4::from_cols(
                Vec4::new(scale * a, 0., 0., 0.),
                Vec4::new(-3. * scale * a, 1., 0., 0.),
                Vec4::Z,
                Vec4::new(x, 0., 2., 1.),
            ));
        }
    }
    let bounds = PickEnvelope::new((&mesh).into());
    let mut hits = 0;
    for step in -512..=1024 {
        let origin = Vec3::new(step as f32 * 0.25, 0., 2.25);
        if ray_posed_mesh(&mesh, &palette, origin, Vec3::Y, false).is_some() {
            hits += 1;
            assert!(bounds.admits_posed(&palette, origin, Vec3::Y, false));
        }
    }
    assert!(
        hits > 0,
        "the independent triangle cast must exercise the fixture"
    );
}

#[test]
fn incomplete_or_nonfinite_proofs_fall_through_to_the_original_cast() {
    let mut mesh = triangle();
    let distant = Vec3::new(1000., 1000., -1.);
    let bounds = PickEnvelope::new((&mesh).into());
    assert!(bounds.admits_posed(&[], distant, Vec3::Z, false));
    assert!(bounds.admits_posed(
        &[Mat4::from_cols_array(&[f32::NAN; 16])],
        distant,
        Vec3::Z,
        false
    ));
    let huge = Mat4::from_scale(Vec3::splat(f32::MAX));
    assert!(bounds.admits_posed(&[huge], distant, Vec3::Z, false));
    mesh.positions.push([f32::NAN; 3]);
    mesh.joints.push([0; 4]);
    mesh.weights.push([1., 0., 0., 0.]);
    let bounds = PickEnvelope::new((&mesh).into());
    assert!(bounds.admits_posed(&[Mat4::IDENTITY], distant, Vec3::Z, false));
    assert!(bounds.admits_rigid(Affine3A::IDENTITY, distant, Vec3::Z, false));
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], Vec3::NEG_Z, Vec3::Z, false),
        Some(1.)
    );
    let mut negative = triangle();
    negative.weights[0][1] = -1.;
    assert!(PickEnvelope::new((&negative).into()).admits_posed(
        &[Mat4::IDENTITY],
        distant,
        Vec3::Z,
        false
    ));
}
