use super::*;
use benilla_formats::{environment::*, FootprintTris};

fn floor(z: f32, terrain: u8, area: u32) -> Option<WmoEnvironmentGroup> {
    let positions = vec![[-10., -10., z], [10., -10., z], [0., 10., z]];
    Some(WmoEnvironmentGroup {
        nav: WmoGroupNav {
            flags: 0,
            bbox_min: [-10., -10., z],
            bbox_max: [10., 10., z + 8.],
            ref_start: 0,
            ref_count: 0,
            area_table_id: area,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        },
        bounds: None,
        walking_triangles: vec![[positions[0], positions[1], positions[2]]],
        camera_only_triangles: vec![],
        light_refs: vec![],
        doodad_refs: vec![],
        liquid: None,
        footprint: Some(FootprintTris {
            positions,
            indices: vec![0, 1, 2],
            mocv: vec![[40; 3]; 3],
            mopy_flags: vec![0],
            mopy_material: vec![terrain],
        }),
    })
}
fn environment() -> RegionEnvironment {
    RegionEnvironment {
        wmo_models: vec![WmoEnvironmentModel {
            source_path: "two-storeys.wmo".into(),
            skybox: None,
            material_diff_colors: vec![],
            material_ground_types: vec![4, 3],
            wmo_id: 17,
            groups: vec![floor(0., 0, 100), floor(1., 1, 200)],
            portal_vertices: vec![],
            portal_infos: vec![],
            portal_refs: vec![],
            fogs: vec![],
            lights: vec![],
            doodads: vec![],
            doodad_sets: vec![],
            doodad_owner: vec![],
            doodad_groups: vec![],
        }],
        wmo_placements: vec![WmoPlacement {
            id: PlacementId(35),
            model: 0,
            name_set: 4,
            transform: SourceTransform {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
        }],
        ..Default::default()
    }
}

#[test]
fn listener_and_unit_surface_intentionally_choose_different_storeys() {
    let env = PreparedEnvironment::new(Arc::new(environment())).unwrap();
    let unit = env
        .sample_body_room(&Affine3A::IDENTITY, None, None, 1)
        .unwrap();
    assert_eq!(unit.room().unwrap().group, 0);
    let frame = env
        .sample_audio_environment(Vec3::ZERO, Some(unit))
        .unwrap();
    assert_eq!(frame.unit_surface, UnitSurface::Wmo(Some(4)));
    assert_eq!(frame.area_interior.unwrap().group_area_id, 100);
    assert_eq!(
        frame.listener_interior.unwrap(),
        WmoInteriorKeys {
            wmo_id: 17,
            name_set: 4,
            group_area_id: 200
        }
    );
}

#[test]
fn missing_material_face_or_unready_body_never_claims_outdoor_grass() {
    for missing_face in [false, true] {
        let mut raw = environment();
        if missing_face {
            raw.wmo_models[0].groups[0].as_mut().unwrap().footprint = None;
        } else {
            raw.wmo_models[0].material_ground_types.clear();
        }
        let env = PreparedEnvironment::new(Arc::new(raw)).unwrap();
        let unit = env
            .sample_body_room(&Affine3A::IDENTITY, None, None, 1)
            .unwrap();
        assert_eq!(
            env.sample_audio_environment(Vec3::ZERO, Some(unit))
                .unwrap()
                .unit_surface,
            UnitSurface::Wmo(None)
        );
        assert_eq!(
            env.sample_audio_environment(Vec3::ZERO, None)
                .unwrap()
                .unit_surface,
            UnitSurface::Unknown
        );
    }
}

#[test]
fn claimed_material_uses_placement_inverse_and_original_group_index() {
    let mut raw = environment();
    let t = SourceTransform {
        translation: [50., 20., -70.],
        rotation: Quat::from_rotation_y(0.4).to_array(),
        scale: [2.; 3],
    };
    raw.wmo_placements[0].transform = t;
    let env = PreparedEnvironment::new(Arc::new(raw)).unwrap();
    let feet = Vec3::from_array(t.translation);
    let unit = env
        .sample_body_room(&Affine3A::from_translation(feet), None, None, 1)
        .unwrap();
    assert_eq!(
        unit.room().unwrap(),
        WmoRoom {
            instance: PlacementId(35),
            group: 0
        }
    );
    let frame = env.sample_audio_environment(feet, Some(unit)).unwrap();
    assert_eq!(frame.unit_surface, UnitSurface::Wmo(Some(4)));
    // 1.7 world yards do not reach the upper storey, now 2 world yards high.
    assert_eq!(frame.listener_interior.unwrap().group_area_id, 100);
}

#[test]
fn nearer_exterior_is_silent_interior_and_must_not_keep_the_lower_room() {
    let mut raw = environment();
    raw.wmo_models[0].groups[1].as_mut().unwrap().nav.flags = 0x8;
    let env = PreparedEnvironment::new(Arc::new(raw)).unwrap();
    let feet = Vec3::Y;
    let unit = env
        .sample_body_room(&Affine3A::from_translation(feet), None, None, 1)
        .unwrap();
    assert!(unit.room().is_none());
    let frame = env.sample_audio_environment(feet, Some(unit)).unwrap();
    assert_eq!(frame.unit_surface, UnitSurface::Outdoors);
    assert!(frame.listener_interior.is_none());
    assert!(frame.area_interior.is_none());
}
