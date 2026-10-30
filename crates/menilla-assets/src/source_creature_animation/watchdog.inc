{
        if let Some((node, budget)) = drv.loop_window {
            if tr.get_main_animation() == Some(node)
                && player
                    .animation(node)
                    .is_some_and(|a| a.completions() >= budget)
            {
                if drv.mode == Mode::Gait {
                    drv.gait = None;
                    drv.interact_hold = false; // the window's end is a re-pick (`0x5fc45a`)
                } else {
                    let head = anims
                        .clips
                        .iter()
                        .find(|c| c.node == node)
                        .and_then(|armed| find_resolved(anims, armed.anim_id, catalog));
                    if let Some(head) = head {
                        let rate = player.animation(node).map_or(1.0, |a| a.speed());
                        let (c, fresh) = roll_loop(anims, head, relaxed, rng);
                        play_clip(
                            &mut drv.base_lock,
                            tr,
                            player,
                            c,
                            backend::RepeatAnimation::Forever,
                            rate,
                        );
                        drv.loop_window = Some((c.node, fresh));
                    }
                }
            }
        }

}
