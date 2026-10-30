{
        // The deferred cache (`+0xd60`): once no one-shot is live, the parked combat clip plays.
        // Fresh requests supersede it (`0x5fe48e`/`0x5fe480`). Never mid-air: the read
        // (`0x5fd392`, in `0x5fd360`) is past the airborne freeze, so the landing play clears it.
        if requests.is_empty()
            && drv.deferred.is_some()
            && !airborne_frozen
            && live_oneshot(drv, player, tr, anims, catalog).is_none()
        {
            requests.extend(drv.deferred.take().map(|id| (id, None)));
        }
        for (id, armed_test) in requests {
            // The emote player's own test first (`0x5fcd56`): an id already armed on the key bone
            // or bone 0 plays nothing, ahead of the lock and the fast path in `0x5fe2f0`.
            if let Some(raw) = armed_test {
                if armed_id(drv, player, tr, anims) == Some(raw) {
                    if trace::enabled() {
                        trace::line(
                            "fct",
                            &format!("anim armed-skip unit={entity} id={raw}"),
                        );
                    }
                    continue;
                }
            }
            // The lock first: `0x5fe2f0`'s head guard returns before routing, the fast path and
            // the dedup, so a locked unit gets no arm and no deferral.
            if drv.base_lock.refuses() {
                continue;
            }
            // The combat fast path (`0x5fe43c`–`0x5fe48b`): a combat clip over a live combat clip
            // is not armed; the current clip's rate doubles (op6 2.0) and the request parks in
            // `+0xd60`.
            if let Some((cur, node)) = live_oneshot(drv, player, tr, anims, catalog) {
                if select::is_combat_anim(cur) && select::is_combat_anim(id) {
                    if let Some(active) = player.animation_mut(node) {
                        active.set_speed(2.0);
                    }
                    drv.deferred = Some(id);
                    if trace::enabled() {
                        trace::line(
                            "fct",
                            &format!(
                                "anim fastpath unit={entity} cur={cur} req={id} (cur 2x, req deferred)"
                            ),
                        );
                    }
                    continue;
                }
            }
            // A normal arm clears the cache (`0x5fe48e` writes −1).
            drv.deferred = None;
            // The pin (`0x5feab5`): the request plays the pin's id, which the same-id dedup
            // (`0x5fdba0`) drops while the pin already holds the base.
            if let Some(pin) = kit_pin {
                if !(drv.mode == Mode::Gait && drv.gait == Some(pin)) {
                    drv.mode = Mode::Gait;
                    drv.gait = None;
                }
                continue;
            }
            // Same-id dedup (`0x5fdba0`): an id still playing in its slot is not re-armed, so an
            // eat/drink loop free-runs across the server's ~5 s kit resends.
            let overlay_live = drv.overlay.is_some_and(|ov| {
                ov.id == id && player.animation(ov.node).is_some_and(|a| !a.is_finished())
            });
            let base_live = matches!(drv.mode, Mode::Swing { id: m, .. } if m == id)
                && !oneshot_finished(player, anims, id, catalog);
            if overlay_live || base_live {
                if trace::enabled() {
                    trace::line(
                        "fct",
                        &format!(
                            "anim dedup-eat unit={entity} id={id} overlay_live={overlay_live} base_live={base_live}"
                        ),
                    );
                }
                continue;
            }
            // A mounted rider plays only its CLASS_A ids, on the key bone, and nothing else
            // (`0x5fe7b5`); a mount child plays the clip on its own bone 0 (`0x5fe7c1`).
            let masked = if mounted {
                if !route_mounted(id).rider_upper {
                    continue;
                }
                true
            } else {
                mount_body.is_none()
                    && route_oneshot(id, mv.flags, mv.stand_state) == OneShotRoute::Masked
            };
            // The full-body route reaches bone 0, whose own state `PlayTrack` compares first
            // (`0x5febf6` → `0x5fec06`; `0x5fdcab cmp; je 0x5fdd71`): a Gait base already asking
            // for `id` drops the request. A running key-bone clip is the current id instead
            // (`0x5fe422`-`0x5fe446`); that case and its `0x5feb5c`/`0x5fe930` routing are not
            // modelled, so it is excluded here.
            let key_bone_running = drv
                .overlay
                .is_some_and(|ov| player.animation(ov.node).is_some_and(|a| !a.is_finished()));
            if !masked && !key_bone_running && drv.mode == Mode::Gait && drv.gait == Some(id) {
                if trace::enabled() {
                    trace::line(
                        "fct",
                        &format!("anim dedup-eat unit={entity} id={id} gait=true"),
                    );
                }
                continue;
            }
            // The demotion drop (`0x5feb00`-`0x5feb56`): unmounted, route flag clear, request not a
            // move id (`0x5fead7`), the current id (`0x5fe422`-`0x5fe446`, bone 0's with no key
            // bone armed) a swing or ready stance and the request Stand or a ready stance, or a
            // cast or spell-ready stance and the request Stand or spell-ready: with the key bone
            // not armed `0x5feb54 je 0x5fe93d` drops the request. A kit's Stand over a melee
            // swing or a ready stance keeps it.
            if !masked && !key_bone_running && mount_body.is_none() {
                if let Some(cur) = armed_id(drv, player, tr, anims) {
                    if select::demotion_drops(cur, id) {
                        if trace::enabled() {
                            trace::line(
                                "fct",
                                &format!("anim demotion-drop unit={entity} id={id} cur={cur}"),
                            );
                        }
                        continue;
                    }
                }
            }
            // Resolve to a clip this model has, roll its variation and its replay budget (a clamp
            // one-shot authored `(min,max)` plays R times).
            let picked =
                find_resolved(anims, id, catalog).map(|h| roll_oneshot(anims, h, rng));
            // No split bone (`[+0xd5c] == -1`): a key-bone play arms nothing (`0x5fdcc4`).
            if masked
                && match picked {
                    Some((c, _)) => c.upper_node.is_none(),
                    None => mounted,
                }
            {
                continue;
            }
            let upper = masked
                .then(|| picked.and_then(|(c, r)| c.upper_node.map(|n| (n, r))))
                .flatten();
            if let Some((node, repeat)) = upper {
                // Masked: a blended key-bone re-arm (op4 `blendFlag = 1`) over the incoming clip's
                // own blendTime (`0x7125f2`, `M2Sequence+0x20`). The full-body route below leaves
                // the key bone as it is (`0x5fe930`).
                retire_overlay(
                    drv,
                    player,
                    picked.map_or(0.0, |(c, _)| c.blend_time.max(0.0)),
                );
                let active = player.play(node);
                active.replay();
                active.set_repeat(repeat); // a reused node keeps no stale count
                active.set_speed(1.0); // nor a stale whiff slow-down
                active.set_weight(0.0); // the fade upkeep raises it this same frame
                drv.overlay = Some(Overlay {
                    node,
                    id,
                    looping: false,
                });
                masked_played = true;
                played_oneshot = Some(id);
            } else {
                // Full-body: the clip
                // replaces the base on bone 0 even over a Special, last writer wins (`0x5fe6c8`).
                // An airborne arc's own clip freezes first, op4's pose-snapshot decay.
                if let Some(sp) =
                    special.filter(|sp| matches!(sp, select::Special::Jump | select::Special::Fall))
                {
                    if let Some(active) = tr
                        .get_main_animation()
                        .filter(|&n| holds_own_clip(anims, catalog, sp, n))
                        .and_then(|n| player.animation_mut(n))
                    {
                        active.set_speed(0.0);
                    }
                }
                if let Some((c, repeat)) = picked {
                    play_clip(&mut drv.base_lock, tr, player, c, repeat, 1.0);
                }
                drv.mode = Mode::Swing { id, under: special };
                drv.gait = None;
                base_played = true;
                played_oneshot = Some(id);
            }
            if trace::enabled() {
                trace::line(
                    "fct",
                    &format!(
                        "anim play unit={entity} id={id} masked={masked_played} base={base_played} under={special:?}"
                    ),
                );
            }
        }


}
