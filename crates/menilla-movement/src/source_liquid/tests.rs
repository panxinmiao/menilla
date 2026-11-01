//! Tests migrated from the pinned query.rs; backend identities/transforms only.
use super::*;
use glam::EulerRot;

/// Level reaches half the near rectangle's height down, straight down the full near distance,
/// straight up nothing, and yaw never enters.
#[test]
fn near_corner_drop_is_the_rectangles_lowest_point() {
    let (fov, aspect, near) = (std::f32::consts::FRAC_PI_4, 16.0 / 9.0, 1.0 / 9.0);
    let half_h = (fov * 0.5).tan() * near;
    let at = |yaw: f32, pitch: f32| {
        lowest_near_corner_drop(
            Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0),
            fov,
            aspect,
            near,
        )
    };
    assert!((at(0.0, 0.0) + half_h).abs() < 1e-6);
    assert!((at(0.0, -std::f32::consts::FRAC_PI_2) + near).abs() < 1e-6);
    assert_eq!(at(0.0, std::f32::consts::FRAC_PI_2), 0.0);
    assert!((at(1.23, -0.4) - at(0.0, -0.4)).abs() < 1e-6);
}

/// A flat one-cell 10 yd wet quad at WoW z = `z`.
fn flat_quad(z: f32) -> LiquidMesh {
    LiquidMesh {
        grid: [2, 2],
        wet: vec![true],
        shared: vec![false],
        positions: vec![
            [0.0, 0.0, z],
            [10.0, 0.0, z],
            [0.0, 10.0, z],
            [10.0, 10.0, z],
        ],
        uvs: vec![[0.0, 0.0]; 4],
        depths: vec![1.0; 4],
        indices: vec![0, 1, 2, 1, 3, 2],
        sound_nibble: 0,
        material_id: None,
        kind: LiquidKind::Still,
    }
}

/// A `cols × rows` grid of `step`-yard cells from the origin, with heights `z(i, j)`.
fn grid_info(
    source: LiquidSource,
    kind: LiquidKind,
    cols: usize,
    rows: usize,
    step: f32,
    wet: Vec<bool>,
    z: impl Fn(usize, usize) -> f32,
) -> WaterChunkInfo {
    let mut positions = Vec::with_capacity(cols * rows);
    for j in 0..rows {
        for i in 0..cols {
            positions.push([i as f32 * step, j as f32 * step, z(i, j)]);
        }
    }
    WaterChunkInfo::new(source, kind, [cols, rows], positions, wet)
}

/// A flat one-cell surface at `z`, 10 yd square.
fn flat_info(source: LiquidSource, kind: LiquidKind, z: f32) -> WaterChunkInfo {
    grid_info(source, kind, 2, 2, 10.0, vec![true], move |_, _| z)
}

fn placement(n: u32) -> PlacementId {
    PlacementId(u64::from(n))
}

/// A WMO pool owned by placement `owner`, group 0, with no floor.
fn wmo_info(owner: u32, kind: LiquidKind, z: f32) -> WaterChunkInfo {
    flat_info(
        LiquidSource::WmoGroup(wmo_pool(owner, f32::NEG_INFINITY)),
        kind,
        z,
    )
}

fn wmo_pool(owner: u32, floor: f32) -> WmoPool {
    WmoPool {
        owner: Some(WmoRoom {
            instance: placement(owner),
            group: 0,
        }),
        floor,
    }
}

/// An unowned, unfloored pool: a portal-less placement's.
fn orphan_pool() -> WmoPool {
    WmoPool {
        owner: None,
        floor: f32::NEG_INFINITY,
    }
}

fn inside(owner: u32) -> LiquidClaim {
    LiquidClaim::inside(WmoRoom {
        instance: placement(owner),
        group: 0,
    })
}

/// The claim of a subject in placement `owner`'s group 0, flooded whole with `kind`.
fn inside_flooded(owner: u32, kind: LiquidKind) -> LiquidClaim {
    LiquidClaim::Inside {
        room: WmoRoom {
            instance: placement(owner),
            group: 0,
        },
        flooded: Some(kind),
    }
}

/// A flooded room has no MLIQ at all, and `0x6b9f10`'s override leg runs before any Z compare.
#[test]
fn a_flooded_room_is_submerged_at_every_z_with_no_surface_in_the_world() {
    let claim = inside_flooded(1, LiquidKind::Still);
    for z in [-9000.0_f32, -125.4, 0.0, 4000.0] {
        let hit = liquid_at(std::iter::empty(), [10.0, 20.0, z], claim)
            .expect("a flooded room answers with no surfaces loaded at all");
        assert_eq!(hit.kind, LiquidKind::Still);
        assert_eq!(
            hit.surface_z,
            f32::MAX,
            "the override's height is FLT_MAX (0x7f7fffff), not +inf"
        );
        assert!(
            hit.surface_z - z > 0.0,
            "so every consumer that measures depth as surface−feet reads deep, at any z"
        );
    }
}

/// `0x6b9f10` reads `groupLiquid` before the grid, so a sibling pool never gets a vote, where
/// as a `min_by` candidate `FLT_MAX` would lose to it.
#[test]
fn the_override_outranks_a_sibling_pool_rather_than_losing_the_min() {
    let sibling = wet_footprint(
        &flat_quad(-100.0),
        &PlacementTransform::IDENTITY,
        LiquidSource::WmoGroup(wmo_pool(1, f32::NEG_INFINITY)),
    );
    let feet = [5.0, 5.0, -50.0];

    let plain = liquid_at(std::iter::once(&sibling), feet, inside(1)).expect("the pool");
    assert_eq!(plain.surface_z, -100.0);

    let flooded = liquid_at(
        std::iter::once(&sibling),
        feet,
        inside_flooded(1, LiquidKind::Still),
    )
    .expect("the room");
    assert_eq!(flooded.surface_z, f32::MAX);
}

/// A group carrying the `0xf` sentinel takes the plain query: the override only adds water.
#[test]
fn a_room_without_the_override_is_the_old_query_unchanged() {
    assert!(liquid_at(std::iter::empty(), [0.0, 0.0, 0.0], inside(1)).is_none());
    assert!(liquid_at(std::iter::empty(), [0.0, 0.0, 0.0], LiquidClaim::Outdoors).is_none());
}

/// `/liquid` in a flooded room names the override, which has no footprint to list.
#[test]
fn the_instrument_names_the_override_it_has_no_footprint_for() {
    let lines = describe_at(
        std::iter::empty(),
        [0.0, 0.0, -125.0],
        inside_flooded(1, LiquidKind::Still),
    );
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("WHOLE-GROUP OVERRIDE g0"), "{}", lines[0]);
    assert!(describe_at(std::iter::empty(), [0.0, 0.0, 0.0], inside(1)).is_empty());
}

/// Under `IDENTITY` the axis round trip is a pure permutation, so MCLQ bounds are bit-exact.
#[test]
fn identity_footprint_is_the_raw_bounds() {
    let info = wet_footprint(
        &flat_quad(5.0),
        &PlacementTransform::IDENTITY,
        LiquidSource::AdtChunk,
    );
    assert_eq!((info.min_x, info.max_x), (0.0, 10.0));
    assert_eq!((info.min_y, info.max_y), (0.0, 10.0));
    assert_eq!(info.surface_z_at(5.0, 5.0), Some(5.0));
}

/// Under any yaw plus a lift the surface stays level at the local height plus the lift, and the
/// cell lookup still finds the spun quad's centre.
#[test]
fn yaw_placement_keeps_the_surface_level() {
    let lift = 3.0_f32;
    for deg in [0.0_f32, 30.0, 90.0, 200.0, 355.0] {
        let transform = PlacementTransform {
            translation: Vec3::new(100.0, lift, -50.0), // Bevy +Y = WoW +Z lift
            rotation: Quat::from_rotation_y(deg.to_radians()), // yaw about vertical
            scale: Vec3::ONE,
        };
        let info = wet_footprint(
            &flat_quad(5.0),
            &transform,
            LiquidSource::WmoGroup(orphan_pool()),
        );
        let centre = render_to_wow(transform.transform_point(wow_to_render([5.0, 5.0, 5.0])));
        let z = info
            .surface_z_at(centre[0], centre[1])
            .unwrap_or_else(|| panic!("yaw {deg}°: centre {centre:?} off the grid"));
        assert!(
            (z - (5.0 + lift)).abs() < 1e-3,
            "yaw {deg}°: surface not level (got {z})"
        );
    }
}

/// The surface at an XY is the bilinear of its cell's corners, never the grid's highest vertex.
#[test]
fn the_surface_is_the_bilinear_of_its_cell_not_the_chunk_maximum() {
    // Corners 0 / 4 (+x) / 2 (+y) / 8 (+x+y): a twist no plane through three corners fits.
    let info = grid_info(
        LiquidSource::AdtChunk,
        LiquidKind::Still,
        2,
        2,
        10.0,
        vec![true],
        |i, j| match (i, j) {
            (0, 0) => 0.0,
            (1, 0) => 4.0,
            (0, 1) => 2.0,
            _ => 8.0,
        },
    );
    for (x, y, want) in [
        (0.0, 0.0, 0.0),  // the corners are exact
        (10.0, 0.0, 4.0), // …including the far edges, which the last cell owns
        (0.0, 10.0, 2.0),
        (10.0, 10.0, 8.0),
        (5.0, 0.0, 2.0), // midway along the near edge
        (5.0, 5.0, 3.5), // the centre: (0 + 4 + 2 + 8)/4
        // An interior sample: lerp(lerp(0,4,.25), lerp(2,8,.25), .75) = lerp(1.0, 3.5, .75).
        (2.5, 7.5, 2.875),
    ] {
        let got = info
            .surface_z_at(x, y)
            .expect("wet everywhere on this cell");
        assert!(
            (got - want).abs() < 1e-4,
            "bilinear at ({x}, {y}): got {got}, want {want}"
        );
    }
    // The grid's highest wet vertex would answer 8.0 at every one.
    assert!(info.surface_z_at(0.0, 0.0).unwrap() < 8.0);
}

/// Inside a WMO only its liquid answers and outdoors only the ADT's, so a tunnel under a lake,
/// inside the lake's floorless footprint, is dry.
#[test]
fn indoors_and_outdoors_see_different_liquid() {
    let lake = flat_info(LiquidSource::AdtChunk, LiquidKind::Still, 50.0);
    let canal = wmo_info(1, LiquidKind::Still, 8.0);
    let all = [&lake, &canal];
    let deep_under = [5.0, 5.0, 0.0];

    // In the tunnel: the lake 50 yd overhead does not answer.
    let hit = liquid_at(all.into_iter(), deep_under, inside(1)).unwrap();
    assert_eq!(hit.surface_z, 8.0, "indoors must read the WMO's own liquid");
    let outside = liquid_at(all.into_iter(), deep_under, LiquidClaim::Outdoors).unwrap();
    assert_eq!(outside.surface_z, 50.0);
    // Unclassified (a unit's first frame): both sources answer.
    assert!(liquid_at(all.into_iter(), deep_under, LiquidClaim::Unknown).is_some());
    assert!(liquid_at(all.into_iter(), [99.0, 99.0, 0.0], LiquidClaim::Outdoors).is_none());
}

/// Inside one building, another building's pool never answers, at any height.
#[test]
fn another_buildings_pool_never_claims_you() {
    let mine = wmo_info(1, LiquidKind::Still, 8.0);
    let theirs = wmo_info(2, LiquidKind::Still, 190.0);
    let all = [&mine, &theirs];
    let feet = [5.0, 5.0, 0.0];

    assert_eq!(
        liquid_at(all.into_iter(), feet, inside(1))
            .unwrap()
            .surface_z,
        8.0,
        "in building 1: only building 1's pool"
    );
    // In building 2 the tall pool is yours: scoping attributes a pool, it does not cap height.
    assert_eq!(
        liquid_at(all.into_iter(), feet, inside(2))
            .unwrap()
            .surface_z,
        190.0
    );
    // A building with no pool of its own, under another's (Uldaman under a cave's pool).
    assert!(
        liquid_at([&theirs].into_iter(), feet, inside(1)).is_none(),
        "building 1 has no liquid; building 2's must not stand in for it"
    );
}

/// A pool in another storey of the same placement never claims the room below, and the floor
/// never costs a room its own pool.
#[test]
fn a_pool_upstairs_does_not_claim_the_room_below() {
    // Undercity's shape, in miniature: one placement, two rooms stacked 115 yd apart.
    let upstairs = flat_info(
        LiquidSource::WmoGroup(wmo_pool(1, 48.0)), // the upper channels' room floor
        LiquidKind::Slime,
        51.98,
    );
    let downstairs = flat_info(
        LiquidSource::WmoGroup(wmo_pool(1, -70.0)), // the Rogues'-Quarter-level room
        LiquidKind::Slime,
        -64.48,
    );
    let all = [&upstairs, &downstairs];

    // The eye in the lower room, above its own slime: the upstairs pool is no candidate at all.
    assert!(
        !upstairs.answers(inside(1), -63.59),
        "a pool 115 yd overhead, in another storey of the same building, must not submerge you"
    );
    assert!(
        downstairs.answers(inside(1), -63.59),
        "…while the eye's OWN room's pool stays a candidate (it is simply below the eye)"
    );
    // Down in the lower room's own slime, its pool still answers.
    assert_eq!(
        liquid_at(all.into_iter(), [5.0, 5.0, -66.0], inside(1))
            .unwrap()
            .surface_z,
        -64.48
    );
    assert!(upstairs.answers(inside(1), 50.0));
}

/// The floor belongs to the pool, not the claim, so it holds for an `Unknown` claim too.
#[test]
fn the_floor_holds_even_for_an_unclassified_subject() {
    let upstairs = flat_info(
        LiquidSource::WmoGroup(wmo_pool(1, 48.0)),
        LiquidKind::Slime,
        51.98,
    );
    assert!(liquid_at(
        [&upstairs].into_iter(),
        [5.0, 5.0, -63.59],
        LiquidClaim::Unknown
    )
    .is_none());
    assert!(liquid_at(
        [&upstairs].into_iter(),
        [5.0, 5.0, 50.0],
        LiquidClaim::Unknown
    )
    .is_some());
}

/// A group with no bounds has no floor: a missing box fails open.
#[test]
fn a_pool_with_no_bounds_keeps_its_pre_floor_reach() {
    let unbounded = WmoPool::new(
        Some(WmoRoom {
            instance: placement(1),
            group: 0,
        }),
        &PlacementTransform::IDENTITY,
        None,
    );
    assert_eq!(unbounded.floor, f32::NEG_INFINITY);
    let pool = flat_info(LiquidSource::WmoGroup(unbounded), LiquidKind::Still, 8.0);
    assert!(liquid_at([&pool].into_iter(), [5.0, 5.0, -9999.0], inside(1)).is_some());
}

/// The floor is the lowest of the eight placed corners, under a lift and under a roll.
#[test]
fn the_floor_follows_the_placement_transform() {
    let bounds = benilla_formats::WmoGroupInfo {
        interior: true,
        show_skybox: false,
        bbox_min: [-10.0, -10.0, 0.0],
        bbox_max: [10.0, 10.0, 4.0],
    };
    // A pure world lift: WoW z-floor 0 + 100 = 100 (Bevy +Y is the WoW z lift).
    let lifted = WmoPool::new(
        None,
        &PlacementTransform::from_translation(Vec3::new(0.0, 100.0, 0.0)),
        Some(&bounds),
    );
    assert!((lifted.floor - 100.0).abs() < 1e-3, "got {}", lifted.floor);
    // Rolled 90° about Bevy Z (a WoW-X roll): a ±10 horizontal half-width now reaches down.
    let rolled = WmoPool::new(
        None,
        &PlacementTransform {
            translation: Vec3::ZERO,
            rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            scale: Vec3::ONE,
        },
        Some(&bounds),
    );
    assert!(
        rolled.floor < -9.0,
        "a rolled placement's floor must follow its corners, got {}",
        rolled.floor
    );
}

/// A pool on a placement with no instance entity answers no claim but `Unknown`.
#[test]
fn an_unowned_pool_answers_no_one() {
    let orphan = flat_info(
        LiquidSource::WmoGroup(orphan_pool()),
        LiquidKind::Still,
        8.0,
    );
    let feet = [5.0, 5.0, 0.0];
    assert!(liquid_at([&orphan].into_iter(), feet, inside(1)).is_none());
    assert!(liquid_at([&orphan].into_iter(), feet, LiquidClaim::Outdoors).is_none());
    assert!(liquid_at([&orphan].into_iter(), feet, LiquidClaim::Unknown).is_some());
}

/// An indoor claim excludes the ADT water overhead for the eye as for the feet.
#[test]
fn an_indoor_eye_does_not_see_the_adt_water_overhead() {
    let tirisfal = flat_info(LiquidSource::AdtChunk, LiquidKind::Still, 32.93);
    let eye = [5.0, 5.0, -62.26];
    assert!(
        liquid_at([&tirisfal].into_iter(), eye, LiquidClaim::Outdoors).is_some(),
        "outdoors under the same water: still submerged (the control)"
    );
    assert!(
        liquid_at([&tirisfal].into_iter(), eye, inside(1)).is_none(),
        "inside a building, the ADT water overhead is not the eye's liquid"
    );
}

/// Stacked surfaces resolve to the lowest, in any iteration order.
#[test]
fn stacked_surfaces_take_the_lowest() {
    let upper = wmo_info(1, LiquidKind::Still, 40.0);
    let lower = wmo_info(1, LiquidKind::Still, 4.0);
    for order in [[&upper, &lower], [&lower, &upper]] {
        let hit = liquid_at(order.into_iter(), [5.0, 5.0, 0.0], inside(1)).unwrap();
        assert_eq!(hit.surface_z, 4.0);
    }
}

/// Lava and slime are swimmable but never water to the wade splash and depth consumers.
#[test]
fn fullbright_kinds_swim_but_are_not_water() {
    let lava = wmo_info(1, LiquidKind::Magma, 6.0);
    let here = [5.0, 5.0, 0.0];
    let hit = liquid_at([&lava].into_iter(), here, inside(1)).expect("lava is a swim volume");
    assert_eq!(hit.kind, LiquidKind::Magma);
    assert!(
        water_surface_at([&lava].into_iter(), here, inside(1)).is_none(),
        "magma must not read as water"
    );
}

/// Containment tests the cells, not the box, which spans dry ground.
#[test]
fn a_dry_spot_inside_the_bounding_box_is_not_liquid() {
    // Three cells in a row, the middle one a hole: a canal on either side of a tunnel.
    let info = grid_info(
        LiquidSource::WmoGroup(wmo_pool(1, f32::NEG_INFINITY)),
        LiquidKind::Still,
        4,
        2,
        10.0,
        vec![true, false, true],
        |_, _| 5.0,
    );
    assert!(info.contains(15.0, 5.0), "the box does span the dry middle");
    assert!(
        info.surface_z_at(5.0, 5.0).is_some() && info.surface_z_at(25.0, 5.0).is_some(),
        "over the wet cells — must be liquid"
    );
    assert!(
        info.surface_z_at(15.0, 5.0).is_none(),
        "inside the box but over the HOLE — must NOT be liquid (the canal tunnel)"
    );
    assert!(liquid_at([&info].into_iter(), [5.0, 5.0, 0.0], inside(1)).is_some());
    assert!(liquid_at([&info].into_iter(), [15.0, 5.0, 0.0], inside(1)).is_none());
}

/// A grid that cannot be inverted (a plane on edge) falls back to its bounds and its highest
/// wet vertex rather than reading dry.
#[test]
fn a_degenerate_grid_falls_back_to_the_bounds() {
    let info = WaterChunkInfo::new(
        LiquidSource::AdtChunk,
        LiquidKind::Still,
        [2, 2],
        vec![
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 10.0], // zero XY extent along i ⇒ the basis has no area
            [0.0, 10.0, 0.0],
            [0.0, 10.0, 10.0],
        ],
        vec![true],
    );
    assert_eq!(info.surface_z_at(0.0, 5.0), Some(10.0));
    assert_eq!(info.surface_z_at(50.0, 5.0), None, "still bounded in XY");
}

/// A grid whose dimensions don't match its arrays claims nothing and walks nothing.
#[test]
fn a_malformed_grid_claims_nothing_and_walks_nothing() {
    let info = WaterChunkInfo::new(
        LiquidSource::AdtChunk,
        LiquidKind::Still,
        [9, 9],
        vec![[0.0, 0.0, 5.0]; 4], // 4 positions for an 81-vertex grid
        vec![true; 64],
    );
    assert_eq!(info.surface_z_at(0.0, 0.0), None);
    let mut cells = 0;
    info.for_each_wet_cell(|_| cells += 1);
    assert_eq!(cells, 0, "nothing to walk, and no panic walking it");
    assert!(
        describe_at([&info].into_iter(), [0.0, 0.0, 0.0], LiquidClaim::Outdoors).is_empty(),
        "and `/liquid` lists no candidate for it"
    );
}
