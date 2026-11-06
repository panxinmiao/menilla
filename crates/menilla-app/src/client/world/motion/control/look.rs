//! Pinned631 player/camera.rs LookSteps, over the controller's one primary store.
//! This owns camera-mode metadata only; no body/descriptor pose is copied.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_ui::script::LookCall;

#[derive(Clone, Copy, Debug, Default)]
pub struct LookEdges {
    pub entered: bool,
    pub left: bool,
    pub disarm_click: bool,
}
#[derive(Clone, Copy)]
enum Button {
    Right,
    Left,
}
#[derive(Default)]
pub(super) struct LookSession {
    active: Option<Button>,
    toggled: bool,
    release_changed: Option<bool>,
    sticky: bool,
    epoch: u64,
}
impl LookSession {
    fn enter(&mut self, button: Button) -> LookEdges {
        if self.active.is_some() {
            return LookEdges::default();
        }
        self.active = Some(button);
        self.epoch += 1;
        LookEdges {
            entered: true,
            ..Default::default()
        }
    }
    fn leave(&mut self, sticky: bool) -> LookEdges {
        // Source writes sticky and stops view flights even with no live mode.
        self.sticky = sticky;
        self.epoch += 1;
        let left = self.active.take().is_some();
        if left {
            self.toggled = false;
        }
        LookEdges {
            left,
            ..Default::default()
        }
    }
    pub(super) fn bound(&mut self, input: BindingInput, before: (bool, bool)) -> LookEdges {
        let primary = match input {
            BindingInput::Start(HeldInput::TurnOrAction)
            | BindingInput::Stop(HeldInput::TurnOrAction) => Some((Button::Right, before.0)),
            BindingInput::Start(HeldInput::CameraOrSelectOrMove)
            | BindingInput::Stop(HeldInput::CameraOrSelectOrMove) => Some((Button::Left, before.1)),
            _ => None,
        };
        let Some((button, this)) = primary else {
            return LookEdges::default();
        };
        if matches!(input, BindingInput::Stop(_)) {
            self.release_changed = Some(this);
        } else if !before.0 && !before.1 {
            if self.toggled && self.active.is_some() {
                self.toggled = false;
                self.active = Some(button);
            } else {
                return self.enter(button);
            }
        }
        LookEdges::default()
    }
}
impl SelfController {
    pub fn is_looking(&self) -> bool {
        self.look.active.is_some()
    }
    /// Source player/input.rs::word_held, including emitter latches left alive
    /// after a held key is released. FEAR alone is no motion-handler command.
    pub fn camera_word_held(&self) -> bool {
        let latched = f::FORWARD
            | f::BACKWARD
            | f::STRAFE_LEFT
            | f::STRAFE_RIGHT
            | f::TURN_LEFT
            | f::TURN_RIGHT
            | f::PITCH_UP
            | f::PITCH_DOWN;
        self.command_word() & !0x2000_0000 != 0
            || self.swim.pitch_latch
            || self.wire.move_flags & latched != 0
    }
    /// Renderer consumes an epoch once, applying the source flight-cancel and
    /// sticky write. Binding bits remain the controller's one command store.
    pub fn look_camera_state(&self) -> (u64, bool) {
        (self.look.epoch, self.look.sticky)
    }
    pub fn look_call(
        &mut self,
        call: LookCall,
        objects: &ObjectWorld,
        sender: &Sender<ClientCommand>,
    ) -> ControlOutput {
        let mut out = ControlOutput {
            handled: true,
            ..Default::default()
        };
        match call {
            LookCall::Mouselook(on) => {
                let was = self.inputs.held(HeldInput::TurnOrAction);
                out = self.input(
                    if on {
                        BindingInput::Start(HeldInput::TurnOrAction)
                    } else {
                        BindingInput::Stop(HeldInput::TurnOrAction)
                    },
                    objects,
                    sender,
                );
                self.look.release_changed = None;
                let (right, left) = self.inputs.mouse();
                if was != on && !on && !right && !left {
                    out.look = self.look.leave(false);
                }
            }
            LookCall::ToggleMouseMove => {
                if self.is_looking() {
                    out.look = self.look.leave(false);
                    out.look.disarm_click = true;
                } else {
                    out.look = self.look.enter(Button::Left);
                    self.look.toggled = true;
                }
            }
            LookCall::MouseRelease { sticky } => {
                let changed = self.look.release_changed.take().unwrap_or(true);
                let (right, left) = self.inputs.mouse();
                if changed && !right && !left {
                    out.look = self.look.leave(sticky);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (SelfController, ObjectWorld, Sender<ClientCommand>) {
        let (sender, _) = crossbeam_channel::unbounded();
        (SelfController::default(), ObjectWorld::default(), sender)
    }

    #[test]
    fn scripted_mouselook_and_bound_primary_share_bits_and_last_release_sticky() {
        let (mut controller, objects, sender) = fixture();
        let first = controller.input(
            BindingInput::Start(HeldInput::CameraOrSelectOrMove),
            &objects,
            &sender,
        );
        assert!(first.look.entered && controller.is_looking());
        let both = controller.look_call(LookCall::Mouselook(true), &objects, &sender);
        assert!(
            !both.look.entered,
            "the other primary keeps the existing session"
        );
        assert_eq!(controller.primary_buttons(), (true, true));
        assert!(controller.take_both_button_handoff());
        let stopped = controller.look_call(LookCall::Mouselook(false), &objects, &sender);
        assert!(!stopped.look.left && controller.is_looking());
        assert_eq!(controller.primary_buttons(), (false, true));
        controller.input(
            BindingInput::Stop(HeldInput::CameraOrSelectOrMove),
            &objects,
            &sender,
        );
        assert!(
            controller.is_looking(),
            "Stop precedes its separate Look release call"
        );
        let release =
            controller.look_call(LookCall::MouseRelease { sticky: true }, &objects, &sender);
        assert!(release.look.left && !controller.is_looking());
        assert!(controller.look_camera_state().1);
    }

    #[test]
    fn a_stop_that_cleared_no_bit_cannot_end_toggled_freelook() {
        let (mut controller, objects, sender) = fixture();
        assert!(
            controller
                .look_call(LookCall::ToggleMouseMove, &objects, &sender)
                .look
                .entered
        );
        assert_eq!(
            controller.command_word(),
            0,
            "Toggle does not fabricate a button bit"
        );
        controller.input(
            BindingInput::Stop(HeldInput::CameraOrSelectOrMove),
            &objects,
            &sender,
        );
        assert!(
            !controller
                .look_call(LookCall::MouseRelease { sticky: false }, &objects, &sender)
                .look
                .left
        );
        assert!(controller.is_looking());
        let pressed = controller.input(
            BindingInput::Start(HeldInput::TurnOrAction),
            &objects,
            &sender,
        );
        assert!(
            !pressed.look.entered,
            "a first real primary takes over the toggled mode"
        );
        controller.input(
            BindingInput::Stop(HeldInput::TurnOrAction),
            &objects,
            &sender,
        );
        assert!(
            controller
                .look_call(LookCall::MouseRelease { sticky: false }, &objects, &sender)
                .look
                .left
        );
        assert!(!controller.is_looking());
    }

    #[test]
    fn toggle_leave_disarms_the_click_but_preserves_held_commands_and_camera_epoch() {
        let (mut controller, objects, sender) = fixture();
        controller.look_call(LookCall::Mouselook(true), &objects, &sender);
        let before = controller.look_camera_state().0;
        let left = controller.look_call(LookCall::ToggleMouseMove, &objects, &sender);
        assert!(left.look.left && left.look.disarm_click);
        assert!(!controller.is_looking());
        assert_eq!(controller.primary_buttons(), (true, false));
        assert!(controller.look_camera_state().0 > before);
        let duplicate = controller.look_call(LookCall::Mouselook(true), &objects, &sender);
        assert!(
            !duplicate.look.entered && !controller.is_looking(),
            "a bit held across a leave is not a new rise"
        );
        controller.inputs.held.clear();
        controller.control_lost = true;
        assert_eq!(controller.command_word(), 0x2000_0000);
        assert!(
            !controller.camera_word_held(),
            "FEAR alone does not move the view"
        );
        controller.swim.pitch_latch = true;
        assert!(
            controller.camera_word_held(),
            "a pending pitch emitter still owns a command"
        );
        controller.swim.pitch_latch = false;
        controller.wire.move_flags = f::TURN_LEFT;
        assert!(
            controller.camera_word_held(),
            "an emitter's streamed latch survives key-up"
        );
        controller.wire.move_flags = 0;
        assert!(!controller.camera_word_held());
    }
}
