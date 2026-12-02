use super::*;
use serde_json::{Value, json};
fn clip(id: u16, node: usize, upper: bool) -> ModelClip {
    ModelClip {
        anim_id: id,
        seq_index: node,
        node: node * 2,
        upper_node: upper.then_some(node * 2 + 1),
        looping: matches!(id, 0 | 4 | 5 | 25),
        duration: 1.,
        move_speed: if id == 5 { 7. } else { 2.5 },
        blend_time: 0.2,
        frequency: 32768,
        variation_next: None,
        replay: (0, 0),
        clip_name: format!("seq{node}"),
    }
}
fn model(upper: bool) -> ModelAnimations {
    ModelAnimations {
        clips: [0, 1, 4, 5, 16, 25]
            .into_iter()
            .enumerate()
            .map(|(n, id)| clip(id, n, upper))
            .collect(),
        playable_animation_lookup: vec![],
    }
}
fn frame<'a>(movement: MovementState, requests: &'a [Request]) -> Frame<'a> {
    Frame {
        entity: 1,
        movement,
        model_scale: 1.,
        walk_speed: 2.5,
        dead: false,
        engaged: false,
        looting: false,
        cast_hold: None,
        wielded: None,
        requests,
        dt: 0.016,
    }
}

#[test]
fn death_stamp_uses_the_selected_variation_duration_and_explicit_source_time() {
    let mut animations = model(false);
    let mut other = clip(1, 20, false);
    other.duration = 3.;
    other.frequency = 32768;
    animations.clips.push(other);
    let (mut driver, mut transitions, mut player, mut rng) = (
        AnimDriver::default(),
        AnimationTransitions::default(),
        AnimationPlayer::default(),
        AnimRng::default(),
    );
    driver.set_source_time(100.);
    run_ground_frame(
        frame(Default::default(), &[]),
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    assert!(driver.take_death_stamp().is_none());
    let mut dead = frame(Default::default(), &[]);
    dead.dead = true;
    driver.set_source_time(200.25);
    run_ground_frame(
        dead,
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    let armed = transitions.get_main_animation().unwrap();
    let duration = animations
        .clips
        .iter()
        .find(|c| c.node == armed)
        .unwrap()
        .duration;
    assert!([1., 3.].contains(&duration));
    assert!(driver.take_death_stamp().is_none());
    // A backend's early finished flag or a huge capped delta is not the source
    // deadline. Only the caller's actual Time.elapsed_secs() crosses it.
    player.active.get_mut(&armed).unwrap().finished = true;
    driver.set_source_time(200.5);
    let mut dead = frame(Default::default(), &[]);
    dead.dead = true;
    dead.dt = 100.;
    run_ground_frame(
        dead,
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    assert!(driver.take_death_stamp().is_none());
    let end = 200.25 + duration;
    driver.set_source_time(end);
    let mut dead = frame(Default::default(), &[]);
    dead.dead = true;
    run_ground_frame(
        dead,
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    assert_eq!(driver.take_death_stamp(), Some(end));
    assert!(
        driver.take_death_stamp().is_none(),
        "one source stamp edge per armed Death pass"
    );
}

#[test]
fn streamed_dead_and_missing_clip_stamp_now_but_witnessed_loop_still_waits_its_span() {
    for animations in [
        model(false),
        ModelAnimations {
            clips: vec![],
            playable_animation_lookup: vec![],
        },
    ] {
        let (mut driver, mut transitions, mut player, mut rng) = (
            AnimDriver::default(),
            AnimationTransitions::default(),
            AnimationPlayer::default(),
            AnimRng::default(),
        );
        driver.set_source_time(500.);
        let mut dead = frame(Default::default(), &[]);
        dead.dead = true;
        run_ground_frame(
            dead,
            &mut driver,
            &mut transitions,
            &mut player,
            &animations,
            None,
            &mut rng,
        )
        .unwrap();
        assert_eq!(driver.take_death_stamp(), Some(500.));
    }
    let mut animations = model(false);
    animations
        .clips
        .iter_mut()
        .find(|c| c.anim_id == 1)
        .unwrap()
        .looping = true;
    let (mut driver, mut transitions, mut player, mut rng) = (
        AnimDriver::default(),
        AnimationTransitions::default(),
        AnimationPlayer::default(),
        AnimRng::default(),
    );
    driver.set_source_time(10.);
    run_ground_frame(
        frame(Default::default(), &[]),
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    let mut dead = frame(Default::default(), &[]);
    dead.dead = true;
    run_ground_frame(
        dead,
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    assert!(driver.take_death_stamp().is_none());
    let armed = transitions.get_main_animation().unwrap();
    assert!(!player.active[&armed].is_finished());
    driver.set_source_time(11.);
    let mut dead = frame(Default::default(), &[]);
    dead.dead = true;
    run_ground_frame(
        dead,
        &mut driver,
        &mut transitions,
        &mut player,
        &animations,
        None,
        &mut rng,
    )
    .unwrap();
    assert_eq!(
        driver.take_death_stamp(),
        Some(11.),
        "source deadline settles even a looping selected Death"
    );
}

#[test]
fn matches_318_independently_executed_pinned_source_cases() {
    let reference: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/creature_animation/reference.json"
    ))
    .unwrap();
    for (i, c) in reference["cases"].as_array().unwrap().iter().enumerate() {
        let n = |key: &str| c[key].as_u64().unwrap() as u16;
        let f = |key: &str| c[key].as_f64().unwrap() as f32;
        let actual = match c["kind"].as_str().unwrap() {
            "gait" => {
                let flags = c["expected"][0].as_u64().unwrap() as u32;
                let state = MovementState {
                    flags,
                    speed: f("speed"),
                    ..Default::default()
                };
                json!([
                    flags,
                    select::base_candidates(
                        &state,
                        2.5,
                        c["ready"].as_u64().map(|v| v as u16),
                        None,
                        None
                    )
                    .as_slice()
                ])
            }
            "weapon" => {
                let weapon = c["cls"].as_u64().map(|v| (v as u8, n("sub") as u8));
                json!([
                    select::swing_anim_main(weapon),
                    select::swing_anim_off(weapon),
                    select::ready_anim(weapon)
                ])
            }
            "route" => {
                let flags = c["expected"][0].as_u64().unwrap() as u32;
                json!([
                    flags,
                    match select::route_oneshot(n("anim"), flags, 0) {
                        select::OneShotRoute::Masked => 1,
                        select::OneShotRoute::FullBody => 0,
                    }
                ])
            }
            "rate" => {
                let mut clip = clip(n("anim"), 0, false);
                clip.move_speed = f("move");
                json!(select::playback_rate(&clip, 7., f("scale")).to_bits())
            }
            "variation" => {
                let animations = ModelAnimations {
                    clips: c["weights"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .enumerate()
                        .map(|(i, w)| {
                            let mut c = clip(16, i, false);
                            c.frequency = w.as_u64().unwrap() as u16;
                            c.variation_next = Some(i + 1);
                            c
                        })
                        .collect(),
                    playable_animation_lookup: vec![],
                };
                json!(animations.pick_variation(16, n("roll")).unwrap().seq_index)
            }
            "replay" => {
                let mut rng = AnimRng::default();
                json!(
                    (0..10)
                        .map(|_| rng.replay_count((n("lo") as u32, n("hi") as u32)))
                        .collect::<Vec<_>>()
                )
            }
            other => panic!("unknown case {other}"),
        };
        assert_eq!(actual, c["expected"], "source case {i}: {c}");
    }
}

#[test]
fn combat_fast_path_defers_without_restarting_and_waits_actual_finish() {
    let anims = model(true);
    let mut driver = AnimDriver::default();
    let mut player = AnimationPlayer::default();
    let mut transitions = AnimationTransitions::default();
    let mut rng = AnimRng::default();
    let swing = [Request::Swing { hit_info: 0 }];
    assert_eq!(
        run_ground_frame(
            frame(Default::default(), &swing),
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng
        )
        .unwrap(),
        Some(16)
    );
    let node = anims.find(16).unwrap().node;
    let action = player.animation_mut(node).unwrap();
    action.elapsed = 0.4;
    action.replayed = false;
    assert_eq!(
        run_ground_frame(
            frame(Default::default(), &swing),
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng
        )
        .unwrap(),
        None
    );
    let action = player.animation(node).unwrap();
    assert_eq!(action.elapsed, 0.4);
    assert_eq!(action.rate, 2.);
    assert!(!action.replayed);
    assert_eq!(driver.deferred, Some(16));
    player.animation_mut(node).unwrap().finished = true;
    assert_eq!(
        run_ground_frame(
            frame(Default::default(), &[]),
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng
        )
        .unwrap(),
        Some(16)
    );
    assert_eq!(player.animation(node).unwrap().elapsed, 0.);
}

#[test]
fn moving_swing_requires_authored_split_bone_and_keeps_gait_clock() {
    for upper in [true, false] {
        let anims = model(upper);
        let mut driver = AnimDriver::default();
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::default();
        let mut rng = AnimRng::default();
        let mv = MovementState {
            flags: move_flags::FORWARD,
            speed: 7.,
            ..Default::default()
        };
        run_ground_frame(
            frame(mv, &[]),
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng,
        )
        .unwrap();
        let gait = transitions.main.unwrap();
        player.animation_mut(gait).unwrap().elapsed = 0.3;
        let swing = [Request::Swing { hit_info: 0 }];
        let played = run_ground_frame(
            frame(mv, &swing),
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng,
        )
        .unwrap();
        assert_eq!(played, upper.then_some(16));
        assert_eq!(transitions.main, Some(gait));
        assert_eq!(player.animation(gait).unwrap().elapsed, 0.3);
        assert_eq!(driver.upper_node().is_some(), upper);
    }
}

#[test]
fn interrupted_transition_retains_source_greedy_weights_without_advancing_clocks() {
    use std::time::Duration;
    let mut player = AnimationPlayer::default();
    let mut transitions = AnimationTransitions::default();
    transitions.play(&mut player, 0, Duration::ZERO);
    transitions.advance_weights(&mut player, 0.);
    player.animation_mut(0).unwrap().elapsed = 0.6;
    transitions.play(&mut player, 1, Duration::from_secs_f32(1.));
    transitions.advance_weights(&mut player, 0.3);
    transitions.play(&mut player, 2, Duration::from_secs_f32(1.));
    transitions.advance_weights(&mut player, 0.);
    assert!((player.animation(0).unwrap().weight - 0.49).abs() < 1e-6);
    assert!((player.animation(1).unwrap().weight - 0.3).abs() < 1e-6);
    assert!((player.animation(2).unwrap().weight - 0.21).abs() < 1e-6);
    assert_eq!(player.animation(0).unwrap().elapsed, 0.6);
}

#[test]
fn source_launch_far_latch_and_landing_use_authored_brackets() {
    let mut anims = model(false);
    for (i, id) in [37, 38, 39, 40, 187, 13].into_iter().enumerate() {
        let mut c = clip(id, 20 + i, false);
        c.looping = matches!(id, 38 | 40 | 13);
        anims.clips.push(c);
    }
    let mut d = AnimDriver::default();
    let mut p = AnimationPlayer::default();
    let mut t = AnimationTransitions::default();
    let mut r = AnimRng::default();
    let mut tick = |mv: MovementState| {
        run_ground_frame(frame(mv, &[]), &mut d, &mut t, &mut p, &anims, None, &mut r).unwrap();
        d.active_anim()
    };
    assert_eq!(tick(Default::default()), Some(0));
    assert_eq!(
        tick(MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 8.,
            ..Default::default()
        }),
        Some(37)
    );
    assert_eq!(
        tick(MovementState {
            flags: move_flags::FALLING | move_flags::FALLING_FAR,
            vertical_speed: -22.,
            ..Default::default()
        }),
        Some(40)
    );
    assert_eq!(
        tick(MovementState {
            flags: move_flags::FORWARD,
            speed: 7.,
            ..Default::default()
        }),
        Some(187)
    );
    // Pinned Mode::Land clears the old gait in this phase. Gait selection is
    // evaluated on the next update (not recursively within the Land arm).
    let backward = MovementState {
        flags: move_flags::BACKWARD,
        speed: 2.5,
        ..Default::default()
    };
    assert_eq!(tick(backward), None);
    assert_eq!(tick(backward), Some(13));
}

#[test]
fn source_step_off_freezes_existing_gait_until_far_flag() {
    let mut anims = model(false);
    let mut fall = clip(40, 20, false);
    fall.looping = true;
    anims.clips.push(fall);
    let mut d = AnimDriver::default();
    let mut p = AnimationPlayer::default();
    let mut t = AnimationTransitions::default();
    let mut r = AnimRng::default();
    run_ground_frame(
        frame(Default::default(), &[]),
        &mut d,
        &mut t,
        &mut p,
        &anims,
        None,
        &mut r,
    )
    .unwrap();
    let mv = MovementState {
        flags: move_flags::FALLING,
        vertical_speed: -2.,
        ..Default::default()
    };
    run_ground_frame(frame(mv, &[]), &mut d, &mut t, &mut p, &anims, None, &mut r).unwrap();
    assert_eq!(d.active_anim(), Some(0));
    assert!(!d.jump_arc);
    run_ground_frame(
        frame(
            MovementState {
                flags: mv.flags | move_flags::FALLING_FAR,
                ..mv
            },
            &[],
        ),
        &mut d,
        &mut t,
        &mut p,
        &anims,
        None,
        &mut r,
    )
    .unwrap();
    assert_eq!(d.active_anim(), Some(40));
}
