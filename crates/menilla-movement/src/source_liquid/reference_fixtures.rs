//! Additional independent analytic fixtures, not claimed as upstream GPU goldens.
//! These compare the adapter to explicit geometry/bit-boundary expectations;
//! the original query tests are preserved separately in tests.rs.

use super::*;

fn flat(kind: LiquidKind, z: f32, source: LiquidSource) -> WaterChunkInfo {
    WaterChunkInfo::new(
        source,
        kind,
        [2, 2],
        vec![[0., 0., z], [10., 0., z], [0., 10., z], [10., 10., z]],
        vec![true],
    )
}

fn room(id: u64, group: u16) -> WmoRoom {
    WmoRoom {
        instance: PlacementId(id),
        group,
    }
}

#[test]
fn affine_grid_matches_independent_bilinear_weights_at_large_world_origin() {
    // World XY is an arbitrary affine 2D basis; vertex height is a twisted
    // bilinear patch. Expectations use four Bernstein weights in f64, not
    // the production nested-lerp code or its inverse-lattice helper.
    let origin = [12_000.0f64, -8_000.0f64];
    let u = [8.0f64, 6.0f64];
    let v = [-3.0f64, 4.0f64];
    let heights = [2.0f64, 6.0, 10.0, 22.0];
    let positions = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)]
        .into_iter()
        .zip(heights)
        .map(|((a, b), z)| {
            [
                (origin[0] + a * u[0] + b * v[0]) as f32,
                (origin[1] + a * u[1] + b * v[1]) as f32,
                z as f32,
            ]
        })
        .collect();
    let grid = WaterChunkInfo::new(
        LiquidSource::AdtChunk,
        LiquidKind::Still,
        [2, 2],
        positions,
        vec![true],
    );
    for a in [0.125f64, 0.25, 0.5, 0.75, 0.875] {
        for b in [0.125f64, 0.25, 0.5, 0.75, 0.875] {
            let x = (origin[0] + a * u[0] + b * v[0]) as f32;
            let y = (origin[1] + a * u[1] + b * v[1]) as f32;
            let want = (1. - a) * (1. - b) * heights[0]
                + a * (1. - b) * heights[1]
                + (1. - a) * b * heights[2]
                + a * b * heights[3];
            let got = grid.surface_z_at(x, y).expect("analytic wet cell");
            assert!(
                (f64::from(got) - want).abs() < 0.00001,
                "({a},{b}): {got} vs {want}"
            );
        }
    }
}

#[test]
fn liquid_margin_uses_strict_f32_boundary_and_no_margin_for_hot_liquids() {
    let water = flat(LiquidKind::Still, 0., LiquidSource::AdtChunk);
    let threshold = 0.01f32;
    let below = f32::from_bits(threshold.to_bits() - 1);
    let above = f32::from_bits(threshold.to_bits() + 1);
    let at = |z| submersion_claim_at([&water].into_iter(), [5., 5., z], LiquidClaim::Outdoors);
    assert_eq!(at(below), Some((Submersion::Water, 0.)));
    assert_eq!(at(threshold), None);
    assert_eq!(at(above), None);
    for kind in [LiquidKind::Magma, LiquidKind::Slime] {
        let hot = flat(kind, 0., LiquidSource::AdtChunk);
        assert_eq!(
            submersion_claim_at([&hot].into_iter(), [5., 5., 0.], LiquidClaim::Outdoors),
            None
        );
        assert!(submersion_claim_at(
            [&hot].into_iter(),
            [5., 5., -f32::MIN_POSITIVE],
            LiquidClaim::Outdoors
        )
        .is_some());
    }
}

#[test]
fn camera_probe_uses_near_rectangle_and_absolute_eye_height() {
    let ocean = flat(LiquidKind::Ocean, 0., LiquidSource::AdtChunk);
    // fov=90°, near=1, aspect=2: lower near edge is exactly 1 yd down
    // when looking level. Eye at +0.5 is dry, but the near rectangle is wet.
    let camera = CameraProbe {
        eye_wow: [5., 5., 0.5],
        rotation: Quat::IDENTITY,
        projection: CameraProjection::Perspective {
            fov_y: std::f32::consts::FRAC_PI_2,
            aspect: 2.,
            near: 1.,
        },
    };
    let wet = detect_submersion([&ocean].into_iter(), camera, LiquidClaim::Outdoors);
    assert_eq!(wet.submersion, Submersion::Ocean);
    assert!((wet.probe_z + 0.5).abs() < 1e-6);
    assert!((wet.depth - 0.5).abs() < 1e-6);
    assert_eq!(wet.eye_z, 0.5);
    let dry = detect_submersion(
        [&ocean].into_iter(),
        CameraProbe {
            projection: CameraProjection::Other,
            ..camera
        },
        LiquidClaim::Outdoors,
    );
    assert_eq!(dry.submersion, Submersion::Dry);
    assert_eq!(dry.depth, 0.);
    assert_eq!(dry.probe_z, 0.5);
    let in_tunnel = detect_submersion(
        [&ocean].into_iter(),
        camera,
        LiquidClaim::Inside {
            room: room(1, 0),
            flooded: None,
        },
    );
    assert_eq!(
        in_tunnel.submersion,
        Submersion::Dry,
        "ADT cannot flood the claimed interior"
    );
}

#[test]
fn flooded_liquid_hit_and_source_camera_verdict_remain_distinct() {
    // Pinned source difference: liquid_at has an override, while the source
    // submersion query and detect_submersion do not. Do not silently unify them.
    let claim = LiquidClaim::Inside {
        room: room(1, 0),
        flooded: Some(LiquidKind::Still),
    };
    let eye = [10., 20., -125.];
    assert_eq!(
        liquid_at(std::iter::empty(), eye, claim),
        Some(LiquidHit {
            surface_z: f32::MAX,
            kind: LiquidKind::Still
        })
    );
    assert_eq!(submersion_claim_at(std::iter::empty(), eye, claim), None);
    let verdict = detect_submersion(
        std::iter::empty(),
        CameraProbe {
            eye_wow: eye,
            rotation: Quat::IDENTITY,
            projection: CameraProjection::Other,
        },
        claim,
    );
    assert_eq!(verdict.submersion, Submersion::Dry);
    assert_eq!(verdict.depth, 0.);
    assert_eq!(verdict.eye_z, -125.);
}

#[test]
fn placement_identity_and_floor_are_independent_of_room_group_number() {
    let mine = flat(
        LiquidKind::Slime,
        12.,
        LiquidSource::WmoGroup(WmoPool {
            owner: Some(room(40, 9)),
            floor: 3.,
        }),
    );
    let same_placement_other_room = LiquidClaim::Inside {
        room: room(40, 2),
        flooded: None,
    };
    assert!(
        liquid_at([&mine].into_iter(), [5., 5., 4.], same_placement_other_room).is_some(),
        "source admission uses placement equality, not group equality"
    );
    assert!(
        liquid_at([&mine].into_iter(), [5., 5., 2.], same_placement_other_room).is_none(),
        "floor still excludes a lower storey"
    );
    assert!(
        liquid_at(
            [&mine].into_iter(),
            [5., 5., 4.],
            LiquidClaim::Inside {
                room: room(41, 9),
                flooded: None
            }
        )
        .is_none(),
        "same group index in a different placement does not match"
    );
}
