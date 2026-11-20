//! Source unit phases over borrowed movement, aura and optional sheath owners.
//! Wounds consume explicit impact facts; no network/simulation input is fabricated.
use super::*;
use play::{holds_own_clip, oneshot_finished, play_clip, roll_loop, roll_oneshot};
use select::{route_mounted, route_oneshot, OneShotRoute, DEATH};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum Request {
    Swing {
        hit_info: u32,
    },
    Emote {
        anim_id: u16,
        via_player: bool,
    },
    Wound(WoundRequest),
    Defense {
        victim_state: u32,
        no_wound_anim: bool,
    },
    SwingSlowdown,
}

pub struct Frame<'a> {
    pub entity: u64,
    pub movement: MovementState,
    pub model_scale: f32,
    pub walk_speed: f32,
    pub dead: bool,
    pub engaged: bool,
    /// The active player's actual LootKneel predicate, not merely an open UI.
    pub looting: bool,
    pub cast_hold: Option<&'a CastHold>,
    pub wielded: Option<&'a Wielded>,
    pub requests: &'a [Request],
    pub dt: f32,
}

/// `player` must be refreshed from actual mixer observations before each call;
/// its edited snapshot is the output transaction. No seek is inferred from dt.
/// Movement flags and vertical speed are authoritative host facts. The source
/// jump/step-off latch is retained; this layer does not simulate an arc.
pub fn run_ground_frame(
    f: Frame<'_>,
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut AnimRng,
) -> anyhow::Result<Option<u16>> {
    run_ground_frame_with_sheath(f, drv, tr, player, anims, catalog, rng, None)
}

#[allow(clippy::too_many_arguments)] // One original driver transaction and its unit-state owner.
pub fn run_ground_frame_with_sheath(
    f: Frame<'_>,
    drv: &mut AnimDriver,
    tr: &mut AnimationTransitions,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut AnimRng,
    sheath: Option<(&SheathInput, &SheathAnimations)>,
) -> anyhow::Result<Option<u16>> {
    let entity = f.entity;
    let mv = f.movement;
    let moving = mv.flags & move_flags::ANY_MOVE != 0;
    let looting = f.looting && !moving;
    let engaged = f.engaged;
    let cast_hold = f.cast_hold;
    let wielded = f.wielded;
    let walk = f.walk_speed;
    let model_scale = f.model_scale;
    let dt = f.dt;
    let first = drv.gait.is_none() && drv.mode == Mode::Gait;
    let outgoing = drv.active_anim().unwrap_or(STAND);
    let relaxed = !select::arm_forces_head(engaged, cast_hold.is_some(), outgoing);
    // driver.rs source launch latch, including a land/relaunch inside one frame.
    const JUMP_ARC_MIN_UP: f32 = 0.5;
    let falling = mv.flags & move_flags::FALLING != 0;
    let was_falling = std::mem::replace(&mut drv.was_falling, falling);
    let prev_vertical = std::mem::replace(&mut drv.last_vertical_speed, mv.vertical_speed);
    let launched = mv.vertical_speed > JUMP_ARC_MIN_UP && prev_vertical <= JUMP_ARC_MIN_UP;
    if falling && (!was_falling || launched) {
        drv.jump_arc = mv.vertical_speed > JUMP_ARC_MIN_UP;
    }
    let airborne_frozen =
        falling && (mv.flags & move_flags::FALLING_FAR != 0 || mv.vertical_speed != 0.0);
    let mounted = drv.mounted_rider || sheath.is_some_and(|(input, _)| input.mounted);
    let special = (!mounted)
        .then(|| select::current_special(&mv, drv.jump_arc))
        .flatten();
    let mount_body = drv.mount_body;
    let pending_recompute = drv.state_recompute.take();
    let kit_pin = drv
        .state_kit_pin
        .filter(|_| mv.flags & move_flags::CAST_PIN_MOVE == 0);
    let special = special.filter(|_| kit_pin.is_none());
    // Source loot precedes the stationary stand-state pose branch.
    let special = special.filter(|s| !(looting && matches!(s, select::Special::Pose(_))));
    if kit_pin.is_some() {
        match drv.mode {
            Mode::Entering(_) | Mode::Looping(_) | Mode::Exiting(..) | Mode::Land { .. } => {
                drv.mode = Mode::Gait;
                drv.gait = None;
            }
            Mode::Swing { id, under: Some(_) } => drv.mode = Mode::Swing { id, under: None },
            _ => {}
        }
    }
    // Source driver upkeep precedes even the death override.
    wound::wound_upkeep(entity, drv, player);
    // Source death phase precedes all other picks. A streamed corpse takes its
    // head/end pose; a witnessed death rolls variation, with no replay-budget roll.
    if f.dead {
        if drv.gait != Some(DEATH) {
            // Pinned driver.rs 0x5fc920: streamed-dead/no clip settles now;
            // a witnessed death waits the actual selected variation's span.
            drv.death_end = Some(drv.frame_time);
            if let Some(c) = find_resolved(anims, DEATH, catalog)
                .or_else(|| find_resolved(anims, STAND, catalog))
            {
                let c = if first {
                    c
                } else {
                    anims.pick_variation(c.anim_id, rng.draw()).unwrap_or(c)
                };
                let active = tr.play(player, c.node, Duration::from_secs_f32(c.blend_time));
                if c.looping {
                    active.repeat();
                } else if first {
                    active.seek_to(c.duration);
                }
                if !first {
                    drv.death_end = Some(drv.frame_time + c.duration);
                }
            }
            if let Some(wound) = drv.wound.take_if(|wound| !wound.masked) {
                player.stop(wound.node);
            }
            drv.mode = Mode::Gait;
            drv.gait = Some(DEATH);
            drv.gait_pinned = false;
            drv.deferred = None;
        }
        if drv.death_end.is_some_and(|end| drv.frame_time >= end) {
            drv.death_end = None;
            drv.death_stamp = Some(drv.frame_time);
        }
        return Ok(None);
    }
    drv.base_lock.release_finished(player, anims, catalog);
    let pre_state = (drv.mode, drv.gait);
    if let Some((input, data)) = sheath {
        sheath::prepare(
            input,
            data,
            drv,
            player,
            anims,
            catalog,
            &wielded.copied().unwrap_or_default(),
        );
    }
    let mut requests: Vec<(u16, Option<u16>)> = f
        .requests
        .iter()
        .filter_map(|request| match *request {
            Request::Swing { hit_info } if hit_info & 0x10000 != 0 => None,
            Request::Swing { hit_info } => {
                let w = wielded.copied().unwrap_or_default();
                Some((
                    if hit_info & 4 != 0 {
                        select::swing_anim_off(w.armed_off())
                    } else {
                        select::swing_anim_main(w.armed_main())
                    },
                    None,
                ))
            }
            Request::Emote {
                anim_id,
                via_player,
            } => Some((anim_id, via_player.then_some(anim_id))),
            Request::Wound(_) | Request::Defense { .. } | Request::SwingSlowdown => None,
        })
        .collect();
    // Source pending_defense keeps the final message and plays it after every
    // stamped swing/emote request. Only parry reads the template refusal flag.
    let defense = f
        .requests
        .iter()
        .filter_map(|request| match *request {
            Request::Defense {
                victim_state,
                no_wound_anim,
            } => Some((victim_state, no_wound_anim)),
            _ => None,
        })
        .last()
        .and_then(|(state, no_wound)| {
            (state != 3 || !no_wound)
                .then(|| select::defense_anim(state, wielded.and_then(Wielded::armed_main)))
                .flatten()
        });
    requests.extend(defense.map(|id| (id, None)));
    {
        let w = wielded.copied().unwrap_or_default();
        for (id, _) in &mut requests {
            *id = select::unarmed_special(*id, w.armed_main(), w.armed_off());
        }
    }
    let mut base_played = false;
    let mut masked_played = false;
    let mut played_oneshot = None;
    include!("requests.inc");
    // The miss/dodge/evade marker slows only a real currently playing swing,
    // after this frame's request arms. Other one-shots never inherit the rate.
    if f.requests
        .iter()
        .any(|r| matches!(r, Request::SwingSlowdown))
    {
        let node = match drv.overlay {
            Some(overlay) if select::is_swing_id(overlay.id) => Some(overlay.node),
            _ if matches!(drv.mode, Mode::Swing { id, .. } if select::is_swing_id(id)) => {
                tr.get_main_animation()
            }
            _ => None,
        };
        if let Some(active) = node.and_then(|node| player.animation_mut(node)) {
            active.set_speed(0.5);
        }
    }
    include!("watchdog.inc");
    // ── Stage-2 base recompute (`0x60f389`–`0x60f399`): a state kit's id that differs from
    // the one playing (`0x5fdb50`: key bone, else bone 0) runs `0x5fd9e0(unit, -1)`; it never
    // plays the id itself, the pin does. It must run after this frame's one-shot arms, so the
    // state kit cuts the impact kit (Charge 22911: Knockdown 121, then Stun 14). A unit inside
    // a Special is left alone: the recompute would land in the same state, and forcing Gait
    // replays its entry. The armed id is the one requested (`+0xf8`, `0x712090`), not the
    // model's stand-in, so a pinned EmoteSleep (71) playing Sleep (100) is no mismatch.
    if let Some(want) = pending_recompute {
        let armed = drv
            .overlay
            .map(|ov| ov.id)
            .or_else(|| drv.active_anim())
            .or_else(|| {
                tr.get_main_animation()
                    .and_then(|n| anims.clips.iter().find(|c| c.node == n))
                    .map(|c| c.anim_id)
            });
        if armed != Some(want) && matches!(drv.mode, Mode::Swing { .. } | Mode::Gait) {
            // A Gait base already follows the per-frame pick, and `PlayTrack` drops a re-pick
            // that asks for the id the track already asks for (`0x5fdcab cmp; je 0x5fdd71`),
            // so only a clip the pick holds past its own target is re-picked: a turn shuffle
            // and a pin outliving its aura. A Swing base was armed by a one-shot, and its
            // stale gait id must not dedup the re-pick.
            drv.deferred = None; // a normal arm clears the cache (`0x5fe48e`)
            let held = drv.gait.is_some_and(|g| {
                matches!(g, select::SHUFFLE_LEFT | select::SHUFFLE_RIGHT)
                    || (drv.gait_pinned && kit_pin.is_none())
            });
            if drv.mode != Mode::Gait || held {
                drv.mode = Mode::Gait;
                drv.gait = None; // recompute a fresh gait next frame
            }
        }
    }

    mode::run(
        mode::Frame {
            entity,
            anims,
            catalog,
            mv,
            special,
            moving,
            relaxed,
            mounted,
            looting,
            engaged,
            airborne_frozen,
            auto_repeat: sheath.is_some_and(|(input, _)| input.auto_repeat),
            cast_hold,
            kit_pin,
            wielded,
            store: None,
            emote_sounds: None,
            interacting: false,
            sheath: sheath.and_then(|(input, _)| input.unit.borrow().committed.cur),
            walk,
            model_scale,
            traced: false,
            subject: "offline creature ",
        },
        drv,
        tr,
        player,
        rng,
    );
    play::sync_base_rate(drv, tr, player, anims, mv.speed, model_scale);
    let mut hold_played: Option<u16> = None;
    include!("fade.inc");
    let masked_played = masked_played || hold_played.is_some();
    let base_played =
        base_played || ((drv.mode, drv.gait) != pre_state && !drv.base_lock.refuses());
    if let Some((input, data)) = sheath {
        sheath::reconcile(
            input,
            drv,
            catalog,
            engaged,
            played_oneshot,
            hold_played,
            base_played,
        );
        input.unit.borrow_mut().model = Some(ToggleModel {
            wielded: wielded.copied().unwrap_or_default(),
            refuses: !data.owns.iter().all(|&v| v)
                || drv
                    .upper_anim()
                    .or_else(|| drv.active_anim())
                    .is_some_and(holds_the_toggle),
            ceremony: drv.sheath_swap.is_some(),
        });
    }
    wound::wound_evict(entity, drv, player, masked_played, base_played);
    // Source collects all melee impacts, then spell edges; the last of each
    // lane wins and the spell lane has precedence within this frame.
    let mut melee = None;
    let mut spell = None;
    for request in f.requests {
        if let Request::Wound(request) = request {
            match request.edge {
                WoundEdge::Melee(_) => melee = Some(request),
                WoundEdge::Spell => spell = Some(request),
            }
        }
    }
    if let Some(request) = spell.or(melee) {
        if !request.no_wound_anim && !request.proc11_rate_node {
            let hit_info = match request.edge {
                WoundEdge::Melee(hit_info) => hit_info,
                WoundEdge::Spell => 0,
            };
            wound::wound_trigger(
                entity,
                drv,
                player,
                anims,
                catalog,
                rng,
                select::wound_anim(hit_info, engaged),
                &mv,
                mounted,
            );
        }
    }
    Ok(played_oneshot)
}
