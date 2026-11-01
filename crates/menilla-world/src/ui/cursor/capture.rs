//! Winit/Myth cursor acquisition. A Web request is not an acquisition receipt.
#[cfg(not(target_arch = "wasm32"))]
use myth::app::CursorCaptureMode;
use myth::app::Window;
#[derive(Default)]
pub struct CursorCapture {
    #[cfg(not(target_arch = "wasm32"))]
    requested: bool,
    captured: bool,
    active: bool,
    #[cfg(not(target_arch = "wasm32"))]
    stash: Option<[f32; 2]>,
    #[cfg(target_arch = "wasm32")]
    web: Option<browser::Watch>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureState {
    pub captured: bool,
    pub lost: bool,
    pub just_acquired: bool,
}
impl CursorCapture {
    pub fn captured(&self) -> bool {
        self.captured
    }
    /// Relative motion belongs to the current look only after its capture ack.
    pub fn accepts_motion(&self) -> bool {
        self.active
    }
    pub fn sync(
        &mut self,
        window: &dyn Window,
        looking: bool,
        focused: bool,
        position: Option<[f32; 2]>,
    ) -> CaptureState {
        #[cfg(target_arch = "wasm32")]
        {
            if self.web.is_none() {
                self.web = browser::Watch::new(window);
            }
            let wanted = looking && focused;
            let _ = position;
            let Some(watch) = &self.web else {
                self.active = false;
                self.captured = false;
                window.set_cursor_visible(true);
                if wanted {
                    log::warn!("source cursor capture has no browser canvas");
                }
                return CaptureState {
                    lost: wanted,
                    ..Default::default()
                };
            };
            let (captured, active, lost) = watch.sync(wanted);
            let just_acquired = active && !self.active;
            let ownership_changed = captured != self.captured;
            self.captured = captured;
            self.active = active;
            // Free-pointer appearance belongs to CursorPictures/UI. Reasserting
            // visible on every input packet reveals the OS cursor over it.
            if ownership_changed {
                window.set_cursor_visible(!captured);
            }
            CaptureState {
                captured,
                lost,
                just_acquired,
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.sync_native(window, looking, focused, position)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn sync_native(
        &mut self,
        window: &dyn Window,
        looking: bool,
        focused: bool,
        position: Option<[f32; 2]>,
    ) -> CaptureState {
        let wanted = looking && focused;
        if !wanted {
            let restore = focused && !looking && self.captured;
            if self.requested || self.captured {
                if let Err(error) = window.set_cursor_capture(CursorCaptureMode::None) {
                    eprintln!("source cursor release: {error}");
                }
                window.set_cursor_visible(true);
            }
            self.requested = false;
            self.captured = false;
            self.active = false;
            let stash = self.stash.take();
            if restore {
                if let (Some(p), Some(native)) = (
                    stash,
                    window.as_any().downcast_ref::<winit::window::Window>(),
                ) {
                    let _ = native.set_cursor_position(winit::dpi::PhysicalPosition::new(
                        f64::from(p[0]),
                        f64::from(p[1]),
                    ));
                }
            }
            return CaptureState::default();
        }
        if !self.requested {
            self.stash = position;
            if let Err(error) = window.set_cursor_capture(CursorCaptureMode::Locked) {
                self.stash = None;
                window.set_cursor_visible(true);
                eprintln!("source cursor capture unavailable: {error}");
                return CaptureState {
                    lost: true,
                    ..Default::default()
                };
            }
            self.requested = true;
        }
        let now = true;
        let just_acquired = now && !self.captured;
        self.captured = now;
        self.active = now;
        if now {
            window.set_cursor_visible(false);
        }
        CaptureState {
            captured: now,
            just_acquired,
            lost: false,
        }
    }
}

#[cfg(any(target_arch = "wasm32", test))]
mod acquisition {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Owner {
        Free,
        Ours,
        Other,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Action {
        None,
        Acquire(u64),
        Release,
        Busy,
    }
    struct Pending {
        id: u64,
        session: u64,
        legacy: bool,
    }
    #[derive(Default)]
    pub(super) struct State {
        wanted: bool,
        session: u64,
        serial: u64,
        pending: Option<Pending>,
        pub(super) owned: bool,
        releasing: bool,
        pub(super) loss: bool,
    }
    impl State {
        pub(super) fn set_wanted(&mut self, wanted: bool) {
            if self.wanted != wanted {
                self.wanted = wanted;
                self.session = self.session.wrapping_add(1);
                self.loss = false;
            }
            // A browser request cannot be cancelled. Retain it until its own
            // receipt, even if this look ends before the browser answers.
        }
        pub(super) fn active(&self) -> bool {
            self.wanted && self.owned && !self.releasing && !self.loss
        }
        pub(super) fn observe(&mut self, owner: Owner, allow_acquire: bool) -> Action {
            let previous = self.owned;
            self.owned = owner == Owner::Ours;
            if self.owned {
                self.pending = None;
                if (!self.wanted || self.loss) && !self.releasing {
                    self.releasing = true;
                    return Action::Release;
                }
                return Action::None;
            }
            if self.releasing {
                self.releasing = false;
            } else if previous && self.wanted {
                self.loss = true;
            }
            if self.loss || !self.wanted || self.pending.is_some() {
                return Action::None;
            }
            if owner == Owner::Other {
                self.loss = true;
                return Action::Busy;
            }
            if allow_acquire {
                self.serial = self.serial.wrapping_add(1);
                self.pending = Some(Pending {
                    id: self.serial,
                    session: self.session,
                    legacy: false,
                });
                return Action::Acquire(self.serial);
            }
            Action::None
        }
        /// A stale rejection cannot cancel a later look or an acquired canvas.
        /// The DOM owner, rather than the request's success, is the capture ack.
        pub(super) fn settle(&mut self, id: u64, owner: Owner) -> bool {
            let Some(pending) = self.pending.as_ref().filter(|p| p.id == id) else {
                return false;
            };
            let current = pending.session == self.session && self.wanted;
            self.pending = None;
            if owner == Owner::Ours || !current {
                return false;
            }
            self.loss = true;
            true
        }
        pub(super) fn mark_legacy(&mut self, id: u64) {
            if let Some(pending) = self.pending.as_mut().filter(|p| p.id == id) {
                pending.legacy = true;
            }
        }
        pub(super) fn legacy_error(&mut self, owner: Owner) -> bool {
            // Promise requests have an identified receipt. Document errors
            // have no request id, and must not cancel a newer Promise request.
            let Some(id) = self.pending.as_ref().filter(|p| p.legacy).map(|p| p.id) else {
                return false;
            };
            self.settle(id, owner)
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{
        acquisition::{Action, Owner, State},
        Window,
    };
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{closure::Closure, JsCast};
    use winit::platform::web::WindowExtWebSys;

    fn owner(document: &web_sys::Document, canvas: &web_sys::HtmlCanvasElement) -> Owner {
        match document.pointer_lock_element() {
            None => Owner::Free,
            Some(element) if element == web_sys::Element::from(canvas.clone()) => Owner::Ours,
            Some(_) => Owner::Other,
        }
    }
    fn release(document: &web_sys::Document, canvas: &web_sys::HtmlCanvasElement) {
        if owner(document, canvas) == Owner::Ours {
            document.exit_pointer_lock();
        }
    }
    fn reconcile(
        state: &RefCell<State>,
        document: &web_sys::Document,
        canvas: &web_sys::HtmlCanvasElement,
    ) {
        let action = state.borrow_mut().observe(owner(document, canvas), false);
        if action == Action::Release {
            release(document, canvas);
        }
    }
    pub(super) struct Watch {
        document: web_sys::Document,
        canvas: web_sys::HtmlCanvasElement,
        state: Rc<RefCell<State>>,
        change: Closure<dyn FnMut(web_sys::Event)>,
        error: Closure<dyn FnMut(web_sys::Event)>,
    }
    impl Watch {
        pub(super) fn new(window: &dyn Window) -> Option<Self> {
            let canvas = window
                .as_any()
                .downcast_ref::<winit::window::Window>()?
                .canvas()?;
            let document = canvas.owner_document()?;
            let state = Rc::new(RefCell::new(State::default()));
            let (seen, doc, target) = (state.clone(), document.clone(), canvas.clone());
            let change = Closure::new(move |_: web_sys::Event| reconcile(&seen, &doc, &target));
            let (seen, doc, target) = (state.clone(), document.clone(), canvas.clone());
            let error = Closure::new(move |_: web_sys::Event| {
                if seen.borrow_mut().legacy_error(owner(&doc, &target)) {
                    log::warn!("source cursor capture rejected by the browser");
                }
                reconcile(&seen, &doc, &target);
            });
            document
                .add_event_listener_with_callback(
                    "pointerlockchange",
                    change.as_ref().unchecked_ref(),
                )
                .ok()?;
            if document
                .add_event_listener_with_callback(
                    "pointerlockerror",
                    error.as_ref().unchecked_ref(),
                )
                .is_err()
            {
                let _ = document.remove_event_listener_with_callback(
                    "pointerlockchange",
                    change.as_ref().unchecked_ref(),
                );
                return None;
            }
            Some(Self {
                document,
                canvas,
                state,
                change,
                error,
            })
        }
        pub(super) fn sync(&self, wanted: bool) -> (bool, bool, bool) {
            let action = {
                let mut state = self.state.borrow_mut();
                state.set_wanted(wanted);
                state.observe(owner(&self.document, &self.canvas), true)
            };
            match action {
                Action::Acquire(id) => self.request(id),
                Action::Release => release(&self.document, &self.canvas),
                Action::Busy => log::warn!(
                    "source cursor capture unavailable: another element owns pointer lock"
                ),
                Action::None => {}
            }
            let state = self.state.borrow();
            (state.owned, state.active(), state.loss)
        }
        fn request(&self, id: u64) {
            match myth::app::winit::request_browser_pointer_lock(&self.canvas) {
                Ok(Some(promise)) => {
                    let (state, document, canvas) = (
                        self.state.clone(),
                        self.document.clone(),
                        self.canvas.clone(),
                    );
                    wasm_bindgen_futures::spawn_local(async move {
                        let result = wasm_bindgen_futures::JsFuture::from(promise).await;
                        let failed = state.borrow_mut().settle(id, owner(&document, &canvas));
                        if failed {
                            match result {
                                Err(error) => {
                                    log::warn!("source cursor capture rejected: {error:?}")
                                }
                                Ok(_) => log::warn!(
                                    "source cursor capture completed without a canvas receipt"
                                ),
                            }
                        }
                        reconcile(&state, &document, &canvas);
                    });
                }
                Ok(None) => {
                    self.state.borrow_mut().mark_legacy(id);
                    reconcile(&self.state, &self.document, &self.canvas);
                }
                Err(error) => {
                    if self
                        .state
                        .borrow_mut()
                        .settle(id, owner(&self.document, &self.canvas))
                    {
                        log::warn!("source cursor capture unavailable: {error}");
                    }
                    reconcile(&self.state, &self.document, &self.canvas);
                }
            }
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) {
            self.state.borrow_mut().set_wanted(false);
            release(&self.document, &self.canvas);
            let _ = self.document.remove_event_listener_with_callback(
                "pointerlockchange",
                self.change.as_ref().unchecked_ref(),
            );
            let _ = self.document.remove_event_listener_with_callback(
                "pointerlockerror",
                self.error.as_ref().unchecked_ref(),
            );
        }
    }
}

#[cfg(test)]
mod browser_protocol_tests {
    use super::acquisition::{Action, Owner, State};

    fn request(state: &mut State) -> u64 {
        state.set_wanted(true);
        let Action::Acquire(id) = state.observe(Owner::Free, true) else {
            panic!("a fresh look must request capture");
        };
        id
    }

    #[test]
    fn rapid_repress_waits_for_unlock_and_never_requests_an_owned_canvas() {
        let mut state = State::default();
        request(&mut state);
        assert_eq!(state.observe(Owner::Ours, false), Action::None);
        assert!(state.active());
        assert_eq!(state.observe(Owner::Ours, true), Action::None);
        state.set_wanted(false);
        assert_eq!(state.observe(Owner::Ours, true), Action::Release);
        state.set_wanted(true);
        assert_eq!(state.observe(Owner::Ours, true), Action::None);
        assert!(state.owned);
        assert!(!state.active());
        assert_eq!(state.observe(Owner::Free, false), Action::None);
        assert!(matches!(
            state.observe(Owner::Free, true),
            Action::Acquire(_)
        ));
        assert_eq!(state.observe(Owner::Free, true), Action::None);
        state.observe(Owner::Ours, false);
        assert!(state.active());
    }

    #[test]
    fn cancelled_pending_grant_is_released_and_old_rejection_cannot_cancel_new_look() {
        let mut state = State::default();
        let old = request(&mut state);
        state.set_wanted(false);
        assert_eq!(state.observe(Owner::Free, true), Action::None);
        assert_eq!(state.observe(Owner::Ours, false), Action::Release);
        state.observe(Owner::Free, false);
        let current = request(&mut state);
        assert_ne!(old, current);
        assert!(!state.settle(old, Owner::Free));
        assert!(!state.legacy_error(Owner::Free));
        assert!(!state.loss);
        state.observe(Owner::Ours, false);
        assert!(state.active());
        assert!(!state.settle(current, Owner::Ours));
    }

    #[test]
    fn current_rejection_or_escape_cancels_once_and_a_fresh_press_can_retry() {
        let mut state = State::default();
        let id = request(&mut state);
        assert!(state.settle(id, Owner::Free));
        assert!(state.loss);
        assert_eq!(state.observe(Owner::Free, true), Action::None);
        state.set_wanted(false);
        request(&mut state);
        state.observe(Owner::Ours, false);
        assert!(state.active());
        assert_eq!(state.observe(Owner::Free, false), Action::None);
        assert!(state.loss);
        assert!(!state.active());
        assert_eq!(state.observe(Owner::Free, true), Action::None);
        state.set_wanted(false);
        request(&mut state);
    }

    #[test]
    fn foreign_capture_is_not_released_and_legacy_errors_follow_the_pending_session() {
        let mut state = State::default();
        state.set_wanted(true);
        assert_eq!(state.observe(Owner::Other, true), Action::Busy);
        assert!(!state.owned);
        state.set_wanted(false);
        assert_eq!(state.observe(Owner::Other, true), Action::None);
        let old = request(&mut state);
        state.mark_legacy(old);
        state.set_wanted(false);
        state.set_wanted(true);
        assert!(!state.legacy_error(Owner::Free));
        assert!(!state.loss);
        let id = request(&mut state);
        state.mark_legacy(id);
        assert!(!state.legacy_error(Owner::Ours));
        state.observe(Owner::Ours, false);
        assert!(state.active());
        state.set_wanted(false);
        state.observe(Owner::Ours, false);
        state.observe(Owner::Free, false);
        let id = request(&mut state);
        state.mark_legacy(id);
        assert!(state.legacy_error(Owner::Free));
        assert!(state.loss);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Mutex;
    #[derive(Default)]
    struct TestWindow {
        requests: Mutex<Vec<CursorCaptureMode>>,
    }
    impl Window for TestWindow {
        fn set_title(&self, _: &str) {}
        fn inner_size(&self) -> myth::math::Vec2 {
            myth::math::Vec2::new(800., 600.)
        }
        fn scale_factor(&self) -> f32 {
            1.
        }
        fn request_redraw(&self) {}
        fn set_cursor_visible(&self, _: bool) {}
        fn set_cursor_capture(&self, mode: CursorCaptureMode) -> Result<(), myth::PlatformError> {
            self.requests.lock().unwrap().push(mode);
            Ok(())
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    #[test]
    fn capture_ack_is_edge_triggered_and_modal_release_runs_without_a_render() {
        let w = TestWindow::default();
        let mut c = CursorCapture::default();
        assert!(c.sync(&w, true, true, Some([400., 300.])).just_acquired);
        assert!(c.sync(&w, true, true, Some([400., 300.])).captured);
        assert!(!c.sync(&w, true, true, Some([400., 300.])).just_acquired);
        assert!(!c.sync(&w, false, true, None).captured);
        c.sync(&w, false, true, None);
        assert_eq!(
            *w.requests.lock().unwrap(),
            vec![CursorCaptureMode::Locked, CursorCaptureMode::None]
        );
    }
}
