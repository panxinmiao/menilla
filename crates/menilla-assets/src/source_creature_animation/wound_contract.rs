//! Compares the production frame transaction to independently extracted pinned
//! wound functions. The existing action backend and selectors are shared input
//! contracts, not an independent Bevy mixer or GPU-pose acceptance test.
use super::*;
use backend::*;

#[path = "reference_wound.rs"]
#[allow(
    dead_code,
    reason = "Retain the complete independent pinned wound oracle."
)]
mod reference;

fn model(upper: bool) -> ModelAnimations {
    ModelAnimations {
        clips: [0, 1, 4, 5, 8, 9, 10, 16, 25, 54]
            .into_iter()
            .enumerate()
            .map(|(i, id)| ModelClip {
                anim_id: id,
                seq_index: i,
                node: i * 2,
                upper_node: upper.then_some(i * 2 + 1),
                looping: matches!(id, 0 | 4 | 5 | 25),
                duration: 1.,
                move_speed: if id == 5 { 7. } else { 2.5 },
                blend_time: 0.2,
                frequency: 32768,
                variation_next: None,
                replay: (0, 0),
                clip_name: format!("seq{i}"),
            })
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
        engaged: true,
        looting: false,
        cast_hold: None,
        wielded: None,
        requests,
        dt: 0.016,
    }
}
fn wound(edge: WoundEdge) -> Request {
    Request::Wound(WoundRequest {
        edge,
        no_wound_anim: false,
        proc11_rate_node: false,
    })
}
fn observe(
    driver: &AnimDriver,
    player: &AnimationPlayer,
) -> Option<(usize, f32, bool, f32, f32, RepeatAnimation)> {
    driver.wound.map(|w| {
        let a = player.animation(w.node).unwrap();
        (w.node, w.span, w.masked, a.elapsed, a.weight, a.repeat)
    })
}

#[test]
fn wound_frame_matches_pinned_secondary_trigger_decay_retrigger_and_evict() {
    for upper in [false, true] {
        for moving in [false, true] {
            let anims = model(upper);
            let mv = MovementState {
                flags: if moving { move_flags::FORWARD } else { 0 },
                speed: if moving { 7. } else { 0. },
                ..Default::default()
            };
            let mut driver = AnimDriver::default();
            let mut player = AnimationPlayer::default();
            let mut transitions = AnimationTransitions::default();
            let mut rng = AnimRng::default();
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
            let mut expected = driver.clone();
            let mut source_player = player.clone();
            let mut source_rng = rng.clone();
            // Source critical-melee arm is id 10; duration/weight never replaces
            // the running or ready base action or advances its observed clock.
            reference::wound_upkeep(1, &mut expected, &mut source_player);
            reference::wound_trigger(
                1,
                &mut expected,
                &mut source_player,
                &anims,
                None,
                &mut source_rng,
                10,
                &mv,
                false,
            );
            let base = transitions.main.unwrap();
            let before = player.animation(base).unwrap().elapsed;
            run_ground_frame(
                frame(mv, &[wound(WoundEdge::Melee(0x82))]),
                &mut driver,
                &mut transitions,
                &mut player,
                &anims,
                None,
                &mut rng,
            )
            .unwrap();
            assert_eq!(
                observe(&driver, &player),
                observe(&expected, &source_player)
            );
            assert_eq!(player.animation(base).unwrap().elapsed, before);
            assert!(driver.wound.is_some());
            // The external mixer clock is the only timing source. dt alone
            // does not age the wound, and retrigger resets the secondary slot.
            for seek in [0., 0.25, 0.75] {
                let node = driver.wound.unwrap().node;
                player.animation_mut(node).unwrap().elapsed = seek;
                source_player.animation_mut(node).unwrap().elapsed = seek;
                reference::wound_upkeep(1, &mut expected, &mut source_player);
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
                assert_eq!(
                    observe(&driver, &player),
                    observe(&expected, &source_player)
                );
            }
            reference::wound_upkeep(1, &mut expected, &mut source_player);
            reference::wound_trigger(
                1,
                &mut expected,
                &mut source_player,
                &anims,
                None,
                &mut source_rng,
                9,
                &mv,
                false,
            );
            run_ground_frame(
                frame(mv, &[wound(WoundEdge::Spell)]),
                &mut driver,
                &mut transitions,
                &mut player,
                &anims,
                None,
                &mut rng,
            )
            .unwrap();
            assert_eq!(
                observe(&driver, &player),
                observe(&expected, &source_player)
            );
            let node = driver.wound.unwrap().node;
            player.animation_mut(node).unwrap().finished = true;
            source_player.animation_mut(node).unwrap().finished = true;
            reference::wound_upkeep(1, &mut expected, &mut source_player);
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
            assert_eq!(
                observe(&driver, &player),
                observe(&expected, &source_player)
            );
            assert!(driver.wound.is_none());
            assert!(player.animation(node).is_none());
        }
    }
}

#[test]
fn wound_frame_preserves_source_spell_precedence_entry_gates_and_death_upkeep() {
    let anims = model(true);
    for (template, proc11, dead, corpse) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        let mv = MovementState {
            stand_state: if corpse { 7 } else { 0 },
            ..Default::default()
        };
        let mut driver = AnimDriver::default();
        let mut player = AnimationPlayer::default();
        let mut transitions = AnimationTransitions::default();
        let mut rng = AnimRng::default();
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
        let req = [
            Request::Wound(WoundRequest {
                edge: WoundEdge::Spell,
                no_wound_anim: template,
                proc11_rate_node: proc11,
            }),
            wound(WoundEdge::Melee(0x82)),
        ];
        let mut f = frame(mv, &req);
        f.dead = dead;
        run_ground_frame(
            f,
            &mut driver,
            &mut transitions,
            &mut player,
            &anims,
            None,
            &mut rng,
        )
        .unwrap();
        if template || proc11 || dead || corpse {
            assert!(driver.wound.is_none());
        } else {
            let node = driver.wound.unwrap().node;
            let clip = anims
                .clips
                .iter()
                .find(|c| c.node == node || c.upper_node == Some(node))
                .unwrap();
            assert_eq!(
                clip.anim_id, 9,
                "source spell lane overrides even a later-listed critical melee"
            );
            player.animation_mut(node).unwrap().finished = true;
            let mut f = frame(mv, &[]);
            f.dead = true;
            run_ground_frame(
                f,
                &mut driver,
                &mut transitions,
                &mut player,
                &anims,
                None,
                &mut rng,
            )
            .unwrap();
            assert!(
                driver.wound.is_none(),
                "source upkeep precedes death early return"
            );
            assert!(player.animation(node).is_none());
        }
    }
}

#[test]
fn wound_masked_slot_keeps_source_overlay_weight_and_primary_rearm_evicts_it() {
    let anims = model(true);
    let mv = MovementState {
        flags: move_flags::FORWARD,
        speed: 7.,
        ..Default::default()
    };
    let mut driver = AnimDriver::default();
    let mut player = AnimationPlayer::default();
    let mut transitions = AnimationTransitions::default();
    let mut rng = AnimRng::default();
    run_ground_frame(
        frame(
            mv,
            &[Request::Emote {
                anim_id: 16,
                via_player: false,
            }],
        ),
        &mut driver,
        &mut transitions,
        &mut player,
        &anims,
        None,
        &mut rng,
    )
    .unwrap();
    assert!(driver.overlay.is_some());
    run_ground_frame(
        frame(mv, &[wound(WoundEdge::Spell)]),
        &mut driver,
        &mut transitions,
        &mut player,
        &anims,
        None,
        &mut rng,
    )
    .unwrap();
    let wd = driver.wound.unwrap();
    assert!(wd.masked);
    assert_eq!(player.animation(wd.node).unwrap().weight, 27.);
    let mut expected = driver.clone();
    let mut expected_player = player.clone();
    reference::wound_evict(1, &mut expected, &mut expected_player, true, false);
    // A new source upper-body one-shot re-arms the same bone and owns its
    // secondary; wound is evicted rather than bleeding into that new action.
    run_ground_frame(
        frame(
            mv,
            &[Request::Emote {
                anim_id: 54,
                via_player: false,
            }],
        ),
        &mut driver,
        &mut transitions,
        &mut player,
        &anims,
        None,
        &mut rng,
    )
    .unwrap();
    assert_eq!(
        observe(&driver, &player),
        observe(&expected, &expected_player)
    );
    assert!(player.animation(wd.node).is_none());
}
