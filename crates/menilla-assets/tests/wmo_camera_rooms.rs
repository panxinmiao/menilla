//! The original camera ray (0x6821f0 / 0x6be250) races overlapping map objects.
use benilla_formats::{WmoPortalInfo, WmoPortalRef};
use glam::{Mat4, Quat};
use menilla_assets::{
    environment_data::{
        PlacementId, RegionEnvironment, SourceTransform, WmoEnvironmentGroup, WmoEnvironmentModel,
        WmoGroupNav, WmoPlacement,
    },
    source_liquid::CameraProjection,
    source_wmo_portal::{CameraQuery, CameraVerdict, ExteriorWindows, PreparedEnvironment},
};

fn room() -> WmoEnvironmentModel {
    let floor = [[-4., -4., 0.], [4., -4., 0.], [0., 4., 0.]];
    let group = WmoEnvironmentGroup {
        nav: WmoGroupNav {
            flags: 0,
            bbox_min: [-4., -4., 0.],
            bbox_max: [4., 4., 4.],
            ref_start: 0,
            ref_count: 1,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        },
        bounds: None,
        walking_triangles: vec![floor],
        camera_only_triangles: vec![],
        light_refs: vec![],
        doodad_refs: vec![],
        footprint: None,
        liquid: None,
    };
    // A vertical doorway off the eye's column keeps this a portal-bearing placement.
    let mut next = group.clone();
    next.walking_triangles.clear();
    next.nav.ref_start = 1;
    WmoEnvironmentModel {
        source_path: "stacked-rooms.wmo".into(),
        wmo_id: 1,
        groups: vec![Some(group), Some(next)],
        portal_vertices: vec![[4., -1., 0.], [4., 1., 0.], [4., 1., 2.], [4., -1., 2.]],
        portal_infos: vec![WmoPortalInfo {
            start_vertex: 0,
            count: 4,
            plane: [1., 0., 0., -4.],
        }],
        portal_refs: vec![
            WmoPortalRef {
                portal: 0,
                group: 1,
                side: -1,
            },
            WmoPortalRef {
                portal: 0,
                group: 0,
                side: 1,
            },
        ],
        skybox: None,
        material_diff_colors: vec![],
        material_ground_types: vec![],
        fogs: vec![],
        lights: vec![],
        doodads: vec![],
        doodad_sets: vec![],
        doodad_owner: vec![],
        doodad_groups: vec![],
    }
}

fn sample(upper: WmoEnvironmentModel, reverse: bool) -> CameraVerdict {
    let mut placements = vec![
        WmoPlacement {
            id: PlacementId(10),
            model: 0,
            name_set: 0,
            transform: SourceTransform {
                translation: [0.; 3],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
        },
        WmoPlacement {
            id: PlacementId(20),
            model: 1,
            name_set: 0,
            transform: SourceTransform {
                translation: [0., 8., 0.],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
            },
        },
    ];
    if reverse {
        placements.reverse();
    }
    let raw = RegionEnvironment {
        wmo_placements: placements,
        wmo_models: vec![room(), upper],
        ..Default::default()
    };
    let mut env = PreparedEnvironment::new(raw.into()).unwrap();
    env.sample(CameraQuery {
        eye_wow: [0., 0., 9.],
        rotation: Quat::IDENTITY,
        clip_from_world: Mat4::IDENTITY,
        projection: CameraProjection::Other,
    })
    .unwrap()
}

#[test]
fn nearer_crossing_owns_the_flood_in_either_placement_order() {
    for reverse in [false, true] {
        let frame = sample(room(), reverse);
        assert_eq!(frame.claim.unwrap().room.instance, PlacementId(20));
        assert!(
            matches!(frame.windows, ExteriorWindows::Windows(ref windows) if windows.is_empty())
        );
        assert!(
            !frame
                .placements
                .iter()
                .find(|p| p.id == PlacementId(10))
                .unwrap()
                .visible[0]
        );

        let mut porch = room();
        porch.groups[0].as_mut().unwrap().nav.flags = 0x8;
        let frame = sample(porch, reverse);
        assert!(frame.claim.is_none());
        assert_eq!(frame.windows, ExteriorWindows::Unrestricted);

        // The DETAIL safety floor cannot override a real collision farther down.
        let mut detail = room();
        let group = detail.groups[0].as_mut().unwrap();
        group.camera_only_triangles = std::mem::take(&mut group.walking_triangles);
        assert_eq!(
            sample(detail, reverse).claim.unwrap().room.instance,
            PlacementId(10)
        );
    }
}

#[test]
fn a_portal_on_another_placements_floor_keeps_both_containing_groups() {
    // This placement is eight yards above the other. Its local -8 plane
    // coincides with the first placement's world-space floor.
    let mut upper = room();
    for group in upper.groups.iter_mut().flatten() {
        group.walking_triangles.clear();
        group.nav.bbox_min[2] = -8.;
    }
    upper.portal_infos[0].plane = [0., 0., 1., 8.];
    upper.portal_vertices = vec![
        [-1., -1., -8.],
        [1., -1., -8.],
        [1., 1., -8.],
        [-1., 1., -8.],
    ];
    for reverse in [false, true] {
        let frame = sample(upper.clone(), reverse);
        let room = frame.claim.unwrap().room;
        assert_eq!((room.instance, room.group), (PlacementId(20), 1));
        let top = frame
            .placements
            .iter()
            .find(|p| p.id == room.instance)
            .unwrap();
        assert_eq!(top.visible, [true, true]);
    }
}
