//! Source self-mover input, wire-in and physical frame over canonical objects.
//! The reusable mover keeps arc/contact state; its position is scratch, seeded
//! from ObjectWorld before every step and committed there exactly once.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    wire::{self, KnockAck, ModeAck, SpeedAck, WirePose, WireState},
    BodyMotionWorld,
};
use crate::client::selection::ObjectRef;
use benilla_protocol::{MoveMode, SessionEvent, TransportPose};
use benilla_ui::script::{BindingInput, FiredInput, HeldInput};
use crossbeam_channel::Sender;
use menilla_movement::{
    mover::{self, MoverState},
    swim, Vec3,
};
use menilla_session::{
    world::{
        motion::{move_flags as f, AnimationMotion, ObjectPose, TransportRider},
        ObjectNotice, ObjectWorld,
    },
    ClientCommand,
};
use myth::math::{Quat, Vec3 as WowVec3};
use std::time::Duration;
mod area_trigger;
mod auto_move;
mod look;
pub use auto_move::ApproachVerb;
use auto_move::{AutoMove, Toward};
pub(crate) use auto_move::{RANGE_STOP_FRACTION, TALK_STOP};
pub use look::LookEdges;

#[derive(Clone, Copy, Debug)]
pub struct ControlClock {
    pub now_secs: f32,
    pub delta: Duration,
}
#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Debug, Default)]
pub struct MouseHandoff {
    pub camera: Option<menilla_world::runtime::camera::SwimPitch>,
    pub facing: Option<f32>,
    pub pitch: Option<f32>,
}
/// Facts from the real stream/GPU/collider owner, never inferred from a floor hit.
#[derive(Clone, Copy, Debug)]
pub struct WorldLoadFacts {
    pub focus_tile: Option<(i32, i32)>,
    pub focus_resident: bool,
    pub presentable: bool,
    pub counters: [usize; 6],
}
/// Deck queries share the publication that supplied the mover's collider IDs.
pub(crate) trait DeckContacts {
    fn supporting_transport(&self, support: u64) -> Option<u64>;
    fn transport_contains(&self, guid: u64, position_wow: [f32; 3]) -> bool;
}
#[derive(Clone, Copy, Debug)]
pub struct WorldDestination {
    pub map_id: u32,
    pub position: [f32; 3],
    pub orientation: f32,
    pub needs_ack: bool,
    pub transport_entry: Option<u32>,
}

/// The live departure deck, verified against the route before the map cut.
#[derive(Clone, Copy, Debug)]
pub struct CarriedWorldport {
    pub guid: u64,
    pub allocation: u64,
    pub deck_pose: ObjectPose,
    pub rotation: [f32; 4],
    pub scene_origin: [f32; 3],
}
#[derive(Clone, Debug, PartialEq)]
pub enum ControlEffect {
    /// Source local cast/channel owner decides from its actual current cast.
    CancelForInput {
        mover_is_player: bool,
    },
    AbortCast,
    PlayerControl {
        in_control: bool,
    },
    UsableRefresh,
    ClearAfk,
    CloseLoot,
    StopAutoMove,
    AutoFollowEnd,
    ApproachArrived {
        guid: u64,
        allocation: u64,
        verb: ApproachVerb,
    },
    PrecastEnd,
    MountFlourish {
        guid: u64,
    },
    CameraTurn {
        delta: f32,
    },
    CameraSeat {
        facing: f32,
        pitch: Option<f32>,
    },
    WorldFocus {
        map_id: u32,
        position: [f32; 3],
    },
    /// A real cross-map ride needs the preserved deck and moving body colliders.
    UnboundTransport {
        guid: u64,
    },
    UnboundTransportEntry {
        entry: u32,
        guid: Option<u64>,
    },
}
#[derive(Default, Debug)]
pub struct ControlOutput {
    pub effects: Vec<ControlEffect>,
    /// Source body_pose's per-landing report, before its effect readers run.
    pub hard_landings: Vec<(u64, f32)>,
    /// The local player's settled swimming sample, when a live control step ran.
    pub swimming: Option<bool>,
    pub look: LookEdges,
    pub handled: bool,
    pub committed: bool,
}
#[derive(Default)]
struct Inputs {
    held: Vec<HeldInput>,
    jump: bool,
    toggle_walk: bool,
    autorun: bool,
}
impl Inputs {
    fn held(&self, i: HeldInput) -> bool {
        self.held.contains(&i)
    }
    fn mouse(&self) -> (bool, bool) {
        (
            self.held(HeldInput::TurnOrAction),
            self.held(HeldInput::CameraOrSelectOrMove),
        )
    }
}
#[derive(Default)]
struct Inbox {
    controls: Vec<(u64, bool)>,
    ports: Vec<(WorldDestination, Option<CarriedWorldport>)>,
    teleports: Vec<(u64, u32, [f32; 3], f32)>,
    moves: Vec<SessionEvent>,
    modes: Vec<ModeAck>,
    knock: Option<KnockAck>,
    speeds: Vec<SpeedAck>,
}

#[derive(Clone, Copy)]
struct DeckFrame {
    pose: ObjectPose,
    rotation: Quat,
}
impl DeckFrame {
    fn armed(objects: &ObjectWorld, guid: u64) -> Option<Self> {
        let (pose, rotation) = objects.armed_transport_frame(guid)?;
        Some(Self { pose, rotation })
    }
    fn world_position(self, local: [f32; 3]) -> [f32; 3] {
        (WowVec3::from_array(self.pose.position) + self.rotation * WowVec3::from_array(local))
            .to_array()
    }
    fn snapshot(self, ride: &mut TransportRider, pose: ObjectPose) {
        let offset = WowVec3::from_array(pose.position) - WowVec3::from_array(self.pose.position);
        ride.local_pos = (self.rotation.conjugate() * offset).to_array();
        ride.local_orientation =
            (pose.orientation - self.pose.orientation).rem_euclid(std::f32::consts::TAU);
    }
}

#[derive(Default)]
pub struct SelfController {
    inside_trigger: area_trigger::InsideTrigger,
    inputs: Inputs,
    auto_move: Option<AutoMove>,
    approach_arrival: Option<(ObjectRef, ApproachVerb)>,
    auto_forward: bool,
    look: look::LookSession,
    pub wire: WireState,
    mover: MoverState,
    swim: swim::SwimState,
    inbox: Inbox,
    self_guid: Option<u64>,
    foreign: Option<u64>,
    active: bool,
    reseat: bool,
    own_control_lost: bool,
    control_lost: bool,
    walking: bool,
    levitating: bool,
    hover_launch: bool,
    stand_pending: Option<u8>,
    airborne_dirs: u32,
    settle_since: f32,
    settle_deadline: f32,
    world_stale: bool,
    world_reload: bool,
    reload_ceiling: f32,
    owes_worldport_ack: bool,
    load_counters: Option<[usize; 6]>,
    map_id: Option<u32>,
    server_riding: bool,
    ride_id: u32,
    ride_grounded: bool,
    ride_abort: bool,
    ride: Option<TransportRider>,
    ride_allocation: Option<u64>,
    ride_yaw: Option<f32>,
    last_now: f32,
    unheld_pose: Option<ObjectPose>,
    blocked_transport: bool,
    unattended: bool,
    post_stream_settle: bool,
    both_handoff: bool,
}
impl SelfController {
    pub fn new() -> Self {
        Self::default()
    }
    pub(crate) fn cancel_auto_move(&mut self) -> bool {
        let mode = self.auto_move.take();
        self.auto_forward = false;
        if mode.as_ref().is_some_and(|mode| !mode.facing()) {
            self.inputs.autorun = false;
        }
        mode.is_some_and(|mode| mode.follow())
    }

    pub(in crate::client) fn input_tick_tears_down(
        &self,
        fields: &benilla_protocol::ObjectFields,
        far_sight: bool,
    ) -> bool {
        fields.unit_is_dead()
            || (self.foreign.is_none() && far_sight)
            || (self.mover.modes.rooted && fields.unit_flags() & 0x40000 != 0)
    }

    fn finish_auto_move(&mut self, effects: &mut Vec<ControlEffect>) {
        if self.cancel_auto_move() {
            effects.push(ControlEffect::AutoFollowEnd);
        }
    }

    pub(crate) fn arm_follow(&mut self, target: ObjectRef) {
        self.cancel_auto_move();
        self.auto_move = Some(AutoMove::Follow {
            target,
            moving: false,
        });
    }

    pub(crate) fn arm_object_approach(
        &mut self,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
        target: ObjectRef,
        verb: ApproachVerb,
        stop: f32,
    ) -> bool {
        let Some((_, mover)) = self.body(objects) else {
            return false;
        };
        let Some((from, at)) = mover
            .pose()
            .zip(auto_move::live(objects, target).and_then(|record| record.pose()))
        else {
            return false;
        };
        if WowVec3::from_array(from.position).distance_squared(WowVec3::from_array(at.position))
            >= auto_move::LEASH_SQ
        {
            return false;
        }
        self.arm_approach(
            mover,
            sender,
            from.position,
            Toward::Object(target, verb),
            stop,
        );
        true
    }

    pub(crate) fn arm_click_approach(
        &mut self,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
        point: Option<[f32; 3]>,
        ray: Option<[f32; 3]>,
    ) {
        let Some((_, mover)) = self.body(objects) else {
            return;
        };
        let Some(from) = mover.pose() else { return };
        let (toward, stop) = if let Some(at) = point {
            (self.approach_point(objects, at, false), 0.5)
        } else if let Some(sky) = ray.and_then(Toward::sky) {
            (sky, 0.)
        } else {
            return;
        };
        self.arm_approach(mover, sender, from.position, toward, stop);
    }

    pub(crate) fn arm_attack_approach(
        &mut self,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
        target: ObjectRef,
    ) -> Option<bool> {
        let (_, mover) = self.body(objects)?;
        let target = auto_move::live(objects, target)?;
        let (from, at) = mover.pose().zip(target.pose())?;
        let delta = WowVec3::from_array(at.position) - WowVec3::from_array(from.position);
        let reach = mover.fields.unit_combat_reach();
        let melee_offset = 1.333_33;
        let max_reach = (reach + target.fields.unit_combat_reach() + melee_offset).max(5.);
        let distance = delta.length_squared();
        let (toward, stop) = if distance < max_reach * max_reach {
            (Toward::Facing(delta.y.atan2(delta.x)), 0.)
        } else if distance >= auto_move::LEASH_SQ {
            self.cancel_auto_move();
            return Some(false);
        } else {
            let stop = ((reach + reach + melee_offset).max(5.) - melee_offset).sqrt();
            (self.approach_point(objects, at.position, true), stop)
        };
        self.arm_approach(mover, sender, from.position, toward, stop);
        Some(true)
    }

    fn approach_point(&self, objects: &ObjectWorld, at: [f32; 3], melee: bool) -> Toward {
        let anchor = self
            .ride
            .and_then(|rider| {
                objects
                    .object(rider.transport_guid)
                    .map(|record| ObjectRef::of(rider.transport_guid, record))
            })
            .filter(|deck| Some(deck.allocation) == self.ride_allocation)
            .and_then(|tag| Some((tag, DeckFrame::armed(objects, tag.guid)?)));
        let (position, deck) = anchor.map_or((at, None), |(tag, frame)| {
            let relative = WowVec3::from_array(at) - WowVec3::from_array(frame.pose.position);
            (
                (frame.rotation.conjugate() * relative).to_array(),
                Some(tag),
            )
        });
        Toward::Point {
            position,
            deck,
            melee,
        }
    }

    fn arm_approach(
        &mut self,
        mover: &menilla_session::world::ObjectRecord,
        sender: &Sender<ClientCommand>,
        from: [f32; 3],
        toward: Toward,
        stop: f32,
    ) {
        self.cancel_auto_move();
        self.auto_move = Some(AutoMove::approach(toward, stop, from));
        if self.stand_state(mover.fields.unit_stand_state()) != 0 {
            self.stand_pending = Some(0);
            let _ = sender.send(ClientCommand::StandStateChange { state: 0 });
        }
    }
    pub fn set_unattended(&mut self, unattended: bool) {
        self.unattended = unattended;
    }
    /// Native hosts stream after input, then call `settle_after_stream` with
    /// that frame's publication. Compatibility hosts may still supply already
    /// streamed facts to `frame`; native must not release from the previous one.
    pub fn set_post_stream_settle(&mut self, enabled: bool) {
        self.post_stream_settle = enabled;
    }
    /// Source world_focus::release_post_snap_hold, after WorldStage::Stream.
    /// This only updates residency/hold clocks and the owed WorldportAck. It
    /// neither integrates a body nor drains input or emits another move stream.
    /// The return value says whether this call ended an outstanding hold.
    pub fn settle_after_stream(
        &mut self,
        objects: &ObjectWorld,
        now_secs: f32,
        load: WorldLoadFacts,
        sender: &Sender<ClientCommand>,
    ) -> bool {
        if !self.post_stream_settle {
            return false;
        }
        let pose = self
            .body(objects)
            .and_then(|(_, r)| r.pose())
            .or(self.unheld_pose);
        let Some(pose) = pose else { return false };
        let was_settling = self.mover.settling;
        self.release_hold(pose, now_secs, Some(load), sender);
        was_settling && !self.mover.settling
    }
    /// Source camera command word, read from settled binding channels. TRACK
    /// and FEAR are the source camera's own synthetic state bits.
    pub fn command_word(&self) -> u32 {
        let mut word = 0;
        for (input, bit) in [
            (HeldInput::TurnOrAction, 1),
            (HeldInput::CameraOrSelectOrMove, 2),
            (HeldInput::MoveForward, 0x10),
            (HeldInput::MoveBackward, 0x20),
            (HeldInput::StrafeLeft, 0x40),
            (HeldInput::StrafeRight, 0x80),
            (HeldInput::TurnLeft, 0x100),
            (HeldInput::TurnRight, 0x200),
            (HeldInput::PitchUp, 0x400),
            (HeldInput::PitchDown, 0x800),
        ] {
            if self.inputs.held(input) {
                word |= bit;
            }
        }
        if self.inputs.autorun {
            word |= 0x1000;
        }
        if self.server_riding {
            word |= 0x100000;
        }
        if self.control_lost {
            word |= 0x2000_0000;
        }
        word
    }
    pub fn take_both_button_handoff(&mut self) -> bool {
        std::mem::take(&mut self.both_handoff)
    }
    pub fn held(&self, input: HeldInput) -> bool {
        self.inputs.held(input)
    }
    pub fn primary_buttons(&self) -> (bool, bool) {
        self.inputs.mouse()
    }
    pub fn autorun(&self) -> bool {
        self.inputs.autorun
    }
    pub fn walking(&self) -> bool {
        self.walking
    }
    pub fn has_full_control(&self) -> bool {
        !self.own_control_lost
    }
    pub fn settling(&self) -> bool {
        self.mover.settling
    }
    /// Source ViewFocus permits terrain/area queries only after both gates.
    pub fn world_settled(&self) -> bool {
        !self.mover.settling && !self.world_stale
    }
    pub fn world_reload(&self) -> bool {
        self.world_reload && self.mover.settling && self.active
    }
    pub fn stand_state(&self, descriptor: u8) -> u8 {
        self.stand_pending.unwrap_or(descriptor)
    }
    /// Apply the active player's posture until the descriptor confirms it.
    pub(crate) fn apply_stand_state(&mut self, state: u8, descriptor: u8) -> bool {
        if self.stand_state(descriptor) == state {
            return false;
        }
        self.stand_pending = Some(state);
        true
    }
    /// SetStandState (0x5ed430): None if refused, otherwise whether the
    /// prediction changed to a posture that leaves looting and attacking.
    pub(crate) fn set_stand_state(
        &mut self,
        fields: &benilla_protocol::ObjectFields,
        precast: bool,
        state: u8,
        sender: &Sender<ClientCommand>,
    ) -> Option<bool> {
        const ON_TAXI: u32 = 0x10_0000;
        let move_flags = self.wire.move_flags;
        if fields.unit_mount_display_id() != 0
            || fields.unit_flags() & ON_TAXI != 0
            || fields.unit_is_dead()
            || fields.unit_dynflag_dead()
            || fields.unit_channel_spell() != 0
            || precast
            || (state != 0 && move_flags & (f::ANY_MOVE | f::SWIMMING) != 0)
            || (state == 3 && move_flags & (f::TURN_LEFT | f::TURN_RIGHT) != 0)
        {
            return None;
        }
        let _ = sender.send(ClientCommand::StandStateChange {
            state: u32::from(state),
        });
        Some(self.apply_stand_state(state, fields.unit_stand_state()) && state != 0)
    }

    /// The idle timer uses the active player even when a different body is controlled.
    /// A sit goes through the same pending posture word as a movement stand-up.
    pub(crate) fn sit_after_idle(
        &mut self,
        guid: u64,
        fields: &benilla_protocol::ObjectFields,
        objects: &ObjectWorld,
        precast: bool,
        sender: &Sender<ClientCommand>,
    ) -> bool {
        const IN_COMBAT_OR_TAXI: u32 = 0x18_0000;
        let ready = self.stand_state(fields.unit_stand_state()) == 0
            && fields.unit_flags() & IN_COMBAT_OR_TAXI == 0
            && fields.unit_mount_display_id() == 0
            && self.auto_move.is_none()
            && !fields.unit_is_dead()
            && !fields.unit_dynflag_dead()
            && fields.unit_channel_spell() == 0
            && !precast
            && self.spell_move_flags(objects) & (f::ANY_MOVE | f::SWIMMING) == 0;
        if !ready || objects.active_player() != Some(guid) {
            return false;
        }
        if sender.send(ClientCommand::StandStateChange { state: 1 }).is_err() {
            return false;
        }
        self.stand_pending = Some(1);
        true
    }

    /// Source Player::move_flags: the last streamed local mover word, rather
    /// than a newly inferred direction from held keys.
    pub(crate) fn spell_move_flags(&self, objects: &ObjectWorld) -> u32 {
        if self.active && self.foreign.is_none() && !self.control_lost {
            self.wire.move_flags
        } else {
            objects
                .active_player()
                .and_then(|g| objects.object(g))
                .map_or(0, |r| r.animation_motion().flags)
        }
    }
    pub fn map_id(&self) -> Option<u32> {
        self.map_id
    }
    pub fn reset(&mut self) {
        let unattended = self.unattended;
        let post_stream_settle = self.post_stream_settle;
        // Source InsideTrigger is process-local, retaining a same-map latch
        // across logout/reconnect; the next check clears it on a map change.
        let inside_trigger = std::mem::take(&mut self.inside_trigger);
        *self = Self::default();
        self.unattended = unattended;
        self.post_stream_settle = post_stream_settle;
        self.inside_trigger = inside_trigger;
    }
    /// Actual Lua input owner. Unsupported camera/sheath families stay with
    /// their own host; accepted held bits change before the Lua call resumes.
    pub fn input(
        &mut self,
        input: BindingInput,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
    ) -> ControlOutput {
        let mut out = ControlOutput::default();
        let mouse_before = self.inputs.mouse();
        let before = self.body(objects).map(|(_, r)| {
            (
                !r.fields.unit_is_dead() && !self.mover.modes.rooted,
                !r.fields.unit_is_dead() && r.fields.unit_flags() & 0x40000 == 0,
            )
        });
        let before_bits = before.map_or(0, |(translate, turn)| self.commands(translate, turn).0);
        let changed = match input {
            BindingInput::Start(i) => {
                if self.inputs.held(i) {
                    false
                } else {
                    self.inputs.held.push(i);
                    true
                }
            }
            BindingInput::Stop(i) => {
                let changed = self.inputs.held(i);
                self.inputs.held.retain(|v| *v != i);
                changed
            }
            BindingInput::Fire(FiredInput::Jump) => {
                self.inputs.jump = true;
                true
            }
            BindingInput::Fire(FiredInput::ToggleRun) => {
                self.inputs.toggle_walk = true;
                true
            }
            BindingInput::Fire(FiredInput::ToggleAutoRun) => true,
            _ => return out,
        };
        out.handled = true;
        out.look = self.look.bound(input, mouse_before);
        if changed
            && matches!(
                input,
                BindingInput::Start(HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove)
            )
        {
            let (right, left) = self.inputs.mouse();
            if right && left {
                self.both_handoff = true;
            }
        }
        if !changed || !self.active {
            return out;
        }
        let both = self.inputs.mouse();
        let cancel = match input {
            BindingInput::Start(HeldInput::MoveForward | HeldInput::MoveBackward) => {
                self.inputs.autorun = false;
                true
            }
            BindingInput::Start(HeldInput::StrafeLeft | HeldInput::StrafeRight) => true,
            BindingInput::Start(HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove) => {
                if both.0 && both.1 {
                    self.inputs.autorun = false;
                    true
                } else {
                    false
                }
            }
            BindingInput::Fire(FiredInput::ToggleAutoRun) => {
                self.inputs.autorun = !self.inputs.autorun;
                self.inputs.autorun
            }
            BindingInput::Fire(FiredInput::Jump) => {
                !self.control_lost && self.body(objects).is_some()
            }
            _ => false,
        };
        if cancel {
            out.effects.push(ControlEffect::CancelForInput {
                mover_is_player: self.foreign.is_none() && !self.control_lost,
            });
        }
        if self.control_lost || self.reseat || self.server_riding || self.mover.settling {
            return out;
        }
        let stops_auto_move = matches!(
            input,
            BindingInput::Start(
                HeldInput::MoveForward
                    | HeldInput::MoveBackward
                    | HeldInput::StrafeLeft
                    | HeldInput::StrafeRight
                    | HeldInput::TurnLeft
                    | HeldInput::TurnRight
            )
        ) || (cancel
            && matches!(
                input,
                BindingInput::Start(HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove)
                    | BindingInput::Fire(FiredInput::ToggleAutoRun)
            ));
        let after_cancel = out.effects.len();
        if stops_auto_move {
            let autorun = self.inputs.autorun;
            self.finish_auto_move(&mut out.effects);
            if matches!(input, BindingInput::Fire(FiredInput::ToggleAutoRun)) {
                self.inputs.autorun = autorun;
            }
        }
        let Some((guid, record)) = self.body(objects) else {
            return out;
        };
        let dead = record.fields.unit_is_dead();
        let stun = record.fields.unit_flags() & 0x40000 != 0;
        let translate = !dead && !self.mover.modes.rooted;
        let turn = !dead && !stun;
        let (bits, forward, side) = self.commands(translate, turn);
        let jumping = matches!(input, BindingInput::Fire(FiredInput::Jump));
        let moves = if jumping {
            translate
        } else {
            bits & f::ANY_MOVE != 0 || bits & (f::TURN_LEFT | f::TURN_RIGHT) != 0
        };
        if moves
            && self.foreign.is_none()
            && self.stand_state(record.fields.unit_stand_state()) != 0
        {
            self.stand_pending = Some(0);
            let _ = sender.send(ClientCommand::StandStateChange { state: 0 });
        }
        // Pinned631 SetCommands' tick and Jump clear AFK on the driven player.
        // The input emitters exclude a follow/approach's synthetic forward.
        let clears_afk = if jumping {
            translate
        } else {
            matches!(
                input,
                BindingInput::Start(_)
                    | BindingInput::Stop(_)
                    | BindingInput::Fire(FiredInput::ToggleAutoRun)
            ) && (translate && (forward != i32::from(self.auto_forward) || side != 0)
                || bits & (f::TURN_LEFT | f::TURN_RIGHT) != 0)
        };
        if self.foreign.is_none() && clears_afk {
            // The clear's listeners precede the follow-end and loot-close signals.
            out.effects.insert(after_cancel, ControlEffect::ClearAfk);
        }
        let started = bits & !before_bits & f::STEERING != 0;
        if jumping && moves || !jumping && started {
            if self.foreign.is_none() {
                out.effects.push(ControlEffect::CloseLoot);
            }
        }
        if !jumping {
            let pose = self.wire_pose(record.pose().unwrap());
            let pitch_bits = self.pitch_bits();
            let fall_time = self.fall_time();
            if wire::stream_commands(
                sender,
                &mut self.wire,
                wire::CommandsInput {
                    pose,
                    bits,
                    pitch_bits,
                    fall_time,
                    now: self.last_now,
                },
            ) {
                out.effects.push(ControlEffect::PrecastEnd);
            }
        }
        let _ = guid;
        out
    }
    /// Root native focus reconciliation releases command bits, keeping autorun
    /// as the source WM_ACTIVATE path does. Binding key-up callbacks remain the
    /// preferred path because they retain actual press-time binding latches.
    pub fn release_held(&mut self) {
        self.inputs.held.clear();
    }
    /// UI shutdown replaces the mouse-command VM/camera, then `0x49093c`
    /// releases the two binding primaries and their look session. Movement keys,
    /// autorun, the current mover and the packet emitter are engine state.
    pub(crate) fn release_ui_primaries(&mut self) {
        self.inputs.held.retain(|input| {
            !matches!(
                input,
                HeldInput::TurnOrAction | HeldInput::CameraOrSelectOrMove
            )
        });
        self.look = look::LookSession::default();
        self.both_handoff = false;
    }
    pub fn arrival(&mut self, guid: u64) -> ControlOutput {
        let mut out = ControlOutput {
            handled: true,
            ..Default::default()
        };
        if self.self_guid != Some(guid) {
            return out;
        }
        crate::client::transfer_trace::event(
            "SELF_ARRIVAL",
            format_args!("guid={guid:#x} map={:?}", self.map_id),
        );
        if self.own_control_lost {
            out.effects
                .push(ControlEffect::PlayerControl { in_control: true });
            out.effects.push(ControlEffect::UsableRefresh);
        }
        self.own_control_lost = false;
        self.control_lost = false;
        self.foreign = None;
        self.reseat = true;
        out
    }
    pub(crate) fn set_self_guid(&mut self, guid: u64) {
        self.self_guid = Some(guid);
    }

    pub fn observe(&mut self, event: &SessionEvent) -> ControlOutput {
        let mut out = ControlOutput {
            handled: true,
            ..Default::default()
        };
        match event {
            SessionEvent::Connected { self_guid, .. } => {
                self.set_self_guid(*self_guid);
            }
            SessionEvent::ClientControl { mover, allow_move } => {
                let current = self.foreign.or(self.self_guid);
                if current == Some(*mover) && !allow_move
                    || current.is_some()
                        && *allow_move
                        && (*mover == self.self_guid.unwrap_or_default() || self.foreign.is_none())
                        && current != Some(*mover)
                {
                    self.finish_auto_move(&mut out.effects);
                }
                self.inbox.controls.push((*mover, *allow_move));
                if self.self_guid == Some(*mover) && self.own_control_lost == *allow_move {
                    self.own_control_lost = !*allow_move;
                    if !allow_move {
                        out.effects.push(ControlEffect::AbortCast);
                    }
                    out.effects.push(ControlEffect::PlayerControl {
                        in_control: *allow_move,
                    });
                    out.effects.push(ControlEffect::UsableRefresh);
                }
            }
            SessionEvent::Teleport {
                guid,
                counter,
                position,
                orientation,
            } => {
                if self.foreign.or(self.self_guid) == Some(*guid) {
                    self.finish_auto_move(&mut out.effects);
                }
                self.inbox
                    .teleports
                    .push((*guid, *counter, *position, *orientation));
            }
            SessionEvent::ObjectDestroyed(guid)
                if self.foreign.or(self.self_guid) == Some(*guid) =>
            {
                self.finish_auto_move(&mut out.effects);
                out.handled = false;
            }
            SessionEvent::AttackerState(hit) => {
                if self.foreign.or(self.self_guid) == Some(hit.attacker)
                    && self.auto_move.as_ref().is_some_and(|mode| !mode.facing())
                {
                    self.finish_auto_move(&mut out.effects);
                }
                out.handled = false;
            }
            SessionEvent::UnitMove { guid, .. } if self.self_guid == Some(*guid) => {
                self.inbox.moves.push(event.clone())
            }
            SessionEvent::MoveMode {
                guid,
                counter,
                mode,
                apply,
            } => self.inbox.modes.push(ModeAck {
                guid: *guid,
                counter: *counter,
                mode: *mode,
                apply: *apply,
            }),
            SessionEvent::ForceSpeedChange {
                guid,
                kind,
                counter,
                speed,
            } if self.self_guid == Some(*guid) => self.inbox.speeds.push(SpeedAck {
                guid: *guid,
                kind: *kind,
                counter: *counter,
                speed: *speed,
            }),
            SessionEvent::KnockBack {
                guid,
                counter,
                launch,
            } => {
                self.inbox.knock = Some(KnockAck {
                    guid: *guid,
                    counter: *counter,
                    launch: *launch,
                })
            }
            SessionEvent::ObjectValues { guid, fields } if self.self_guid == Some(*guid) => {
                if let Some(pending) = self.stand_pending {
                    let echoed = fields.raw_fields().find(|(index, _)| {
                        *index == benilla_protocol::field::FIELD_UNIT_BYTES_1
                    });
                    if echoed.is_some_and(|(_, bytes)| bytes as u8 == pending) {
                        self.stand_pending = None;
                    }
                }
                out.handled = false;
            }
            SessionEvent::LoggedOut => self.reset(),
            SessionEvent::Disconnected {
                end: benilla_protocol::SessionEnd::Lost,
                ..
            } if !self.unattended => self.reset(),
            _ => out.handled = false,
        }
        out
    }
    /// Called only by the actual worldport executor after its Objects leg, not
    /// by the raw SMSG_NEW_WORLD packet that merely posts next tick's timer.
    pub fn world_loaded(&mut self, destination: WorldDestination) {
        self.inbox.ports.push((destination, None));
    }
    pub(crate) fn carried_world_loaded(
        &mut self,
        destination: WorldDestination,
        deck: CarriedWorldport,
    ) {
        self.inbox.ports.push((destination, Some(deck)));
    }
    pub(crate) fn ridden_transport(&self) -> Option<(u64, u64)> {
        if self.foreign.is_some() || self.control_lost {
            return None;
        }
        Some((self.ride?.transport_guid, self.ride_allocation?))
    }
    pub fn object_notice(&mut self, notice: &ObjectNotice) -> ControlOutput {
        match notice {
            ObjectNotice::SelfArrival(g) => self.arrival(*g),
            _ => ControlOutput::default(),
        }
    }
    fn body<'a>(
        &self,
        objects: &'a ObjectWorld,
    ) -> Option<(u64, &'a menilla_session::world::ObjectRecord)> {
        let guid = self.foreign.or(self.self_guid)?;
        let r = objects.object(guid)?;
        r.is_unit().then_some((guid, r))
    }
    fn mode_flags(&self) -> u32 {
        let m = self.mover.modes;
        (if m.rooted { f::ROOT } else { 0 })
            | (if m.water_walking { f::WATER_WALKING } else { 0 })
            | (if m.feather_fall { f::SAFE_FALL } else { 0 })
            | (if m.hover { f::HOVER } else { 0 })
            | (if self.levitating { f::LEVITATING } else { 0 })
    }
    fn fall_time(&self) -> u32 {
        self.mover
            .airborne_since
            .map_or(0, |t| ((self.last_now - t) * 1000.).max(0.) as u32)
    }
    fn set_ride(&mut self, ride: Option<TransportRider>) {
        self.ride = ride;
        self.ride_allocation = None;
        self.ride_yaw = None;
    }
    fn deck_frame(&mut self, objects: &ObjectWorld) -> Option<DeckFrame> {
        let guid = self.ride?.transport_guid;
        if self.blocked_transport {
            return None;
        }
        // The same GUID can be assigned to a fresh allocation after the old
        // deck deactivates. A stale seat cannot follow that replacement.
        let allocation = objects.object(guid).and_then(|deck| {
            (deck.fields.object_type() == Some(benilla_protocol::messages::ObjectType::GameObject)
                && deck.fields.gameobject_flags() & 8 != 0)
                .then_some(deck.allocation)
        });
        if self.ride_allocation.is_some() && self.ride_allocation != allocation {
            self.set_ride(None);
            return None;
        }
        self.ride_allocation = allocation;
        DeckFrame::armed(objects, guid)
    }
    fn board_transport(&mut self, objects: &ObjectWorld, guid: u64, pose: ObjectPose) -> bool {
        let Some((deck, record)) = DeckFrame::armed(objects, guid).zip(objects.object(guid)) else {
            return false;
        };
        let mut ride = TransportRider {
            transport_guid: guid,
            local_pos: [0.; 3],
            local_orientation: 0.,
        };
        deck.snapshot(&mut ride, pose);
        self.ride = Some(ride);
        self.ride_allocation = Some(record.allocation);
        self.ride_yaw = Some(deck.pose.orientation);
        true
    }
    fn update_transport_attachment(
        &mut self,
        objects: &ObjectWorld,
        contacts: Option<&dyn DeckContacts>,
        deck: Option<DeckFrame>,
        carried_pose: ObjectPose,
        pose: ObjectPose,
        outcome: &mover::Outcome,
        swimming: bool,
    ) {
        if swimming {
            self.set_ride(None);
            return;
        }
        if outcome.held {
            return;
        }
        // Pinned player/ride.rs: established ground may board or deboard.
        // Airborne moves keep the seat even beyond the volume until landing.
        if let Some(contacts) = contacts.filter(|_| outcome.grounded && !outcome.gated) {
            match outcome
                .ground
                .and_then(|id| contacts.supporting_transport(id))
            {
                Some(guid)
                    if deck.is_some() && self.ride.is_some_and(|r| r.transport_guid == guid) => {}
                Some(guid) if self.board_transport(objects, guid, pose) => return,
                _ => {
                    if let Some(ride) = self.ride {
                        let aboard = if deck.is_some() {
                            contacts.transport_contains(ride.transport_guid, pose.position)
                        } else {
                            // An unarmed transport still indexed as the exact
                            // deck allocation holds its server-declared seat.
                            self.ride_allocation.is_some()
                        };
                        if !aboard {
                            self.set_ride(None);
                            return;
                        }
                    }
                }
            }
        }
        if pose.position != carried_pose.position || pose.orientation != carried_pose.orientation {
            if let (Some(deck), Some(ride)) = (deck, self.ride.as_mut()) {
                deck.snapshot(ride, pose);
            }
        }
    }
    fn pitch_bits(&self) -> u32 {
        match self.swim.pitch_keys {
            Some(true) => f::PITCH_UP,
            Some(false) => f::PITCH_DOWN,
            None => 0,
        }
    }
    fn wire_pose(&self, pose: ObjectPose) -> WirePose {
        WirePose {
            pos: pose.position,
            yaw: pose.orientation,
            horiz_vel: [
                -self.mover.horiz_vel.z,
                -self.mover.horiz_vel.x,
                self.mover.horiz_vel.y,
            ],
            jump_zspeed: self.mover.jump_zspeed,
            mover_pitch: self.mover.mover_pitch,
            transport: self.ride.map(|r| TransportPose {
                guid: r.transport_guid,
                pos: benilla_protocol::wire::Vector3d {
                    x: r.local_pos[0],
                    y: r.local_pos[1],
                    z: r.local_pos[2],
                },
                orientation: r.local_orientation,
            }),
        }
    }
    fn commands(&mut self, translate: bool, turn: bool) -> (u32, i32, i32) {
        if !translate {
            self.inputs.autorun = false;
        }
        let (right, left) = self.inputs.mouse();
        let both = right && left;
        let forward = i32::from(self.inputs.held(HeldInput::MoveForward))
            + i32::from(both)
            + i32::from(self.inputs.autorun)
            + i32::from(self.auto_forward)
            - i32::from(self.inputs.held(HeldInput::MoveBackward));
        let side = i32::from(self.inputs.held(HeldInput::StrafeRight))
            - i32::from(self.inputs.held(HeldInput::StrafeLeft))
            + if right {
                i32::from(self.inputs.held(HeldInput::TurnRight))
                    - i32::from(self.inputs.held(HeldInput::TurnLeft))
            } else {
                0
            };
        let mut flags = if forward > 0 {
            f::FORWARD
        } else if forward < 0 {
            f::BACKWARD
        } else {
            0
        } | if side > 0 {
            f::STRAFE_RIGHT
        } else if side < 0 {
            f::STRAFE_LEFT
        } else {
            0
        };
        if !translate {
            flags &= !f::ANY_MOVE;
        }
        if turn && !right {
            if self.inputs.held(HeldInput::TurnLeft) {
                flags |= f::TURN_LEFT;
            }
            if self.inputs.held(HeldInput::TurnRight) {
                flags |= f::TURN_RIGHT;
            }
        }
        (flags, forward, side)
    }
    pub(crate) fn hold_cinematic_world(&mut self, now: f32, reload: bool) {
        if self.active {
            self.hold(now, reload);
        }
    }
    fn hold(&mut self, now: f32, reload: bool) {
        self.mover.settling = true;
        self.settle_since = now;
        self.settle_deadline = now + 6.;
        self.world_stale = true;
        if reload {
            self.world_reload = true;
            self.reload_ceiling = now + 6.;
        }
    }
    fn release_hold(
        &mut self,
        pose: ObjectPose,
        now: f32,
        load: Option<WorldLoadFacts>,
        sender: &Sender<ClientCommand>,
    ) {
        let Some(p) = load else {
            return;
        };
        let (x, y) = benilla_formats::world_to_tile(pose.position[0], pose.position[1]);
        let matches = p.focus_tile == Some((x as i32, y as i32));
        if p.focus_resident && matches && p.counters[1] > 0 {
            self.world_stale = false;
        }
        let progressed = self.load_counters.replace(p.counters) != Some(p.counters);
        if !self.mover.settling {
            return;
        }
        if (self.world_reload && now >= self.reload_ceiling)
            || (p.presentable && !self.world_stale && matches)
            || (!self.world_stale && !progressed && now >= self.settle_deadline)
        {
            self.mover.settling = false;
            self.world_reload = false;
        } else if self.world_stale || progressed {
            self.settle_deadline = now + 6.;
        }
        if !self.mover.settling && self.owes_worldport_ack && !self.blocked_transport {
            self.owes_worldport_ack = false;
            let _ = sender.send(ClientCommand::WorldportAck);
            crate::client::transfer_trace::event(
                "WORLDPORT_ACK",
                format_args!(
                    "map={:?} position={:?} presentable={} resident={} counters={:?}",
                    self.map_id, pose.position, p.presentable, p.focus_resident, p.counters
                ),
            );
        }
    }
    fn set_mode(&mut self, mode: MoveMode, apply: bool) {
        match mode {
            MoveMode::Root => self.mover.modes.rooted = apply,
            MoveMode::WaterWalk => self.mover.modes.water_walking = apply,
            MoveMode::FeatherFall => self.mover.modes.feather_fall = apply,
            MoveMode::Hover => self.mover.modes.hover = apply,
        }
    }
    fn snap(
        &mut self,
        objects: &mut ObjectWorld,
        guid: u64,
        pose: ObjectPose,
        now: f32,
        teleport: bool,
    ) -> f32 {
        let old = objects.object(guid).and_then(|r| r.pose());
        let yaw = old.map_or(0., |p| {
            menilla_movement::wrap_yaw(pose.orientation - p.orientation)
        });
        if teleport {
            self.set_ride(None);
            objects.set_controlled_rider(guid, None);
            self.ride_abort = true;
            objects.cancel_controlled_path(guid);
            self.wire.move_flags = 0;
            self.swim.pitch_keys = None;
            self.mover.mover_pitch = 0.;
            self.mover.airborne_since = None;
            let far = old.is_some_and(|p| {
                p.position
                    .iter()
                    .zip(pose.position)
                    .map(|(a, b)| (*a - b) * (*a - b))
                    .sum::<f32>()
                    > 900.
            });
            self.hold(now, far);
        }
        if !objects.relocate(guid, pose) {
            self.unheld_pose = Some(pose);
        }
        yaw
    }
    /// Frame after Net movement and before UI OnUpdate. `clock` is the source
    /// virtual clock; remote movement separately uses the real monotonic clock.
    pub fn frame(
        &mut self,
        objects: &mut ObjectWorld,
        world: Option<&BodyMotionWorld>,
        sender: &Sender<ClientCommand>,
        clock: ControlClock,
        mouse: MouseHandoff,
        far_sight: bool,
        load: Option<WorldLoadFacts>,
    ) -> ControlOutput {
        self.frame_with_deck_contacts(
            objects,
            world,
            sender,
            clock,
            mouse,
            far_sight,
            load,
            None,
            &mut |_, _| {},
        )
    }

    pub(crate) fn frame_with_deck_contacts(
        &mut self,
        objects: &mut ObjectWorld,
        world: Option<&BodyMotionWorld>,
        sender: &Sender<ClientCommand>,
        clock: ControlClock,
        mouse: MouseHandoff,
        far_sight: bool,
        load: Option<WorldLoadFacts>,
        deck_contacts: Option<&dyn DeckContacts>,
        on_axes: &mut dyn FnMut(bool, bool),
    ) -> ControlOutput {
        let mut out = ControlOutput {
            handled: true,
            ..Default::default()
        };
        self.last_now = clock.now_secs;
        let mut server_pose = self
            .body(objects)
            .and_then(|(_, r)| r.pose())
            .or(self.unheld_pose);
        // One-shot binding edges expire on every control frame, including an
        // inactive/settling/unstreamed frame; they never replay when loading ends.
        let fired_jump = std::mem::take(&mut self.inputs.jump);
        let fired_walk = std::mem::take(&mut self.inputs.toggle_walk);
        let mut inbox = std::mem::take(&mut self.inbox);
        if !inbox.ports.is_empty() {
            self.finish_auto_move(&mut out.effects);
        }
        for (guid, allow) in inbox.controls {
            if self.self_guid == Some(guid) {
                self.control_lost = !allow;
                if allow {
                    self.foreign = None;
                    self.reseat = true;
                    if objects.claim_mover(guid) {
                        let _ = sender.send(ClientCommand::SetActiveMover { guid });
                    }
                }
            } else if allow {
                if self.foreign.is_none() {
                    if let Some((_, r)) = self.body(objects) {
                        let p = self.wire_pose(r.pose().unwrap());
                        wire::park_mover(sender, &mut self.wire, p);
                        if !self.server_riding {
                            if let Some(me) = self.self_guid {
                                let _ = sender.send(ClientCommand::NotActiveMover {
                                    guid: me,
                                    flags: 0,
                                    pos: p.pos,
                                    orientation: p.yaw.rem_euclid(std::f32::consts::TAU),
                                    fall_time: 0,
                                });
                            }
                        }
                    }
                }
                self.foreign = Some(guid);
                self.control_lost = false;
                self.reseat = true;
                if objects.claim_mover(guid) {
                    let _ = sender.send(ClientCommand::SetActiveMover { guid });
                }
            } else if self.foreign == Some(guid) {
                self.control_lost = true;
            }
        }
        objects.control_lost = self.control_lost;
        for (p, carried) in inbox.ports {
            self.map_id = Some(p.map_id);
            self.world_reload = false;
            self.wire.move_flags = 0;
            self.mover.airborne_since = None;
            if let Some(carried) = carried {
                let deck = DeckFrame {
                    pose: carried.deck_pose,
                    rotation: Quat::from_array(carried.rotation),
                };
                let ride = TransportRider {
                    transport_guid: carried.guid,
                    local_pos: p.position,
                    local_orientation: p.orientation,
                };
                self.set_ride(Some(ride));
                self.ride_allocation = Some(carried.allocation);
                self.ride_yaw = Some(deck.pose.orientation);
                self.blocked_transport = false;
                self.mover.settling = false;
                self.world_stale = false;
                self.owes_worldport_ack = false;
                let pose = ObjectPose {
                    position: deck.world_position(ride.local_pos),
                    orientation: deck.pose.orientation + ride.local_orientation,
                    pitch: 0.,
                    bank: 0.,
                };
                self.unheld_pose = Some(pose);
                server_pose = Some(pose);
                out.effects.push(ControlEffect::CameraSeat {
                    facing: pose.orientation,
                    pitch: None,
                });
                // The server sends the destination creates only after this ACK.
                if p.needs_ack {
                    let _ = sender.send(ClientCommand::WorldportAck);
                    crate::client::transfer_trace::event(
                        "WORLDPORT_ACK",
                        format_args!("map={} retained_deck={:#x}", p.map_id, carried.guid),
                    );
                }
                continue;
            }
            if let Some(entry) = p.transport_entry {
                self.blocked_transport = true;
                self.owes_worldport_ack |= p.needs_ack;
                self.hold(clock.now_secs, false);
                out.effects.push(ControlEffect::UnboundTransportEntry {
                    entry,
                    guid: self.ride.map(|r| r.transport_guid),
                });
                // The packet is deck-local here. No timetable/deck owner means
                // neither a world focus nor a world position can be fabricated.
                continue;
            }
            // wire_in::apply_server_moves: an ordinary world pose invalidates
            // the old transport seat before any resumed movement can report it.
            self.set_ride(None);
            let pose = ObjectPose {
                position: p.position,
                orientation: p.orientation,
                pitch: 0.,
                bank: 0.,
            };
            // Session's object cut already freed the departing body. Any live
            // self here belongs to the destination and keeps its Create pose.
            self.unheld_pose = Some(pose);
            server_pose = self
                .body(objects)
                .and_then(|(_, body)| body.pose())
                .or(Some(pose));
            self.blocked_transport = false;
            self.hold(clock.now_secs, false);
            self.owes_worldport_ack |= p.needs_ack;
            out.effects.push(ControlEffect::WorldFocus {
                map_id: p.map_id,
                position: p.position,
            });
        }
        for (guid, counter, position, orientation) in inbox.teleports {
            crate::client::transfer_trace::event(
                "TELEPORT",
                format_args!(
                    "guid={guid:#x} counter={counter} map={:?} position={position:?}",
                    self.map_id
                ),
            );
            self.snap(
                objects,
                guid,
                ObjectPose {
                    position,
                    orientation,
                    pitch: 0.,
                    bank: 0.,
                },
                clock.now_secs,
                true,
            );
            out.effects.push(ControlEffect::CameraSeat {
                facing: orientation,
                pitch: None,
            });
            server_pose = Some(ObjectPose {
                position,
                orientation,
                pitch: 0.,
                bank: 0.,
            });
            let _ = sender.send(ClientCommand::TeleportAck { guid, counter });
            crate::client::transfer_trace::event(
                "TELEPORT_ACK",
                format_args!("guid={guid:#x} counter={counter}"),
            );
        }
        for ev in inbox.moves {
            if !self.active {
                continue;
            }
            if let SessionEvent::UnitMove {
                guid,
                position,
                orientation,
                flags,
                pitch,
                fall_time,
                jump,
                verb,
                transport,
                ..
            } = ev
            {
                let old = self.wire.move_flags;
                let word = f::merge_server_authored(old, flags);
                self.wire.move_flags = word;
                self.walking = word & f::WALK_MODE != 0;
                self.levitating = word & f::LEVITATING != 0;
                self.mover.swimming = word & f::SWIMMING != 0;
                self.mover.modes.water_walking = word & f::WATER_WALKING != 0;
                self.mover.modes.feather_fall = word & f::SAFE_FALL != 0;
                self.mover.modes.hover = word & f::HOVER != 0;
                let old_pose = objects.object(guid).and_then(|r| r.pose());
                let delta = old_pose.map_or(0., |p| {
                    menilla_movement::wrap_yaw(orientation - p.orientation)
                });
                let mut posed = ObjectPose {
                    position,
                    orientation,
                    pitch: if word & f::SWIMMING != 0 && word & 3 != 0 {
                        pitch
                    } else {
                        0.
                    },
                    bank: 0.,
                };
                let mut distance = old_pose.map(|old| {
                    WowVec3::from_array(old.position)
                        .distance_squared(WowVec3::from_array(position))
                });
                // A server correction on the current deck re-anchors the seat
                // before carry. Its matching wire tail stays meaningful even
                // if the deck's world pose is still on the other side of a seam.
                if self.foreign.is_none() && !self.reseat && !self.blocked_transport {
                    let deck = self.deck_frame(objects);
                    if let Some(ride) = self.ride.as_mut() {
                        let tail = transport
                            .as_ref()
                            .filter(|tail| tail.guid == ride.transport_guid);
                        if let Some(tail) = tail {
                            let updated = TransportRider::from(tail);
                            distance = Some(
                                WowVec3::from_array(ride.local_pos)
                                    .distance_squared(WowVec3::from_array(updated.local_pos)),
                            );
                            *ride = updated;
                        }
                        if let Some(deck) = deck {
                            if tail.is_some() {
                                posed.position = deck.world_position(ride.local_pos);
                                ride.local_orientation = (orientation - deck.pose.orientation)
                                    .rem_euclid(std::f32::consts::TAU);
                            } else {
                                deck.snapshot(ride, posed);
                            }
                            self.ride_yaw = Some(deck.pose.orientation);
                        }
                    }
                }
                server_pose = Some(posed);
                if !objects.relocate(guid, posed) {
                    self.unheld_pose = Some(posed);
                }
                // Bare MSG_MOVE_TELEPORT only reloads when far; it does not
                // execute the near-ACK snap's pitch/arc/ride teardown.
                if verb == benilla_protocol::RelayVerb::Teleport
                    && distance.is_some_and(|distance| distance > 900.)
                {
                    self.hold(clock.now_secs, true);
                }
                out.effects.push(ControlEffect::CameraTurn { delta });
                self.mover.mover_pitch = pitch;
                if word & f::FALLING != 0 {
                    let t = fall_time as f32 * 0.001;
                    let terminal = if self.mover.modes.feather_fall {
                        7.
                    } else {
                        menilla_movement::TERMINAL_FALL_SPEED
                    };
                    self.mover.airborne_since = Some(clock.now_secs - t);
                    self.mover.jump_zspeed = jump.map_or(0., |j| -j.zspeed);
                    self.mover.vel_y = (-jump.map_or(0., |j| j.zspeed)
                        - menilla_movement::GRAVITY * t)
                        .max(-terminal);
                    self.mover.horiz_vel = jump.map_or(Vec3::ZERO, |j| {
                        Vec3::new(-j.sin_angle * j.xy_speed, 0., -j.cos_angle * j.xy_speed)
                    });
                    self.mover.fall_start_y = posed.position[2]
                        - (self.mover.jump_zspeed * t - 0.5 * menilla_movement::GRAVITY * t * t);
                    self.mover.fall_far = word & f::FALLING_FAR != 0;
                    self.airborne_dirs = word & f::ANY_MOVE;
                } else if old & f::FALLING != 0 {
                    self.mover.airborne_since = None;
                    self.mover.fall_far = false;
                    self.mover.vel_y = 0.;
                }
                self.mover.wedged = false;
                self.mover.wedge_still = 0;
            }
        }
        // wire_in applies/acks modes before taking a new body. Its parked
        // constructor pose is zero before any server world/pose has arrived.
        let mut input_ticked = false;
        let mode_pose = server_pose.unwrap_or(ObjectPose {
            position: [0.; 3],
            orientation: 0.,
            pitch: 0.,
            bank: 0.,
        });
        for ack in inbox.modes {
            self.set_mode(ack.mode, ack.apply);
            if ack.mode == MoveMode::Root && ack.apply {
                let p = self.wire_pose(mode_pose);
                wire::park_mover(sender, &mut self.wire, p);
                self.swim.pitch_keys = None;
                self.mover.airborne_since = None;
                self.mover.vel_y = 0.;
                self.mover.fall_far = false;
            } else if ack.mode == MoveMode::Hover && ack.apply {
                self.hover_launch = true;
            }
            let result = wire::ack_mode(sender, ack, self.mode_flags(), self.wire_pose(mode_pose));
            input_ticked |= result.input_ticked;
            if result.precast_ended {
                out.effects.push(ControlEffect::PrecastEnd);
            }
        }
        // The destination is a real server-authored pose while the worldport
        // manager is empty. ACK cannot wait for self-create: the server's new
        // map insertion follows the acknowledgement, not the other way around.
        let load_pose = self
            .body(objects)
            .and_then(|(_, r)| r.pose())
            .or(self.unheld_pose);
        if !self.post_stream_settle {
            if let Some(pose) = load_pose {
                self.release_hold(pose, clock.now_secs, load, sender);
            }
        }
        let Some((guid, record)) = self.body(objects) else {
            self.finish_auto_move(&mut out.effects);
            return out;
        };
        let mut pose = record.pose().unwrap();
        let rider = record.motion.rider();
        let dead = record.fields.unit_is_dead();
        let stun = record.fields.unit_flags() & 0x40000 != 0;
        let descriptor_stand = record.fields.unit_stand_state();
        let mut spline = record.motion.spline().cloned();
        let mut stopped = record.motion.stopped_spline();
        let walk_speed = record.motion.speeds().map_or(2.5, |s| s.walk);
        let first_seize = !self.active;
        let reseating = first_seize || self.reseat;
        if reseating {
            if self.active {
                self.mover = MoverState::default();
                self.wire.move_flags = 0;
                self.inputs.autorun = false;
                self.levitating = false;
            } else {
                self.hold(clock.now_secs, false);
            }
            self.active = true;
            self.reseat = false;
            if first_seize || self.ride != rider {
                self.set_ride(rider);
            }
        }
        if !self.ride_abort && (spline.is_some() || stopped.is_some() || self.server_riding) {
            // A sampled server path owns its world pose or its deck-local
            // offset. Adopt the path's seat before handing back to input.
            if self.ride.map(|r| r.transport_guid) != rider.map(|r| r.transport_guid) {
                self.set_ride(rider);
            } else {
                self.ride = rider;
            }
        }
        let deck = if !self.control_lost && (spline.is_none() || self.ride_abort) {
            self.deck_frame(objects)
        } else {
            None
        };
        let mut deck_turn = 0.;
        if let (Some(deck), Some(ride)) = (deck, self.ride) {
            let yaw = deck.pose.orientation;
            let facing = yaw + ride.local_orientation;
            deck_turn = menilla_movement::wrap_yaw(match self.ride_yaw.replace(yaw) {
                Some(previous) => yaw - previous,
                None => facing - pose.orientation,
            });
            let previous_height = pose.position[2];
            pose.position = deck.world_position(ride.local_pos);
            self.mover.fall_start_y += pose.position[2] - previous_height;
            pose.orientation = facing;
        }
        if first_seize {
            out.effects.push(ControlEffect::CameraSeat {
                facing: pose.orientation,
                pitch: Some(-0.45),
            });
        } else if deck_turn != 0. {
            out.effects
                .push(ControlEffect::CameraTurn { delta: deck_turn });
        }
        if reseating {
            self.wire.last_facing = pose.orientation.rem_euclid(std::f32::consts::TAU);
        }
        if !first_seize && !self.post_stream_settle {
            self.release_hold(pose, clock.now_secs, load, sender);
        }
        let stand = self.stand_state(descriptor_stand);
        let may_turn = !dead && !stun && !(self.foreign.is_none() && far_sight);
        let may_translate =
            !dead && !self.mover.modes.rooted && !(self.foreign.is_none() && far_sight);
        if input_ticked && !may_translate && !may_turn && self.auto_move.is_none() {
            out.effects.push(ControlEffect::StopAutoMove);
        }
        let taxi = record.fields.unit_flags() & 0x0010_0000 != 0;
        if dead
            || self.foreign.is_none() && far_sight
            || self.mover.modes.rooted && stun
            || mouse.facing.is_some()
            || self.control_lost
            || taxi
            || self.server_riding
            || spline.is_some()
        {
            self.finish_auto_move(&mut out.effects);
        }
        if self.ride_abort {
            objects.cancel_controlled_path(guid);
            spline = None;
            stopped = None;
            if self.server_riding {
                self.wire.move_flags = 0;
                self.mover.airborne_since = None;
                self.mover.vel_y = 0.;
                self.mover.horiz_vel = Vec3::ZERO;
            }
            self.server_riding = false;
            self.ride_abort = false;
        }
        if let Some(path) = spline {
            if !self.server_riding {
                self.walking = !path.run_mode;
            }
            self.server_riding = true;
            self.ride_id = path.id;
            self.ride_grounded = path.grounded;
            if !self.control_lost {
                self.inputs.autorun = false;
            }
            if let Some(world) = world {
                pose.position[2] = world.ride_height(
                    guid,
                    objects.object(guid).unwrap(),
                    path.grounded,
                    self.mover.swimming,
                    self.mover.modes,
                    self.mover.mover_pitch,
                );
            }
            // The path remains the position owner even when input is revoked.
            objects.relocate(guid, pose);
            let state = AnimationMotion {
                speed: path.speed(),
                flags: f::FORWARD,
                flying: !path.grounded,
                walk_speed,
                ..Default::default()
            };
            if !self.control_lost {
                out.committed = objects.commit_controlled(guid, pose, state);
            }
            return out;
        }
        if self.server_riding || stopped.is_some() {
            if self.server_riding {
                if let Some(world) = world {
                    pose.position[2] = world.ride_height(
                        guid,
                        objects.object(guid).unwrap(),
                        self.ride_grounded,
                        self.mover.swimming,
                        self.mover.modes,
                        self.mover.mover_pitch,
                    );
                    objects.relocate(guid, pose);
                }
            }
            let id = objects.take_stopped_spline(guid).unwrap_or(self.ride_id);
            self.server_riding = false;
            self.wire.move_flags = 0;
            self.mover.airborne_since = None;
            self.mover.vel_y = 0.;
            self.mover.horiz_vel = Vec3::ZERO;
            let _ = sender.send(ClientCommand::MoveSplineDone {
                flags: 0,
                pos: pose.position,
                orientation: pose.orientation,
                spline_id: id,
            });
        }
        let unresolved_ride = self.ride.filter(|_| deck.is_none());
        if let Some(ride) = unresolved_ride {
            if !self.blocked_transport {
                out.effects.push(ControlEffect::UnboundTransport {
                    guid: ride.transport_guid,
                });
            }
        }
        let unknown_deck = unresolved_ride.is_some() && self.ride_allocation.is_none();
        if self.control_lost || world.is_none() || unknown_deck || self.blocked_transport {
            if self.control_lost {
                objects.clear_controlled(guid);
            } else if deck.is_some() && world.is_none() {
                objects.relocate(guid, pose);
            }
            if self.ride != rider {
                objects.set_controlled_rider(guid, self.ride);
            }
            let p = self.wire_pose(pose);
            wire::park_mover(sender, &mut self.wire, p);
            wire::ack_speeds_undriven(sender, &self.wire, p, &inbox.speeds);
            return out;
        }
        let carried_pose = pose;
        let world = world.unwrap();
        let old_local = self.mover.pos;
        self.mover.pos = world.local_position(pose.position);
        if old_local != self.mover.pos {
            self.mover.rest = None;
        }
        let dt = clock.delta.as_secs_f32();
        let (rmb, _) = self.inputs.mouse();
        if let Some(facing) = mouse.facing.filter(|_| may_turn && stand == 0) {
            // Native supplies this mouse-facing sample before handling the
            // deck's camera turn effect in the same frame.
            pose.orientation = facing + deck_turn;
        }
        let speeds =
            objects
                .object(guid)
                .unwrap()
                .motion
                .speeds()
                .unwrap_or(benilla_protocol::MoveSpeeds {
                    walk: 2.5,
                    run: 7.,
                    run_back: 4.5,
                    swim: 4.722222,
                    swim_back: 2.5,
                    turn_rate: std::f32::consts::PI,
                });
        let mut auto_arrival = None;
        if !self.mover.settling {
            if let Some(mode) = &mut self.auto_move {
                let speed =
                    menilla_session::world::motion::current_speed(&speeds, self.wire.move_flags);
                let step = mode.step(
                    &mut pose,
                    objects,
                    if mode.follow() { speeds.run } else { speed },
                    dt,
                    self.mover.modes.rooted,
                    self.mover.swimming,
                );
                self.auto_forward = step.forward;
                auto_arrival = step.arrival;
                if let Some(pitch) = step.pitch {
                    swim::hand_off_pitch(&mut self.mover, &mut self.swim, pitch);
                    self.wire.set_pitch_due = true;
                }
                if step.finished {
                    self.finish_auto_move(&mut out.effects);
                }
            }
        } else {
            self.auto_forward = false;
        }
        let (mut bits, forward, side) = self.commands(may_translate, may_turn);
        on_axes(forward != 0 || side != 0, rmb);
        let turn_rate = if speeds.turn_rate > 0. {
            speeds.turn_rate
        } else {
            std::f32::consts::PI
        };
        let turn = i32::from(bits & f::TURN_LEFT != 0) - i32::from(bits & f::TURN_RIGHT != 0);
        let delta = turn as f32
            * turn_rate
            * if forward != 0 || side != 0 || self.mover.airborne_since.is_some() {
                0.75
            } else {
                1.
            }
            * dt;
        pose.orientation += delta;
        if delta != 0. {
            out.effects.push(ControlEffect::CameraTurn { delta });
        }
        if fired_walk && !dead && !self.mover.modes.rooted {
            self.walking = !self.walking;
        }
        let (sn, cs) = pose.orientation.sin_cos();
        let forward_vec = Vec3::new(-sn, 0., -cs);
        let right_vec = Vec3::new(cs, 0., -sn);
        let dir = if may_translate {
            (forward_vec * forward.signum() as f32 + right_vec * side.signum() as f32)
                .normalize_or_zero()
        } else {
            Vec3::ZERO
        };
        let moving = dir != Vec3::ZERO;
        let speed = if self.walking {
            speeds.walk.min(speeds.run)
        } else if forward < 0 {
            speeds.run_back.min(speeds.run)
        } else {
            speeds.run
        };
        let mut want_jump = fired_jump && may_translate;
        let record = objects.object(guid).unwrap();
        let request = world.request(guid, record, pose.position);
        let height = world.height(&request);
        let surface = world.surface(guid, self.mover.pos, height);
        let swimming = if self.levitating {
            self.mover.swimming
        } else {
            swim::update_swimming(
                &mut self.mover,
                &mut self.swim,
                surface,
                height,
                clock.now_secs,
            )
        };
        let wire_jump = std::mem::take(&mut self.hover_launch)
            && !self.mover.modes.rooted
            && self.mover.airborne_since.is_none();
        let knock = inbox.knock.take().filter(|_| !self.mover.modes.rooted);
        let knock_launch = knock.map(|k| {
            Vec3::new(
                -k.launch.sin_angle * k.launch.xy_speed,
                -k.launch.zspeed,
                -k.launch.cos_angle * k.launch.xy_speed,
            )
        });
        let breach = swimming && ((want_jump && !self.mover.modes.hover) || wire_jump);
        let swimming = swimming && !breach && knock.is_none();
        self.mover.swimming = swimming;
        if objects.active_player() == Some(guid) {
            out.swimming = Some(swimming);
        }
        let pitch_before = self.swim.pitch_keys;
        swim::pitch_emitter(
            &mut self.swim,
            swim::Control {
                right_mouse: rmb,
                pitch_up: self.inputs.held(HeldInput::PitchUp),
                pitch_down: self.inputs.held(HeldInput::PitchDown),
                mouse_pitch: None,
            },
            may_turn,
            swimming,
        );
        if self.swim.pitch_keys != pitch_before {
            self.wire.pitch_send = Some(match self.swim.pitch_keys {
                Some(true) => menilla_session::MoveKind::StartPitchUp,
                Some(false) => menilla_session::MoveKind::StartPitchDown,
                None => menilla_session::MoveKind::StopPitch,
            });
        }
        let pitch_integrating =
            (may_translate && (forward != 0 || side != 0)) || self.mover.airborne_since.is_some();
        swim::integrate_pitch_keys(
            &mut self.mover,
            &mut self.swim,
            turn_rate,
            pitch_integrating,
            dt,
        );
        let surface_at_camera = if far_sight { None } else { surface };
        let drunk = record.fields.player_drunk_byte().is_some_and(|b| b > 0);
        if let Some(pitch) = mouse.pitch.filter(|_| may_turn && stand == 0) {
            let pitch = pitch.clamp(-swim::PITCH_CLAMP, swim::PITCH_CLAMP);
            let level = !drunk && !self.server_riding && mouse.camera.is_some_and(|camera| {
                camera.levels(surface_at_camera, self.mover.pos.y, Some(pitch))
            });
            swim::hand_off_pitch(&mut self.mover, &mut self.swim, if level { 0. } else { pitch });
            self.wire.set_pitch_due = true;
        }
        if swimming
            && !drunk
            && self.auto_move.is_none()
            && self.mover.mover_pitch.abs() >= 1. / 4_194_304.
            && !self.inputs.held(HeldInput::PitchUp)
            && !self.inputs.held(HeldInput::PitchDown)
            && mouse.camera.is_some_and(|camera| {
                camera.levels(surface_at_camera, self.mover.pos.y, rmb.then_some(camera.aim))
            })
        {
            swim::hand_off_pitch(&mut self.mover, &mut self.swim, 0.);
            self.wire.set_pitch_due = true;
        }
        if want_jump
            && !moving
            && !swimming
            && self.mover.airborne_since.is_none()
            && record.fields.unit_mount_display_id() != 0
        {
            want_jump = false;
            if bits & (f::TURN_LEFT | f::TURN_RIGHT) == 0 {
                let _ = sender.send(ClientCommand::MountSpecial);
                out.effects.push(ControlEffect::MountFlourish { guid });
            }
        }
        let launch_y = self.mover.pos.y;
        let outcome = if breach {
            swim::breach_step(&mut self.mover, dt, world.body_world(), &world.capsule)
        } else if swimming {
            let amounts = if may_translate {
                ((forward.signum()) as f32, (side.signum()) as f32)
            } else {
                (0., 0.)
            };
            swim::drive_step(
                &mut self.mover,
                &mut self.swim,
                dt,
                world.body_world(),
                &world.capsule,
                surface,
                height,
                (forward_vec, right_vec),
                amounts,
                swim::SwimSpeeds {
                    forward: speeds.swim,
                    backward: speeds.swim_back,
                },
                |at| {
                    world.subjects.borrow().get(&guid).and_then(|subject| {
                        world
                            .geometry
                            .liquids
                            .surface_in_claim(at.to_array(), subject)
                    })
                },
            )
        } else {
            let floor = mover::water_floor(
                self.mover.modes.water_walking,
                false,
                self.mover.mover_pitch,
                surface,
            );
            mover::step(
                &mut self.mover,
                dt,
                world.body_world(),
                &world.capsule,
                moving,
                dir,
                speed,
                want_jump,
                wire_jump,
                knock_launch,
                floor,
                speeds.walk.min(speeds.run),
            )
        };
        if outcome.gated {
            self.mover.skip_arc_time(dt);
        }
        let airborne = !swimming
            && !outcome.held
            && !self.mover.modes.rooted
            && (!outcome.grounded || outcome.jumped);
        let fall_time = if outcome.jumped { 0 } else { self.fall_time() };
        let arc = if swimming {
            self.mover.airborne_since = None;
            self.mover.fall_far = false;
            mover::ArcEdges {
                new_arc: false,
                landed: false,
            }
        } else {
            self.mover
                .advance_airborne_arc(airborne, outcome.jumped, clock.now_secs, launch_y)
        };
        if arc.new_arc || outcome.air_nudged {
            self.airborne_dirs = bits & f::ANY_MOVE;
        }
        bits |= self.mode_flags();
        if swimming {
            bits |= f::SWIMMING;
            self.mover.airborne_since = None;
            self.mover.fall_far = false;
        } else if airborne {
            bits |= f::FALLING;
            if self.mover.fall_far {
                bits |= f::FALLING_FAR;
            }
        }
        if outcome.held {
            bits = 0;
        }
        bits |= self.pitch_bits();
        if self.walking {
            bits |= f::WALK_MODE;
        }
        if self.mover.knock_arc {
            bits = (bits & !f::BACKWARD) | f::FORWARD;
        }
        if !may_translate {
            bits &= !f::ANY_MOVE;
        }
        if !may_turn {
            bits &= !(f::TURN_LEFT | f::TURN_RIGHT);
        }
        pose.position = world.wow_position(self.mover.pos);
        self.update_transport_attachment(
            objects,
            deck_contacts,
            deck,
            carried_pose,
            pose,
            &outcome,
            swimming,
        );
        if self.ride.is_some() && !outcome.held {
            bits |= f::ON_TRANSPORT;
        }
        pose.pitch = if swimming && bits & 3 != 0 {
            self.swim.pitch
        } else {
            0.
        };
        pose.bank = 0.;
        let state = AnimationMotion {
            speed: if swimming {
                self.swim.stroke_speed
            } else {
                self.mover.horiz_vel.length()
            },
            vertical_speed: self.mover.vel_y,
            flags: if airborne {
                (bits & !f::ANY_MOVE) | self.airborne_dirs
            } else {
                bits
            },
            stand_state: self.stand_state(record.fields.unit_stand_state()),
            stealthed: record.fields.unit_is_stealthed(),
            flying: false,
            walk_speed: speeds.walk,
        };
        let wp = self.wire_pose(pose);
        if wire::stream(
            sender,
            &mut self.wire,
            wire::StreamInput {
                pose: wp,
                flags: bits,
                pitch: if swimming { self.swim.pitch } else { 0. },
                arc: wire::ArcEdges {
                    jumped: outcome.jumped,
                    wire_launch: outcome.knocked || wire_jump,
                    air_nudged: outcome.air_nudged,
                    landed: arc.landed,
                    fall_time,
                },
                now: clock.now_secs,
                speed_acks: &inbox.speeds,
                knock: knock.filter(|_| outcome.knocked),
                skip: wire::SkipClock {
                    dt,
                    held: self.mover.settling,
                    gated: outcome.gated,
                    mover: Some(guid),
                },
            },
        ) {
            out.effects.push(ControlEffect::PrecastEnd);
        }
        out.committed = objects.commit_controlled(guid, pose, state);
        if out.committed {
            if auto_arrival.is_some() {
                self.approach_arrival = auto_arrival;
            }
            // 0x60fa20 waits for the committed mover's stop. The pinned
            // host also drains on the first frame with none of these bits.
            if self.spell_move_flags(objects) & 0x20ff == 0 {
                if let Some((target, verb)) = self.approach_arrival.take() {
                    out.effects.push(ControlEffect::ApproachArrived {
                        guid: target.guid,
                        allocation: target.allocation,
                        verb,
                    });
                }
            }
        }
        if out.committed && self.ride != rider {
            objects.set_controlled_rider(guid, self.ride);
        }
        if arc.landed {
            out.hard_landings
                .push((guid, self.mover.fall_start_y - self.mover.pos.y));
        }
        out
    }
}
