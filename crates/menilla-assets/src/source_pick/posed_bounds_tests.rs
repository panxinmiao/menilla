use super::*;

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
fn posed_vertices_beyond_the_bind_box_still_hit_after_an_affine_move() {
    let mesh = triangle();
    let pose = Mat4::from_cols(
        Vec3::new(2., 0., 0.).extend(0.),
        Vec3::new(0.5, 1., 0.).extend(0.),
        Vec3::Z.extend(0.),
        Vec3::new(10., -3., 5.).extend(1.),
    );
    assert_eq!(
        ray_posed_mesh(&mesh, &[pose], Vec3::new(10., -3., 0.), Vec3::Z, false),
        Some(5.)
    );
    assert_eq!(
        ray_posed_mesh(&mesh, &[pose], Vec3::ZERO, Vec3::Z, false),
        None
    );
}

#[test]
fn a_box_admission_is_not_a_surface_hit_and_flat_edge_hits_stay_two_sided() {
    let mesh = triangle();
    for posed in [false, true] {
        let cast = |origin, dir| {
            if posed {
                ray_posed_mesh(&mesh, &[Mat4::IDENTITY], origin, dir, false)
            } else {
                ray_submesh(&mesh, Affine3A::IDENTITY, origin, dir, false)
            }
        };
        assert_eq!(cast(Vec3::new(0.9, 0.9, -1.), Vec3::Z), None);
        assert_eq!(cast(Vec3::new(0., -1., -1.), Vec3::Z), Some(1.));
        assert_eq!(cast(Vec3::new(0., -1., 1.), Vec3::NEG_Z), Some(1.));
        assert_eq!(cast(Vec3::NEG_Z, Vec3::NEG_Z), None);
    }
}

#[test]
fn the_bounds_include_the_actual_inflated_vertices_in_both_cast_spaces() {
    let mesh = triangle();
    let origin = Vec3::new(1.25, 0., -1.);
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], origin, Vec3::Z, false),
        None
    );
    assert_eq!(
        ray_posed_mesh(&mesh, &[Mat4::IDENTITY], origin, Vec3::Z, true),
        Some(1.)
    );
    let world = Affine3A::from_translation(Vec3::new(4., 2., 3.));
    assert_eq!(
        ray_submesh(&mesh, world, world.transform_point3(origin), Vec3::Z, true),
        Some(1.)
    );
}

#[test]
fn zero_weight_vertices_and_unused_nonfinite_vertices_keep_the_source_cast() {
    let mut mesh = triangle();
    mesh.positions = vec![[999.; 3], [1., 0., 2.], [0., 1., 2.]];
    mesh.weights[0] = [0.; 4];
    let cast = |mesh: &PickMesh| {
        ray_posed_mesh(
            mesh,
            &[Mat4::IDENTITY],
            Vec3::new(0.25, 0.25, -1.),
            Vec3::Z,
            false,
        )
    };
    assert_eq!(cast(&mesh), Some(2.));
    mesh.positions.push([f32::NAN; 3]);
    mesh.joints.push([0; 4]);
    mesh.weights.push([1., 0., 0., 0.]);
    assert_eq!(cast(&mesh), Some(2.));
    let mut mesh = triangle();
    mesh.positions.push([f32::INFINITY; 3]);
    assert_eq!(
        ray_submesh(&mesh, Affine3A::IDENTITY, Vec3::NEG_Z, Vec3::Z, false),
        Some(1.)
    );
}
