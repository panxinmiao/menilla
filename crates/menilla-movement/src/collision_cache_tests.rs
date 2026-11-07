use super::*;

fn hit(world: &BodyWorld, from: Vec3, movement: Vec3) -> Option<(u64, u32, [u32; 3])> {
    world
        .cast_mover(&Capsule::player(), from, movement, 0.01)
        .map(|h| {
            (
                h.entity,
                h.distance.to_bits(),
                h.normal1.to_array().map(f32::to_bits),
            )
        })
}

#[test]
fn appended_go_matches_full_world_queries_without_rebuilding_resident_meshes() {
    let resident = BodyGeometry::flat_floor(100.);
    let base = Arc::new(BodyWorld::new(&resident).unwrap());
    let dynamic = BodyMesh {
        source_id: 1,
        audience: BodyAudience::M2,
        shape: BodyShape::ConvexHull(vec![
            [-2., 0., 4.],
            [2., 0., 4.],
            [-2., 5., 4.],
            [2., 5., 4.],
            [-2., 0., 5.],
            [2., 0., 5.],
            [-2., 5., 5.],
            [2., 5., 5.],
        ]),
    };
    for shift in [0., 10.] {
        let mut go = dynamic.clone();
        let BodyShape::ConvexHull(points) = &mut go.shape else {
            unreachable!()
        };
        for point in points {
            point[0] += shift;
        }
        let split = BodyWorld::with_appended(&base, &[go.clone()]).unwrap();
        let mut complete = resident.clone();
        complete.meshes.push(go);
        let complete = BodyWorld::new(&complete).unwrap();
        assert_eq!(split.fingerprint(), complete.fingerprint());
        assert!(Arc::ptr_eq(
            &base.bodies[0]._prepared,
            &split.bodies[0]._prepared
        ));
        for from in [
            Vec3::new(0., 2., 0.),
            Vec3::new(10., 2., 0.),
            Vec3::new(0., 10., 0.),
        ] {
            for movement in [
                Vec3::Z * 10.,
                Vec3::NEG_Z * 10.,
                Vec3::NEG_Y * 15.,
                Vec3::ZERO,
            ] {
                assert_eq!(hit(&split, from, movement), hit(&complete, from, movement));
            }
        }
    }
    let split = BodyWorld::with_appended(&base, &[dynamic]).unwrap();
    let from = Vec3::new(0., 2., 0.);
    assert!(hit(&split, from, Vec3::Z * 10.).is_some());
    let removed = BodyWorld::with_appended(&base, &[]).unwrap();
    assert!(Arc::ptr_eq(&base, &removed));
    assert!(
        hit(&removed, from, Vec3::Z * 10.).is_none(),
        "removed GO must not leave a stale hull"
    );
}
