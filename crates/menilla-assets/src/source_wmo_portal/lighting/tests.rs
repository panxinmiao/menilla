use super::*;
use crate::environment_data::*;
use benilla_formats::{FootprintTris, WmoLight};
use glam::Quat;

fn face(z: f32, color: [u8; 3]) -> FootprintTris {
    FootprintTris {
        positions: vec![[-10., -10., z], [10., -10., z], [0., 10., z]],
        indices: vec![0, 1, 2],
        mocv: vec![color; 3],
        mopy_flags: vec![0],
        mopy_material: vec![7],
    }
}
fn group(flags: u32, z: f32, fp: Option<FootprintTris>) -> Option<WmoEnvironmentGroup> {
    Some(WmoEnvironmentGroup {
        nav: WmoGroupNav {
            flags,
            bbox_min: [-10., -10., z - 1.],
            bbox_max: [10., 10., z + 10.],
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        },
        bounds: None,
        walking_triangles: vec![[[-10., -10., z], [10., -10., z], [0., 10., z]]],
        camera_only_triangles: vec![],
        light_refs: vec![],
        doodad_refs: vec![],
        footprint: fp,
        liquid: None,
    })
}
fn model(groups: Vec<Option<WmoEnvironmentGroup>>) -> WmoEnvironmentModel {
    WmoEnvironmentModel {
        skybox: None,
        material_diff_colors: vec![],
        material_ground_types: vec![],
        source_path: "fixture.wmo".into(),
        wmo_id: 1,
        groups,
        portal_vertices: vec![],
        portal_infos: vec![],
        portal_refs: vec![],
        fogs: vec![],
        lights: vec![],
        doodads: vec![],
        doodad_sets: vec![],
        doodad_owner: vec![],
        doodad_groups: vec![],
    }
}
fn placed(models: Vec<WmoEnvironmentModel>) -> RegionEnvironment {
    let wmo_placements = (0..models.len())
        .map(|i| WmoPlacement {
            id: PlacementId(i as u64 + 1),
            model: i as u32,
            name_set: 0,
            transform: SourceTransform {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
        })
        .collect();
    RegionEnvironment {
        wmo_models: models,
        wmo_placements,
        ..Default::default()
    }
}

#[test]
fn light_mask_48_does_not_reuse_body_room_mask_8() {
    let env = PreparedEnvironment::new(Arc::new(placed(vec![model(vec![group(
        0x40,
        0.,
        Some(face(0., [1, 2, 3])),
    )])])))
    .unwrap();
    let transform = Affine3A::from_translation(Vec3::Y);
    assert!(env
        .sample_body_room(&transform, None, None, 0)
        .unwrap()
        .room()
        .is_some());
    let (v, room) = env
        .sample_entity_light(Vec3::Y, LightAttach::DownRay)
        .unwrap();
    assert!(matches!(v, IndoorVerdict::OutdoorsOnWmo));
    assert!(room.is_none());
}

#[test]
fn attach_room_and_footprint_lamp_group_remain_separate() {
    let mut m = model(vec![
        group(0, 0., None),
        group(0, -5., Some(face(0., [40, 80, 120]))),
    ]);
    m.groups[1].as_mut().unwrap().light_refs = vec![0, 1, 2, 99];
    let lamp = WmoLight {
        light_type: 0,
        use_atten: false,
        color: [0.2, 0.4, 0.6],
        position: [1., 2., 3.],
        intensity: 2.,
        attenuation_start: 4.,
        attenuation_end: 8.,
    };
    m.lights = vec![
        lamp,
        WmoLight {
            light_type: 1,
            ..lamp
        },
        WmoLight {
            intensity: -1.,
            ..lamp
        },
    ];
    let mut raw = placed(vec![m]);
    let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    raw.wmo_placements[0].transform = SourceTransform {
        translation: [10., 20., 30.],
        rotation: q.to_array(),
        scale: [2.; 3],
    };
    let env = PreparedEnvironment::new(Arc::new(raw)).unwrap();
    let (v, room) = env
        .sample_entity_light(Vec3::new(10., 21., 30.), LightAttach::DownRay)
        .unwrap();
    assert_eq!(room.unwrap().group, 0);
    let IndoorVerdict::Baked { mocv, lobes } = v else {
        panic!("missing bake")
    };
    assert_eq!(mocv, [40, 80, 120]);
    assert_eq!(lobes.len(), 2);
    assert!((lobes[0].pos - Vec3::new(8., 26., 34.)).length() < 1e-5);
    assert_eq!(lobes[0].color_i, [0.4, 0.8, 1.2]);
    assert_eq!(
        lobes[0].atten_end, 8.,
        "source keeps authored attenuation despite instance scale"
    );
    assert_eq!(lobes[1].color_i, [0.; 3]);
}

#[test]
fn nearest_placement_wins_and_containment_only_retries_after_global_down_miss() {
    let env = PreparedEnvironment::new(Arc::new(placed(vec![
        model(vec![group(0, -5., Some(face(-5., [1; 3])))]),
        model(vec![group(0, -1., Some(face(-1., [2; 3])))]),
        model(vec![group(0, 1., Some(face(1., [3; 3])))]),
    ])))
    .unwrap();
    let (_, room) = env
        .sample_entity_light(Vec3::ZERO, LightAttach::Containment)
        .unwrap();
    assert_eq!(room.unwrap().instance, PlacementId(2));
    let sunk = Vec3::new(0., -6., 0.);
    assert!(matches!(
        env.sample_entity_light(sunk, LightAttach::DownRay)
            .unwrap()
            .0,
        IndoorVerdict::Outdoors
    ));
    assert_eq!(
        env.sample_entity_light(sunk, LightAttach::Containment)
            .unwrap()
            .1
            .unwrap()
            .instance,
        PlacementId(1)
    );
}

#[test]
fn mopy_daynight_and_missing_footprints_keep_indoor_room() {
    for fp in [
        None,
        Some({
            let mut f = face(0., [1; 3]);
            f.mopy_flags[0] = 1;
            f
        }),
    ] {
        let env = PreparedEnvironment::new(Arc::new(placed(vec![model(vec![group(0, 0., fp)])])))
            .unwrap();
        let (v, room) = env
            .sample_entity_light(Vec3::Y, LightAttach::DownRay)
            .unwrap();
        assert!(matches!(v, IndoorVerdict::DayNight));
        assert_eq!(room.unwrap().group, 0);
    }
}

#[test]
fn footprint_barycentrics_round_bytes_and_later_exact_tie_wins() {
    let mut f = face(0., [0; 3]);
    f.mocv = vec![[1, 10, 255], [2, 20, 0], [3, 30, 0]];
    let mut m = model(vec![group(0, 0., Some(f))]);
    let ix = FootprintIndex::new(&m);
    assert_eq!(
        footprint_scan(&m, &ix, [0., 0., 1.], false, None),
        Some((0, [2, 23, 64], false, 7))
    );
    m.groups.push(group(0, 0., Some(face(0., [99; 3]))));
    let ix = FootprintIndex::new(&m);
    assert_eq!(
        footprint_scan(&m, &ix, [0., 0., 1.], false, None),
        Some((1, [99; 3], false, 7))
    );
    assert_eq!(
        footprint_scan(&m, &ix, [0., 0., 1.], false, Some(0)),
        Some((0, [2, 23, 64], false, 7))
    );
}

/// Source interior.rs slab-field oracle: indexed and linear ray results must
/// agree over every column, including exact-z ties, off-grid and below-floor.
#[test]
fn source_footprint_grid_and_bounds_never_change_scan_order() {
    let mut f = FootprintTris {
        positions: vec![],
        indices: vec![],
        mocv: vec![],
        mopy_flags: vec![],
        mopy_material: vec![],
    };
    for y in 0..12 {
        for x in 0..12 {
            let z = ((x + y) % 3) as f32 * 0.5;
            let b = f.positions.len() as u16;
            let (px, py) = (x as f32 * 4., y as f32 * 4.);
            f.positions.extend([
                [px, py, z],
                [px + 4., py, z],
                [px + 4., py + 4., z],
                [px, py + 4., z],
            ]);
            let c = ((x * 7 + y * 13) % 200) as u8;
            f.mocv.extend([[c, c / 2, c / 3]; 4]);
            f.indices.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
            f.mopy_flags.extend([0, 0]);
            f.mopy_material.extend([0, 0]);
        }
    }
    let m = model(vec![group(0, 0., Some(f))]);
    let ix = FootprintIndex::new(&m);
    assert!(ix.grids[0].is_some());
    let linear = FootprintIndex {
        bounds: vec![],
        grids: vec![],
    };
    let mut hits = 0;
    for x in -2..=50 {
        for y in -2..=50 {
            for (z, up) in [(3., false), (-1., true)] {
                let probe = [x as f32 * 1.1, y as f32 * 0.9, z];
                let a = footprint_scan(&m, &ix, probe, up, None);
                let b = footprint_scan(&m, &linear, probe, up, None);
                assert_eq!(a, b, "probe {probe:?}");
                hits += usize::from(a.is_some());
            }
        }
    }
    assert!(hits > 1000);
}
