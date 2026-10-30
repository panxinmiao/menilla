use super::*;
use benilla_formats::environment::{RegionEnvironment, TerrainGeometry};

fn ground() -> SourceDecalReceivers {
    SourceDecalReceivers::from_surfaces(vec![vec![
        [
            Vec3::new(-10., 0., -10.),
            Vec3::new(10., 0., -10.),
            Vec3::new(10., 0., 10.),
        ],
        [
            Vec3::new(-10., 0., -10.),
            Vec3::new(10., 0., 10.),
            Vec3::new(-10., 0., 10.),
        ],
    ]])
}
fn pose() -> BlobPose {
    BlobPose {
        feet: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale_x: 1.,
        alpha: 1.,
        drawn: true,
        mount: None,
    }
}
fn bounds() -> BlobBounds {
    BlobBounds {
        min: Vec3::new(-0.5, 0., -0.4),
        max: Vec3::new(0.5, 2., 0.4),
    }
}

#[test]
fn ramp_matches_reference_trapezoid() {
    assert_eq!(shadow_ramp(0.), 0.);
    for (u, a) in [
        (1. / 12., 0.5),
        (1. / 6., 1.),
        (0.5, 1.),
        (5. / 6., 1.),
        (11. / 12., 0.5),
        (1., 0.),
        (-1., 0.),
        (2., 0.),
    ] {
        assert!((shadow_ramp(u) - a).abs() < 1e-6);
    }
}
#[test]
fn box_clamp_caps_pre_scale() {
    let raw = Vec3::new(-7., 0., 3.);
    let clamped = raw.clamp(Vec3::splat(-BOX_CLAMP), Vec3::splat(BOX_CLAMP));
    assert_eq!(clamped, Vec3::new(-5., 0., 3.));
    assert_eq!(clamped * 2., Vec3::new(-10., 0., 6.));
}
#[test]
fn source_cache_threshold_hide_and_reappear() {
    let mut shadow = SourceBlobShadow::new(Some(bounds()));
    let ground = ground();
    shadow.sync(pose(), &ground);
    assert_eq!(shadow.state(), BlobState::Shown);
    assert_eq!(shadow.rebuilds(), 1);
    let p = BlobPose {
        feet: Vec3::new(0.0005, 0., 0.),
        ..pose()
    };
    shadow.sync(p, &ground);
    assert_eq!(shadow.rebuilds(), 1);
    shadow.sync(
        BlobPose {
            feet: Vec3::new(0.002, 0., 0.),
            ..pose()
        },
        &ground,
    );
    assert_eq!(shadow.rebuilds(), 2);
    shadow.sync(
        BlobPose {
            drawn: false,
            ..pose()
        },
        &ground,
    );
    assert!(shadow.vertices().is_empty());
    shadow.sync(pose(), &ground);
    assert_eq!(shadow.rebuilds(), 3);
    shadow.sync(
        BlobPose {
            alpha: 0.,
            ..pose()
        },
        &ground,
    );
    assert_eq!(shadow.state(), BlobState::Transparent);
}
#[test]
fn source_no_ground_never_synthesizes_plane_and_retries() {
    let mut shadow = SourceBlobShadow::new(Some(bounds()));
    let empty = SourceDecalReceivers::from_surfaces(vec![]);
    shadow.sync(pose(), &empty);
    shadow.sync(pose(), &empty);
    assert_eq!(shadow.state(), BlobState::NoGround);
    assert!(shadow.vertices().is_empty());
    assert_eq!(shadow.rebuilds(), 2);
    shadow.sync(pose(), &ground());
    assert_eq!(shadow.state(), BlobState::Shown);
}
#[test]
fn source_mount_box_zero_extent_and_no_stand_are_distinct() {
    let ground = ground();
    let mut s = SourceBlobShadow::new(None);
    s.sync(pose(), &ground);
    assert_eq!(s.state(), BlobState::NoStandClip);
    s.sync(
        BlobPose {
            mount: Some(MountedBounds {
                bounds: bounds(),
                scale: 2.,
            }),
            ..pose()
        },
        &ground,
    );
    assert_eq!(s.state(), BlobState::Shown);
    s.set_bounds(Some(BlobBounds {
        min: Vec3::ZERO,
        max: Vec3::ZERO,
    }));
    s.sync(pose(), &ground);
    assert_eq!(s.state(), BlobState::Degenerate);
}
#[test]
fn receiver_counts_tiles_not_chunks_and_retains_source_holes() {
    let c = TerrainGeometry {
        source_path: "fixture".into(),
        tile: [1, 1],
        positions: vec![[1., 1., 0.], [-1., 1., 0.], [1., -1., 0.]],
        indices: vec![0, 1, 2],
        holes: 0,
        shadow: None,
    };
    let mut second = c.clone();
    second.indices.clear();
    let raw = RegionEnvironment {
        terrain: vec![c, second],
        ..Default::default()
    };
    let receivers = SourceDecalReceivers::from_environment(&raw).unwrap();
    assert_eq!(receivers.receiver_count(), 1);
    assert_eq!(receivers.triangle_count(), 1);
}
#[test]
fn projector_preserves_vertical_faces_and_source_degenerate_fans() {
    let f = DecalFrame {
        center: Vec3::ZERO,
        sin: 0.,
        cos: 1.,
        min_x: -1.,
        max_x: 1.,
        min_z: -1.,
        max_z: 1.,
        min_y: -1.,
        max_y: 1.,
    };
    let receiver = SourceDecalReceivers::from_surfaces(vec![vec![
        [
            Vec3::new(0., -0.5, 0.),
            Vec3::new(0., 0.5, 0.),
            Vec3::new(0., 0., 0.5),
        ],
        [Vec3::ZERO, Vec3::ZERO, Vec3::ZERO],
    ]]);
    let mut v = Vec::new();
    assert!(receiver.project(&mut v, &f, |_| 1., |x, z| f.rect_uv(x, z)));
    assert_eq!(v.len(), 6);
    assert_eq!(v[0].uv, v[1].uv);
}
