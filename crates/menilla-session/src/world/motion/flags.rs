//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub mod move_flags {
    pub const FORWARD: u32 = 0x1;
    pub const BACKWARD: u32 = 0x2;
    pub const STRAFE_LEFT: u32 = 0x4;
    pub const STRAFE_RIGHT: u32 = 0x8;
    /// The keyboard turn keys (with `TURN_RIGHT`), which rotate the facing (`0x7c4f30`).
    pub const TURN_LEFT: u32 = 0x10;
    pub const TURN_RIGHT: u32 = 0x20;
    /// The pitch keys while swimming (`0x7c6df0`), which pitch the mover (`0x7c5c90`).
    pub const PITCH_UP: u32 = 0x40;
    pub const PITCH_DOWN: u32 = 0x80;
    /// Walk mode: it scales only the rate numerator, never the id choice.
    pub const WALK_MODE: u32 = 0x100;
    /// `MOVEFLAG_LEVITATING`: the swim decision `0x6030c0` bails on it first (`0x6030d2`), so
    /// liquid can neither latch nor clear [`SWIMMING`]; GM flight sets both (`Player.cpp:4595`).
    pub const LEVITATING: u32 = 0x400;
    /// A fixed-height creature cannot start an idle fall (0x7c61d6).
    pub const FIXED_Z: u32 = 0x800;
    /// JUMPING/FALLING: set for the whole airborne arc.
    pub const FALLING: u32 = 0x2000;
    /// `MOVEFLAG_FALLINGFAR` (`0x633220`/`0x633240`): a jump latches it 1/9 yd below its launch
    /// height, a step-off fall after 500 ms airborne; only StopFalling (`0x7c6290`) clears it.
    pub const FALLING_FAR: u32 = 0x4000;
    /// `MOVEFLAG_ROOT`: vmangos kicks a root-apply ack without it unless the ack still falls
    /// (`MovementHandler.cpp:715-722`); a moving bit beside it freezes the 1.12 client.
    pub const ROOT: u32 = 0x1000;
    pub const SWIMMING: u32 = 0x20_0000;
    /// `MOVEFLAG_ONTRANSPORT` (`MovementInfo.h:56`, not TBC's 0x200): every packet carrying it
    /// also carries the transport-local pose.
    pub const ON_TRANSPORT: u32 = 0x0200_0000;
    /// `MOVEFLAG_WATERWALKING`: liquid is walkable ground; read by the liquid-mask selector
    /// `0x6315f0` (`0x63160d`, only when not swimming) and the opcode 0x22 apply `0x61a430`.
    pub const WATER_WALKING: u32 = 0x1000_0000;
    /// `MOVEFLAG_SAFE_FALL`, feather fall: its one effect is the terminal fall speed (`0x7c5d23`),
    /// 7.0 yd/s (`[0x87d898]`) instead of 60.148 (`[0x87d894]`).
    pub const SAFE_FALL: u32 = 0x2000_0000;
    /// `MOVEFLAG_HOVER`: the body rests 1.0 yd above the ground (Levitate): the walk resolver
    /// `0x6367b0` adds the `[0x7ff9d8]` offset and the step-down reach widens by it (`0x633e35`).
    pub const HOVER: u32 = 0x4000_0000;

    /// The bits a server-authored move packet owns, the reference's merge mask (`0x618c30` @
    /// `0x618deb`). [`ON_TRANSPORT`] is outside it: a server pose relocates a rider but never
    /// boards or deboards them.
    pub const SERVER_AUTHORED: u32 = 0x75a0_7dff;

    /// Merge a server-authored packet's flags under [`SERVER_AUTHORED`] (`0x618de7`), for our mover
    /// and every watched one: all thirty relay opcodes take this mask (`0x618f20`).
    pub const fn merge_server_authored(local: u32, wire: u32) -> u32 {
        (local & !SERVER_AUTHORED) | (wire & SERVER_AUTHORED)
    }

    /// Any horizontal direction bit: the client's `[9e8] & 0xf` gate.
    pub const ANY_MOVE: u32 = FORWARD | BACKWARD | STRAFE_LEFT | STRAFE_RIGHT;

    /// The low byte: forward, back, strafe, turn and pitch, the loot response's test (`0x5ebc40`).
    pub const STEERING: u32 = 0xff;

    /// The bits that get a mover integrated at all, the client's `0x20ff` (`0x616e20`, `0x6166f5`):
    /// without one a mover keeps its last packet's pose, and a flag-less unit is not even in the
    /// mover list (`0x618940`). Swim and the mode bits are not among them.
    pub const INTEGRATED: u32 = STEERING | FALLING;

    /// The committed-lower-body test routing a one-shot to the masked overlay (`0x5fe6dc`); the
    /// client's separate mouse-turn test (`d58 & 0x1800`) reads a field benilla does not model.
    pub const ROUTE_COMMITTED_MOVE: u32 =
        FORWARD | BACKWARD | STRAFE_LEFT | STRAFE_RIGHT | TURN_LEFT | TURN_RIGHT | SWIMMING;

    /// The stationary pins' moving test, `[+0x9e8] & 0x20000f` (`0x5fde80`), for the cast hold and
    /// the state-kit pin: no turn bits, so a unit turning in place keeps the pin, where
    /// [`ROUTE_COMMITTED_MOVE`]'s turn bits would flap it.
    pub const CAST_PIN_MOVE: u32 = ANY_MOVE | SWIMMING;
}
