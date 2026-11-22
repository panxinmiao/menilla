//! Pinned631 loading_screen::hold: retain the shown frame/pointer and defer raw input.
use super::{Client, cover};
use myth::{prelude::Engine, renderer::graph::core::HookStage};
use std::collections::VecDeque;
use winit::event::WindowEvent;

impl Client {
    pub(super) fn present_held(&self) -> bool {
        !self.cover.active && self.session.controller().borrow().world_reload()
    }
    pub(super) fn render_near_reload(
        &mut self,
        engine: &mut Engine,
        widescreen: bool,
        display_gamma: f32,
    ) {
        let Some(world) = self
            .world
            .as_ref()
            .filter(|_| self.cover.near_reload_due(self.session.ui_frame().elapsed))
        else {
            return;
        };
        let [ready, total, ..] = world.client_load_facts().counters;
        self.cover.show_near_reload(
            &self.session.chain(),
            &self.maps,
            &self.screens,
            world.client_map_id(),
            [ready, total],
        );
        self.cover.prepare(engine.size(), widescreen);
        self.cover.render.set_display_gamma(display_gamma);
        let Some(composer) = cover::compose_backdrop(engine, self.empty_scene, &mut self.cover_view)
        else {
            return;
        };
        let render = &mut self.cover.render;
        composer
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| render.wire(graph, bb, None))
            .render();
        if engine
            .renderer
            .latest_rdg_diagnostics()
            .is_some_and(|frame| frame.queue_submitted())
        {
            self.frames += 1;
        }
    }

    /// Only a presentation/lifecycle hold retains raw input. An in-flight
    /// world-query publication must not delay ordinary movement or mouselook.
    pub(super) fn presentation_input_held(&self) -> bool {
        self.present_held()
    }
    pub(super) fn query_input_held(&self) -> bool {
        !self.cover.active
            && self
                .world
                .as_ref()
                .is_some_and(|world| !world.client_pick_ready())
            || self.presentation_input_held()
    }
}
#[derive(Default)]
pub(super) struct DeferredInput(VecDeque<WindowEvent>);
impl DeferredInput {
    pub(super) fn pending(&self) -> bool {
        !self.0.is_empty()
    }
    pub(super) fn push_if_held(&mut self, presentation_held: bool, event: &WindowEvent) -> bool {
        (presentation_held || self.pending()) && self.push(event)
    }
    pub(super) fn push(&mut self, event: &WindowEvent) -> bool {
        if !matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::ModifiersChanged(_)
                | WindowEvent::Ime(_)
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::CursorEntered { .. }
                | WindowEvent::Focused(_)
        ) {
            return false;
        }
        self.0.push_back(event.clone());
        true
    }
    pub(super) fn drain(&mut self) -> VecDeque<WindowEvent> {
        let mut held = std::mem::take(&mut self.0);
        // Source at_the_live_cursor: queued records read the current pointer,
        // after a single latest motion ahead of the preserved key/button FIFO.
        let cursor = held
            .iter()
            .rev()
            .find(|event| matches!(event, WindowEvent::CursorMoved { .. }))
            .cloned();
        // As in source DeferredKeys, the loss closes this release frame;
        // keys/text after it enter the next, ahead of later live input.
        if let Some(cut) = held
            .iter()
            .position(|event| matches!(event, WindowEvent::Focused(false)))
        {
            self.0 = held.split_off(cut + 1);
        }
        held.retain(|event| !matches!(event, WindowEvent::CursorMoved { .. }));
        if let Some(cursor) = cursor {
            held.push_front(cursor);
        }
        held
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_gap_passes_records_but_lifecycle_backlog_keeps_press_release_order() {
        use winit::event::{DeviceId, ElementState, MouseButton};
        let button = |state| WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button: MouseButton::Right,
        };
        let mut held = DeferredInput::default();
        // Query readiness is deliberately absent from this queue's decision.
        assert!(!held.push_if_held(false, &button(ElementState::Released)));
        assert!(!held.push_if_held(false, &WindowEvent::Focused(false)));
        assert!(!held.pending());
        assert!(held.push_if_held(true, &button(ElementState::Pressed)));
        // Even after the lifecycle gate opens, later records stay behind its
        // retained press until replay, instead of reaching another scene early.
        assert!(held.push_if_held(false, &button(ElementState::Released)));
        let events = held.drain();
        assert_eq!(events.len(), 2);
        assert!(matches!(
            events[0],
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
        ));
        assert!(matches!(
            events[1],
            WindowEvent::MouseInput {
                state: ElementState::Released,
                ..
            }
        ));
        assert!(!held.pending());
    }
    #[test]
    fn held_input_keeps_focus_and_text_in_fifo_without_deferring_window_close() {
        use winit::keyboard::ModifiersState;

        let mut held = DeferredInput::default();
        assert!(held.push(&WindowEvent::ModifiersChanged(ModifiersState::SHIFT.into())));
        assert!(held.push(&WindowEvent::Focused(false)));
        assert!(held.push(&WindowEvent::ModifiersChanged(
            ModifiersState::CONTROL.into()
        )));
        assert!(held.push(&WindowEvent::Ime(winit::event::Ime::Commit("x".into()))));
        assert!(held.push(&WindowEvent::Focused(true)));
        assert!(held.push(&WindowEvent::ModifiersChanged(
            ModifiersState::empty().into()
        )));
        assert!(!held.push(&WindowEvent::CloseRequested));
        let events = held.drain();
        assert!(
            matches!(&events[0], WindowEvent::ModifiersChanged(modifiers) if modifiers.state() == ModifiersState::SHIFT)
        );
        assert!(matches!(events[1], WindowEvent::Focused(false)));
        assert_eq!(events.len(), 2);
        let events = held.drain();
        assert!(
            matches!(&events[0], WindowEvent::ModifiersChanged(modifiers) if modifiers.state() == ModifiersState::CONTROL)
        );
        assert!(
            matches!(&events[1], WindowEvent::Ime(winit::event::Ime::Commit(text)) if text == "x")
        );
        assert!(matches!(events[2], WindowEvent::Focused(true)));
        assert!(
            matches!(&events[3], WindowEvent::ModifiersChanged(modifiers) if modifiers.state().is_empty())
        );
        assert_eq!(events.len(), 4);
        assert!(held.drain().is_empty());
    }
}
