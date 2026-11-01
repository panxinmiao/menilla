//! Winit/Myth cursor acquisition. A Web request is not an acquisition receipt.
use myth::app::{CursorCaptureMode, Window};
#[derive(Default)]
pub struct CursorCapture {
    requested: bool,
    captured: bool,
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
                self.web = browser::Watch::new();
            }
            if let Some(watch) = &self.web {
                if watch.take_loss() {
                    self.requested = false;
                    self.captured = false;
                    self.stash = None;
                    window.set_cursor_visible(true);
                    return CaptureState {
                        lost: true,
                        ..Default::default()
                    };
                }
            }
        }
        let wanted = looking && focused;
        if !wanted {
            let restore = focused && !looking && self.captured;
            if self.requested || self.captured {
                #[cfg(target_arch = "wasm32")]
                if let Some(watch) = &self.web {
                    watch.set_requested(false);
                }
                if let Err(error) = window.set_cursor_capture(CursorCaptureMode::None) {
                    eprintln!("source cursor release: {error}");
                }
                window.set_cursor_visible(true);
            }
            self.requested = false;
            self.captured = false;
            let stash = self.stash.take();
            #[cfg(not(target_arch = "wasm32"))]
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
            #[cfg(target_arch = "wasm32")]
            let _ = (restore, stash);
            return CaptureState::default();
        }
        if !self.requested {
            self.stash = position;
            #[cfg(target_arch = "wasm32")]
            if let Some(watch) = &self.web {
                watch.request(window);
            } else {
                return CaptureState {
                    lost: true,
                    ..Default::default()
                };
            }
            if let Err(error) = window.set_cursor_capture(CursorCaptureMode::Locked) {
                #[cfg(target_arch = "wasm32")]
                if let Some(watch) = &self.web {
                    watch.set_requested(false);
                }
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
        #[cfg(target_arch = "wasm32")]
        let now = self.web.as_ref().is_some_and(|watch| watch.acquired());
        #[cfg(not(target_arch = "wasm32"))]
        let now = true;
        let just_acquired = now && !self.captured;
        self.captured = now;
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

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use wasm_bindgen::{closure::Closure, JsCast};
    use winit::platform::web::WindowExtWebSys;
    struct State {
        requested: Cell<bool>,
        acquired: Cell<bool>,
        loss: Cell<bool>,
        element: RefCell<Option<web_sys::Element>>,
    }
    pub(super) struct Watch {
        document: web_sys::Document,
        state: Rc<State>,
        change: Closure<dyn FnMut(web_sys::Event)>,
        error: Closure<dyn FnMut(web_sys::Event)>,
    }
    impl Watch {
        pub(super) fn new() -> Option<Self> {
            let document = web_sys::window()?.document()?;
            let state = Rc::new(State {
                requested: Cell::new(false),
                acquired: Cell::new(false),
                loss: Cell::new(false),
                element: RefCell::new(None),
            });
            let seen = state.clone();
            let doc = document.clone();
            let change = Closure::new(move |_: web_sys::Event| {
                let acquired = doc
                    .pointer_lock_element()
                    .as_ref()
                    .zip(seen.element.borrow().as_ref())
                    .is_some_and(|(a, b)| a == b);
                let previous = seen.acquired.replace(acquired);
                if previous && !acquired && seen.requested.get() {
                    seen.loss.set(true);
                }
            });
            let seen = state.clone();
            let error = Closure::new(move |_: web_sys::Event| {
                if seen.requested.get() {
                    seen.loss.set(true);
                    seen.acquired.set(false);
                }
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
                state,
                change,
                error,
            })
        }
        pub(super) fn request(&self, window: &dyn Window) {
            *self.state.element.borrow_mut() = window
                .as_any()
                .downcast_ref::<winit::window::Window>()
                .and_then(|window| window.canvas())
                .map(Into::into);
            self.state.loss.set(false);
            self.state.requested.set(true);
        }
        pub(super) fn set_requested(&self, value: bool) {
            self.state.requested.set(value);
        }
        pub(super) fn acquired(&self) -> bool {
            self.state.acquired.get()
        }
        pub(super) fn take_loss(&self) -> bool {
            self.state.loss.replace(false)
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) {
            if self.state.acquired.get() {
                self.state.requested.set(false);
                self.document.exit_pointer_lock();
            }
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
