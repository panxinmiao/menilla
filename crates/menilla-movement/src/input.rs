//! Source move_axes/forward_axis over settled host buttons, without binding policy.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
#[derive(Clone, Copy, Debug, Default)]
pub struct MoveButtons {
    pub forward: bool,
    pub backward: bool,
    pub strafe_left: bool,
    pub strafe_right: bool,
    pub turn_left: bool,
    pub turn_right: bool,
    pub mouse_look: bool,
    pub both_buttons: bool,
    pub autorun: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MoveAxes {
    pub forward: f32,
    pub strafe: f32,
    pub turn: f32,
    pub mouse_look: bool,
}

/// Pinned player/state.rs: the sign of the sum selects START/STOP.
pub fn forward_axis(forward: bool, backward: bool, both_buttons: bool, autorun: bool) -> i32 {
    i32::from(forward) + i32::from(both_buttons) + i32::from(autorun) - i32::from(backward)
}

/// Host command gates and autorun cancellation happen before these settled bits.
pub fn move_axes(buttons: MoveButtons) -> MoveAxes {
    let mouse_look = buttons.mouse_look || buttons.both_buttons;
    let side = i32::from(buttons.strafe_right) - i32::from(buttons.strafe_left)
        + if mouse_look {
            i32::from(buttons.turn_right) - i32::from(buttons.turn_left)
        } else {
            0
        };
    MoveAxes {
        forward: forward_axis(
            buttons.forward,
            buttons.backward,
            buttons.both_buttons,
            buttons.autorun,
        )
        .clamp(-1, 1) as f32,
        strafe: side.clamp(-1, 1) as f32,
        turn: if mouse_look {
            0.
        } else {
            (i32::from(buttons.turn_left) - i32::from(buttons.turn_right)) as f32
        },
        mouse_look,
    }
}
