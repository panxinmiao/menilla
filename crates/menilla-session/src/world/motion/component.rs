//! Shared source component pumps for live and real retiring scene entities.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct GroundFacts {
    pub kind: EntityKind,
    pub unit_flags: u32,
    pub native_display: Option<u32>,
    pub rendered_display: Option<u32>,
}
impl GroundFacts {
    pub fn from_record(r: &ObjectRecord) -> Option<Self> {
        let ObjectBody::World { kind, .. } = r.body else {
            return None;
        };
        let display = |v: Option<i32>| v.and_then(|d| u32::try_from(d).ok()).filter(|d| *d != 0);
        Some(Self {
            kind,
            unit_flags: r.fields.unit_flags(),
            native_display: display(r.fields.unit_native_displayid()),
            rendered_display: display(r.fields.unit_displayid()),
        })
    }
}
/// The remote mover owns the fall across changes to the published collision world.
#[derive(Clone, Copy, Debug)]
pub(super) enum GroundState {
    Standing,
    Walking {
        path: (u32, Instant),
        at: [f32; 3],
    },
    Flying,
    Swimming,
    Falling {
        seat: f32,
        position: [f32; 3],
        elapsed_ms: u32,
        last_ms: u64,
    },
}

pub(super) fn derive_ground(
    guid: u64,
    facts: GroundFacts,
    active_mover: bool,
    m: &mut ObjectMotion,
    p: &mut ObjectPose,
    now_ms: u64,
    world: &dyn MotionWorld,
) -> Option<f32> {
    let from_block = std::mem::take(&mut m.from_block);
    let self_moving = m
        .remote
        .as_ref()
        .is_some_and(|r| r.flags & move_flags::INTEGRATED != 0);
    let derived = !active_mover
        && !(self_moving && m.spline.is_none())
        && match facts.kind {
            EntityKind::Unit => true,
            EntityKind::Player => m.spline.is_some() || m.ground_state.is_some(),
            _ => false,
        };
    if !derived {
        return None;
    }
    let mut request = GroundRequest {
        guid,
        position: p.position,
        flags: m.flags(),
        spline: m.spline.as_ref().map(|s| (s.id, s.start)),
        walk_from: None,
        unit_flags: facts.unit_flags,
        native_display: facts.native_display,
        rendered_display: facts.rendered_display,
        scale: m.scale(),
        pitch: m.remote.as_ref().map_or(0., |r| r.pitch),
    };
    if let Some(swimming) = world.swimming(&request, m.derived_swimming) {
        m.derived_swimming = swimming;
        request.flags = m.flags();
    }
    if let Some(spline) = &m.spline {
        if !spline.grounded {
            m.ground_state = Some(GroundState::Flying);
            return None;
        }
        if spline.deck.is_some() {
            return None;
        }
    }
    if m.derived_swimming {
        if m.ground_state.is_some() {
            m.ground_state = Some(GroundState::Swimming);
        }
        return None;
    }
    if let Some(path) = request.spline {
        if let Some(GroundState::Walking { path: previous, at }) = m.ground_state {
            if previous == path {
                request.walk_from = Some(at);
            }
        }
        if let Some(z) = world.ground(&request) {
            p.position[2] = z;
        }
        m.ground_state = Some(GroundState::Walking {
            path,
            at: p.position,
        });
        return None;
    }
    let starts = from_block
        || matches!(
            m.ground_state,
            Some(GroundState::Swimming | GroundState::Flying)
        );
    if !starts {
        match m.ground_state {
            Some(GroundState::Walking { path, at }) => {
                // Take the final swept step unless the endpoint snaps by at least three yards.
                request.spline = Some(path);
                request.walk_from = Some(at);
                if let Some(z) = world
                    .ground(&request)
                    .filter(|z| (z - p.position[2]).powi(2) < 9.)
                {
                    p.position[2] = z;
                }
            }
            Some(GroundState::Falling {
                seat,
                position,
                elapsed_ms,
                last_ms,
            }) if position == p.position => {
                let window = now_ms.saturating_sub(last_ms).min(250) as u32;
                let elapsed = elapsed_ms.saturating_add(window);
                let feather = request.flags & move_flags::SAFE_FALL != 0;
                let next = (seat - remote::fall_drop(0., elapsed, feather)).min(position[2]);
                let elapsed_ms = match world.idle_floor(&request, next) {
                    FallSurface::Unready => elapsed_ms,
                    FallSurface::Clear => {
                        p.position[2] = next;
                        elapsed
                    }
                    FallSurface::Contact(z) => {
                        p.position[2] = z;
                        m.ground_state = Some(GroundState::Standing);
                        return Some(seat - z);
                    }
                };
                m.ground_state = Some(GroundState::Falling {
                    seat,
                    position: p.position,
                    elapsed_ms,
                    last_ms: now_ms,
                });
                return None;
            }
            _ => {}
        }
    }
    const REFUSED: u32 =
        move_flags::SWIMMING | move_flags::FALLING | move_flags::ROOT | move_flags::FIXED_Z;
    m.ground_state = Some(
        if starts && m.rider.is_none() && request.flags & REFUSED == 0 {
            GroundState::Falling {
                seat: p.position[2],
                position: p.position,
                elapsed_ms: 0,
                last_ms: now_ms,
            }
        } else {
            GroundState::Standing
        },
    );
    None
}

/// The pinned transport::ground_deck_riders pass replaces only the composed
/// world height. The next sample still starts from the unchanged local spline.
pub(super) fn ground_deck_spline(
    motion: &ObjectMotion,
    pose: &mut ObjectPose,
    world: Option<&dyn MotionWorld>,
) {
    if motion
        .spline
        .as_ref()
        .is_some_and(|spline| spline.grounded && spline.deck.is_some())
    {
        if let Some(z) = world.and_then(|world| world.deck_ground(pose.position)) {
            pose.position[2] = z;
        }
    }
}

pub(super) fn fire_due(
    guid: u64,
    m: &mut ObjectMotion,
    pose: &mut ObjectPose,
    now_ms: f64,
) -> Vec<MotionEffect> {
    let mut effects = Vec::new();
    loop {
        let event = m.remote.as_mut().and_then(|remote| {
            remote
                .pending
                .front()
                .is_some_and(|e| e.fire_ms <= now_ms)
                .then(|| remote.pending.pop_front().unwrap())
        });
        let Some(event) = event else {
            break;
        };
        if let Some(descent) = apply_relay(m, pose, &event.mv, now_ms) {
            effects.push(MotionEffect::HardLanding { guid, descent });
        }
        m.remote.as_mut().unwrap().fired_at_ms = Some(event.fire_ms);
    }
    effects
}
pub(super) fn apply_relay(
    m: &mut ObjectMotion,
    pose: &mut ObjectPose,
    ev: &RelayMove,
    now_ms: f64,
) -> Option<f32> {
    m.rider = ev.transport.as_ref().map(TransportRider::from);
    let rm = m.remote.as_mut().unwrap();
    let feather = ev.flags & move_flags::SAFE_FALL != 0;
    let falling = ev.flags & move_flags::FALLING != 0;
    let packet = if falling {
        FallHeight::airborne(
            ev.position,
            ev.transport.as_ref(),
            ev.jump,
            ev.fall_time,
            feather,
        )
    } else {
        FallHeight {
            world_z: ev.position[2],
            aboard: ev.transport.as_ref().map(|t| (t.guid, t.pos.z)),
        }
    };
    let (start, descent) = remote::fall_arc_step(
        rm.flags & move_flags::FALLING != 0,
        falling,
        rm.fall_start,
        packet,
    );
    rm.fall_start = start;
    let (vertical, xy) = remote::jump_seed(ev.jump, ev.fall_time, feather);
    rm.flags = move_flags::merge_server_authored(rm.flags, ev.flags);
    match ev.verb {
        benilla_protocol::RelayVerb::Root(true) => {
            rm.flags = (rm.flags | move_flags::ROOT) & ROOT_APPLY_WIPE
        }
        benilla_protocol::RelayVerb::Root(false) => rm.flags &= !move_flags::ROOT,
        _ => {}
    }
    rm.pitch = ev.pitch;
    rm.vertical_velocity = vertical;
    rm.jump_xy_vel = xy;
    rm.last_apply_ms = now_ms;
    rm.last_apply_pos = ev.position;
    let pitch = if rm.flags & move_flags::SWIMMING != 0 && rm.flags & 3 != 0 {
        ev.pitch
    } else {
        0.
    };
    *pose = ObjectPose {
        position: ev.position,
        orientation: ev.orientation,
        pitch,
        bank: 0.,
    };
    descent
}

pub(super) fn sample_spline(
    m: &mut ObjectMotion,
    pose: &mut ObjectPose,
    now: Instant,
) -> Option<(u64, [f32; 3], bool)> {
    let mut target = None;
    m.facing_step = None;
    let Some(s) = m.spline.take() else {
        return None;
    };
    let (position, tangent, pitch) = s.sample(now);
    let done = now.saturating_duration_since(s.start) >= s.duration;
    if let Some(deck) = s.deck {
        if let Some(rider) = m.rider.as_mut().filter(|r| r.transport_guid == deck) {
            rider.local_pos = position;
            if let Some(f) = tangent {
                rider.local_orientation = f;
            }
            if done {
                match s.final_facing {
                    MonsterMoveFacing::Target(g) => target = Some((g, position, true)),
                    other => {
                        if let Some(f) = resolve_facing(other, position, |_| None) {
                            rider.local_orientation = f;
                        }
                    }
                }
            }
        }
    } else {
        pose.position = position;
        if let Some(f) = tangent {
            pose.orientation = f;
            (pose.pitch, pose.bank) = if !s.grounded {
                s.flight_attitude(now)
            } else if m.flags() & move_flags::SWIMMING != 0 {
                (pitch, 0.)
            } else {
                (0., 0.)
            };
        }
        if done {
            match s.final_facing {
                MonsterMoveFacing::Target(g) => target = Some((g, position, false)),
                other => {
                    if let Some(f) = resolve_facing(other, position, |_| None) {
                        pose.orientation = f;
                    }
                }
            }
        }
    }
    if done {
        if let Some(rm) = &mut m.remote {
            rm.flags &= !PATH_END_STOP;
        }
    } else {
        m.spline = Some(s);
    }
    target
}

pub(super) fn extrapolate(
    guid: u64,
    m: &mut ObjectMotion,
    pose: &mut ObjectPose,
    now_ms: f64,
    delta: Duration,
    world: Option<&dyn MotionWorld>,
) {
    let Some(rm) = &mut m.remote else { return };
    let dt = rm.fired_at_ms.take().map_or(delta, |fire| {
        Duration::from_secs_f64(((now_ms - fire) / 1000.).clamp(0., delta.as_secs_f64()))
    });
    let speeds = m.speeds.unwrap_or_default();
    let (mut p, vertical, speed) = reckon(
        guid,
        *pose,
        rm,
        speeds,
        rm.flags | m.modes,
        m.rider.is_some(),
        dt,
        world,
    );
    if let Some(ev) = rm.pending.front() {
        let remaining = ((ev.fire_ms - now_ms) / 1000.) as f32;
        if remaining > 0. && ev.mv.reconciles() {
            p.orientation = remote::facing_lerp(
                p.orientation,
                ev.mv.orientation,
                dt.as_secs_f32(),
                remaining,
            );
            let (predicted, ..) = rm.advance(*pose, speeds, dt.as_secs_f32() + remaining);
            p.position = remote::reconcile_lerp(
                p.position,
                predicted,
                ev.mv.position,
                ev.mv.flags & move_flags::SWIMMING != 0,
                dt.as_secs_f32(),
                remaining,
            );
        }
    }
    // remote::extrapolate_remote_units 0x607ed0 shuffle latch: only
    // this actual integration/reconcile increment counts. A packet
    // snap before this step must not become a guessed turn animation.
    let still = rm.flags
        & (move_flags::ANY_MOVE
            | move_flags::TURN_LEFT
            | move_flags::TURN_RIGHT
            | move_flags::FALLING
            | move_flags::SWIMMING)
        == 0;
    let step = remote::wrap_pi(p.orientation - pose.orientation);
    m.facing_step = (still && step.abs() > 1e-5).then_some(step);
    rm.vertical_velocity = vertical;
    rm.speed = speed;
    *pose = p;
}

impl ObjectMotion {
    pub fn animation_motion(&self, stand_state: u8, stealthed: bool) -> AnimationMotion {
        let m = self;
        let flying = m.spline.as_ref().is_some_and(|s| !s.grounded);
        if let Some(controlled) = m.controlled {
            return AnimationMotion {
                flying,
                ..controlled
            };
        }
        let swim = if m.derived_swimming {
            move_flags::SWIMMING
        } else {
            0
        };
        let (speed, vertical_speed, flags) = match m.remote.as_ref().filter(|_| m.spline.is_none())
        {
            Some(r) => (r.speed, r.vertical_velocity, r.flags | m.modes | swim),
            None => {
                let speed = m.spline.as_ref().map(Spline::speed).filter(|s| *s > 0.1);
                (
                    speed.unwrap_or(0.),
                    0.,
                    m.modes
                        | swim
                        | if speed.is_some() {
                            move_flags::FORWARD
                        } else {
                            0
                        },
                )
            }
        };
        let (flags, vertical_speed) = if let (None, Some(GroundState::Falling { elapsed_ms, .. })) =
            (&m.spline, m.ground_state)
        {
            let feather = flags & move_flags::SAFE_FALL != 0;
            let far = if elapsed_ms >= 500 && !feather {
                move_flags::FALLING_FAR
            } else {
                0
            };
            let terminal = if feather {
                menilla_movement::mover::FEATHER_TERMINAL_VELOCITY
            } else {
                menilla_movement::TERMINAL_FALL_SPEED
            };
            (
                flags | move_flags::FALLING | far,
                -(menilla_movement::GRAVITY * elapsed_ms as f32 * 0.001).min(terminal),
            )
        } else {
            (flags, vertical_speed)
        };
        AnimationMotion {
            speed,
            vertical_speed,
            flags,
            stand_state: stand_state,
            stealthed: stealthed,
            flying,
            walk_speed: m.speeds.map_or(2.5, |s| s.walk),
        }
    }
}
