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
        shape: BodyShape::ConvexHull(
            vec![
                [-2., 0., 4.],
                [2., 0., 4.],
                [-2., 5., 4.],
                [2., 5., 4.],
                [-2., 0., 5.],
                [2., 0., 5.],
                [-2., 5., 5.],
                [2., 5., 5.],
            ]
            .into(),
        ),
    };
    for shift in [0., 10.] {
        let mut go = dynamic.clone();
        let BodyShape::ConvexHull(points) = &mut go.shape else {
            unreachable!()
        };
        for point in Arc::make_mut(points) {
            point[0] += shift;
        }
        let split = BodyWorld::with_appended(&base, &[go.clone()]).unwrap();
        let mut complete = resident.clone();
        complete.meshes.push(go);
        let complete = BodyWorld::new(&complete).unwrap();
        assert_eq!(split.fingerprint(), complete.fingerprint());
        assert!(Arc::ptr_eq(
            &base.layers[0].bodies[0]._prepared,
            &split.layers[0].bodies[0]._prepared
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

#[test]
fn complete_geometry_snapshots_keep_array_serde_and_independent_edited_queries() {
    let mut original = BodyGeometry::flat_floor(100.);
    original.meshes.push(BodyMesh {
        source_id: 1,
        audience: BodyAudience::M2,
        shape: BodyShape::ConvexHull(
            vec![
                [20., 0., 4.],
                [22., 0., 4.],
                [20., 5., 4.],
                [22., 5., 4.],
                [20., 0., 5.],
                [22., 0., 5.],
                [20., 5., 5.],
                [22., 5., 5.],
            ]
            .into(),
        ),
    });
    let snapshot = serde_json::to_value(&original).unwrap();
    assert_eq!(
        snapshot["meshes"][0]["shape"]["Triangles"][0][0],
        serde_json::json!([-100., 0., -100.])
    );
    assert_eq!(
        snapshot["meshes"][1]["shape"]["ConvexHull"][0],
        serde_json::json!([20., 0., 4.])
    );
    let restored: BodyGeometry = serde_json::from_value(snapshot.clone()).unwrap();
    assert_eq!(original, restored);

    let mut edited = original.clone();
    let BodyShape::Triangles(faces) = &mut edited.meshes[0].shape else {
        unreachable!()
    };
    for point in Arc::make_mut(faces).iter_mut().flatten() {
        point[1] += 3.;
    }
    let BodyShape::ConvexHull(points) = &mut edited.meshes[1].shape else {
        unreachable!()
    };
    for point in Arc::make_mut(points) {
        point[0] += 10.;
    }
    assert_eq!(serde_json::to_value(&original).unwrap(), snapshot);
    assert_ne!(original, edited);
    let original_world = BodyWorld::new(&original).unwrap();
    let edited_world = BodyWorld::new(&edited).unwrap();
    let from = Vec3::new(21., 4., 0.);
    assert!(hit(&original_world, from, Vec3::Z * 10.).is_some());
    assert!(hit(&edited_world, from, Vec3::Z * 10.).is_none());
    assert_ne!(
        hit(&original_world, Vec3::new(0., 10., 0.), Vec3::NEG_Y * 15.),
        hit(&edited_world, Vec3::new(0., 10., 0.), Vec3::NEG_Y * 15.),
    );
}

#[test]
fn owner_pins_rebind_ids_but_changed_payloads_and_empty_faces_keep_full_query_semantics() {
    let resident = BodyGeometry::flat_floor(100.);
    let base = Arc::new(BodyWorld::new(&resident).unwrap());
    let mut source = BodyMesh {
        source_id: 1,
        audience: BodyAudience::M2,
        shape: BodyShape::Triangles(
            vec![
                [[-5., -5., 5.], [5., -5., 5.], [5., 5., 5.]],
                [[-5., -5., 5.], [5., 5., 5.], [-5., 5., 5.]],
            ]
            .into(),
        ),
    };
    let first = PreparedBodyShape::for_mesh(&source, None).unwrap();
    let old =
        BodyWorld::with_prepared_appended(&base, &[source.clone()], &[first.clone()]).unwrap();
    source.source_id = 7;
    let rebound = PreparedBodyShape::for_mesh(&source, Some(&first)).unwrap();
    assert!(Arc::ptr_eq(
        first.prepared.as_ref().unwrap(),
        rebound.prepared.as_ref().unwrap()
    ));
    let current =
        BodyWorld::with_prepared_appended(&base, &[source.clone()], &[rebound.clone()]).unwrap();
    let mut complete = resident.clone();
    complete.meshes.push(source.clone());
    let full = BodyWorld::new(&complete).unwrap();
    let from = Vec3::new(0., 2., 10.);
    assert_eq!(
        hit(&current, from, Vec3::NEG_Z * 20.),
        hit(&full, from, Vec3::NEG_Z * 20.)
    );
    assert_eq!(hit(&current, from, Vec3::NEG_Z * 20.).unwrap().0, 7);
    assert_eq!(hit(&old, from, Vec3::NEG_Z * 20.).unwrap().0, 1);

    let BodyShape::Triangles(faces) = &mut source.shape else {
        unreachable!()
    };
    for point in Arc::make_mut(faces).iter_mut().flatten() {
        point[0] += 30.;
    }
    let changed = PreparedBodyShape::for_mesh(&source, Some(&rebound)).unwrap();
    let moved = BodyWorld::with_prepared_appended(&base, &[source.clone()], &[changed]).unwrap();
    assert!(BodyWorld::with_prepared_appended(&base, &[source], &[rebound]).is_err());
    assert!(hit(&moved, from, Vec3::NEG_Z * 20.).is_none());
    assert!(hit(&old, from, Vec3::NEG_Z * 20.).is_some());

    let empty = BodyMesh {
        source_id: 8,
        audience: BodyAudience::M2,
        shape: BodyShape::Triangles(Vec::new().into()),
    };
    let pin = PreparedBodyShape::for_mesh(&empty, None).unwrap();
    let appended = BodyWorld::with_prepared_appended(&base, &[empty.clone()], &[pin]).unwrap();
    let mut complete = resident;
    complete.meshes.push(empty);
    let full = BodyWorld::new(&complete).unwrap();
    assert_eq!(appended.fingerprint(), full.fingerprint());
    assert_eq!(
        hit(&appended, from, Vec3::NEG_Y * 20.),
        hit(&full, from, Vec3::NEG_Y * 20.)
    );
}


#[cfg(not(target_arch = "wasm32"))]
#[test]
fn parallel_overlay_keeps_source_order_and_reuses_duplicate_meshes() {
    let (first, count) = (0x1f00_0000, 20);
    let mut meshes: Vec<_> = (0..count)
        .rev()
        .map(|index| {
            let x = index as f32 * 4.;
            BodyMesh {
                source_id: first + index,
                audience: BodyAudience::WmoWalk,
                shape: BodyShape::Triangles(
                    vec![[[x - 1., 3., -1.], [x - 1., 3., 1.], [x + 1., 3., -1.]]].into(),
                ),
            }
        })
        .collect();
    meshes.push(meshes[0].clone());

    // Cold unique identities cross the threshold independently of the opt-in env.
    let input = || meshes.iter().map(|mesh| (mesh, None));
    let pins = PreparedBodyShape::for_meshes_parallel(input()).unwrap();
    assert_eq!(
        pins.iter().map(|pin| pin.source.source_id).collect::<Vec<_>>(),
        meshes.iter().map(|mesh| mesh.source_id).collect::<Vec<_>>()
    );
    assert!(Arc::ptr_eq(
        pins[0].prepared.as_ref().unwrap(),
        pins.last().unwrap().prepared.as_ref().unwrap(),
    ));

    let mut resident = BodyGeometry::flat_floor(100.);
    let base = Arc::new(BodyWorld::new(&resident).unwrap());
    let split = BodyWorld::with_prepared_appended(&base, &meshes, &pins).unwrap();
    resident.meshes.extend(meshes);
    let complete = BodyWorld::new(&resident).unwrap();
    assert_eq!(split.fingerprint(), complete.fingerprint());
    for index in 0..count {
        let from = Vec3::new(index as f32 * 4. - 0.5, 8., -0.5);
        let movement = Vec3::NEG_Y * 10.;
        let actual = hit(&split, from, movement);
        assert_eq!(actual, hit(&complete, from, movement));
        assert_eq!(actual.unwrap().0, first + index);
    }
}

#[test]
fn a_positioned_convex_uses_its_current_pose_and_retains_the_resident_tree() {
    let base = Arc::new(BodyWorld::new(&BodyGeometry::flat_floor(40.)).unwrap());
    let points: Vec<_> = [-1., 1.]
        .into_iter()
        .flat_map(|x| {
            [0., 6.]
                .into_iter()
                .flat_map(move |y| [-1., 1.].into_iter().map(move |z| [x, y, z]))
        })
        .collect();
    let mesh = BodyMesh {
        source_id: 4,
        audience: BodyAudience::M2,
        shape: BodyShape::ConvexHull(points.clone().into()),
    };
    let pin = PreparedBodyShape::for_mesh(&mesh, None).unwrap();
    let rotation = Rot3::from_rotation_y(0.4);
    let make = |translation: Vec3| {
        BodyWorld::with_positioned_appended(
            &base,
            std::slice::from_ref(&mesh),
            std::slice::from_ref(&pin),
            &[Some(BodyPose {
                translation: translation.to_array(),
                rotation: rotation.to_array(),
            })],
        )
        .unwrap()
    };
    let first = make(Vec3::Z * 6.);
    let moved = make(Vec3::X * 50. + Vec3::Z * 6.);
    assert!(Arc::ptr_eq(&base.layers[0], &moved.layers[1]));
    assert!(Arc::ptr_eq(
        &first.layers[0].bodies[0]._prepared,
        &moved.layers[0].bodies[0]._prepared,
    ));
    let from = Vec3::Y * 2.;
    let movement = Vec3::Z * 10.;
    let cast = |world: &BodyWorld| world.cast_mover(&Capsule::player(), from, movement, 0.01);
    assert!(first.layers[0].bvh.get().is_none());
    let first_hit = cast(&first).unwrap();
    assert!(first.layers[0].bvh.get().is_some());
    assert!(cast(&moved).is_none());
    assert!(moved.layers[0].bvh.get().is_none(), "the remote deck needed no broad-phase tree");
    let moved_hit = moved.cast_mover(&Capsule::player(), from + Vec3::X * 50., movement, 0.01)
        .expect("the same published deck is queryable at its new position");
    assert_eq!(moved_hit.entity, first_hit.entity);
    let baked = BodyMesh {
        shape: BodyShape::ConvexHull(
            points
                .into_iter()
                .map(|p| (rotation * Vec3::from_array(p) + Vec3::Z * 6.).to_array())
                .collect::<Vec<_>>()
                .into(),
        ),
        ..mesh
    };
    let expected = cast(&BodyWorld::with_appended(&base, &[baked]).unwrap()).unwrap();
    assert_eq!(first_hit.entity, expected.entity);
    assert!((first_hit.distance - expected.distance).abs() < 0.001);
    assert!(first_hit.normal1.abs_diff_eq(expected.normal1, 0.001));
    // Equivalent features can return different witnesses along a flat face.
    // Both witnesses must still be on the same blocking plane.
    assert!((first_hit.point1 - expected.point1).dot(expected.normal1).abs() < 0.001);
    assert!((0. ..=6.).contains(&first_hit.point1.y));
}

#[test]
fn a_deck_wins_an_exact_support_tie_with_the_dock() {
    let geometry = BodyGeometry::flat_floor(40.);
    let base = Arc::new(BodyWorld::new(&geometry).unwrap());
    let deck = BodyMesh {
        source_id: 7,
        audience: BodyAudience::M2,
        shape: geometry.meshes[0].shape.clone(),
    };
    let pins = [PreparedBodyShape::for_mesh(&deck, None).unwrap()];
    let world = BodyWorld::with_positioned_appended(
        &base,
        &[deck],
        &pins,
        &[Some(BodyPose {
            translation: Vec3::ZERO.to_array(),
            rotation: Rot3::IDENTITY.to_array(),
        })],
    )
    .unwrap();
    let contact = hit(&world, Vec3::new(2., 4., 3.), Vec3::NEG_Y * 8.).unwrap();
    assert_eq!(contact.0, 7);
}
