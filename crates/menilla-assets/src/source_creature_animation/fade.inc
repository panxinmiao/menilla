{
        // ── Masked one-shot completion: a finished overlay is not stopped but faded to rest, its
        // held final frame cross-fading onto the base over 150 ms (`0x719370` → `0x5fc920`).
        if let Some(ov) = drv.overlay {
            let done = if ov.looping {
                false // a cast-hold loop: the hold block below owns its release
            } else if find_resolved(anims, ov.id, catalog).is_some_and(|c| c.looping) {
                // A hold-less looping clip (a kit's seated eat/drink) releases on movement; the
                // reference's release for this case is untraced. A Special does not release it:
                // a jump is a bone-0 play and leaves the key bone alone.
                moving
            } else {
                player.animation(ov.node).is_none_or(|a| a.is_finished())
            };
            if done {
                // Freeze on the final frame: the snapshot clamps to `seq.end` (`0x7123af`).
                if let Some(a) = player.animation_mut(ov.node) {
                    a.set_speed(0.0);
                }
                retire_overlay(drv, player, ONESHOT_RELEASE_FADE);
            }
        }

        // ── The moving cast hold: a caster that translates or swims (`[9e8] & 0x20000f`) loops the
        // hold clip on its torso; a merely turning one stays pinned in the gait slot. A masked
        // one-shot wins while it plays. A jump does not cancel it: `0x5fe912` sends locomotion to
        // bone 0 while the key bone is armed.
        let masked_hold = cast_hold
            .filter(|_| mv.flags & move_flags::CAST_PIN_MOVE != 0)
            .and_then(|h| {
                find_resolved(anims, h.anim_id, catalog).and_then(|c| {
                    c.upper_node
                        .map(|node| (h.anim_id, node, c.blend_time.max(0.0)))
                })
            });
        match (masked_hold, drv.overlay) {
            (Some((id, node, blend)), prior)
                if prior.is_none_or(|ov| ov.looping && ov.id != id) =>
            {
                // Free slot or a stale hold loop: a blended key-bone re-arm.
                retire_overlay(drv, player, blend);
                let active = player.play(node);
                active.replay();
                active.repeat();
                active.set_weight(0.0); // the fade upkeep raises it this same frame
                drv.overlay = Some(Overlay {
                    node,
                    id,
                    looping: true,
                });
                hold_played = Some(id);
            }
            (None, Some(ov)) if ov.looping => {
                // The hold ended or the unit stopped: fade to rest. The reference's release of a
                // looping hold is untraced.
                retire_overlay(drv, player, ONESHOT_RELEASE_FADE);
            }
            _ => {}
        }
        // The cross-fade advances last, after every arm and release, as the reference's kernel
        // runs λ after the frame's PlayAnimation calls.
        overlay_fade_upkeep(drv, player, dt);


}
