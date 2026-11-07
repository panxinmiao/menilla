//! The source movement clock, remote relays and server splines. ObjectBody owns
//! position/yaw; movement state never keeps a second mutable position mirror.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod flags;
mod relay;
mod remote;
mod spline;
use super::{ObjectBody, ObjectRecord, ObjectWorld};
use benilla_protocol::{EntityKind, MonsterMoveFacing, MoveSpeeds, SessionEvent, TransportPose};
pub use flags::move_flags;
use relay::{PendingMove, RelayMove};
use remote::{FallHeight, RemoteMotion};
pub use spline::Spline;
use spline::{
    create_spline, far_stop, monster_move_spline, ridden_create_path, snap_from_three_yards,
};
use std::time::{Duration, Instant};

const ROOT_APPLY_WIPE: u32 = 0xffe0_7f00;
const PATH_START_STOP: u32 = 0x041f_e0ff;
const PATH_END_STOP: u32 = move_flags::FORWARD | move_flags::BACKWARD | 0x8000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectPose {
    pub position: [f32; 3],
    pub orientation: f32,
    pub pitch: f32,
    pub bank: f32,
}
/// `creature_anim::select::unify` over the actual mover/path and descriptors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimationMotion {
    pub speed: f32,
    pub vertical_speed: f32,
    pub flags: u32,
    pub stand_state: u8,
    pub stealthed: bool,
    pub flying: bool,
    pub walk_speed: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransportRider {
    pub transport_guid: u64,
    pub local_pos: [f32; 3],
    pub local_orientation: f32,
}
impl From<&TransportPose> for TransportRider {
    fn from(t: &TransportPose) -> Self {
        Self {
            transport_guid: t.guid,
            local_pos: [t.pos.x, t.pos.y, t.pos.z],
            local_orientation: t.orientation,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransportAnchor {
    pub progress_ms: u32,
    pub at: Instant,
}
impl TransportAnchor {
    pub fn progress(self, now: Instant) -> u64 {
        u64::from(self.progress_ms)
            .saturating_add(now.saturating_duration_since(self.at).as_millis() as u64)
    }
}

/// Actual collision/room owner. None at the call site means no loaded world,
/// exactly as the source arrival handler's optional MoverWorld. No flat floor
/// or guessed liquid is supplied by this module.
pub trait MotionWorld {
    fn resolve(&self, step: &MotionStep) -> [f32; 3];
    fn swimming(&self, _request: &GroundRequest, _was_swimming: bool) -> Option<bool> {
        None
    }
    /// Source creature ground/swim derivation, after all spline samples. A host
    /// without the ground owner leaves the wire/sample Z unchanged.
    fn ground(&self, _request: &GroundRequest) -> Option<f32> {
        None
    }
}
#[derive(Clone, Copy, Debug)]
pub struct MotionStep {
    pub guid: u64,
    pub from: [f32; 3],
    pub proposed: [f32; 3],
    pub flags: u32,
    pub dt: Duration,
    pub airborne: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct GroundRequest {
    pub guid: u64,
    pub position: [f32; 3],
    pub flags: u32,
    pub spline: Option<(u32, Instant)>,
    pub unit_flags: u32,
    pub native_display: Option<u32>,
    pub rendered_display: Option<u32>,
    pub scale: f32,
}
/// Effects whose original animation/control owners execute after the handler.
/// They are never turned into invented UI state or automatic network acks.
#[derive(Clone, Debug, PartialEq)]
pub enum MotionEffect {
    HardLanding { guid: u64, descent: f32 },
    UnnockPrecast { guid: u64, moving: bool },
    StopAutoMove { guid: u64 },
}

#[derive(Clone, Debug, Default)]
pub struct ObjectMotion {
    speeds: Option<MoveSpeeds>,
    modes: u32,
    rider: Option<TransportRider>,
    anchor: Option<TransportAnchor>,
    pub(super) spline: Option<Spline>,
    held_spline: bool,
    stopped: Option<u32>,
    remote: Option<RemoteMotion>,
    pitch: f32,
    bank: f32,
    ground_derived: bool,
    placement_rotation: Option<[f32; 4]>,
    derived_swimming: bool,
    transport_armed: bool,
    render_scale: Option<f32>,
    controlled: Option<AnimationMotion>,
    // Source remote extrapolation's actual applied yaw, not a render-frame diff.
    facing_step: Option<f32>,
}
impl ObjectMotion {
    pub fn facing_step(&self) -> Option<f32> {
        self.facing_step
    }
    pub fn speeds(&self) -> Option<MoveSpeeds> {
        self.speeds
    }
    pub fn modes(&self) -> u32 {
        self.modes
    }
    pub fn flags(&self) -> u32 {
        self.modes
            | self
                .controlled
                .map_or_else(|| self.remote.as_ref().map_or(0, |r| r.flags), |m| m.flags)
            | if self.derived_swimming {
                move_flags::SWIMMING
            } else {
                0
            }
    }
    pub fn speed(&self) -> f32 {
        self.spline.as_ref().map_or_else(
            || self.remote.as_ref().map_or(0., |r| r.speed),
            Spline::speed,
        )
    }
    pub fn vertical_speed(&self) -> f32 {
        self.remote.as_ref().map_or(0., |r| r.vertical_velocity)
    }
    pub fn rider(&self) -> Option<TransportRider> {
        self.rider
    }
    pub fn anchor(&self) -> Option<TransportAnchor> {
        self.anchor
    }
    pub fn spline(&self) -> Option<&Spline> {
        self.spline.as_ref()
    }
    pub fn stopped_spline(&self) -> Option<u32> {
        self.stopped
    }
    pub fn pending_moves(&self) -> usize {
        self.remote.as_ref().map_or(0, |r| r.pending.len())
    }
    pub fn placement_rotation(&self) -> Option<[f32; 4]> {
        self.placement_rotation
    }
    pub fn scale(&self) -> f32 {
        self.render_scale.unwrap_or(1.)
    }
    pub(super) fn descriptor_scale(&mut self, fields: &benilla_protocol::ObjectFields) {
        if let Some((_, value)) = fields.raw_fields().find(|(index, _)| *index == 4) {
            self.render_scale = Some(f32::from_bits(value));
        }
    }
    pub(super) fn one_off_pose(&mut self, orientation: f32) {
        self.pitch = 0.;
        self.bank = 0.;
        if self.placement_rotation.is_some() {
            self.placement_rotation = Some(glam::Quat::from_rotation_z(orientation).to_array());
        }
    }
    /// Release keeps pose/speeds/modes/rider/anchor, but respawn constructs a
    /// new mover: no relay, live path or held-spline component survives.
    pub(super) fn release(&mut self) {
        self.remote = None;
        self.spline = None;
        self.held_spline = false;
        self.stopped = None;
        self.ground_derived = false;
        self.derived_swimming = false;
        self.transport_armed = false;
        self.controlled = None;
        self.facing_step = None;
    }
}
impl ObjectRecord {
    pub fn animation_motion(&self) -> AnimationMotion {
        let m = &self.motion;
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
        AnimationMotion {
            speed,
            vertical_speed,
            flags,
            stand_state: self.fields.unit_stand_state(),
            stealthed: self.fields.unit_is_stealthed(),
            flying,
            walk_speed: m.speeds.map_or(2.5, |s| s.walk),
        }
    }
    pub fn pose(&self) -> Option<ObjectPose> {
        match self.body {
            ObjectBody::World {
                position,
                orientation,
                ..
            } => Some(ObjectPose {
                position,
                orientation,
                pitch: self.motion.pitch,
                bank: self.motion.bank,
            }),
            ObjectBody::Item { .. } => None,
        }
    }
    fn write_pose(&mut self, pose: ObjectPose) {
        if let ObjectBody::World {
            position,
            orientation,
            ..
        } = &mut self.body
        {
            *position = pose.position;
            *orientation = pose.orientation;
            self.motion.pitch = pose.pitch;
            self.motion.bank = pose.bank;
        }
    }
}

impl ObjectWorld {
    pub fn self_guid(&self) -> Option<u64> {
        self.self_guid
    }
    /// The real controller publishes its one committed pose and source anim word.
    /// It cannot write an unclaimed or non-unit body by accident.
    pub fn commit_controlled(
        &mut self,
        guid: u64,
        pose: ObjectPose,
        state: AnimationMotion,
    ) -> bool {
        if self.mover != Some(guid) {
            return false;
        }
        let Some(record) = self.live.get_mut(&guid).filter(|r| r.is_unit()) else {
            return false;
        };
        record.motion.remote = None;
        record.motion.controlled = Some(state);
        record.write_pose(pose);
        true
    }
    pub fn clear_controlled(&mut self, guid: u64) {
        if let Some(r) = self.live.get_mut(&guid) {
            r.motion.controlled = None;
        }
    }
    pub fn cancel_controlled_path(&mut self, guid: u64) {
        if let Some(r) = self.live.get_mut(&guid) {
            r.motion.spline = None;
            r.motion.held_spline = false;
            r.motion.stopped = None;
        }
    }
    pub fn take_stopped_spline(&mut self, guid: u64) -> Option<u32> {
        self.live.get_mut(&guid)?.motion.stopped.take()
    }
    pub fn rider_world_pose(&self, rider: TransportRider) -> Option<ObjectPose> {
        self.deck_pose(rider, false)
    }
    /// A real server relocation may land before the current movement owner may
    /// drive; unlike input, this never requires ActiveMover/control permission.
    pub fn relocate(&mut self, guid: u64, pose: ObjectPose) -> bool {
        let Some(r) = self.live.get_mut(&guid).filter(|r| r.is_unit()) else {
            return false;
        };
        r.write_pose(pose);
        true
    }
    pub fn take_motion_effects(&mut self) -> Vec<MotionEffect> {
        std::mem::take(&mut self.motion_effects)
    }
    pub(super) fn seed_motion(&mut self, guid: u64, event: &SessionEvent, now: Instant) {
        let SessionEvent::ObjectCreate {
            kind,
            mover,
            speeds,
            transport,
            transport_progress,
            spline,
            scale,
            ..
        } = event
        else {
            return;
        };
        let now_ms = self.motion_ms(now);
        let unit = matches!(kind, EntityKind::Unit | EntityKind::Player);
        let rider = unit
            .then_some(transport.as_ref())
            .flatten()
            .map(TransportRider::from);
        let seated = rider.and_then(|r| self.deck_pose(r, false));
        let target = |g| {
            self.live
                .get(&g)
                .and_then(ObjectRecord::pose)
                .map(|p| p.position)
        };
        let Some(record) = self.live.get(&guid) else {
            return;
        };
        let mut pose = record.pose().expect("world create has pose");
        if let Some(p) = seated {
            pose = p;
        }
        let mut end_facing = None;
        if rider.is_none() {
            if let Some(s) = spline.as_ref() {
                if let Some((last, tangent)) = ridden_create_path(s, now) {
                    pose.position = snap_from_three_yards(pose.position, last);
                    end_facing = resolve_facing(s.facing, pose.position, target).or(tangent);
                    if let Some(f) = end_facing {
                        pose.orientation = f;
                    }
                }
            }
        }
        let walk = spline.clone().and_then(|s| create_spline(s, now));
        let own = self.self_guid == Some(guid);
        let record = self.live.get_mut(&guid).unwrap();
        // Existing non-units reject create movement, but still refresh identity
        // and the source movement companions that their block actually supplies.
        let motion = &mut record.motion;
        motion.render_scale = Some(*scale);
        if *kind == EntityKind::GameObject && motion.placement_rotation.is_none() {
            let q = record
                .fields
                .gameobject_rotation()
                .filter(|q| q.iter().map(|v| v * v).sum::<f32>() > 0.5)
                .map(|q| glam::Quat::from_array(q).normalize())
                .unwrap_or_else(|| glam::Quat::from_rotation_z(pose.orientation));
            motion.placement_rotation = Some(q.to_array());
            let q = q.to_array();
            pose.orientation = glam::Quat::from_xyzw(-q[1], q[2], -q[0], q[3])
                .to_euler(glam::EulerRot::YXZ)
                .0;
        }
        if let Some(s) = speeds {
            motion.speeds = Some(*s);
        }
        if motion.anchor.is_none()
            && *kind == EntityKind::GameObject
            && matches!(record.fields.gameobject_type_id(), 11 | 15)
        {
            motion.anchor = transport_progress.map(|t| TransportAnchor {
                progress_ms: t.progress_ms,
                at: t.arrived.unwrap_or(now),
            });
        }
        motion.rider = rider;
        let held_chain = motion
            .remote
            .as_ref()
            .map(|r| r.relay.clone())
            .unwrap_or_default();
        motion.remote = mover.filter(|_| unit && !own).map(|m| {
            let mut relay = held_chain;
            relay.seed_at_create(m.time, now_ms);
            let mut flags = move_flags::merge_server_authored(0, m.flags);
            if spline.is_some() && walk.is_none() {
                flags &= !PATH_END_STOP;
            }
            let falling = flags & move_flags::FALLING != 0;
            let feather = flags & move_flags::SAFE_FALL != 0;
            let (vertical_velocity, jump_xy_vel) = if falling {
                remote::jump_seed(m.jump, m.fall_time, feather)
            } else {
                (0., [0.; 2])
            };
            RemoteMotion {
                flags,
                pitch: m.pitch,
                speed: 0.,
                vertical_velocity,
                jump_xy_vel,
                fall_start: falling.then(|| {
                    FallHeight::airborne(
                        pose.position,
                        transport.as_ref(),
                        m.jump,
                        m.fall_time,
                        feather,
                    )
                }),
                pending: Default::default(),
                relay,
                last_apply_ms: now_ms,
                last_apply_pos: pose.position,
                fired_at_ms: None,
            }
        });
        motion.held_spline = motion.remote.is_some() && spline.is_some();
        motion.spline = walk;
        motion.stopped = None;
        if let Some(m) = mover {
            pose.pitch = if m.flags & move_flags::SWIMMING != 0 && m.flags & 3 != 0 {
                m.pitch
            } else {
                0.
            };
        }
        if end_facing.is_some() {
            pose.bank = 0.;
        }
        record.write_pose(pose);
    }
    fn motion_ms(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.motion_origin)
            .as_secs_f64()
            * 1000.
    }
    fn deck_pose(&self, rider: TransportRider, armed: bool) -> Option<ObjectPose> {
        let deck = self.live.get(&rider.transport_guid)?;
        if deck.fields.object_type() != Some(benilla_protocol::messages::ObjectType::GameObject)
            || deck.fields.gameobject_flags() & 8 == 0
        {
            return None;
        }
        if armed && !deck.motion.transport_armed {
            return None;
        }
        let at = deck.pose()?;
        // The source matrix uses the complete placement quaternion, not merely
        // yaw; scale is deliberately absent from transport::on_deck.
        let q = deck
            .motion
            .placement_rotation
            .map(glam::Quat::from_array)
            .unwrap_or_else(|| glam::Quat::from_rotation_z(at.orientation));
        let p = glam::Vec3::from_array(at.position) + q * glam::Vec3::from_array(rider.local_pos);
        Some(ObjectPose {
            position: p.to_array(),
            orientation: rider.local_orientation + at.orientation,
            pitch: 0.,
            bank: 0.,
        })
    }
    pub(super) fn motion_event(
        &mut self,
        event: &SessionEvent,
        now: Instant,
        world: Option<&dyn MotionWorld>,
    ) -> Option<()> {
        match event {
            SessionEvent::UnitMove {
                guid,
                position,
                orientation,
                flags,
                pitch,
                time,
                verb,
                fall_time,
                jump,
                transport,
            } => {
                if self.self_guid == Some(*guid) {
                    return None;
                } // actual Player::wire_in owner
                if !self.live.get(guid).is_some_and(ObjectRecord::is_unit) {
                    return Some(());
                }
                let mv = RelayMove {
                    wire_ms: *time,
                    position: *position,
                    orientation: *orientation,
                    flags: *flags,
                    pitch: *pitch,
                    fall_time: *fall_time,
                    jump: *jump,
                    transport: *transport,
                    verb: *verb,
                };
                self.relay_move(*guid, mv, now, world);
            }
            SessionEvent::MoveTimeSkipped { guid, lag_ms } => {
                if let Some(rm) = self
                    .live
                    .get_mut(guid)
                    .and_then(|r| r.motion.remote.as_mut())
                {
                    rm.relay.skip_time(*lag_ms);
                }
            }
            SessionEvent::MonsterMove {
                guid,
                transport,
                start,
                spline_id,
                path,
                facing,
                stop,
                duration_ms,
                flying,
                run_mode,
            } => {
                self.monster_move(
                    *guid,
                    *transport,
                    *start,
                    *spline_id,
                    path.clone(),
                    *facing,
                    *stop,
                    *duration_ms,
                    *flying,
                    *run_mode,
                    now,
                );
                if self.self_guid == Some(*guid) {
                    return None;
                }
            }
            SessionEvent::SplineMoveMode { guid, mode, apply } => {
                if let Some(r) = self.live.get_mut(guid) {
                    if *apply {
                        r.motion.modes |= mode.flag();
                    } else {
                        r.motion.modes &= !mode.flag();
                    }
                    if *mode == benilla_protocol::SplineMode::Root && *apply {
                        if let Some(m) = &mut r.motion.remote {
                            m.flags &=
                                ROOT_APPLY_WIPE & !(move_flags::FALLING | move_flags::FALLING_FAR);
                            m.speed = 0.;
                            m.vertical_velocity = 0.;
                            m.jump_xy_vel = [0.; 2];
                            m.fall_start = None;
                        }
                    }
                }
            }
            SessionEvent::SpeedChanged { guid, kind, speed }
            | SessionEvent::ForceSpeedChange {
                guid, kind, speed, ..
            } => {
                if let Some(s) = self
                    .live
                    .get_mut(guid)
                    .and_then(|r| r.motion.speeds.as_mut())
                {
                    match kind {
                        benilla_protocol::SpeedKind::Walk => s.walk = *speed,
                        benilla_protocol::SpeedKind::Run => s.run = *speed,
                        benilla_protocol::SpeedKind::RunBack => s.run_back = *speed,
                        benilla_protocol::SpeedKind::Swim => s.swim = *speed,
                        benilla_protocol::SpeedKind::SwimBack => s.swim_back = *speed,
                        benilla_protocol::SpeedKind::TurnRate => s.turn_rate = *speed,
                    }
                }
                if self.self_guid == Some(*guid)
                    && matches!(event, SessionEvent::ForceSpeedChange { .. })
                {
                    return None;
                } // controller owes ack
            }
            _ => return None,
        }
        Some(())
    }
    fn relay_move(
        &mut self,
        guid: u64,
        mv: RelayMove,
        now: Instant,
        world: Option<&dyn MotionWorld>,
    ) {
        let now_ms = self.motion_ms(now);
        let r = self.live.get_mut(&guid).unwrap();
        let pose = r.pose().unwrap();
        let forced = r.motion.held_spline;
        r.motion.spline = None;
        r.motion.held_spline = false;
        r.motion.ground_derived = false;
        r.motion.derived_swimming = false;
        let rm = r.motion.remote.get_or_insert_with(|| RemoteMotion {
            flags: 0,
            pitch: 0.,
            speed: 0.,
            vertical_velocity: 0.,
            jump_xy_vel: [0.; 2],
            fall_start: None,
            pending: Default::default(),
            relay: Default::default(),
            last_apply_ms: now_ms,
            last_apply_pos: pose.position,
            fired_at_ms: None,
        });
        let fire_ms = if forced {
            rm.relay.schedule_forced(mv.wire_ms, now_ms)
        } else {
            rm.relay
                .schedule(mv.wire_ms, now_ms, rm.flags, rm.pending.is_empty())
        };
        let snap = arrival_snap();
        let immediate = forced
            || snap
            || (rm.pending.is_empty() && self.move_tick.is_some_and(|t| fire_ms <= t));
        if immediate {
            self.apply_relay(guid, &mv, now_ms);
            let rider = self.live[&guid].motion.rider;
            let seated = rider.and_then(|r| self.deck_pose(r, false));
            if let Some(pose) = seated {
                self.live.get_mut(&guid).unwrap().write_pose(pose);
            } else if !forced {
                self.catch_up(guid, self.move_tick.map_or(0., |t| t - fire_ms), world);
            }
        } else {
            self.live
                .get_mut(&guid)
                .unwrap()
                .motion
                .remote
                .as_mut()
                .unwrap()
                .pending
                .push_back(PendingMove { fire_ms, mv });
        }
    }
    fn apply_relay(&mut self, guid: u64, ev: &RelayMove, now_ms: f64) {
        let r = self.live.get_mut(&guid).unwrap();
        r.motion.rider = ev.transport.as_ref().map(TransportRider::from);
        let rm = r.motion.remote.as_mut().unwrap();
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
        if let Some(descent) = descent {
            self.motion_effects
                .push(MotionEffect::HardLanding { guid, descent });
        }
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
        r.write_pose(ObjectPose {
            position: ev.position,
            orientation: ev.orientation,
            pitch,
            bank: 0.,
        });
    }
    fn catch_up(&mut self, guid: u64, late_ms: f64, world: Option<&dyn MotionWorld>) {
        let r = self.live.get_mut(&guid).unwrap();
        let pose = r.pose().unwrap();
        let m = &mut r.motion;
        let Some(rm) = &mut m.remote else { return };
        if late_ms <= 0. || rm.flags & move_flags::ANY_MOVE == 0 || m.rider.is_some() {
            return;
        }
        let dt = Duration::from_secs_f64(late_ms / 1000.);
        let (pose, vertical, speed) = reckon(
            guid,
            pose,
            rm,
            m.speeds.unwrap_or_default(),
            rm.flags | m.modes,
            false,
            dt,
            world,
        );
        rm.vertical_velocity = vertical;
        rm.speed = speed;
        r.write_pose(pose);
    }
    #[allow(clippy::too_many_arguments)]
    fn monster_move(
        &mut self,
        guid: u64,
        transport: Option<u64>,
        start: [f32; 3],
        id: u32,
        mut path: Vec<[f32; 3]>,
        facing: MonsterMoveFacing,
        mut stop: bool,
        mut duration: u32,
        flying: bool,
        mut run_mode: bool,
        now: Instant,
    ) {
        let Some(r) = self.live.get_mut(&guid) else {
            return;
        };
        let Some(pose) = r.pose() else { return };
        let m = &mut r.motion;
        if let Some(rm) = &mut m.remote {
            for queued in std::mem::take(&mut rm.pending) {
                match queued.mv.verb {
                    benilla_protocol::RelayVerb::Root(true) => {
                        rm.flags =
                            ((rm.flags & !PATH_START_STOP) | move_flags::ROOT) & ROOT_APPLY_WIPE
                    }
                    benilla_protocol::RelayVerb::Root(false) => rm.flags &= !move_flags::ROOT,
                    benilla_protocol::RelayVerb::Teleport => {
                        m.rider = queued.mv.transport.as_ref().map(TransportRider::from);
                        if let ObjectBody::World {
                            position,
                            orientation,
                            ..
                        } = &mut r.body
                        {
                            *position = queued.mv.position;
                            *orientation = queued.mv.orientation;
                        }
                    }
                    _ => {}
                }
            }
            rm.flags &= !PATH_START_STOP;
            rm.vertical_velocity = 0.;
            rm.jump_xy_vel = [0.; 2];
            rm.fall_start = None;
        }
        let rooted = (m.modes | m.remote.as_ref().map_or(0, |m| m.flags)) & move_flags::ROOT != 0;
        m.held_spline = self.mover != Some(guid);
        let from = if transport.is_some() {
            m.rider.map(|r| r.local_pos)
        } else {
            Some(pose.position)
        };
        if let Some((leg, ms)) = stop
            .then_some(from)
            .flatten()
            .and_then(|p| far_stop(p, start, m.speeds.map_or(0., |s| s.run)))
        {
            path = leg;
            duration = ms;
            stop = false;
            run_mode = true;
        }
        let spline = (!rooted)
            .then(|| {
                monster_move_spline(
                    path, id, stop, duration, flying, run_mode, facing, transport, now,
                )
            })
            .flatten();
        let face_now = if spline.is_none() {
            facing
        } else {
            MonsterMoveFacing::None
        };
        let world_pose = pose;
        let resolved = resolve_facing(face_now, world_pose.position, |g| {
            self.live
                .get(&g)
                .and_then(ObjectRecord::pose)
                .map(|p| p.position)
        });
        let deck_yaw = transport
            .and_then(|g| self.live.get(&g).and_then(ObjectRecord::pose))
            .map(|p| p.orientation);
        let r = self.live.get_mut(&guid).unwrap();
        if let Some(deck) = transport {
            let facing = match face_now {
                MonsterMoveFacing::Angle(a) => Some(a),
                MonsterMoveFacing::None => None,
                _ => resolved.zip(deck_yaw).map(|(f, y)| f - y),
            };
            let old = r.motion.rider;
            r.motion.rider = Some(TransportRider {
                transport_guid: deck,
                local_pos: start,
                local_orientation: facing
                    .or(old.map(|r| r.local_orientation))
                    .unwrap_or_default(),
            });
        } else {
            r.motion.rider = None;
            if let Some(f) = resolved {
                let mut p = r.pose().unwrap();
                p.orientation = f;
                r.write_pose(p);
            }
        }
        self.motion_effects.push(MotionEffect::UnnockPrecast {
            guid,
            moving: !rooted,
        });
        if rooted {
            return;
        } // source leaves the previous spline on this branch
        r.motion.spline = spline;
        r.motion.stopped = r.motion.spline.is_none().then_some(id);
        if !stop && self.active_mover() == Some(guid) {
            self.motion_effects
                .push(MotionEffect::StopAutoMove { guid });
        }
    }

    /// Source Net frame ladder after all packet callbacks: sample every path,
    /// resolve end targets after every path moved, derive ground, fire due
    /// relays, extrapolate their remaining real-time window, then compose riders.
    /// Active-player input/server-ride acks and transport timetables are separate
    /// real owners; this function never emits a guessed movement packet.
    pub fn advance_motion(
        &mut self,
        now: Instant,
        delta: Duration,
        world: Option<&dyn MotionWorld>,
    ) {
        let now_ms = self.motion_ms(now);
        let mut ids: Vec<_> = self.live.iter().map(|(&g, r)| (r.listed, g)).collect();
        ids.sort_unstable();
        let mut targets = Vec::new();
        for &(_, guid) in &ids {
            let r = self.live.get_mut(&guid).unwrap();
            r.motion.facing_step = None;
            let Some(mut pose) = r.pose() else { continue };
            let Some(s) = r.motion.spline.take() else {
                continue;
            };
            let (position, tangent, pitch) = s.sample(now);
            let done = now.saturating_duration_since(s.start) >= s.duration;
            if let Some(deck) = s.deck {
                if let Some(rider) = r.motion.rider.as_mut().filter(|r| r.transport_guid == deck) {
                    rider.local_pos = position;
                    if let Some(f) = tangent {
                        rider.local_orientation = f;
                    }
                    if done {
                        match s.final_facing {
                            MonsterMoveFacing::Target(g) => targets.push((guid, g, position, true)),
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
                    } else if r.motion.flags() & move_flags::SWIMMING != 0 {
                        (pitch, 0.)
                    } else {
                        (0., 0.)
                    };
                }
                if done {
                    match s.final_facing {
                        MonsterMoveFacing::Target(g) => targets.push((guid, g, position, false)),
                        other => {
                            if let Some(f) = resolve_facing(other, position, |_| None) {
                                pose.orientation = f;
                            }
                        }
                    }
                }
                r.write_pose(pose);
            }
            if done {
                if let Some(rm) = &mut r.motion.remote {
                    rm.flags &= !PATH_END_STOP;
                }
            } else {
                r.motion.spline = Some(s);
            }
        }
        for (guid, target, at, deck) in targets {
            let f = resolve_facing(MonsterMoveFacing::Target(target), at, |g| {
                self.live
                    .get(&g)
                    .and_then(ObjectRecord::pose)
                    .map(|p| p.position)
            });
            if let Some(f) = f {
                let r = self.live.get_mut(&guid).unwrap();
                if deck {
                    if let Some(rider) = &mut r.motion.rider {
                        rider.local_orientation = f;
                    }
                } else {
                    let mut p = r.pose().unwrap();
                    p.orientation = f;
                    r.write_pose(p);
                }
            }
        }
        // A source ground owner retains its own seat/cache/room facts; it is
        // called only for units whose Z belongs to the source ground derivation.
        if let Some(world) = world {
            let own = self.active_mover();
            for &(_, guid) in &ids {
                let r = self.live.get_mut(&guid).unwrap();
                let Some(mut p) = r.pose() else { continue };
                let m = &mut r.motion;
                let kind = match r.body {
                    ObjectBody::World { kind, .. } => kind,
                    _ => continue,
                };
                let self_moving = m
                    .remote
                    .as_ref()
                    .is_some_and(|m| m.flags & move_flags::INTEGRATED != 0);
                let derived = own != Some(guid)
                    && !(self_moving && m.spline.is_none())
                    && match kind {
                        EntityKind::Unit => true,
                        EntityKind::Player => m.spline.is_some() || m.ground_derived,
                        _ => false,
                    };
                if !derived {
                    continue;
                }
                let display =
                    |v: Option<i32>| v.and_then(|d| u32::try_from(d).ok()).filter(|d| *d != 0);
                let request = GroundRequest {
                    guid,
                    position: p.position,
                    flags: m.flags(),
                    spline: m.spline.as_ref().map(|s| (s.id, s.start)),
                    unit_flags: r.fields.unit_flags(),
                    native_display: display(r.fields.unit_native_displayid()),
                    rendered_display: display(r.fields.unit_displayid()),
                    scale: m.scale(),
                };
                if let Some(swimming) = world.swimming(&request, m.derived_swimming) {
                    m.derived_swimming = swimming;
                }
                if m.flags() & move_flags::SWIMMING != 0
                    || m.spline
                        .as_ref()
                        .is_some_and(|s| !s.grounded || s.deck.is_some())
                {
                    continue;
                }
                if let Some(z) = world.ground(&request) {
                    p.position[2] = z;
                    m.ground_derived = true;
                    r.write_pose(p);
                }
            }
        }
        let own = self.active_mover();
        for &(_, guid) in &ids {
            if own == Some(guid) || self.live[&guid].motion.spline.is_some() {
                continue;
            }
            loop {
                let ev = self
                    .live
                    .get_mut(&guid)
                    .and_then(|r| r.motion.remote.as_mut())
                    .and_then(|m| {
                        m.pending
                            .front()
                            .is_some_and(|e| e.fire_ms <= now_ms)
                            .then(|| m.pending.pop_front().unwrap())
                    });
                let Some(ev) = ev else { break };
                self.apply_relay(guid, &ev.mv, now_ms);
                self.live
                    .get_mut(&guid)
                    .unwrap()
                    .motion
                    .remote
                    .as_mut()
                    .unwrap()
                    .fired_at_ms = Some(ev.fire_ms);
            }
        }
        self.move_tick = Some(now_ms);
        for &(_, guid) in &ids {
            if own == Some(guid) {
                continue;
            }
            let r = self.live.get_mut(&guid).unwrap();
            if r.motion.spline.is_some() {
                continue;
            }
            let Some(pose) = r.pose() else { continue };
            let m = &mut r.motion;
            let Some(rm) = &mut m.remote else { continue };
            let dt = rm.fired_at_ms.take().map_or(delta, |fire| {
                Duration::from_secs_f64(((now_ms - fire) / 1000.).clamp(0., delta.as_secs_f64()))
            });
            let speeds = m.speeds.unwrap_or_default();
            let (mut p, vertical, speed) = reckon(
                guid,
                pose,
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
                    let (predicted, ..) = rm.advance(pose, speeds, dt.as_secs_f32() + remaining);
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
            r.write_pose(p);
        }
        // Full timetable/moving-deck collision publication is an external owner.
        // Its real pose may be published before this call with set_transport_pose.
        self.compose_riders();
    }
    pub fn compose_riders(&mut self) {
        let poses: Vec<_> = self
            .live
            .iter()
            .filter(|(&g, _)| self.active_mover() != Some(g))
            .filter_map(|(&g, r)| {
                r.motion
                    .rider
                    .and_then(|r| self.deck_pose(r, true))
                    .map(|p| (g, p))
            })
            .collect();
        for (g, p) in poses {
            self.live.get_mut(&g).unwrap().write_pose(p);
        }
    }
    /// A real timetable/elevator owner may publish its evaluated transport pose;
    /// this does not make up a route, map, clock or collision body.
    pub fn set_transport_pose(&mut self, guid: u64, pose: ObjectPose) -> bool {
        let Some(r) = self.live.get_mut(&guid) else {
            return false;
        };
        if r.motion.anchor.is_none() {
            return false;
        }
        r.motion.transport_armed = true;
        r.motion.placement_rotation =
            Some(glam::Quat::from_rotation_z(pose.orientation).to_array());
        r.write_pose(pose);
        true
    }
}

fn reckon(
    guid: u64,
    pose: ObjectPose,
    rm: &RemoteMotion,
    speeds: MoveSpeeds,
    modes: u32,
    riding: bool,
    dt: Duration,
    world: Option<&dyn MotionWorld>,
) -> (ObjectPose, f32, f32) {
    let (mut position, orientation, vertical, speed) = rm.advance(pose, speeds, dt.as_secs_f32());
    if (rm.flags & move_flags::INTEGRATED != 0 || idle_gate_disabled())
        && rm.flags & move_flags::SWIMMING == 0
        && !riding
        && !flat_extrapolation()
    {
        if let Some(world) = world {
            position = world.resolve(&MotionStep {
                guid,
                from: pose.position,
                proposed: position,
                flags: modes,
                dt,
                airborne: rm.flags & move_flags::FALLING != 0,
            });
        }
    }
    (
        ObjectPose {
            position,
            orientation,
            pitch: if rm.flags & move_flags::SWIMMING != 0 && rm.flags & 3 != 0 {
                rm.pitch
            } else {
                0.
            },
            bank: 0.,
        },
        vertical,
        speed,
    )
}
fn current_speed(s: &MoveSpeeds, flags: u32) -> f32 {
    if flags & move_flags::ANY_MOVE == 0 {
        0.
    } else if flags & move_flags::SWIMMING != 0 {
        if flags & move_flags::BACKWARD != 0 {
            s.swim_back.min(s.swim)
        } else {
            s.swim
        }
    } else if flags & move_flags::WALK_MODE != 0 {
        s.walk.min(s.run)
    } else if flags & move_flags::BACKWARD != 0 {
        s.run_back.min(s.run)
    } else {
        s.run
    }
}
fn resolve_facing(
    f: MonsterMoveFacing,
    at: [f32; 3],
    target: impl FnOnce(u64) -> Option<[f32; 3]>,
) -> Option<f32> {
    match f {
        MonsterMoveFacing::None => None,
        MonsterMoveFacing::Angle(a) => Some(a),
        MonsterMoveFacing::Spot(p) => Some(heading_between(at, p)),
        MonsterMoveFacing::Target(g) => target(g).map(|p| heading_between(at, p)),
    }
}
fn heading_between(from: [f32; 3], to: [f32; 3]) -> f32 {
    use std::f32::consts::PI;
    const TINY: f32 = 1. / 4_194_304.;
    let dx = to[0] - from[0];
    let dy = f64::from(to[1]) - f64::from(from[1]);
    if dx.abs() < TINY {
        if dy < 0. {
            1.5 * PI
        } else {
            0.5 * PI
        }
    } else if dy.abs() < f64::from(TINY) {
        if to[0] < from[0] {
            PI
        } else {
            0.
        }
    } else {
        dy.atan2(f64::from(dx)) as f32
    }
}
fn arrival_snap() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_REMOTE_SNAP").is_some())
}
fn flat_extrapolation() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_REMOTE_FLAT").is_some())
}
fn idle_gate_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        std::env::var("WOW_REMOTE_IDLE_GATE").is_ok_and(|v| matches!(v.as_str(), "off" | "0"))
    })
}
#[cfg(test)]
mod tests;
