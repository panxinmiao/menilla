//! Source follow and click-to-move steering (benilla 63167449, player/follow.rs
//! and player/approach.rs), sampled against the canonical WoW coordinates.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::f32::consts::{FRAC_PI_2, PI};

use menilla_session::world::{motion::ObjectPose, ObjectWorld};
use myth::math::Vec3;

use super::{DeckFrame, ObjectRef};

pub(crate) const TALK_STOP: f32 = 5.555_555_3 * 0.5;
pub(crate) const RANGE_STOP_FRACTION: f32 = 0.9;
pub(super) const LEASH_SQ: f32 = 6400.;
const TURN_DEADZONE: f32 = 0.001;
const BASE_RUN: f32 = 7.;
const TURN_NARROW: f32 = 800.;
const TURN_WIDE: f32 = 1200.;
const STUCK: f32 = 1. / 360.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApproachVerb {
    Talk,
    Loot,
    Use,
    Skin,
}

#[derive(Clone, Copy)]
pub(super) enum Toward {
    Object(ObjectRef, ApproachVerb),
    Point {
        position: [f32; 3],
        deck: Option<ObjectRef>,
        melee: bool,
    },
    Sky(f32, f32),
    Facing(f32),
}
impl Toward {
    pub(super) fn sky(direction: [f32; 3]) -> Option<Self> {
        let dir = Vec3::from_array(direction).normalize_or_zero();
        if dir == Vec3::ZERO || !dir.is_finite() {
            return None;
        }
        let pitch = if dir.z.abs() > 0.866_02 {
            FRAC_PI_2.copysign(dir.z)
        } else if dir.z.abs() > 0.173_64 {
            dir.z.asin()
        } else {
            0.
        };
        Some(Self::Sky(dir.y.atan2(dir.x), pitch))
    }

    fn target(self, objects: &ObjectWorld) -> Option<Option<Vec3>> {
        Some(match self {
            Self::Object(object, verb) => {
                let record = live(objects, object)?;
                if record.is_unit()
                    && (record.fields.unit_flags() & 0x0010_0000 != 0
                        || (record.fields.unit_is_dead()
                            && !matches!(verb, ApproachVerb::Loot | ApproachVerb::Skin)))
                {
                    return None;
                }
                Some(Vec3::from_array(record.pose()?.position))
            }
            Self::Point { position, deck, .. } => {
                let at = if let Some(deck) = deck {
                    live(objects, deck)?;
                    DeckFrame::armed(objects, deck.guid)?.world_position(position)
                } else {
                    position
                };
                Some(Vec3::from_array(at))
            }
            Self::Sky(..) | Self::Facing(_) => None,
        })
    }
}

pub(super) fn live(
    objects: &ObjectWorld,
    object: ObjectRef,
) -> Option<&menilla_session::world::ObjectRecord> {
    objects
        .object(object.guid)
        .filter(|record| record.allocation == object.allocation)
}

pub(super) enum AutoMove {
    Follow { target: ObjectRef, moving: bool },
    Approach(Approach),
}

pub(super) struct Approach {
    toward: Toward,
    stop: f32,
    turn_rate: Option<f32>,
    aligned: bool,
    last_pos: Vec3,
    held: bool,
    pitch: Option<f32>,
}

#[derive(Default)]
pub(super) struct Step {
    pub forward: bool,
    pub finished: bool,
    pub pitch: Option<f32>,
    pub arrival: Option<(ObjectRef, ApproachVerb)>,
}

fn vertical(delta: Vec3) -> bool {
    let dist = delta.length();
    dist > f32::EPSILON && delta.z.abs() / dist > 0.999_847_7
}

fn steer(pose: &mut ObjectPose, remaining: f32, rate: f32, dt: f32) {
    if remaining.abs() > TURN_DEADZONE {
        let budget = rate * dt;
        pose.orientation += remaining.clamp(-budget, budget);
    }
}

fn remaining_angle(bearing: f32, facing: f32) -> f32 {
    (bearing - facing + PI).rem_euclid(std::f32::consts::TAU) - PI
}

impl AutoMove {
    pub(super) fn approach(toward: Toward, stop: f32, from: [f32; 3]) -> Self {
        Self::Approach(Approach {
            toward,
            stop,
            turn_rate: None,
            aligned: false,
            last_pos: Vec3::from_array(from),
            held: false,
            pitch: match toward {
                Toward::Sky(_, pitch) => Some(pitch),
                _ => None,
            },
        })
    }

    pub(super) fn follow(&self) -> bool {
        matches!(self, Self::Follow { .. })
    }

    pub(super) fn facing(&self) -> bool {
        matches!(self, Self::Approach(goal) if matches!(goal.toward, Toward::Facing(_)))
    }

    pub(super) fn step(
        &mut self,
        pose: &mut ObjectPose,
        objects: &ObjectWorld,
        speed: f32,
        dt: f32,
        rooted: bool,
        swimming: bool,
    ) -> Step {
        let finish = Step {
            finished: true,
            ..Step::default()
        };
        let position = Vec3::from_array(pose.position);
        match self {
            Self::Follow { target, moving } => {
                let Some(target) = live(objects, *target).and_then(|r| r.pose()) else {
                    return finish;
                };
                let d = Vec3::from_array(target.position) - position;
                if vertical(d) {
                    return finish;
                }
                let distance = d.truncate().length();
                if distance < f32::EPSILON {
                    return Step::default();
                }
                let remaining = remaining_angle(d.y.atan2(d.x), pose.orientation);
                steer(pose, remaining, PI, dt);
                *moving = if *moving {
                    distance > 3. * (speed / BASE_RUN)
                } else {
                    distance >= 4.5 * (speed / BASE_RUN).max(1.)
                };
                Step {
                    forward: *moving,
                    ..Step::default()
                }
            }
            Self::Approach(goal) => {
                let Some(target) = goal.toward.target(objects) else {
                    return finish;
                };
                let talk = matches!(goal.toward, Toward::Object(_, ApproachVerb::Talk));
                let melee = matches!(goal.toward, Toward::Point { melee: true, .. });
                let scale = if talk || melee {
                    1.
                } else {
                    (speed / BASE_RUN).max(1.)
                };
                let snap = if melee { goal.stop } else { 0.5 };
                let delta = target.map(|p| p - position);
                let distance = delta.map(|d| {
                    let flat = d.truncate().length_squared();
                    if !swimming && flat <= (snap * scale).powi(2) {
                        flat
                    } else {
                        d.length_squared()
                    }
                });
                if (melee || matches!(goal.toward, Toward::Object(..)))
                    && distance.is_some_and(|d2| d2 >= LEASH_SQ)
                {
                    return finish;
                }
                if goal.aligned
                    && !talk
                    && target.is_some_and(|at| {
                        goal.last_pos.distance_squared(at) < position.distance_squared(at)
                    })
                {
                    return finish;
                }
                let bearing = match goal.toward {
                    Toward::Sky(facing, _) | Toward::Facing(facing) => facing,
                    _ => delta.map_or(pose.orientation, |d| d.y.atan2(d.x)),
                };
                let remaining = remaining_angle(bearing, pose.orientation);
                let turning = remaining.abs() > TURN_DEADZONE;
                if turning {
                    let rate = *goal.turn_rate.get_or_insert_with(|| {
                        if remaining.abs() > 2. * PI / 3. {
                            TURN_WIDE.to_radians()
                        } else {
                            TURN_NARROW.to_radians()
                        }
                    });
                    steer(pose, remaining, rate, dt);
                } else {
                    goal.aligned = true;
                }
                if matches!(goal.toward, Toward::Facing(_)) {
                    return if turning { Step::default() } else { finish };
                }
                if distance.is_some_and(|d2| d2 <= (goal.stop * scale).powi(2)) {
                    let mut step = finish;
                    if let Toward::Object(target, verb) = goal.toward {
                        if delta.is_some_and(|d| d.truncate().length_squared() > f32::EPSILON) {
                            pose.orientation = bearing;
                        }
                        step.arrival = Some((target, verb));
                    }
                    return step;
                }
                if (!turning
                    && goal.held
                    && position.distance_squared(goal.last_pos) < STUCK * STUCK)
                    || delta.is_some_and(vertical)
                {
                    return finish;
                }
                goal.last_pos = position;
                goal.held = !rooted;
                Step {
                    forward: goal.held,
                    pitch: goal.pitch.take().filter(|_| swimming),
                    ..Step::default()
                }
            }
        }
    }
}
