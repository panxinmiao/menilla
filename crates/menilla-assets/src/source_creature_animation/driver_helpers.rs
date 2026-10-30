// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use play::oneshot_finished;
/// The live one-shot the combat fast path tests: the key bone's clip, else bone 0's (`0x5fe422`).
pub(super) fn live_oneshot(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> Option<(u16, usize)> {
    if let Some(ov) = drv.overlay {
        if player.animation(ov.node).is_some_and(|a| !a.is_finished()) {
            return Some((ov.id, ov.node));
        }
    }
    if let Mode::Swing { id: m, .. } = drv.mode {
        if !oneshot_finished(player, anims, m, catalog) {
            return tr.get_main_animation().map(|n| (m, n));
        }
    }
    None
}

/// The id armed on the unit, as `0x5fdb50` reads it: the key bone's while one runs, else bone 0's.
/// It is the REQUESTED id, not the fallback clip that plays: op4 stores its raw argument at
/// `+0xf8` (`0x71252f`) and the getter returns it (`0x7120d3`). A clip that has finished counts as
/// gone: its completion callback re-arms the base.
pub(super) fn armed_id(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
) -> Option<u16> {
    let running = |n| player.animation(n).is_some_and(|a| !a.is_finished());
    if let Some(ov) = drv.overlay.filter(|ov| running(ov.node)) {
        return Some(ov.id);
    }
    let node = tr.get_main_animation().filter(|&n| running(n))?;
    // The clip's own id only when the mode holds no requested id.
    drv.active_anim().or_else(|| {
        anims
            .clips
            .iter()
            .find(|c| c.node == node)
            .map(|c| c.anim_id)
    })
}

/// Whether a one-shot is live on the unit; the missile queue polls it to launch a missile whose
/// release keyframe never fired when the cast ends (the reference's `0x5fc920` → `0x60c9b0`).
pub fn oneshot_is_live(
    drv: &AnimDriver,
    player: &AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
) -> bool {
    live_oneshot(drv, player, tr, anims, catalog).is_some()
}

/// Retire the key-bone clip into its cross-fade over `total` seconds: op4 snapshots the outgoing
/// pose into the secondary (`+0x98 → +0xc4`). A fade still above λ = 0.5 (`0x7ffa24`) is not
/// re-seeded (`0x7125d4` arm, `0x7123a2` release); the superseded node is dropped.
pub(super) fn retire_overlay(drv: &mut AnimDriver, player: &mut AnimationPlayer, total: f32) {
    let out = drv.overlay.take().map(|ov| ov.node);
    if drv.overlay_fade.is_some_and(|f| fade_lambda(&f) > 0.5) {
        if let Some(n) = out {
            player.stop(n);
        }
        return;
    }
    if let Some(prev) = drv.overlay_fade.take().and_then(|f| f.out) {
        player.stop(prev);
    }
    drv.overlay_fade = Some(OverlayFade {
        out,
        left: total,
        total,
    });
}

/// The cross-fade's λ this frame, decaying 1 → 0 over the window.
pub(super) fn fade_lambda(f: &OverlayFade) -> f32 {
    select::blend_lambda(if f.total > 0.0 { f.left / f.total } else { 0.0 })
}

/// The key-bone cross-fade's advance (λ decay `0x714880`–`0x714923`, release `0x7147b9`). A
/// release fades the old node alone against the base, `w = W·λ / (1 + W·(1−λ))`; a re-arm splits
/// the share by λ as `primary + (secondary − primary)·λ` does, `W·λ` out and `W·(1−λ)` in.
pub(super) fn overlay_fade_upkeep(drv: &mut AnimDriver, player: &mut AnimationPlayer, dt: f32) {
    let Some(mut f) = drv.overlay_fade else {
        return;
    };
    f.left = (f.left - dt).max(0.0);
    let lambda = fade_lambda(&f);
    let live = drv.overlay.map(|ov| ov.node);
    let w = ONESHOT_OVERLAY_WEIGHT;
    if let Some(a) = f.out.and_then(|n| player.animation_mut(n)) {
        a.set_weight(if live.is_some() {
            w * lambda
        } else {
            w * lambda / (1.0 + w * (1.0 - lambda))
        });
    }
    if let Some(a) = live.and_then(|n| player.animation_mut(n)) {
        a.set_weight(w * (1.0 - lambda));
    }
    if f.left <= 0.0 {
        if let Some(n) = f.out {
            player.stop(n);
        }
        if let Some(a) = live.and_then(|n| player.animation_mut(n)) {
            a.set_weight(w);
        }
        drv.overlay_fade = None;
    } else {
        drv.overlay_fade = Some(f);
    }
}

/// The transplant (`0x5fe919`): a locomotion request while bone 0 plays a live cast or combat
/// one-shot moves that clip, at its id, rate and elapsed position, onto the key bone with
/// `blendFlag = 0`, so the torso finishes the cast while the legs take the request. A no-op when
/// the key bone is armed (`0x5fe912` → `0x5fe930`). The moved clip repeats `Never`, dropping any
/// replay budget; every clip this fires for is authored `(0, 0)`, so `R = 1`.
pub(super) fn transplant_up(
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    tr: &AnimationTransitions,
    anims: &ModelAnimations,
    entity: Entity,
    id: u16,
) -> bool {
    if drv.overlay.is_some() || !(select::is_cast_anim(id) || select::is_combat_anim(id)) {
        return false;
    }
    let Some(node) = tr.get_main_animation() else {
        return false;
    };
    // Read off the armed variation node, which also names the masked twin to resume on.
    let Some((seek, speed)) = player
        .animation(node)
        .filter(|a| !a.is_finished())
        .map(|a| (a.seek_time(), a.speed()))
    else {
        return false;
    };
    let Some(upper) = anims
        .clips
        .iter()
        .find(|c| c.node == node)
        .and_then(|c| c.upper_node)
    else {
        return false;
    };
    let active = player.play(upper);
    active.replay();
    active.set_repeat(backend::RepeatAnimation::Never);
    active.seek_to(seek);
    active.set_speed(speed);
    active.set_weight(ONESHOT_OVERLAY_WEIGHT); // `blendFlag = 0`: no cross-fade
    drv.overlay = Some(Overlay {
        node: upper,
        id,
        looping: false,
    });
    if trace::enabled() {
        trace::line(
            "fct",
            &format!(
                "anim transplant unit={entity} id={id} -> key-bone at {seek:.3}s (bone 0 takes the request)"
            ),
        );
    }
    true
}
