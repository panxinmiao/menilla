use super::*;

type Triangle = [[f32; 3]; 3];

fn room(floors: Vec<Triangle>, flags: u32, indexed: bool) -> Room {
    let floor_bounds = FloorBounds::new(&floors);
    let floor_columns = indexed.then(|| floor_columns(&floors)).flatten();
    Room {
        source: "world\\wmo\\column-oracle.wmo".into(),
        instance: 1,
        index: 0,
        flags,
        position: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
        min: [0.; 3],
        max: [12.; 3],
        floors,
        floor_bounds,
        floor_columns,
        portals: vec![],
    }
}

fn tiled_floor(height: f32) -> Vec<Triangle> {
    let mut floors = Vec::new();
    for z in 0..12 {
        for x in 0..12 {
            // A real hole must remain exterior even inside the room envelope.
            if (4..6).contains(&x) && (4..6).contains(&z) {
                continue;
            }
            let (x, z) = (x as f32, z as f32);
            let (a, b, c, d) = (
                [x, height, z],
                [x + 1., height, z],
                [x, height, z + 1.],
                [x + 1., height, z + 1.],
            );
            floors.extend([[a, b, c], [b, d, c]]);
        }
    }
    floors
}

fn compare_with_linear(rooms: &[(Vec<Triangle>, u32)], queries: &[(Vec3, f32)]) {
    let mut indexed = Interior {
        rooms: rooms
            .iter()
            .map(|(floors, flags)| room(floors.clone(), *flags, true))
            .collect(),
        ..Default::default()
    };
    // Disabling only the prepared candidate index restores the previous
    // production floor scan, with the same room bounds and original floor().
    let mut linear = Interior {
        rooms: rooms
            .iter()
            .map(|(floors, flags)| room(floors.clone(), *flags, false))
            .collect(),
        ..Default::default()
    };
    for &(feet, ground) in queries {
        for _ in 0..2 {
            assert_eq!(
                indexed.update(feet, ground),
                linear.update(feet, ground),
                "inside at {feet:?}, ground {ground}"
            );
            assert_eq!(indexed.seed, linear.seed, "room at {feet:?}");
        }
    }
}

#[test]
fn floor_columns_match_linear_holes_boundaries_and_ordered_candidates() {
    let floors = tiled_floor(2.);
    let indexed = room(floors.clone(), 0, true);
    assert!(indexed.floor_columns.is_some());
    let mut queries = vec![
        (Vec3::new(4.5, 2., 4.5), 2.),
        (Vec3::new(0., 2., 0.), 2.),
        (Vec3::new(12., 2., 12.), 2.),
        (Vec3::new(-0.0000075, 2., 0.5), 2.),
        (Vec3::new(-0.00002, 2., 0.5), 2.),
        (Vec3::new(6., 2., 4.5), 2.),
    ];
    // Exercise both sides of grid/tile edges and distant exterior columns.
    let mut word = 0x7c40_3d05_u32;
    for i in 0..512 {
        word = word.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let x = (word >> 8) as f32 / 16_777_215. * 16. - 2.;
        word = word.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let z = (word >> 8) as f32 / 16_777_215. * 16. - 2.;
        queries.push((Vec3::new(x, 2., z), if i % 3 == 0 { 3. } else { 2. }));
    }
    for &(feet, ground) in &queries {
        let candidates: Vec<_> = indexed.query_candidates(feet, ground).collect();
        assert!(candidates.windows(2).all(|pair| pair[0] < pair[1]));
        for (i, triangle) in floors.iter().enumerate() {
            if floor(*triangle, feet).is_some() {
                assert!(candidates.binary_search(&i).is_ok(), "omitted face {i}");
            }
        }
    }
    assert!(
        indexed
            .query_candidates(Vec3::new(1.25, 2., 1.25), 2.)
            .count()
            < floors.len()
    );
    compare_with_linear(&[(floors.clone(), 0)], &queries);
    let mut interior = Interior {
        rooms: vec![room(floors, 0, true)].into(),
        ..Default::default()
    };
    assert!(!interior.update(Vec3::new(4.5, 2., 4.5), 2.));
    assert!(interior.update(Vec3::new(1.25, 2., 1.25), 2.));
}

#[test]
fn floor_columns_preserve_padded_edges_stacked_room_ties_and_exterior_flags() {
    let mut floors = tiled_floor(2.);
    floors.push([[0., 2., 0.], [10000., 2., 0.], [0., 2., 10000.]]);
    let rooms = vec![(floors.clone(), 0), (floors.clone(), 8), (Vec::new(), 0)];
    let queries = [
        (Vec3::new(-0.075, 2., 100.), 2.),
        (Vec3::new(10000.15, 2., -0.075), 2.),
        (Vec3::new(-0.3, 2., 100.), 2.),
        (Vec3::new(1.5, 2., 1.5), 2.),
        (Vec3::new(1.5, -1., 1.5), 2.),
        (Vec3::new(1.5, 1003., 1.5), 2.),
        (Vec3::new(1.5, 2., 1.5), 3.),
    ];
    let indexed = room(floors.clone(), 0, true);
    assert!(indexed.floor_columns.is_some());
    for &(feet, ground) in &queries[..2] {
        assert!(floor(*floors.last().unwrap(), feet).is_some());
        assert!(
            indexed
                .query_candidates(feet, ground)
                .any(|i| i == floors.len() - 1)
        );
    }
    compare_with_linear(&rooms, &queries);
    // The later equal-height room wins before its exterior flag rejects the
    // result; filtering flagged rooms before the race would change this.
    let mut interior = Interior {
        rooms: rooms
            .into_iter()
            .map(|(floors, flags)| room(floors, flags, true))
            .collect(),
        ..Default::default()
    };
    assert!(!interior.update(Vec3::new(1.5, 2., 1.5), 2.));
    compare_with_linear(
        &[(tiled_floor(2.), 0), (tiled_floor(3.), 0)],
        &[(Vec3::new(1.5, 3., 1.5), 2.), (Vec3::new(1.5, 0., 1.5), 2.)],
    );
}

#[test]
fn floor_columns_keep_degenerate_faces_indexed_without_changing_hits() {
    let mut floors = tiled_floor(2.);
    // A vertical wall, a collapsed line and a collapsed point can coexist
    // with useful floors; source floor() rejects all three for every query.
    let degenerate = [
        [[1., 0., 1.], [1., 10., 1.], [1., 10., 10.]],
        [[0., 2., 0.], [1., 2., 1.], [2., 2., 2.]],
        [[3., 2., 3.]; 3],
    ];
    floors.extend(degenerate);
    let indexed = room(floors.clone(), 0, true);
    assert!(indexed.floor_columns.is_some());
    let queries = [
        (Vec3::new(1., 2., 1.), 2.),
        (Vec3::new(1., 2., 7.), 2.),
        (Vec3::new(3., 2., 3.), 2.),
        (Vec3::new(4.5, 2., 4.5), 2.),
        (Vec3::new(-1., 2., 0.), 2.),
    ];
    for &(feet, _) in &queries {
        assert!(
            degenerate
                .iter()
                .all(|triangle| floor(*triangle, feet).is_none())
        );
    }
    compare_with_linear(&[(floors, 0)], &queries);
}

#[test]
fn floor_columns_fail_open_for_unsafe_floors_and_nonfinite_queries() {
    let unsafe_floors = [
        [[0., 2., 0.], [1., 2., 1.], [2., 2., 2.00001]],
        [[f32::NAN, 2., 0.], [1., 2., 0.], [0., 2., 1.]],
        [[f32::INFINITY, 2., 0.], [1., 2., 0.], [0., 2., 1.]],
        [
            [f32::MAX, 2., 0.],
            [f32::MAX / 2., 2., f32::MAX / 2.],
            [0., 2., f32::MAX],
        ],
    ];
    let finite_queries = [
        (Vec3::new(1.5, 2., 1.5), 2.),
        (Vec3::new(4.5, 2., 4.5), 2.),
        (Vec3::new(-100., 2., -100.), 2.),
        (Vec3::new(100., 2., 100.), 3.),
    ];
    for unsafe_floor in unsafe_floors {
        let mut floors = tiled_floor(2.);
        floors.push(unsafe_floor);
        let indexed = room(floors.clone(), 0, true);
        assert!(indexed.floor_columns.is_some());
        for &(feet, ground) in &finite_queries {
            assert!(
                indexed
                    .query_candidates(feet, ground)
                    .any(|i| i == floors.len() - 1)
            );
        }
        compare_with_linear(&[(floors, 0)], &finite_queries);
    }
    let mut floors = tiled_floor(2.);
    let first_unsafe = floors.len();
    floors.extend(unsafe_floors);
    let indexed = room(floors.clone(), 0, true);
    assert!(indexed.floor_columns.is_some());
    for &(feet, ground) in &finite_queries {
        let candidates: Vec<_> = indexed.query_candidates(feet, ground).collect();
        assert!(candidates.windows(2).all(|pair| pair[0] < pair[1]));
        for i in first_unsafe..floors.len() {
            assert!(candidates.binary_search(&i).is_ok());
        }
        assert!(candidates.len() < floors.len());
    }
    compare_with_linear(&[(floors.clone(), 0)], &finite_queries);
    // Even all-unproven rooms retain the exact original full-scan fallback.
    assert!(
        room(vec![unsafe_floors[0]; 64], 0, true)
            .floor_columns
            .is_none()
    );
    let queries = [
        (Vec3::new(f32::NAN, 2., 1.5), 2.),
        (Vec3::new(f32::INFINITY, 2., 1.5), 2.),
        (Vec3::new(f32::NEG_INFINITY, 2., 1.5), 2.),
        (Vec3::new(1.5, f32::NAN, 1.5), 2.),
        (Vec3::new(1.5, 2., f32::NAN), 2.),
        (Vec3::new(1.5, 2., 1.5), f32::NAN),
        (Vec3::new(1.5, 2., 1.5), f32::INFINITY),
    ];
    for &(feet, ground) in &queries {
        assert_eq!(indexed.query_candidates(feet, ground).count(), floors.len());
    }
    compare_with_linear(&[(floors, 0)], &queries);
}

#[test]
fn prepared_interiors_share_geometry_without_sharing_containment_state() {
    let prepared = PreparedInterior {
        origin: [-8900., -120., 80.],
        rooms: vec![room(tiled_floor(2.), 0, true)].into(),
    };
    // The producer may release its owner on another thread while each UI keeps
    // its own floor race and portal-window state over the same immutable rooms.
    let (mut first, mut second) =
        std::thread::spawn(move || (prepared.instantiate(), prepared.instantiate()))
            .join()
            .unwrap();
    assert!(Arc::ptr_eq(&first.rooms, &second.rooms));
    assert!(first.update(Vec3::new(1.25, 2., 1.25), 2.));
    assert!(!second.update(Vec3::new(4.5, 2., 4.5), 2.));
    assert!(first.inside());
    assert!(!second.inside());
    drop(first);
    assert!(second.update(Vec3::new(1.25, 2., 1.25), 2.));
    assert!(!second.update(Vec3::new(1.25, 2., 1.25), 3.));
}
