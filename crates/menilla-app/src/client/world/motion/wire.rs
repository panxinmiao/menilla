//! Pinned631 self-movement wire emitter, extracted from `player/movement_net.rs`.
//! All current pose data arrives in WoW axes for this call; this owner keeps only
//! send history and queued send intents, never a second authoritative body pose.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{JumpInfo, MoveMode, SpeedKind, TransportPose};
use crossbeam_channel::Sender;
use menilla_session::world::motion::move_flags;
use menilla_session::{ClientCommand, MoveKind};

/// The source broadcaster's history and pending pitch emitters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireState {
    pub move_flags: u32,
    pub wire_pitch: f32,
    pub last_facing: f32,
    /// Exact floats of the last position report, in WoW axes.
    pub last_pos: [f32; 3],
    pub last_heartbeat: f32,
    pub skipped_ms: f32,
    pub gate_skip_ms: f32,
    pub sent_facing: f32,
    pub sent_pitch: f32,
    /// Opcode queued by the pitch-key input emitter, not inferred from bit deltas.
    pub pitch_send: Option<MoveKind>,
    /// A mouse-look pitch set queued after that frame's facing set.
    pub set_pitch_due: bool,
}

/// This call's live canonical pose. Speeds are yd/s; yaw and pitch are radians.
#[derive(Clone, Copy, Debug, Default)]
pub struct WirePose {
    pub pos: [f32; 3],
    pub yaw: f32,
    /// Raw WoW three-dimensional velocity; the jump tail reads world XY.
    /// The controller preserves launch momentum here while airborne.
    pub horiz_vel: [f32; 3],
    /// The arc's launch vertical speed, up positive (the wire negates it).
    pub jump_zspeed: f32,
    /// The live pitch, distinct from the last frame's wire pitch during a press.
    pub mover_pitch: f32,
    pub transport: Option<TransportPose>,
}

#[derive(Clone, Copy, Debug)]
pub struct SpeedAck {
    pub kind: SpeedKind,
    pub guid: u64,
    pub counter: u32,
    pub speed: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct KnockAck {
    pub guid: u64,
    pub counter: u32,
    /// The server's four launch floats are echoed without reconstruction.
    pub launch: JumpInfo,
}
#[derive(Clone, Copy, Debug)]
pub struct ModeAck {
    pub guid: u64,
    pub counter: u32,
    pub mode: MoveMode,
    pub apply: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModeResult {
    pub precast_ended: bool,
    /// Root/unroot's ack must precede the input tick it requests.
    pub input_ticked: bool,
}

pub struct StreamInput<'a> {
    pub pose: WirePose,
    pub flags: u32,
    pub pitch: f32,
    pub arc: ArcEdges,
    pub now: f32,
    pub speed_acks: &'a [SpeedAck],
    pub knock: Option<KnockAck>,
    pub skip: SkipClock,
}
/// The input press's pre-integration snapshot. `bits` contains the net command
/// direction/turn bits; `pitch_bits` comes from that press's live pitch-key latch.
pub struct CommandsInput {
    pub pose: WirePose,
    pub bits: u32,
    pub pitch_bits: u32,
    pub fall_time: u32,
    pub now: f32,
}

/// Ack the already-applied mode (`wire_in.rs:274-320`). The controller owns
/// application: Root first parks the old wire word and ends its arc/pitch keys;
/// Hover first latches its launch. Only then pass the rebuilt granted-mode flags
/// here. This send does not mutate broadcaster history, just like the source.
pub fn ack_mode(
    sender: &Sender<ClientCommand>,
    ack: ModeAck,
    applied_mode_flags: u32,
    pose: WirePose,
) -> ModeResult {
    let _ = sender.send(ClientCommand::MoveModeAck {
        guid: ack.guid,
        counter: ack.counter,
        mode: ack.mode,
        apply: ack.apply,
        flags: applied_mode_flags,
        pos: pose.pos,
        orientation: pose.yaw.rem_euclid(std::f32::consts::TAU),
    });
    ModeResult {
        precast_ended: matches!(ack.mode, MoveMode::WaterWalk | MoveMode::Hover),
        input_ticked: ack.mode == MoveMode::Root,
    }
}

/// The `MSG_MOVE_HEARTBEAT` period (s) while moving: the reference arms its send deadline
/// `[mgr+0x130]` to now + 500 ms (`0x615b80`).
const HEARTBEAT_INTERVAL: f32 = 0.5;
/// The flag bits we send, each with its tail where it has one (`FALLING` the jump quad, `SWIMMING`
/// the pitch, `ON_TRANSPORT` the deck pose). `FALLING_FAR` changes no opcode; it rides the arc's
/// packets as the reference's live flags do.
const OUTBOUND_FLAG_MASK: u32 = move_flags::FORWARD
    | move_flags::BACKWARD
    | move_flags::STRAFE_LEFT
    | move_flags::STRAFE_RIGHT
    | move_flags::TURN_LEFT
    | move_flags::TURN_RIGHT
    | move_flags::PITCH_UP
    | move_flags::PITCH_DOWN
    | move_flags::WALK_MODE
    | move_flags::FALLING
    | move_flags::FALLING_FAR
    | move_flags::SWIMMING
    // The granted modes echo back: the reference builds its packets from the flags word the
    // server's merges land in. vmangos stores what we report, so a dropped `LEVITATING` returns
    // cleared on the next server-authored move and ends GM flight.
    | move_flags::LEVITATING
    // vmangos re-adds `ROOT` to a rooted mover's report (`MovementHandler.cpp:1064-1065`) and kicks
    // a root-apply ack without it (`MovementHandler.cpp:715-722`).
    | move_flags::ROOT
    | move_flags::WATER_WALKING
    | move_flags::SAFE_FALL
    | move_flags::HOVER
    | move_flags::ON_TRANSPORT;

/// The bits under which the position changes every frame and the move stream carries it; the
/// position reconcile runs only with none set. Turning is absent: a turn in place moves nothing.
const IN_MOTION: u32 = move_flags::ANY_MOVE
    | move_flags::FALLING
    | move_flags::FALLING_FAR
    | move_flags::SWIMMING
    | move_flags::ON_TRANSPORT;

/// This frame's input to the `CMSG_MOVE_TIME_SKIPPED` report ([`stream_skipped_time`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct SkipClock {
    /// The frame's length in seconds.
    pub dt: f32,
    /// The mover held instead of stepping (the controller settle hold): nothing integrated `dt`.
    pub held: bool,
    /// The world query gate refused the step (the controller world-query gate): nothing integrated `dt`.
    pub gated: bool,
    /// The active mover, a possessed unit or our own body; `None` until the server names one.
    pub mover: Option<u64>,
}

/// This frame's airborne edges, as the send rules read them.
#[derive(Clone, Copy, Debug, Default)]
pub struct ArcEdges {
    /// A take-off launched this frame.
    pub jumped: bool,
    /// The take-off came from the server, a knockback or the jump a hover grant owes
    /// (the controller hover-launch latch), so it sends no `MSG_MOVE_JUMP`: that packet's one
    /// emission site is the move-command drain's jump arm (`0x615ed1`); the hover handler
    /// `0x61a620` sends nothing and the knockback arm sends its ack (`0xf0`).
    pub wire_launch: bool,
    /// The standstill air nudge fired (the source mover step): the one mid-air press that moves
    /// us, so the one that breaks the airborne silence.
    pub air_nudged: bool,
    /// The arc ended this frame: `MSG_MOVE_FALL_LAND`.
    pub landed: bool,
    /// Ms since take-off, the caller's snapshot: the landing frame has already cleared
    /// `airborne_since`, and vmangos deals fall damage only from a landing `fallTime` of 1229 ms
    /// (`Player.cpp:20954`).
    pub fall_time: u32,
}

/// Whether a move message ends the mover's precast: the send `0x60e0a0` clears it (`0x60e15d`)
/// ahead of every opcode but those it sends at once, which for our moves are the stops
/// (0xb7, 0xba), the turns (0xbc to 0xbe) and the facing (0xda), class 0 of its table
/// `0x60e408`, and the pitch sends (0xbf to 0xc1, 0xdb), class 1, at once while swimming
/// (`0x60e0e1`). The heartbeat (0xee) and the landing (0xc9) never pass it: their sends call
/// `0x600a30` directly (`0x616755`, `0x615e47`, `0x617162`, `0x5e221e`; `0x602e13`).
fn ends_precast(kind: MoveKind) -> bool {
    !matches!(
        kind,
        MoveKind::Stop
            | MoveKind::StopStrafe
            | MoveKind::StartTurnLeft
            | MoveKind::StartTurnRight
            | MoveKind::StopTurn
            | MoveKind::StartPitchUp
            | MoveKind::StartPitchDown
            | MoveKind::StopPitch
            | MoveKind::SetFacing
            | MoveKind::SetPitch
            | MoveKind::Heartbeat
            | MoveKind::FallLand
    )
}

/// Streams this frame's movement as the reference does: a `MSG_MOVE_*` per axis transition (its
/// broadcaster `0x61a820` picks the opcode from the flag delta, `0x619f00`), a `SET_FACING` each
/// frame the facing changes off the turn axis, and a heartbeat every 500 ms while moving. Airborne,
/// the forward, back and strafe transitions go silent and their live bits ride the packets that do
/// go out. Sends are fire-and-forget; updates `state`'s last-sent flags, facing and heartbeat.
/// Returns whether a message sent ended the mover's precast ([`ends_precast`]).
pub fn stream(
    sender: &Sender<ClientCommand>,
    state: &mut WireState,
    input: StreamInput<'_>,
) -> bool {
    let StreamInput {
        pose,
        flags: move_flags_now,
        pitch: swim_pitch,
        arc,
        now,
        speed_acks,
        knock: knock_ack,
        skip,
    } = input;
    let transport = pose.transport;
    let ArcEdges {
        jumped,
        wire_launch,
        air_nudged,
        landed,
        fall_time,
    } = arc;
    stream_skipped_time(sender, state, skip);
    let wow_pos = pose.pos;
    // The live yaw is unbounded; the reference sends [0, 2π), and vmangos drops a packet with
    // `|o| > 4π` unrelayed (`VerifyMovementInfo`, `GridDefines.h:203`), a stop included.
    let facing = pose.yaw.rem_euclid(std::f32::consts::TAU);
    let wire_flags = move_flags_now & OUTBOUND_FLAG_MASK;
    let wire_jump = jump_tail(&pose, wire_flags, facing);
    // A forced speed change is acked within the server's 4 s window with this frame's live
    // payload, which vmangos relocates us to and runs its anticheat position tests on.
    for ack in speed_acks {
        let _ = sender.send(ClientCommand::ForceSpeedAck {
            kind: ack.kind,
            guid: ack.guid,
            counter: ack.counter,
            speed: ack.speed,
            flags: wire_flags,
            pos: wow_pos,
            orientation: facing,
            pitch: swim_pitch,
            fall_time,
            jump: wire_jump,
            transport,
        });
        // The ack relocates us server-side, so it is a position report too.
        state.last_pos = wow_pos;
    }

    // The knockback ack goes out on the take-off frame with the take-off pose, as the reference
    // applies the launch and then sends (`0x61624d` call `0x6179c0`, then `0x616261` push `0xf0`).
    // `launch` is echoed bit for bit, as the reference copies its live fields: vmangos matches the
    // four floats within 0.01 (`Unit.cpp:7097-7100`), and a re-derived quad has no direction at
    // `xy_speed == 0`. Its send ends the precast: 0xf0 is no opcode `0x60e0a0` exempts.
    let precast_ended = knock_ack.is_some();
    if let Some(k) = knock_ack {
        let _ = sender.send(ClientCommand::KnockBackAck {
            guid: k.guid,
            counter: k.counter,
            launch: k.launch,
            flags: wire_flags,
            pos: wow_pos,
            orientation: facing,
            transport,
        });
        // A position report too, like a speed ack.
        state.last_pos = wow_pos;
    }
    let prev = state.move_flags;
    let added = wire_flags & !prev;
    let removed = prev & !wire_flags;
    let wire = Wire {
        flags: wire_flags,
        pos: wow_pos,
        facing,
        pitch: swim_pitch,
        fall_time,
        jump: wire_jump,
        transport,
    };
    let mut out = Sends {
        sent: false,
        precast_ended,
    };
    macro_rules! send_move {
        ($kind:expr) => {
            send_move(sender, state, &pose, &wire, $kind, &mut out)
        };
    }
    // The arc is JUMP at a keyboard take-off and FALL_LAND at the end, with no trailing Stop, as a
    // mid-air release only updated the flags. A jumpless fall opens with nothing: the broadcaster
    // sends only on a locomotion-nibble change (`0x61a99d` test al,0xf), and vmangos would read
    // the JUMPING bit as movement and stand a seated player up (`Unit.cpp:10398-10399`). A
    // server-driven take-off sends no JUMP: vmangos flags a JUMP faster than run speed as a cheat,
    // knockbacks included (`MovementAnticheat.cpp:650`).
    if jumped && !wire_launch {
        send_move!(MoveKind::Jump);
    } else if landed {
        send_move!(MoveKind::FallLand);
    }
    // `START_SWIM` (0xca) and `STOP_SWIM` (0xcb) go out the frame `SWIMMING` flips, enqueued by
    // the swim decision `0x6030c0`; airborne and swimming never overlap, so the arc cannot race.
    if added & move_flags::SWIMMING != 0 {
        send_move!(MoveKind::StartSwim);
    } else if removed & move_flags::SWIMMING != 0 {
        send_move!(MoveKind::StopSwim);
    }
    // The pitch keys' starts and stop go out as the emitter queued them (tags 0xb to 0xd), not
    // off the flag delta: StopSwim clears the pitch bits with no stop of their own (`0x7c6e80`).
    if let Some(kind) = state.pitch_send.take() {
        send_move!(kind);
    }
    // `SET_WALK_MODE` (0xc3) and `SET_RUN_MODE` (0xc2) go out the frame the bit flips, airborne or
    // standing still: the reference's `ToggleRun` enqueues its own event, since the broadcaster
    // gates on the locomotion nibble (`0x61a99d` test al,0xf) and would drop it.
    if added & move_flags::WALK_MODE != 0 {
        send_move!(MoveKind::SetWalkMode);
    } else if removed & move_flags::WALK_MODE != 0 {
        send_move!(MoveKind::SetRunMode);
    }
    for kind in command_sends(prev, wire_flags, air_nudged)
        .into_iter()
        .flatten()
    {
        send_move!(kind);
    }
    // The facing set a mouse turn queues each frame the facing changed (`0x619860`, send byte 1
    // at `0x619875`), drained into the send with 0xda (`0x615fae`-`0x615fd2`), which passes it
    // only under the facing throttle ([`facing_set_passes`]): a smaller change rides the next
    // packet. None while a turn bit is set, which already rotates the mover for observers, and
    // not gated on `sent`: the facing set and the broadcaster are independent emitters.
    let swimming = wire_flags & move_flags::SWIMMING != 0;
    if wire_flags & (move_flags::TURN_LEFT | move_flags::TURN_RIGHT) == 0
        && facing != state.last_facing
        && facing_set_passes(state, &pose, facing, swimming)
    {
        send_move!(MoveKind::SetFacing);
    }
    // The mouse-look pitch set, drained after the facing set its hand-off queued first
    // (`0x510582`, `0x51058e`). `MSG_MOVE_SET_PITCH` is class 1, sent only while swimming
    // (`0x60e0d4`), under the same throttle.
    if std::mem::take(&mut state.set_pitch_due)
        && swimming
        && facing_set_passes(state, &pose, facing, swimming)
    {
        send_move!(MoveKind::SetPitch);
    }
    // Boarding or leaving a deck has no opcode of its own, so a heartbeat carries the flip that
    // frame if nothing else went out.
    if !out.sent && (added | removed) & move_flags::ON_TRANSPORT != 0 {
        send_move!(MoveKind::Heartbeat);
    }
    // The heartbeat runs while any sent flag is set; the reference's (`0x616620`) runs only while
    // `flags & 0x200f`, the directions and FALLING (`0x616725`). Every send re-arms its deadline
    // (`0x600a30` → `0x615b80`), hence the stamp on any send below.
    if !out.sent && wire_flags != 0 && now - state.last_heartbeat >= HEARTBEAT_INTERVAL {
        send_move!(MoveKind::Heartbeat);
    }
    // At rest, a position change goes out the frame it happens: the resolver settles a resting
    // body by fractions of a millimetre after the packet that reported it, and vmangos compares
    // positions exactly (`Player.cpp:6092`), so a stale copy arrives with the next packet as
    // movement and interrupts the cast in flight (`Unit.cpp:10387`).
    if !out.sent && wire_flags & IN_MOTION == 0 && wow_pos != state.last_pos {
        send_move!(MoveKind::Heartbeat);
    }
    if out.sent {
        state.last_heartbeat = now;
    }
    // The facing compare is against the previous frame's facing, sent or not, so a keyboard turn
    // leaves no catch-up `SET_FACING` behind.
    state.last_facing = facing;
    state.move_flags = wire_flags;
    state.wire_pitch = swim_pitch;
    out.precast_ended
}

/// The emitters' messages for one change of the word's direction and turn bits, `prev` to `now`:
/// forward and back (`0x514da0`), strafe (`0x514e80`) and turn (`0x514f50`), at most one each, in
/// that order, as the tick `0x514640` runs them. Airborne, the forward, back and strafe transitions
/// are silent: while FALLING the reference's `StartMove` (`0x7c6ae0`) defers a press into an inert
/// latch (`0x20000`/`0x40000`), so the broadcaster `0x61a820` sees no flag delta. It defers nothing
/// with nothing moving, so the standstill air nudge (`air_nudged`) does send its starts; the stop
/// arms stay silent while falling even then, as a mid-air release is always deferred. The turn
/// axis sends airborne too: turning works mid-air.
fn command_sends(prev: u32, now: u32, air_nudged: bool) -> [Option<MoveKind>; 3] {
    const FB: u32 = move_flags::FORWARD | move_flags::BACKWARD;
    const STRAFE: u32 = move_flags::STRAFE_LEFT | move_flags::STRAFE_RIGHT;
    const TURN: u32 = move_flags::TURN_LEFT | move_flags::TURN_RIGHT;
    let added = now & !prev;
    let removed = prev & !now;
    let falling = now & move_flags::FALLING != 0;
    let mut fb = None;
    let mut strafe = None;
    if !falling || air_nudged {
        fb = if added & move_flags::FORWARD != 0 {
            Some(MoveKind::StartForward)
        } else if added & move_flags::BACKWARD != 0 {
            Some(MoveKind::StartBackward)
        } else if !falling && removed & FB != 0 && now & FB == 0 {
            Some(MoveKind::Stop)
        } else {
            None
        };
        strafe = if added & move_flags::STRAFE_LEFT != 0 {
            Some(MoveKind::StartStrafeLeft)
        } else if added & move_flags::STRAFE_RIGHT != 0 {
            Some(MoveKind::StartStrafeRight)
        } else if !falling && removed & STRAFE != 0 && now & STRAFE == 0 {
            Some(MoveKind::StopStrafe)
        } else {
            None
        };
    }
    let turn = if added & move_flags::TURN_LEFT != 0 {
        Some(MoveKind::StartTurnLeft)
    } else if added & move_flags::TURN_RIGHT != 0 {
        Some(MoveKind::StartTurnRight)
    } else if removed & TURN != 0 && now & TURN == 0 {
        Some(MoveKind::StopTurn)
    } else {
        None
    };
    [fb, strafe, turn]
}

/// The bits of the word a command press or release rewrites: the directions and the turns.
const COMMAND_BITS: u32 = move_flags::ANY_MOVE | move_flags::TURN_LEFT | move_flags::TURN_RIGHT;

/// The messages of a command press or release, the tick `SetCommands` runs at its tail
/// (`0x5151a0` → `0x514640`): the word's direction and turn bits rewritten to `bits` and its pitch
/// bits to the pitch keys', a `MSG_MOVE_*` for each transition ([`command_sends`]), then the pitch
/// send the pitch arm queued after the turn arm (`0x514777`), carrying the mover as the press found it,
/// before the frame's packets and its movement. Every send re-arms the heartbeat's deadline
/// (`0x615b80`), as in the frame time's stream, which then finds the word already changed and
/// sends nothing more for it. Returns whether a message sent ended the mover's precast.
pub fn stream_commands(
    sender: &Sender<ClientCommand>,
    state: &mut WireState,
    input: CommandsInput,
) -> bool {
    let CommandsInput {
        pose,
        bits,
        pitch_bits,
        fall_time,
        now,
    } = input;
    let prev = state.move_flags;
    const PITCH: u32 = move_flags::PITCH_UP | move_flags::PITCH_DOWN;
    let wire_flags = ((prev & !(COMMAND_BITS | PITCH)) | bits | pitch_bits) & OUTBOUND_FLAG_MASK;
    let facing = pose.yaw.rem_euclid(std::f32::consts::TAU);
    let wire = Wire {
        flags: wire_flags,
        pos: pose.pos,
        facing,
        pitch: state.wire_pitch,
        fall_time: fall_time,
        jump: jump_tail(&pose, wire_flags, facing),
        transport: pose.transport,
    };
    let mut out = Sends {
        sent: false,
        precast_ended: false,
    };
    for kind in command_sends(prev, wire_flags, false).into_iter().flatten() {
        send_move(sender, state, &pose, &wire, kind, &mut out);
    }
    if let Some(kind) = state.pitch_send.take() {
        send_move(sender, state, &pose, &wire, kind, &mut out);
    }
    if out.sent {
        state.last_heartbeat = now;
    }
    state.move_flags = wire_flags;
    out.precast_ended
}

/// One move message's payload, the mover as the send reads it.
struct Wire {
    flags: u32,
    pos: [f32; 3],
    facing: f32,
    /// Written only while SWIMMING is set.
    pitch: f32,
    fall_time: u32,
    jump: Option<JumpInfo>,
    /// Written only with ON_TRANSPORT: the rider's deck-local pose.
    transport: Option<TransportPose>,
}

/// What a run of sends did: whether any went out, and whether one ended the precast.
struct Sends {
    sent: bool,
    precast_ended: bool,
}

/// Send one move message with `wire`'s payload.
fn send_move(
    sender: &Sender<ClientCommand>,
    state: &mut WireState,
    pose: &WirePose,
    wire: &Wire,
    kind: MoveKind,
    out: &mut Sends,
) {
    out.precast_ended |= ends_precast(kind);
    // The build's copies (`0x600a5d`-`0x600a72`).
    state.sent_facing = wire.facing;
    if wire.flags & move_flags::SWIMMING != 0 {
        state.sent_pitch = pose.mover_pitch;
    }
    let _ = sender.send(ClientCommand::Move {
        kind,
        flags: wire.flags,
        pos: wire.pos,
        orientation: wire.facing,
        pitch: wire.pitch,
        fall_time: wire.fall_time,
        jump: wire.jump,
        transport: wire.transport,
    });
    out.sent = true;
    // vmangos relocates the mover to every one of these (`HandleMoverRelocation`).
    state.last_pos = wire.pos;
}

/// A standalone `MSG_MOVE_HEARTBEAT` with the live pose, as a caller outside the movement stream
/// sends it (`0x600a10` with 0xee, from the area-trigger check at `0x5e221e`): the sent flags, the
/// position, the fall time and the deck pose now. A send re-arms the heartbeat deadline
/// (`0x600a30` → `0x615b80`).
pub fn send_heartbeat(
    sender: &Sender<ClientCommand>,
    state: &mut WireState,
    pose: WirePose,
    fall_time: u32,
    now: f32,
) {
    let facing = pose.yaw.rem_euclid(std::f32::consts::TAU);
    let flags = state.move_flags & OUTBOUND_FLAG_MASK;
    let wire = Wire {
        flags,
        pos: pose.pos,
        facing,
        pitch: state.wire_pitch,
        fall_time: fall_time,
        jump: jump_tail(&pose, flags, facing),
        transport: pose.transport,
    };
    let mut out = Sends {
        sent: false,
        precast_ended: false,
    };
    send_move(sender, state, &pose, &wire, MoveKind::Heartbeat, &mut out);
    state.last_heartbeat = now;
}

/// The jump tail, on every airborne packet: the take-off vertical speed and the horizontal
/// velocity frozen at take-off, in world XY.
fn jump_tail(pose: &WirePose, wire_flags: u32, facing: f32) -> Option<JumpInfo> {
    (wire_flags & move_flags::FALLING != 0).then(|| {
        let v = pose.horiz_vel; // Live world-XY velocity, already in WoW axes.
        let xy = v[0].hypot(v[1]);
        let (cos_angle, sin_angle) = if xy > 1.0e-4 {
            (v[0] / xy, v[1] / xy)
        } else {
            (facing.cos(), facing.sin()) // a standing jump has no direction: use the facing
        };
        JumpInfo {
            // Down-positive on the wire: the 1.12 client sends -7.955547 (`0xc0fe93d8`) rising.
            zspeed: -pose.jump_zspeed,
            cos_angle,
            sin_angle,
            xy_speed: xy,
        }
    })
}

/// `CMSG_MOVE_TIME_SKIPPED`: the milliseconds the mover advanced through without integrating. The
/// reference's common senders are its no-geometry pair (`0x634154`, `0x635742`), time with no
/// world to resolve against: our world query gate, which reports each refused frame as the
/// reference reports each refused substep, and pushes the heartbeat deadline by it (`0x615b02`),
/// and our settle hold. Its long-frame site (`0x616642`) has no counterpart, as we integrate a long
/// frame whole. Deviation: a settle hold is summed and sent once on release, without the push,
/// because it stands in for the reference's blocking load (`0x694920`), not a refused substep,
/// and lasts seconds.
fn stream_skipped_time(sender: &Sender<ClientCommand>, state: &mut WireState, skip: SkipClock) {
    if skip.held {
        state.skipped_ms += skip.dt * 1000.0;
        return;
    }
    // The release edge's whole hold, in whole ms; its residue is dropped.
    let held_ms = state.skipped_ms as u32;
    state.skipped_ms = 0.0;
    // A gated frame's own time, in whole ms, its residue carried to the next.
    let mut gated_ms = 0;
    if skip.gated {
        state.gate_skip_ms += skip.dt * 1000.0;
        gated_ms = state.gate_skip_ms as u32;
        state.gate_skip_ms -= gated_ms as f32;
    }
    let lag_ms = held_ms + gated_ms;
    if lag_ms == 0 {
        return;
    }
    let Some(guid) = skip.mover else {
        return;
    };
    // The reference's builder `0x600be0` sends only for the active mover (`0x600bec`/`0x600bfb`
    // against `[0xc4da98]`/`[0xc4da9c]`); we name only the one we drive.
    let _ = sender.send(ClientCommand::MoveTimeSkipped { guid, lag_ms });
    // The deadline push follows a send (`0x615b02`, behind `0x600be0`), by the gated time alone.
    state.last_heartbeat += gated_ms as f32 / 1000.0;
}

/// `0x60e0a0`'s throttle on the facing and pitch sets, 0xda and 0xdb (`0x60e1da`-`0x60e22f`):
/// the facing 0.1 or more from what the last built message carried (`[0x80c408]`), or, for a
/// swimmer, the pitch; an unordered difference sends.
fn facing_set_passes(state: &WireState, pose: &WirePose, facing: f32, swimming: bool) -> bool {
    const STEP: f32 = 0.1;
    let passes = |d: f32| d.abs() >= STEP || d.is_nan();
    passes(facing - state.sent_facing) || (swimming && passes(pose.mover_pitch - state.sent_pitch))
}

/// Sends one flag-less `MSG_MOVE_STOP` when the controller stops driving the avatar (free-fly),
/// as nothing else would clear the flags observers extrapolate from; a no-op once stopped.
pub fn park_mover(sender: &Sender<ClientCommand>, state: &mut WireState, pose: WirePose) {
    // A flagless STOP disembarks a rider on the server. Keep the seat during
    // a carried worldport or other unticked frame until movement can resume.
    if state.move_flags == 0 || pose.transport.is_some() {
        return;
    }
    let facing = pose.yaw.rem_euclid(std::f32::consts::TAU);
    let pos = pose.pos;
    state.last_pos = pos; // the park is a position report too
    let _ = sender.send(ClientCommand::Move {
        kind: MoveKind::Stop,
        flags: 0,
        pos,
        orientation: facing,
        pitch: 0.0, // flags cleared → not swimming → no pitch tail written
        fall_time: 0,
        jump: None,
        transport: None, // flags cleared → no transport tail written
    });
    state.move_flags = 0;
    state.last_facing = facing;
    state.sent_facing = facing;
}

/// The rider's deck-local tail. `local_pos` is already in WoW axes; a pure
/// coordinate rotation belongs to the controller at the canonical-pose boundary.
#[cfg(test)]
pub fn transport_pose(guid: u64, local_pos: [f32; 3], yaw: f32, boat_yaw: f32) -> TransportPose {
    TransportPose {
        guid,
        pos: benilla_protocol::wire::Vector3d {
            x: local_pos[0],
            y: local_pos[1],
            z: local_pos[2],
        },
        orientation: (yaw - boat_yaw).rem_euclid(std::f32::consts::TAU),
    }
}

/// Acks forced speed changes on a frame the controller does not drive (a server spline, a fear, a
/// mover hand-off), as the reference's per-mover drain acks whoever drives (`0x616142`,
/// `0x61812d`). Unacked, vmangos enforces the change after 4 s, counts the miss for anticheat and
/// holds the graveyard repop (`Player.cpp:1332`). The payload is our last reported flags minus the
/// airborne pair, as no arc runs on these frames.
pub fn ack_speeds_undriven(
    sender: &Sender<ClientCommand>,
    state: &WireState,
    pose: WirePose,
    acks: &[SpeedAck],
) {
    let transport = pose.transport;
    let mut flags =
        state.move_flags & OUTBOUND_FLAG_MASK & !(move_flags::FALLING | move_flags::FALLING_FAR);
    if transport.is_none() {
        flags &= !move_flags::ON_TRANSPORT; // flag and tail travel together
    }
    for ack in acks {
        let _ = sender.send(ClientCommand::ForceSpeedAck {
            kind: ack.kind,
            guid: ack.guid,
            counter: ack.counter,
            speed: ack.speed,
            flags,
            pos: pose.pos,
            orientation: pose.yaw.rem_euclid(std::f32::consts::TAU),
            pitch: 0.0,
            fall_time: 0,
            jump: None,
            transport: transport.filter(|_| flags & move_flags::ON_TRANSPORT != 0),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::{unbounded, Receiver};
    use std::f32::consts::TAU;

    fn frame<'a>(pose: WirePose, flags: u32, now: f32) -> StreamInput<'a> {
        StreamInput {
            pose,
            flags,
            pitch: pose.mover_pitch,
            arc: ArcEdges::default(),
            now,
            speed_acks: &[],
            knock: None,
            skip: SkipClock::default(),
        }
    }
    fn moves(rx: &Receiver<ClientCommand>) -> Vec<MoveKind> {
        rx.try_iter()
            .map(|c| match c {
                ClientCommand::Move { kind, .. } => kind,
                c => panic!("expected a movement send, got {c:?}"),
            })
            .collect()
    }

    /// The same take-off frame crosses four independent source drains. The
    /// knock's server-provided zero-speed direction must survive bit for bit.
    #[test]
    fn release_speed_knock_and_axis_drains_preserve_their_source_order() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            skipped_ms: 500.75,
            ..Default::default()
        };
        let pose = WirePose {
            pos: [17., -8., 43.],
            yaw: -TAU - 0.25,
            jump_zspeed: 12.,
            ..Default::default()
        };
        let launch = JumpInfo {
            zspeed: -12.,
            sin_angle: -0.8,
            cos_angle: 0.6,
            xy_speed: 0.,
        };
        let flags = move_flags::FORWARD
            | move_flags::TURN_LEFT
            | move_flags::FALLING
            | move_flags::WALK_MODE
            | 0x8000;
        let ack = [SpeedAck {
            kind: SpeedKind::Run,
            guid: 42,
            counter: 7,
            speed: 9.875,
        }];
        let mut input = frame(pose, flags, 1.);
        input.speed_acks = &ack;
        input.knock = Some(KnockAck {
            guid: 42,
            counter: 8,
            launch,
        });
        input.arc = ArcEdges {
            jumped: true,
            wire_launch: true,
            ..Default::default()
        };
        input.skip.mover = Some(42);
        assert!(stream(&tx, &mut state, input));
        let out: Vec<_> = rx.try_iter().collect();
        assert_eq!(out.len(), 5);
        assert!(matches!(
            out[0],
            ClientCommand::MoveTimeSkipped {
                guid: 42,
                lag_ms: 500
            }
        ));
        let wire_flags = flags & !0x8000;
        match out[1] {
            ClientCommand::ForceSpeedAck {
                guid,
                counter,
                speed,
                flags,
                pos,
                orientation,
                jump: Some(j),
                ..
            } => {
                assert_eq!(
                    (guid, counter, speed, flags, pos),
                    (42, 7, 9.875, wire_flags, pose.pos)
                );
                assert_eq!(orientation, pose.yaw.rem_euclid(TAU));
                assert_eq!((j.zspeed, j.xy_speed), (-12., 0.));
                assert_eq!(
                    (j.cos_angle, j.sin_angle),
                    (orientation.cos(), orientation.sin())
                );
            }
            ref c => panic!("speed drain must precede the launch ack: {c:?}"),
        }
        match out[2] {
            ClientCommand::KnockBackAck {
                launch: j,
                counter,
                flags,
                pos,
                ..
            } => {
                assert_eq!((counter, flags, pos), (8, wire_flags, pose.pos));
                assert_eq!(j, launch);
            }
            ref c => panic!("launch ack must precede command sends: {c:?}"),
        }
        assert!(matches!(
            out[3],
            ClientCommand::Move {
                kind: MoveKind::SetWalkMode,
                ..
            }
        ));
        assert!(matches!(
            out[4],
            ClientCommand::Move {
                kind: MoveKind::StartTurnLeft,
                ..
            }
        ));
        assert_eq!(state.move_flags, wire_flags);
        assert_eq!(state.last_pos, pose.pos);
        assert_eq!(state.last_heartbeat, 1.);
        assert_eq!(state.skipped_ms, 0., "hold residue is dropped on release");
    }

    #[test]
    fn input_press_streams_preintegration_axes_then_pitch_without_frame_duplicates() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            move_flags: move_flags::SWIMMING,
            wire_pitch: 0.25,
            pitch_send: Some(MoveKind::StartPitchUp),
            ..Default::default()
        };
        let pose = WirePose {
            pos: [3., 4., 5.],
            mover_pitch: 0.4,
            ..Default::default()
        };
        let bits = move_flags::FORWARD | move_flags::STRAFE_LEFT | move_flags::TURN_RIGHT;
        assert!(stream_commands(
            &tx,
            &mut state,
            CommandsInput {
                pose,
                bits,
                pitch_bits: move_flags::PITCH_UP,
                fall_time: 0,
                now: 2.,
            }
        ));
        let out: Vec<_> = rx.try_iter().collect();
        let kinds: Vec<_> = out
            .iter()
            .map(|c| match c {
                ClientCommand::Move {
                    kind,
                    pos,
                    pitch,
                    flags,
                    ..
                } => {
                    assert_eq!(*pos, pose.pos, "the press precedes integration");
                    assert_eq!(*pitch, 0.25, "the press carries last frame's wire pitch");
                    assert_eq!(*flags, move_flags::SWIMMING | move_flags::PITCH_UP | bits);
                    *kind
                }
                c => panic!("expected a move, got {c:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                MoveKind::StartForward,
                MoveKind::StartStrafeLeft,
                MoveKind::StartTurnRight,
                MoveKind::StartPitchUp
            ]
        );
        assert_eq!(state.sent_pitch, 0.4, "the sent-copy stores the live pitch");
        let flags = state.move_flags;
        assert!(!stream(&tx, &mut state, frame(pose, flags, 2.1)));
        assert!(
            rx.is_empty(),
            "the frame sees axes already drained by the press"
        );
    }

    #[test]
    fn airborne_release_is_silent_and_landing_keeps_the_original_fall_time() {
        let (tx, rx) = unbounded();
        let mut state = WireState::default();
        let pose = WirePose {
            horiz_vel: [3., 4., 0.],
            jump_zspeed: 7.955547,
            ..Default::default()
        };
        let mut takeoff = frame(pose, move_flags::FORWARD | move_flags::FALLING, 0.);
        takeoff.arc.jumped = true;
        assert!(stream(&tx, &mut state, takeoff));
        let ClientCommand::Move {
            kind,
            jump: Some(j),
            ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(kind, MoveKind::Jump);
        assert_eq!(
            (j.cos_angle, j.sin_angle, j.xy_speed, j.zspeed),
            (0.6, 0.8, 5., -7.955547)
        );
        assert!(rx.is_empty(), "take-off has no redundant direction start");
        stream(
            &tx,
            &mut state,
            frame(pose, move_flags::FALLING | move_flags::FALLING_FAR, 0.2),
        );
        assert!(
            rx.is_empty(),
            "mid-air release does not stop observers' arc"
        );
        let mut landing = frame(pose, 0, 1.4);
        landing.arc = ArcEdges {
            landed: true,
            fall_time: 1400,
            ..Default::default()
        };
        assert!(!stream(&tx, &mut state, landing));
        let ClientCommand::Move {
            kind,
            flags,
            fall_time,
            jump,
            ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!((kind, flags, fall_time), (MoveKind::FallLand, 0, 1400));
        assert!(jump.is_none());
        assert!(rx.is_empty(), "landing carries no trailing stop");
    }

    #[test]
    fn the_air_nudge_is_the_one_airborne_translation_press_that_sends() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            move_flags: move_flags::FALLING,
            ..Default::default()
        };
        let pose = WirePose::default();
        let flags = move_flags::FALLING | move_flags::FORWARD | move_flags::STRAFE_RIGHT;
        let mut nudge = frame(pose, flags, 0.1);
        nudge.arc.air_nudged = true;
        stream(&tx, &mut state, nudge);
        assert_eq!(
            moves(&rx),
            [MoveKind::StartForward, MoveKind::StartStrafeRight]
        );
        stream(
            &tx,
            &mut state,
            frame(pose, move_flags::FALLING | move_flags::WALK_MODE, 0.2),
        );
        assert_eq!(
            moves(&rx),
            [MoveKind::SetWalkMode],
            "walk toggle bypasses airborne silence"
        );
    }

    #[test]
    fn facing_and_pitch_use_the_last_sent_copies_and_share_the_point_one_throttle() {
        let (tx, rx) = unbounded();
        let mut state = WireState::default();
        for yaw in [0.04, 0.08] {
            stream(
                &tx,
                &mut state,
                frame(
                    WirePose {
                        yaw,
                        ..Default::default()
                    },
                    0,
                    0.1,
                ),
            );
            assert!(rx.is_empty());
        }
        let mut pose = WirePose {
            yaw: 0.12,
            ..Default::default()
        };
        stream(&tx, &mut state, frame(pose, 0, 0.1));
        assert_eq!(moves(&rx), [MoveKind::SetFacing]);
        state.move_flags = move_flags::SWIMMING;
        state.set_pitch_due = true;
        pose.mover_pitch = 0.11;
        stream(&tx, &mut state, frame(pose, move_flags::SWIMMING, 0.2));
        assert_eq!(moves(&rx), [MoveKind::SetPitch]);
        state.set_pitch_due = true;
        pose.yaw = 0.23;
        pose.mover_pitch = 0.22;
        stream(&tx, &mut state, frame(pose, move_flags::SWIMMING, 0.3));
        assert_eq!(
            moves(&rx),
            [MoveKind::SetFacing],
            "facing's send updates both copies before the pitch drain"
        );
        assert!(!state.set_pitch_due);
        state.move_flags = move_flags::TURN_LEFT;
        pose.yaw = 0.9;
        stream(&tx, &mut state, frame(pose, move_flags::TURN_LEFT, 0.4));
        assert!(rx.is_empty(), "keyboard turns carry their own rotation");
    }

    #[test]
    fn an_unordered_facing_difference_passes_the_source_throttle() {
        let (tx, rx) = unbounded();
        let mut state = WireState::default();
        let pose = WirePose {
            yaw: f32::NAN,
            ..Default::default()
        };
        stream(&tx, &mut state, frame(pose, 0, 0.));
        let ClientCommand::Move {
            kind, orientation, ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(kind, MoveKind::SetFacing);
        assert!(
            orientation.is_nan(),
            "the source unordered compare sends, without inventing a facing"
        );
        assert!(rx.is_empty());
    }

    #[test]
    fn leaving_water_sends_no_synthetic_pitch_stop() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            move_flags: move_flags::SWIMMING | move_flags::PITCH_UP,
            ..Default::default()
        };
        let pose = WirePose::default();
        assert!(stream(&tx, &mut state, frame(pose, 0, 0.)));
        assert_eq!(moves(&rx), [MoveKind::StopSwim]);
        assert!(state.pitch_send.is_none());
    }

    #[test]
    fn gated_residue_reports_each_frame_and_only_gated_time_pushes_the_deadline() {
        let (tx, rx) = unbounded();
        let mut state = WireState::default();
        for _ in 0..3 {
            stream_skipped_time(
                &tx,
                &mut state,
                SkipClock {
                    dt: 0.0166,
                    gated: true,
                    mover: Some(42),
                    ..Default::default()
                },
            );
        }
        let ms: Vec<_> = rx
            .try_iter()
            .map(|c| match c {
                ClientCommand::MoveTimeSkipped { guid: 42, lag_ms } => lag_ms,
                c => panic!("expected skipped time, got {c:?}"),
            })
            .collect();
        assert_eq!(ms, [16, 17, 16]);
        assert!((state.last_heartbeat - 0.049).abs() < 1e-6);
        stream_skipped_time(
            &tx,
            &mut state,
            SkipClock {
                dt: 2.,
                held: true,
                mover: Some(42),
                ..Default::default()
            },
        );
        assert!(rx.is_empty());
        stream_skipped_time(
            &tx,
            &mut state,
            SkipClock {
                dt: 0.5,
                gated: true,
                mover: Some(42),
                ..Default::default()
            },
        );
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientCommand::MoveTimeSkipped { lag_ms: 2500, .. }
        ));
        assert!((state.last_heartbeat - 0.549).abs() < 1e-6);
        let deadline = state.last_heartbeat;
        stream_skipped_time(
            &tx,
            &mut state,
            SkipClock {
                dt: 0.5,
                gated: true,
                ..Default::default()
            },
        );
        assert!(rx.is_empty(), "no active mover means no skip packet");
        assert_eq!(
            state.last_heartbeat, deadline,
            "no send means no deadline push"
        );
    }

    #[test]
    fn heartbeat_deadline_transport_edges_and_exact_rest_reconcile_remain_distinct() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            move_flags: move_flags::FORWARD,
            ..Default::default()
        };
        let mut pose = WirePose::default();
        stream(&tx, &mut state, frame(pose, move_flags::FORWARD, 0.499));
        assert!(rx.is_empty());
        stream(&tx, &mut state, frame(pose, move_flags::FORWARD, 0.5));
        assert_eq!(moves(&rx), [MoveKind::Heartbeat]);
        pose.pos[2] = 1. / 4096.;
        stream(&tx, &mut state, frame(pose, move_flags::FORWARD, 0.6));
        assert!(rx.is_empty(), "position reconcile never fires in motion");
        state.move_flags = 0;
        stream(&tx, &mut state, frame(pose, 0, 0.7));
        assert_eq!(
            moves(&rx),
            [MoveKind::Heartbeat],
            "exact resting drift reports that frame"
        );
        stream(&tx, &mut state, frame(pose, 0, 1.5));
        assert!(
            rx.is_empty(),
            "stationary flagless frames owe no periodic heartbeat"
        );
        pose.transport = Some(transport_pose(0x1f, [1., 2., 3.], -0.5, 0.25));
        stream(&tx, &mut state, frame(pose, move_flags::ON_TRANSPORT, 1.6));
        let ClientCommand::Move {
            kind,
            transport: Some(t),
            flags,
            ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (kind, t.guid, flags),
            (MoveKind::Heartbeat, 0x1f, move_flags::ON_TRANSPORT)
        );
        assert_eq!((t.pos.x, t.pos.y, t.pos.z), (1., 2., 3.));
        assert_eq!(t.orientation, (-0.75f32).rem_euclid(TAU));
        pose.transport = None;
        stream(&tx, &mut state, frame(pose, 0, 1.7));
        assert_eq!(
            moves(&rx),
            [MoveKind::Heartbeat],
            "deboarding reports its flag flip even at rest"
        );
    }

    #[test]
    fn speed_ack_is_a_position_report_but_does_not_rearm_the_move_deadline() {
        let (tx, rx) = unbounded();
        let mut state = WireState::default();
        let pose = WirePose {
            pos: [2., 4., 8.],
            ..Default::default()
        };
        let acks = [SpeedAck {
            kind: SpeedKind::Run,
            guid: 42,
            counter: 9,
            speed: 7.,
        }];
        let mut input = frame(pose, 0, 2.);
        input.speed_acks = &acks;
        assert!(!stream(&tx, &mut state, input));
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientCommand::ForceSpeedAck { counter: 9, .. }
        ));
        assert!(
            rx.is_empty(),
            "ack position copy suppresses redundant resting reconcile"
        );
        assert_eq!(state.last_pos, pose.pos);
        assert_eq!(
            state.last_heartbeat, 0.,
            "only source movement sends rearm it"
        );
        state.move_flags = move_flags::FORWARD
            | move_flags::FALLING
            | move_flags::FALLING_FAR
            | move_flags::ON_TRANSPORT;
        ack_speeds_undriven(&tx, &state, pose, &acks);
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClientCommand::ForceSpeedAck {
                flags: move_flags::FORWARD,
                jump: None,
                transport: None,
                fall_time: 0,
                ..
            }
        ));
    }

    #[test]
    fn root_application_parks_before_ack_then_requests_its_input_tick() {
        let (tx, rx) = unbounded();
        let mut state = WireState {
            move_flags: move_flags::FORWARD | move_flags::FALLING,
            ..Default::default()
        };
        let pose = WirePose {
            pos: [6., 7., 8.],
            yaw: -3.,
            ..Default::default()
        };
        park_mover(&tx, &mut state, pose);
        let result = ack_mode(
            &tx,
            ModeAck {
                guid: 42,
                counter: 3,
                mode: MoveMode::Root,
                apply: true,
            },
            move_flags::ROOT,
            pose,
        );
        assert_eq!(
            result,
            ModeResult {
                input_ticked: true,
                precast_ended: false
            }
        );
        let out: Vec<_> = rx.try_iter().collect();
        assert_eq!(out.len(), 2);
        assert!(matches!(
            out[0],
            ClientCommand::Move {
                kind: MoveKind::Stop,
                flags: 0,
                jump: None,
                transport: None,
                fall_time: 0,
                ..
            }
        ));
        match out[1] {
            ClientCommand::MoveModeAck {
                flags,
                orientation,
                apply,
                ..
            } => {
                assert_eq!(flags, move_flags::ROOT, "the caller already applied Root");
                assert_eq!(orientation, pose.yaw.rem_euclid(TAU));
                assert!(apply);
            }
            ref c => panic!("expected root ack after stop, got {c:?}"),
        }
        assert_eq!(state.move_flags, 0);
        park_mover(&tx, &mut state, pose);
        assert!(rx.is_empty(), "a second park sends no duplicate stop");
        for mode in [MoveMode::WaterWalk, MoveMode::Hover, MoveMode::FeatherFall] {
            let result = ack_mode(
                &tx,
                ModeAck {
                    guid: 42,
                    counter: 4,
                    mode,
                    apply: true,
                },
                mode.flag(),
                pose,
            );
            assert_eq!(
                result.precast_ended,
                matches!(mode, MoveMode::WaterWalk | MoveMode::Hover)
            );
            assert!(!result.input_ticked);
        }
    }
}
