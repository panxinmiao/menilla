//! Pinned driver defense-last and real-swing-only slowdown contracts.
use super::*;
use backend::*;

fn model(masked: bool) -> ModelAnimations {
    ModelAnimations {
        clips: [0, 16, 20, 21, 22, 23, 24, 30, 69]
            .into_iter()
            .enumerate()
            .map(|(node, anim_id)| ModelClip {
                anim_id,
                node: node * 2,
                seq_index: node,
                upper_node: masked.then_some(node * 2 + 1),
                duration: 1.,
                looping: anim_id == 0,
                move_speed: 0.,
                blend_time: 0.,
                frequency: 32768,
                variation_next: None,
                replay: (0, 0),
                clip_name: format!("seq{node}"),
            })
            .collect(),
        playable_animation_lookup: vec![],
    }
}
fn run(
    driver: &mut AnimDriver,
    player: &mut AnimationPlayer,
    transitions: &mut AnimationTransitions,
    anims: &ModelAnimations,
    requests: &[Request],
    dead: bool,
    wielded: Wielded,
) {
    run_ground_frame(
        Frame {
            entity: 1,
            movement: MovementState::default(),
            model_scale: 1.,
            walk_speed: 2.5,
            dead,
            engaged: false,
            looting: false,
            cast_hold: None,
            wielded: Some(&wielded),
            requests,
            dt: 0.,
        },
        driver,
        transitions,
        player,
        anims,
        None,
        &mut AnimRng::default(),
    )
    .unwrap();
}

#[test]
fn defense_last_and_alive_template_and_disarm_gates_match_source() {
    let anims = model(false);
    for (state, refusal, disarmed, dead, expected) in [
        (2, true, true, false, Some(30)),
        (8, true, true, false, Some(30)),
        (5, true, true, false, Some(24)),
        (3, false, false, false, Some(21)),
        (3, true, false, false, Some(69)),
        (3, false, true, false, Some(69)),
        (2, false, false, true, Some(1)),
    ] {
        let mut driver = AnimDriver::default();
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::default();
        let wielded = Wielded {
            main: Some((2, 7)),
            disarmed,
            ..Default::default()
        };
        // Source gathers the final defense independently of PlaySeq; a later
        // emote message cannot put it ahead of this phase's defense request.
        run(
            &mut driver,
            &mut player,
            &mut transitions,
            &anims,
            &[
                Request::Defense {
                    victim_state: 5,
                    no_wound_anim: false,
                },
                Request::Defense {
                    victim_state: state,
                    no_wound_anim: refusal,
                },
                Request::Emote {
                    anim_id: 69,
                    via_player: false,
                },
            ],
            dead,
            wielded,
        );
        assert_eq!(
            driver.active_anim(),
            expected,
            "state={state}, no-wound={refusal}, disarmed={disarmed}, dead={dead}"
        );
    }
}

#[test]
fn slowdown_only_touches_the_actual_swing_and_a_new_arm_resets_its_rate() {
    for masked in [false, true] {
        let anims = model(masked);
        let mut driver = AnimDriver::default();
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::default();
        run(
            &mut driver,
            &mut player,
            &mut transitions,
            &anims,
            &[Request::Swing { hit_info: 2 }, Request::SwingSlowdown],
            false,
            Wielded::default(),
        );
        let node = driver.one_shot_node(transitions.main).unwrap();
        assert_eq!(player.animation(node).unwrap().speed(), 0.5);
        // This is the observed actual player, not a dt-driven expiry fallback.
        player.animation_mut(node).unwrap().finished = true;
        run(
            &mut driver,
            &mut player,
            &mut transitions,
            &anims,
            &[
                Request::Emote {
                    anim_id: 69,
                    via_player: false,
                },
                Request::SwingSlowdown,
            ],
            false,
            Wielded::default(),
        );
        let node = driver.one_shot_node(transitions.main).unwrap();
        assert_eq!(
            player.animation(node).unwrap().speed(),
            1.,
            "a non-swing one-shot is never slowed"
        );
    }
}
