use super::*;
/// `CameraShakes.dbc` row 1, the kodo's footstep, verbatim.
const FOOTSTEP_1: CameraShake = CameraShake {
    id: 1,
    shake_type: 1,
    direction: 2,
    amplitude: 2.0,
    frequency: 3.0,
    duration: 0.4,
    phase: 0.06,
    coefficient: 1.0,
};
/// Row 2, the giants' and dragons' footstep.
const FOOTSTEP_2: CameraShake = CameraShake {
    amplitude: 7.0,
    ..FOOTSTEP_1
};

fn at(row: CameraShake, pos: Vec3) -> CameraShakes {
    let mut s = CameraShakes::default();
    s.add(row, pos, 0.0);
    s
}

/// The signed vertical offset a shake produces, with the eye at `d` yards from it.
fn vertical(row: CameraShake, d: f32, t: f32) -> f32 {
    at(row, Vec3::ZERO).evaluate(Vec3::X * d, 0.0, t, false).y
}

/// Row 1 opens at `sin(2π·3·0.06) = +0.905`, so a footstep kicks the eye up first.
#[test]
fn phase_is_a_time_preroll_and_the_first_kick_is_upward() {
    let expected = (2.0 / 36.0) * (TAU * 3.0 * 0.06).sin() * (-0.06f32).exp();
    let got = vertical(FOOTSTEP_1, 0.0, 0.0);
    assert!((got - expected).abs() < 1e-6, "{got} vs {expected}");
    assert!(got > 0.0, "the first kick is UP, not down: {got}");
    let as_angle = (2.0 / 36.0) * 0.06f32.sin();
    assert!(got > as_angle * 10.0, "phase must not be read as an angle");
}

#[test]
fn phase_shortens_the_life() {
    let mut s = at(FOOTSTEP_1, Vec3::ZERO);
    // 0.33 + 0.06 = 0.39 < 0.4: alive.
    assert!(s.evaluate(Vec3::ZERO, 0.0, 0.33, false).y != 0.0);
    assert_eq!(s.live.len(), 1);
    // 0.35 + 0.06 = 0.41 >= 0.4: gone.
    assert_eq!(s.evaluate(Vec3::ZERO, 0.0, 0.35, false), Vec3::ZERO);
    assert!(s.live.is_empty(), "retired at duration − phase");
}

#[test]
fn duration_is_a_cutoff_not_a_taper() {
    let undecayed = CameraShake {
        shake_type: 0,
        phase: 0.0,
        duration: 1.0,
        frequency: 0.25, // a quarter cycle at t = 1: the sine's peak
        ..FOOTSTEP_1
    };
    let last = vertical(undecayed, 0.0, 0.999);
    let peak = 2.0 / 36.0;
    assert!(
        (last - peak).abs() < 1e-3,
        "no taper: {last} should still be ~{peak}"
    );
    assert_eq!(
        vertical(undecayed, 0.0, 1.0),
        0.0,
        "and then it is simply gone"
    );
}

#[test]
fn the_decay_switch_is_one_bit() {
    let t = 0.2;
    let decayed = vertical(FOOTSTEP_1, 0.0, t);
    let plain = vertical(
        CameraShake {
            shake_type: 0,
            ..FOOTSTEP_1
        },
        0.0,
        t,
    );
    let ratio = decayed / plain;
    let expected = (-(t + 0.06)).exp();
    assert!(
        (ratio - expected).abs() < 1e-5,
        "base-e decay on the full elapsed (phase included): {ratio} vs {expected}"
    );
}

#[test]
fn the_distance_falloff_culls_without_retiring() {
    let near = vertical(FOOTSTEP_2, 0.0, 0.0);
    assert_eq!(
        vertical(FOOTSTEP_2, 9.0, 0.0),
        near,
        "≤ 9 yd is full strength"
    );
    let far = vertical(FOOTSTEP_2, 18.0, 0.0);
    assert!(
        (far / near - 0.7f32).abs() < 1e-5,
        "one 9-yd span out = ×0.7, got {}",
        far / near
    );
    let mut s = at(FOOTSTEP_2, Vec3::ZERO);
    assert_eq!(s.evaluate(Vec3::X * 81.0, 0.0, 0.0, false), Vec3::ZERO);
    assert_eq!(s.live.len(), 1, "culled, not retired");
}

#[test]
fn same_axis_shakes_do_not_sum() {
    let mut s = CameraShakes::default();
    s.add(FOOTSTEP_1, Vec3::ZERO, 0.0); // amplitude 2
    s.add(FOOTSTEP_2, Vec3::ZERO, 0.0); // amplitude 7, wins
    let both = s.evaluate(Vec3::ZERO, 0.0, 0.0, false).y;
    let alone = vertical(FOOTSTEP_2, 0.0, 0.0);
    assert!(
        (both - alone).abs() < 1e-6,
        "the loser is dropped, not added: {both} vs {alone}"
    );
    let mut t = CameraShakes::default();
    t.add(FOOTSTEP_1, Vec3::ZERO, 0.0);
    t.add(FOOTSTEP_1, Vec3::X * 40.0, 0.0); // same row, farther: a smaller key
    assert_eq!(t.evaluate(Vec3::ZERO, 0.0, 0.0, false).y, alone / 3.5);
}

/// 2 is up, 0 is forward, 1 is left, so turning rotates an in-flight horizontal shake.
#[test]
fn direction_selects_the_body_frame_axis() {
    let up = at(FOOTSTEP_1, Vec3::ZERO).evaluate(Vec3::ZERO, 0.0, 0.0, false);
    assert!(
        up.x.abs() < 1e-7 && up.z.abs() < 1e-7 && up.y > 0.0,
        "{up:?}"
    );

    let surge = CameraShake {
        direction: 0,
        ..FOOTSTEP_1
    };
    // Yaw 0: Bevy forward is −Z.
    let f = at(surge, Vec3::ZERO).evaluate(Vec3::ZERO, 0.0, 0.0, false);
    assert!(f.y.abs() < 1e-7 && f.x.abs() < 1e-6 && f.z < 0.0, "{f:?}");
    // Yaw +90°: forward becomes −X.
    let turned =
        at(surge, Vec3::ZERO).evaluate(Vec3::ZERO, std::f32::consts::FRAC_PI_2, 0.0, false);
    assert!(turned.z.abs() < 1e-6 && turned.x < 0.0, "{turned:?}");

    let sway = CameraShake {
        direction: 1,
        ..FOOTSTEP_1
    };
    let l = at(sway, Vec3::ZERO).evaluate(Vec3::ZERO, 0.0, 0.0, false);
    assert!(l.y.abs() < 1e-7 && l.z.abs() < 1e-6 && l.x < 0.0, "{l:?}");
}

#[test]
fn grouped_slots_keep_duplicates_oldest_tie_and_suspended_lifetime() {
    let first = CameraShake {
        id: 41,
        amplitude: 36.,
        frequency: 1.,
        phase: 0.25,
        duration: 1.,
        shake_type: 0,
        direction: 2,
        coefficient: 0.,
    };
    let second = CameraShake {
        id: 42,
        phase: 0.75,
        ..first
    };
    let data = ShakeData {
        presets: BTreeMap::from([(41, first), (42, second)]),
        groups: BTreeMap::from([(7, [41, 42, 41]), (8, [0, 999, 42])]),
    };
    let mut live = CameraShakes::default();
    live.add_group(7, &data, Vec3::ZERO, 0.);
    assert_eq!(live.len(), 3);
    assert_eq!(live.evaluate(Vec3::ZERO, 0., 0., false), Vec3::Y);
    assert_eq!(live.evaluate(Vec3::ZERO, 0., 10., true), Vec3::ZERO);
    assert_eq!(
        live.len(),
        3,
        "suspended source frame does not expire records"
    );
    assert_eq!(live.evaluate(Vec3::ZERO, 0., 10., false), Vec3::ZERO);
    assert!(live.is_empty());
    live.add_group(8, &data, Vec3::ZERO, 0.);
    assert_eq!(live.len(), 1, "zero and unknown presets are skipped");
    assert_eq!(live.evaluate(Vec3::ZERO, 0., 0., false), -Vec3::Y);
}
