use super::*;

type Bounds = ([f32; 2], [f32; 2]);

fn mixed_bounds() -> Vec<Bounds> {
    let mut bounds = Vec::new();
    for y in 0..32 {
        for x in 0..32 {
            let (x, y) = (x as f32, y as f32);
            bounds.push(([x, y], [x + 0.25, y + 0.25]));
        }
    }
    // Medium faces overflow the fine cells into the coarse grid; these full
    // slabs also overflow the coarse grid into the always-tested residue.
    for i in 0..32 {
        let at = (i % 16) as f32;
        bounds.push(([at, at], [at + 8., at + 8.]));
    }
    bounds.extend([([0., 0.], [32., 32.]); 4]);
    bounds
}

#[test]
fn optional_bounds_all_proven_preserve_existing_grid_and_serialized_value() {
    let bounds = mixed_bounds();
    let original = ColumnGrid::build(bounds.len(), |i| bounds[i]).unwrap();
    let optional =
        ColumnGrid::build_with_optional_bounds(bounds.len(), |i| Some(bounds[i])).unwrap();
    assert!(original.coarse.is_some());
    assert!(!original.spanning.is_empty());
    assert_eq!(original, optional);
    let original_bytes = serde_json::to_vec(&original).unwrap();
    assert_eq!(original_bytes, serde_json::to_vec(&optional).unwrap());
    let roundtrip: ColumnGrid = serde_json::from_slice(&original_bytes).unwrap();
    assert_eq!(original, roundtrip);
}

#[test]
fn optional_bounds_merge_unbounded_faces_with_existing_residue_in_source_order() {
    let bounds = mixed_bounds();
    let unbounded = |i: usize| i % 29 == 0;
    let grid = ColumnGrid::build_with_optional_bounds(bounds.len(), |i| {
        (!unbounded(i)).then_some(bounds[i])
    })
    .unwrap();
    assert!(grid.coarse.is_some());
    assert!(grid.spanning.iter().any(|&i| !unbounded(i as usize)));
    for (x, y) in [
        (-100., -100.),
        (-0.0001, 0.),
        (0., 0.),
        (0.25, 0.25),
        (7.5, 7.5),
        (16., 16.),
        (31.25, 31.25),
        (32., 32.),
        (100., 100.),
    ] {
        let candidates: Vec<_> = grid.candidates(x, y).collect();
        assert!(candidates.windows(2).all(|pair| pair[0] < pair[1]));
        for (i, &(low, high)) in bounds.iter().enumerate() {
            let contains = x >= low[0] && x <= high[0] && y >= low[1] && y <= high[1];
            if unbounded(i) || contains {
                assert!(
                    candidates.binary_search(&i).is_ok(),
                    "omitted face {i} at ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn optional_bounds_keep_linear_fallback_when_no_useful_grid_can_be_built() {
    for count in [0, MIN_TRIS - 1] {
        assert!(ColumnGrid::build_with_optional_bounds(count, |_| {
            panic!("small face sets must retain the original linear threshold")
        })
        .is_none());
    }
    assert!(ColumnGrid::build_with_optional_bounds(MIN_TRIS, |_| None).is_none());
    assert!(
        ColumnGrid::build_with_optional_bounds(MIN_TRIS, |_| Some(([0.; 2], [0.; 2]))).is_none()
    );
}
