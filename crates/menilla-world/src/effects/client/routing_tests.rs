//! Exercise the native camera/room admission seam with a real rebased frustum.
use super::*;
use menilla_assets::{
    environment_data::RegionEnvironment,
    source_liquid::CameraProjection,
    source_wmo_portal::{CameraQuery, PreparedEnvironment},
};

#[test]
fn rebased_spell_frustum_admits_in_view_bounds_and_rejects_offscreen_bounds() {
    let camera = Camera::new_perspective(45., 1., 0.1);
    let eye = Vec3::new(2., 1., 5.);
    let rotation = Quat::IDENTITY;
    let bounds = benilla_formats::M2Bounds {
        sphere_radius: 0.5,
        bbox_min: [-0.25; 3],
        bbox_max: [0.25; 3],
        vert_max_from_origin: 0.5,
        ring_footprint: 0.5,
        pivot_z: None,
        stand_box_z: 0.5,
        swim_pivot_drop: 0.,
    };
    for origin in [
        Vec3::ZERO,
        menilla_assets::wow_to_myth([-8894.9, -64.3797, 86.2095]),
    ] {
        let mut environment =
            PreparedEnvironment::new(Arc::new(RegionEnvironment::default())).unwrap();
        let absolute_eye = eye + origin;
        let clip = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                rotation,
                absolute_eye,
            ))
            .unwrap();
        let verdict = environment
            .sample(CameraQuery {
                eye_wow: menilla_assets::myth_to_wow(absolute_eye),
                rotation,
                clip_from_world: clip,
                projection: CameraProjection::Other,
            })
            .unwrap();
        let routing =
            routing_frame(&environment, &verdict, &camera, rotation, eye, origin).unwrap();
        for (offset, visible) in [
            (Vec3::new(0., 0., -3.), true),
            (Vec3::new(0., 0., 3.), false),
            (Vec3::new(20., 0., -3.), false),
        ] {
            let at = eye + offset;
            let (policy, room, _) = routing
                .policy(Mat4::from_translation(at), Some(&bounds), None, 1)
                .unwrap();
            assert_eq!(
                policy.visible, visible,
                "origin={origin:?}, offset={offset:?}"
            );
            assert_eq!(room.sampled_at(), at + origin);
        }
    }
}
