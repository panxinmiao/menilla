//! Behavioral seams from the pinned controller and stationary unit facing pump.
use super::*;
use benilla_protocol::ObjectFields;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

fn near(a: f32, b: f32) {
    assert!(wrap_pi(a - b).abs() < 2e-5, "{a} != {b}");
}
fn controlled() -> ActorFacingFrame {
    ActorFacingFrame {
        active_mover: true,
        turn_rate: PI,
        ..Default::default()
    }
}
fn input(fields: &ObjectFields, kind: EntityKind, aim: f32) -> ActorInput<'_> {
    ActorInput {
        guid: 42,
        kind,
        fields,
        position_wow: [0.; 3],
        orientation: aim,
    }
}
fn motion(flags: u32) -> MovementState {
    MovementState {
        flags,
        speed: 7.,
        ..Default::default()
    }
}

#[test]
fn all_ground_directions_keep_the_source_gait_and_countertwist_the_display_body() {
    let fields = ObjectFields::from_pairs(&[(46, 8)]);
    // Expected lower-body offsets are a movement contract, independent of the
    // animation selector: there is no invented ground Strafe animation.
    for (flags, want) in [
        (f::FORWARD, 0.),
        (f::BACKWARD, 0.),
        (f::STRAFE_LEFT, FRAC_PI_2),
        (f::STRAFE_RIGHT, -FRAC_PI_2),
        (f::FORWARD | f::STRAFE_LEFT, FRAC_PI_4),
        (f::FORWARD | f::STRAFE_RIGHT, -FRAC_PI_4),
        (f::BACKWARD | f::STRAFE_LEFT, -FRAC_PI_4),
        (f::BACKWARD | f::STRAFE_RIGHT, FRAC_PI_4),
        (f::STRAFE_LEFT | f::STRAFE_RIGHT, 0.),
    ] {
        let mut body = Locomotion::new(0.);
        let got = body.update(
            input(&fields, EntityKind::Player, 0.),
            controlled(),
            motion(flags),
            1.,
        );
        near(got.body_yaw, want);
        near(got.yaw_gap, -want);
        assert_eq!(
            got.animation_flags, flags,
            "body display never rewrites movement axes"
        );
        near(got.aim, 0.);
    }
}

#[test]
fn left_right_flip_crosses_the_front_and_the_airborne_word_is_not_relatched() {
    let fields = ObjectFields::default();
    let mut body = Locomotion::new(0.);
    body.update(
        input(&fields, EntityKind::Player, 0.),
        controlled(),
        motion(f::STRAFE_LEFT),
        1.,
    );
    let flip = body.update(
        input(&fields, EntityKind::Player, 0.),
        controlled(),
        motion(f::STRAFE_RIGHT),
        // exp(-17.26*.05) < .5: this source easing step has crossed
        // the front, rather than the .04s step just before that crossing.
        0.05,
    );
    assert!(
        flip.body_yaw.abs() < FRAC_PI_2,
        "the source aim-relative fold goes through the front"
    );
    assert!(flip.body_yaw < 0.);
    let flags = f::FALLING | f::FALLING_FAR | f::BACKWARD | f::SAFE_FALL;
    let jump = body.update(
        input(&fields, EntityKind::Player, 1.),
        controlled(),
        motion(flags),
        0.,
    );
    assert_eq!(
        jump.animation_flags, flags,
        "canonical controller already froze takeoff axes"
    );
    near(jump.body_yaw, 1.);
    near(jump.yaw_gap, 0.);
}

#[test]
fn stationary_turns_use_body_motion_and_the_real_mover_chase_rate() {
    let fields = ObjectFields::default();
    let mut body = Locomotion::new(0.);
    let steering = ActorFacingFrame {
        steering: true,
        ..controlled()
    };
    let held = body.update(
        input(&fields, EntityKind::Player, 1.),
        steering,
        motion(f::TURN_LEFT),
        0.1,
    );
    near(held.body_yaw, 0.);
    assert_eq!(
        held.animation_flags & (f::TURN_LEFT | f::TURN_RIGHT),
        0,
        "held turn keys do not shuffle an unmoving body"
    );
    let ceiling = body.update(
        input(&fields, EntityKind::Player, 2.),
        steering,
        motion(0),
        0.,
    );
    near(ceiling.body_yaw, 2. - FRAC_PI_2);
    near(ceiling.yaw_gap, FRAC_PI_2);
    assert_eq!(ceiling.animation_flags & f::TURN_LEFT, f::TURN_LEFT);
    let before = ceiling.body_yaw;
    let release = body.update(
        input(&fields, EntityKind::Player, 2.),
        ActorFacingFrame {
            turn_rate: 0.5,
            ..controlled()
        },
        motion(0),
        0.01,
    );
    near(release.body_yaw, before + 0.04);
    assert_eq!(release.animation_flags & f::TURN_LEFT, f::TURN_LEFT);
}

#[test]
fn swimming_snaps_aim_but_pitches_only_with_forward_or_backward() {
    let fields = ObjectFields::default();
    let mut body = Locomotion::new(0.);
    let facts = ActorFacingFrame {
        pitch: 0.4,
        ..controlled()
    };
    let swim = body.update(
        input(&fields, EntityKind::Player, 0.7),
        facts,
        motion(f::SWIMMING | f::FORWARD | f::STRAFE_LEFT),
        0.01,
    );
    near(swim.body_yaw, 0.7);
    near(swim.yaw_gap, 0.);
    assert!(rotation(&swim, swim.animation_flags, 0.4).abs_diff_eq(
        Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.4),
        1e-6
    ));
    assert!(rotation(&swim, f::SWIMMING | f::STRAFE_LEFT, 0.4)
        .abs_diff_eq(Quat::from_rotation_y(0.7), 1e-6));
}

#[test]
fn remote_player_shuffle_uses_the_canonical_step_and_never_a_render_frame_guess() {
    let fields = ObjectFields::from_pairs(&[(46, 8)]);
    let mut body = Locomotion::new(0.);
    let snap = body.update(
        input(&fields, EntityKind::Player, 1.),
        ActorFacingFrame::default(),
        motion(0),
        0.01,
    );
    near(snap.body_yaw, 1.);
    assert_eq!(
        snap.facing_step, None,
        "raw packet snaps are not extrapolation steps"
    );
    let reconcile = body.update(
        input(&fields, EntityKind::Player, 1.2),
        ActorFacingFrame {
            remote_facing_step: Some(0.2),
            ..Default::default()
        },
        motion(0),
        0.01,
    );
    near(reconcile.facing_step.unwrap(), 0.2);
    near(reconcile.yaw_gap, 0.);
}

#[test]
fn remote_strafe_uses_real_delta_while_the_controlled_body_uses_virtual_delta() {
    let fields = ObjectFields::from_pairs(&[(46, 8)]);
    let mut remote = Locomotion::new(0.);
    let got = remote.update(
        input(&fields, EntityKind::Player, 0.),
        ActorFacingFrame {
            real_dt: 1.,
            ..Default::default()
        },
        motion(f::STRAFE_LEFT),
        0.,
    );
    near(got.body_yaw, FRAC_PI_2);
    let mut controlled_body = Locomotion::new(0.);
    let held = controlled_body.update(
        input(&fields, EntityKind::Player, 0.),
        ActorFacingFrame {
            real_dt: 1.,
            ..controlled()
        },
        motion(f::STRAFE_LEFT),
        0.,
    );
    near(held.body_yaw, 0.);
}

#[test]
fn stationary_npc_goal_priority_keeps_missing_target_ahead_of_interaction() {
    let fields = ObjectFields::from_pairs(&[(16, 99)]);
    let facts = ActorFacingFrame {
        interacting: true,
        self_position_wow: Some([0., 3., 7.]),
        target_position_wow: Some([-3., 0., 0.]),
        ..Default::default()
    };
    near(
        display_goal(input(&fields, EntityKind::Unit, 0.3), facts).0,
        PI,
    );
    assert_eq!(
        display_goal(input(&fields, EntityKind::Unit, 0.3), facts).1,
        "target"
    );
    let missing = ActorFacingFrame {
        target_position_wow: None,
        ..facts
    };
    assert_eq!(
        display_goal(input(&fields, EntityKind::Unit, 0.3), missing),
        (0.3, "raw")
    );
    let coincident = ActorFacingFrame {
        target_position_wow: Some([0.; 3]),
        ..facts
    };
    near(
        display_goal(input(&fields, EntityKind::Unit, 0.3), coincident).0,
        FRAC_PI_2,
    );
    assert_eq!(
        display_goal(input(&fields, EntityKind::Unit, 0.3), coincident).1,
        "interact"
    );
    for extra in [(138, 1), (46, 0x40000), (148, 5)] {
        let pinned = ObjectFields::from_pairs(&[(16, 99), extra]);
        assert_eq!(
            display_goal(
                input(&pinned, EntityKind::Unit, 0.3),
                ActorFacingFrame {
                    emote_flags: Some(0),
                    ..facts
                }
            ),
            (0.3, "raw")
        );
    }
    let unknown = ObjectFields::from_pairs(&[(16, 99), (148, 5)]);
    assert_eq!(
        display_goal(input(&unknown, EntityKind::Unit, 0.3), facts).1,
        "target",
        "unknown emote rows suppress nothing"
    );
}

#[test]
fn queued_raw_facing_retains_filter_and_moving_releases_it() {
    let fields = ObjectFields::default();
    let mut body = Locomotion::new(0.);
    let facts = ActorFacingFrame::default();
    let first = body.update(input(&fields, EntityKind::Unit, 1.), facts, motion(0), 0.);
    near(first.body_yaw, 0.);
    let second = body.update(input(&fields, EntityKind::Unit, 1.), facts, motion(0), 0.);
    near(second.body_yaw, 0.5);
    assert_eq!(second.facing_step, Some(0.5));
    let queued = body.update(input(&fields, EntityKind::Unit, 2.), facts, motion(0), 0.);
    near(queued.body_yaw, 1.0625);
    let moved = body.update(
        input(&fields, EntityKind::Unit, 2.),
        facts,
        motion(f::FORWARD),
        0.,
    );
    near(moved.body_yaw, 2.);
    assert!(body.display.is_none());
    let reseed = body.update(input(&fields, EntityKind::Unit, 1.), facts, motion(0), 0.);
    near(reseed.body_yaw, 2.);
    let reverse = body.update(input(&fields, EntityKind::Unit, 1.), facts, motion(0), 1.);
    near(reverse.body_yaw, 1.5);
    assert!(reverse.facing_step.unwrap() < 0.);
}

#[test]
fn mounted_twist_disarms_spine_only_and_fresh_locals_restore_unarmed_channels() {
    use benilla_formats::{Skeleton, SkeletonBone};
    use menilla_assets::source_pose::{apply_twist_with_mount, compose, rest_locals};
    let skeleton = Skeleton {
        bones: vec![
            SkeletonBone {
                parent: -1,
                pivot: [0.; 3],
                key_bone: 4,
                billboard: None,
                parent_arm: None,
            },
            SkeletonBone {
                parent: 0,
                pivot: [0., 0., 1.],
                key_bone: 6,
                billboard: None,
                parent_arm: None,
            },
        ],
    };
    let mut locals = rest_locals(&skeleton);
    apply_twist_with_mount(&skeleton, &mut locals, FRAC_PI_2, true);
    let mounted = compose(&skeleton, &locals).unwrap();
    let (_, spine, _) = mounted[0].to_scale_rotation_translation();
    let (_, head, _) = mounted[1].to_scale_rotation_translation();
    assert!(spine.abs_diff_eq(Quat::IDENTITY, 1e-6));
    assert!(head.abs_diff_eq(Quat::from_rotation_z(FRAC_PI_4), 1e-6));
    let mut locals = rest_locals(&skeleton);
    apply_twist_with_mount(&skeleton, &mut locals, 0., false);
    assert!(compose(&skeleton, &locals).unwrap()[1]
        .to_scale_rotation_translation()
        .1
        .abs_diff_eq(Quat::IDENTITY, 1e-6));
}
