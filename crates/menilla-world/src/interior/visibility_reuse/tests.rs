use super::*;
use menilla_assets::{
    environment_data::RegionEnvironment,
    source_wmo_portal::{
        Aabb, PreparedEnvironment, WmoRoom,
        visibility::{PieceLane, PieceVerdict, VisibilityFrame},
    },
};
use std::sync::Arc;

struct Fixture {
    scene: SceneVisibilityMemo,
    binding: PartWriterMemo,
    last_world: Option<Affine3A>,
    last_placement: Option<PlacementId>,
    last_groups: Option<Vec<u16>>,
    verdict: Option<PieceVerdict>,
    query: CameraQuery,
    frame: CameraVerdict,
    world: Affine3A,
    origin: Vec3,
    generation: u32,
}
impl Fixture {
    fn new() -> Self {
        let query = CameraQuery {
            eye_wow: [0.; 3],
            rotation: Quat::IDENTITY,
            clip_from_world: Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.),
            projection: CameraProjection::Perspective {
                fov_y: 45f32.to_radians(),
                aspect: 1.,
                near: 0.1,
            },
        };
        let mut prepared =
            PreparedEnvironment::new(Arc::new(RegionEnvironment::default())).unwrap();
        let mut frame = prepared.sample(query).unwrap();
        frame.windows = ExteriorWindows::Windows(vec![[-1., -1., 1., 1.]]);
        Self {
            scene: SceneVisibilityMemo::default(),
            binding: PartWriterMemo::default(),
            last_world: None,
            last_placement: None,
            last_groups: None,
            verdict: None,
            query,
            frame,
            world: Affine3A::from_translation(Vec3::new(0., 0., -3.)),
            origin: Vec3::ZERO,
            generation: 1,
        }
    }
    fn evaluate(
        &mut self,
        placement: Option<PlacementId>,
        groups: Option<&[u16]>,
        exterior: bool,
    ) -> (PieceVerdict, bool) {
        let (epoch, scene_still) =
            self.scene
                .observe(self.query, &self.frame, self.origin, self.generation);
        let key = self.scene.part_key(self.generation, placement, &self.frame.windows);
        let mut absolute = self.world;
        absolute.translation += myth::math::Vec3A::from(self.origin);
        let moved = self.last_world != Some(absolute);
        if self.last_placement != placement || self.last_groups.as_deref() != groups {
            self.binding.invalidate();
        }
        let common = super::super::PartGate::default();
        let reused = self.binding.can_reuse(epoch, !moved, common, || key) && self.verdict.is_some();
        self.last_world = Some(absolute);
        self.last_placement = placement;
        self.last_groups = groups.map(<[u16]>::to_vec);
        let frame = VisibilityFrame::new(&self.frame, self.query.clip_from_world);
        let bounds = Aabb::from_min_max(Vec3::splat(-0.25), Vec3::splat(0.25));
        let full = frame.piece(
            placement.zip(groups),
            PieceLane::Model,
            exterior,
            &absolute,
            Some(&bounds),
        );
        let cached = if reused { self.verdict.unwrap() } else { full };
        assert_eq!(
            cached, full,
            "the cached route must equal the actual full source query"
        );
        self.verdict = Some(cached);
        if reused {
            self.binding.accept_scene(epoch);
        } else if key.can_remember(scene_still) && !moved {
            self.binding.remember(epoch, key, common, cached.visible(), u64::from(cached.visible()));
        } else {
            self.binding.invalidate();
        }
        (cached, reused)
    }
}

#[test]
fn still_inputs_reuse_but_actual_transform_and_camera_changes_rejudge_the_bound() {
    let mut f = Fixture::new();
    assert!(f.evaluate(None, None, true).0.visible());
    f.evaluate(None, None, true);
    assert!(f.evaluate(None, None, true).1);
    f.world = Affine3A::from_translation(Vec3::new(30., 0., -3.));
    let (hidden, reused) = f.evaluate(None, None, true);
    assert!(!hidden.visible() && !reused);
    f.query.eye_wow = menilla_assets::myth_to_wow(Vec3::new(30., 0., 0.));
    f.query.clip_from_world = Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.)
        * Mat4::from_translation(Vec3::new(-30., 0., 0.));
    let (visible, reused) = f.evaluate(None, None, true);
    assert!(
        visible.visible() && !reused,
        "same-frame local camera teleport must wake the part"
    );
    f.query.rotation = Quat::from_rotation_y(std::f32::consts::PI);
    f.query.clip_from_world = Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.)
        * Mat4::from_quat(f.query.rotation.inverse())
        * Mat4::from_translation(Vec3::new(-30., 0., 0.));
    assert!(!f.evaluate(None, None, true).0.visible());
}

#[test]
fn closed_windows_late_resident_pvs_group_fog_and_camera_claim_are_live_inputs() {
    let mut f = Fixture::new();
    let placement = PlacementId(2);
    assert!(f.evaluate(Some(placement), Some(&[0]), true).0.visible());
    f.evaluate(Some(placement), Some(&[0]), true);
    assert!(f.evaluate(Some(placement), Some(&[0]), true).1);
    f.frame.windows = ExteriorWindows::Windows(vec![]);
    assert!(!f.evaluate(Some(placement), Some(&[0]), true).0.visible());
    f.frame.claim = Some(InteriorClaim {
        room: WmoRoom {
            instance: placement,
            group: 0,
        },
        exterior_visible: false,
    });
    assert!(
        f.evaluate(Some(placement), Some(&[0]), true).0.visible(),
        "the camera's building bypasses its exterior windows"
    );
    f.frame.placements.push(PlacementPvs {
        id: placement,
        visible: vec![false, true],
        interior_fog: vec![true, false],
        liquid_visited: vec![false, false],
        iters: 1,
    });
    f.generation += 1;
    let (hidden, reused) = f.evaluate(Some(placement), Some(&[0]), true);
    assert!(!hidden.visible() && !reused);
    assert_eq!(hidden.interior_fog, Some(true));
    let (visible, reused) = f.evaluate(Some(placement), Some(&[1]), true);
    assert!(visible.visible() && !reused);
    assert_eq!(visible.interior_fog, Some(false));
    f.frame.placements[0].interior_fog[1] = true;
    assert_eq!(
        f.evaluate(Some(placement), Some(&[1]), true).0.interior_fog,
        Some(true)
    );
    f.frame.placements[0].visible[1] = false;
    assert!(!f.evaluate(Some(placement), Some(&[1]), true).0.visible());
}

#[test]
fn projection_origin_residency_and_new_part_have_no_prior_verdict_to_borrow() {
    let mut f = Fixture::new();
    f.world = Affine3A::from_translation(Vec3::new(2., 0., -3.));
    assert!(!f.evaluate(None, None, true).0.visible());
    f.query.projection = CameraProjection::Perspective {
        fov_y: 100f32.to_radians(),
        aspect: 1.,
        near: 0.1,
    };
    f.query.clip_from_world = Mat4::perspective_rh(100f32.to_radians(), 1., 0.1, 100.);
    assert!(f.evaluate(None, None, true).0.visible());
    f.evaluate(None, None, true);
    assert!(f.evaluate(None, None, true).1);
    f.origin = menilla_assets::wow_to_myth([-8894.9, -64.3797, 86.2095]);
    assert!(!f.evaluate(None, None, true).1);
    f.generation += 1;
    assert!(!f.evaluate(None, None, true).1);
    // bind/redress constructs a new part verdict, even when its inherited inputs
    // match the previous batch. A new authored bound is queried, never recycled.
    f.verdict = None;
    f.binding.invalidate();
    assert!(!f.evaluate(None, None, true).1);
    assert!(f.evaluate(None, None, true).1);
    f.scene.invalidate();
    assert!(!f.evaluate(None, None, true).1);
}

#[test]
fn unrestricted_model_gate_reuses_current_verdict_while_camera_moves() {
    let mut f = Fixture::new();
    f.frame.windows = ExteriorWindows::Unrestricted;
    f.evaluate(None, None, true);
    f.evaluate(None, None, true);
    for index in 1..8 {
        f.query.eye_wow = [index as f32 * 50., -20., 12.];
        f.query.rotation = Quat::from_rotation_y(index as f32 * 0.4);
        f.query.projection = CameraProjection::Other;
        f.query.clip_from_world = Mat4::perspective_rh(80f32.to_radians(), 1.7, 0.3, 100.)
            * Mat4::from_quat(f.query.rotation.inverse());
        let (verdict, reused) = f.evaluate(None, None, true);
        assert!(verdict.visible() && reused);
    }
    // Entering a windowed gate restores the camera-dependent full query.
    f.frame.windows = ExteriorWindows::Windows(vec![[-1., -1., 1., 1.]]);
    assert!(!f.evaluate(None, None, true).1);
    f.evaluate(None, None, true);
    assert!(f.evaluate(None, None, true).1);
    f.query.clip_from_world = Mat4::perspective_rh(45f32.to_radians(), 1., 0.1, 100.);
    let (verdict, reused) = f.evaluate(None, None, true);
    assert!(verdict.visible() && !reused);
    f.frame.windows = ExteriorWindows::Unrestricted;
    assert!(!f.evaluate(None, None, true).1);
}

#[test]
fn unrestricted_model_gate_retains_live_portal_fog_and_row_inputs() {
    let mut f = Fixture::new();
    f.frame.windows = ExteriorWindows::Unrestricted;
    let placement = PlacementId(17);
    f.frame.placements.push(PlacementPvs {
        id: placement,
        visible: vec![true],
        interior_fog: vec![false],
        liquid_visited: vec![false],
        iters: 1,
    });
    f.evaluate(Some(placement), Some(&[0]), true);
    f.evaluate(Some(placement), Some(&[0]), true);
    f.query.rotation = Quat::from_rotation_y(1.);
    assert!(f.evaluate(Some(placement), Some(&[0]), true).1);
    f.frame.placements.insert(
        0,
        PlacementPvs {
            id: PlacementId(98),
            visible: vec![true],
            interior_fog: vec![true],
            liquid_visited: vec![false],
            iters: 1,
        },
    );
    let (part, reused) = f.evaluate(Some(placement), Some(&[0]), true);
    assert!(part.visible() && reused);
    assert_eq!(part.interior_fog, Some(false));
    f.frame.placements.remove(0);
    assert!(f.evaluate(Some(placement), Some(&[0]), true).1);
    f.frame.placements[0].visible[0] = false;
    let (verdict, reused) = f.evaluate(Some(placement), Some(&[0]), true);
    assert!(!verdict.visible() && !reused);
    f.frame.placements[0].interior_fog[0] = true;
    let (verdict, reused) = f.evaluate(Some(placement), Some(&[0]), true);
    assert_eq!(verdict.interior_fog, Some(true));
    assert!(!reused);
    f.frame.claim = Some(InteriorClaim {
        room: WmoRoom {
            instance: placement,
            group: 0,
        },
        exterior_visible: false,
    });
    assert!(f.evaluate(Some(placement), Some(&[0]), true).1);
    f.origin = Vec3::X;
    assert!(!f.evaluate(Some(placement), Some(&[0]), true).1);
    f.generation += 1;
    assert!(!f.evaluate(Some(placement), Some(&[0]), true).1);
    f.world = Affine3A::from_translation(Vec3::new(0., 0., -4.));
    assert!(!f.evaluate(Some(placement), Some(&[0]), true).1);
    f.evaluate(Some(placement), Some(&[0]), true);
    let common = super::super::PartGate::default();
    let key = f.scene.part_key(f.generation, Some(placement), &f.frame.windows);
    assert!(f.binding.can_reuse(f.scene.epoch, true, common, || key));
    assert!(!f.binding.can_reuse(
        f.scene.epoch,
        true,
        super::super::PartGate {
            alpha: 0.5,
            ..common
        },
        || key,
    ));
}


#[test]
fn unlinked_outdoor_parts_keep_their_verdict_through_unrelated_portal_changes() {
    let mut f = Fixture::new();
    f.frame.windows = ExteriorWindows::Unrestricted;
    f.frame.placements.push(PlacementPvs {
        id: PlacementId(17),
        visible: vec![true],
        interior_fog: vec![false],
        liquid_visited: vec![false],
        iters: 1,
    });
    f.evaluate(None, None, true);
    f.evaluate(None, None, true);
    for group_visible in [false, true, false] {
        f.query.rotation *= Quat::from_rotation_y(0.4);
        f.frame.placements[0].visible[0] = group_visible;
        f.frame.placements[0].interior_fog[0] = !group_visible;
        let previous_epoch = f.scene.epoch;
        let (part, reused) = f.evaluate(None, None, true);
        assert_ne!(previous_epoch, f.scene.epoch);
        assert!(part.visible() && reused);
        assert_eq!(part.interior_fog, None);
    }

    f.frame.windows = ExteriorWindows::Windows(Vec::new());
    let (hidden, reused) = f.evaluate(None, None, true);
    assert!(!hidden.visible() && !reused);
    f.frame.windows = ExteriorWindows::Unrestricted;
    let (shown, reused) = f.evaluate(None, None, true);
    assert!(shown.visible() && !reused);
    assert!(f.evaluate(None, None, true).1);
    f.generation += 1;
    assert!(!f.evaluate(None, None, true).1);
}
