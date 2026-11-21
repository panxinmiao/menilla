//! Winit transport for pinned `ui_script/input.rs`, not a second UI dispatcher.
//! UiScript retains hit order, clipping, capture, key focus and drag lifetime.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod key_names;
mod keymap;
use benilla_ui::script::{KeyWalk, UiScript, WheelWalk};
use std::collections::{HashMap, HashSet};
use winit::{
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{Key, KeyCode, ModifiersState, PhysicalKey},
};

#[derive(Clone, Copy)]
enum KeyName {
    Char(char),
    Word(&'static str),
}

#[cfg(test)]
mod screen_tests {
    use super::*;
    fn binding_script() -> UiScript {
        let mut script = UiScript::new().unwrap();
        let rows = benilla_ui::bindings_xml::parse(
            r#"<Bindings>
            <Binding name="PROBE_A" runOnUp="true">table.insert(trace, 'A:'..keystate)</Binding>
            <Binding name="PROBE_B" runOnUp="true">table.insert(trace, 'B:'..keystate)</Binding>
        </Bindings>"#,
        )
        .unwrap();
        script.register_bindings(&rows);
        script.set_default_bindings(vec![
            ("BUTTON2".into(), "PROBE_A".into()),
            ("W".into(), "PROBE_B".into()),
        ]);
        script.load_binding_set(1);
        script.run("trace={}").unwrap();
        script
    }
    fn button(feed: &mut InputFeed, script: &mut UiScript, state: ElementState) {
        feed.event(
            script,
            &WindowEvent::MouseInput {
                device_id: winit::event::DeviceId::dummy(),
                state,
                button: MouseButton::Right,
            },
            (1024, 768),
        );
    }
    #[test]
    fn mouse_release_uses_press_binding_even_when_the_live_key_was_changed() {
        let mut script = binding_script();
        let mut feed = InputFeed {
            pointer: Some((500., 400.)),
            ..Default::default()
        };
        button(&mut feed, &mut script, ElementState::Pressed);
        script.run("SetBinding('BUTTON2','PROBE_B')").unwrap();
        button(&mut feed, &mut script, ElementState::Released);
        assert_eq!(
            script.eval::<Vec<String>>("return trace").unwrap(),
            ["A:down", "A:up"]
        );
        assert!(feed.take_errors().is_empty());
    }
    #[test]
    fn focus_loss_releases_keyboard_but_keeps_primary_mouse_until_its_release() {
        let mut script = binding_script();
        let mut feed = InputFeed {
            pointer: Some((500., 400.)),
            ..Default::default()
        };
        button(&mut feed, &mut script, ElementState::Pressed);
        feed.key(
            &mut script,
            KeyCode::KeyW,
            &Key::Character("w".into()),
            true,
            None,
        );
        feed.event(&mut script, &WindowEvent::Focused(false), (1024, 768));
        assert_eq!(
            script.eval::<Vec<String>>("return trace").unwrap(),
            ["A:down", "B:down", "B:up"]
        );
        feed.pointer = Some((500., 400.));
        button(&mut feed, &mut script, ElementState::Released);
        assert_eq!(
            script.eval::<Vec<String>>("return trace").unwrap(),
            ["A:down", "B:down", "B:up", "A:up"]
        );
    }
    #[test]
    fn stretched_screen_hit_uses_the_same_cells_as_the_source_widget() {
        let mut script = UiScript::new().unwrap();
        script.register_cvars([("widescreen", "0")]);
        script.set_screen_aspect(4. / 3.);
        script
            .run(
                r#"
            local frame=CreateFrame('Button','Probe')
            frame:SetWidth(100); frame:SetHeight(80)
            frame:SetPoint('RIGHT',nil,'RIGHT',0,0)
            frame:EnableMouse(true)
        "#,
            )
            .unwrap();
        script.resolve();
        assert!(hit(&script, [1760., 540.], (1920, 1080)));
        script.set_cvar_host("widescreen", "1");
        script.set_screen_aspect(16. / 9.);
        script.resolve();
        assert!(
            !hit(&script, [1760., 540.], (1920, 1080)),
            "the same physical point leaves the narrower unstretched widget"
        );
        assert!(hit(&script, [1890., 540.], (1920, 1080)));
    }
}
impl std::fmt::Display for KeyName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Char(c) => write!(f, "{c}"),
            Self::Word(s) => f.write_str(s),
        }
    }
}

/// The platform supplies clipboard IO; the VM alone decides which selection or
/// focused box can read/write it. No private in-game clipboard substitutes it.
pub enum ClipboardRequest {
    Write(String),
    Read,
}

#[derive(Default)]
pub(super) struct InputFeed {
    pointer: Option<(f32, f32)>,
    pointer_pixel: Option<[f32; 2]>,
    over: bool,
    held: HashSet<&'static str>,
    keys: HashMap<KeyCode, String>,
    binding_latches: Vec<(KeyCode, String)>,
    mouse_latches: Vec<(MouseButton, String)>,
    errors: Vec<String>,
    mods: ModifiersState,
    wheel: WheelNotches,
    to_world: i32,
    clipboard: Vec<ClipboardRequest>,
}

/// Verbatim arithmetic from `bindings.rs::WheelNotches` (Resource derive removed).
#[derive(Default)]
struct WheelNotches {
    carry: f32,
}
impl WheelNotches {
    fn feed(&mut self, lines: f32) -> i32 {
        if lines == 0. || !lines.is_finite() {
            return 0;
        }
        if self.carry != 0. && self.carry.signum() != lines.signum() {
            self.carry = 0.;
        }
        self.carry += lines;
        let whole = self.carry.trunc();
        self.carry -= whole;
        whole as i32
    }
}

fn ui_point(pixel: [f32; 2], size: (u32, u32), widescreen: bool) -> Option<(f32, f32)> {
    if size.0 == 0 || size.1 == 0 || !pixel.iter().all(|v| v.is_finite()) {
        return None;
    }
    let seam = size.1 as f32 / 768.;
    let screen = super::source_config::UiScreen::of(
        myth::math::Vec2::new(size.0 as f32, size.1 as f32),
        widescreen,
    );
    let at = screen.point(myth::math::Vec2::from_array(pixel));
    Some((at.x / seam, 768. - at.y / seam))
}
pub(super) fn hit(script: &UiScript, pixel: [f32; 2], size: (u32, u32)) -> bool {
    ui_point(pixel, size, super::SourceUiConfig::read(script).widescreen)
        .and_then(|(x, y)| script.hit_test(x, y))
        .is_some_and(|id| !script.is_world_frame(id))
}

impl InputFeed {
    pub fn reseat(&mut self, size: (u32, u32), widescreen: bool) {
        self.pointer = self
            .pointer_pixel
            .and_then(|p| ui_point(p, size, widescreen));
    }
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }
    pub fn hovered_name(&self, s: &UiScript) -> Option<String> {
        self.pointer.and_then(|(x, y)| s.hit_test_name(x, y))
    }
    pub fn over(&self) -> bool {
        self.over || !self.held.is_empty()
    }
    pub fn take_world_wheel(&mut self) -> i32 {
        std::mem::take(&mut self.to_world)
    }
    pub fn take_clipboard(&mut self) -> Vec<ClipboardRequest> {
        std::mem::take(&mut self.clipboard)
    }
    /// Feed a stationary pointer after layout/data changed, as source feed_ui_input
    /// does every frame. A modal/egui takeover clears pointer first, so no re-enter.
    pub fn refresh(&mut self, s: &mut UiScript) {
        if let Some((x, y)) = self.pointer {
            s.resolve();
            self.over = s.mouse_move(x, y).is_some_and(|id| !s.is_world_frame(id));
        }
    }
    pub fn leave(&mut self, s: &mut UiScript) {
        s.pointer_left_hover();
        s.pointer_left_window();
        self.pointer = None;
        self.pointer_pixel = None;
        self.over = false;
        self.held.clear();
    }
    pub fn suspend(&mut self, s: &mut UiScript) {
        self.leave(s);
        for (_, command) in self.binding_latches.drain(..) {
            if let Err(e) = s.execute_binding(&command, false) {
                self.errors.push(format!("binding release {command}: {e}"));
            }
        }
        for (_, command) in self.mouse_latches.drain(..) {
            if let Err(e) = s.execute_binding(&command, false) {
                self.errors
                    .push(format!("mouse binding release {command}: {e}"));
            }
        }
        for (_, name) in self.keys.drain() {
            s.key_up(&name);
        }
        self.mods = ModifiersState::empty();
        s.set_modifiers(false, false, false);
        s.set_alt_down(false);
        self.wheel = WheelNotches::default();
        self.to_world = 0;
    }
    pub fn event(&mut self, s: &mut UiScript, event: &WindowEvent, size: (u32, u32)) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer_pixel = Some([position.x as f32, position.y as f32]);
                self.reseat(size, super::SourceUiConfig::read(s).widescreen);
                self.refresh(s);
                self.over()
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let name = match button {
                    MouseButton::Left => "LeftButton",
                    MouseButton::Right => "RightButton",
                    MouseButton::Middle => "MiddleButton",
                    MouseButton::Forward => "Button4",
                    MouseButton::Back => "Button5",
                    _ => return false,
                };
                let Some((x, y)) = self.pointer else {
                    return false;
                };
                self.refresh(s);
                let down = *state == ElementState::Pressed;
                let held = self.held.contains(name);
                // Same pre-press ownership as benilla-app/ui_script/input.rs:
                // the item's world release opens confirmation, so its press
                // must not start the world's camera or select a target.
                let payload_press =
                    down && name == "LeftButton" && !self.over && s.world_press_consumed();
                let consumed = s.mouse_button(x, y, name, down) || payload_press;
                // bindings.rs::button_leg runs after the interface's walk.
                // An up received by the UI drops a latch without executing it;
                // a world up executes the command its down actually selected.
                let reached_ui = consumed || held;
                if down && !reached_ui && *button == MouseButton::Right {
                    if let Err(error) = s.world_right_press() {
                        self.errors.push(format!("world right press: {error}"));
                    }
                }
                let latched = self.mouse_latches.iter().position(|(b, _)| b == button);
                let token = match button {
                    MouseButton::Left => Some("BUTTON1"),
                    MouseButton::Right => Some("BUTTON2"),
                    MouseButton::Middle => Some("BUTTON3"),
                    MouseButton::Forward => Some("BUTTON4"),
                    MouseButton::Back => Some("BUTTON5"),
                    _ => None,
                };
                let command = if down {
                    if reached_ui || self.mods.super_key() || latched.is_some() {
                        None
                    } else {
                        token.and_then(|t| self.binding(s, t)).map(|command| {
                            self.mouse_latches.push((*button, command.clone()));
                            command
                        })
                    }
                } else if reached_ui {
                    if let Some(i) = latched {
                        self.mouse_latches.remove(i);
                    }
                    None
                } else if let Some(i) = latched {
                    Some(self.mouse_latches.remove(i).1)
                } else if !self.mods.super_key() {
                    token.and_then(|t| self.binding(s, t))
                } else {
                    None
                };
                if let Some(command) = command {
                    if let Err(e) = s.execute_binding(&command, down) {
                        self.errors.push(format!("mouse binding {command}: {e}"));
                    }
                }
                if down {
                    if consumed {
                        self.held.insert(name);
                    }
                } else {
                    self.held.remove(name);
                }
                consumed || held
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.mods = modifiers.state();
                s.set_modifiers(
                    self.mods.shift_key(),
                    self.mods.control_key(),
                    self.mods.alt_key(),
                );
                s.set_alt_down(self.mods.alt_key());
                false
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y, pixel) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (*x, *y, false),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32, true),
                };
                // Source notch_travel: only macOS undoes Shift's horizontal remap.
                let travel = if cfg!(target_os = "macos") && self.mods.shift_key() && y == 0. {
                    x
                } else {
                    y
                };
                // Bevy 0.18.1 MouseScrollUnit::SCROLL_UNIT_CONVERSION_FACTOR.
                let whole = self.wheel.feed(if pixel { travel / 100. } else { travel });
                self.wheel_notches(s, whole);
                // The raw event is replaced by the exact source leftover notches.
                true
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(code) = event.physical_key else {
                    return false;
                };
                #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
                let logical = {
                    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                    event.key_without_modifiers()
                };
                #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
                let logical = event.logical_key.clone();
                self.key(
                    s,
                    code,
                    &logical,
                    event.state == ElementState::Pressed,
                    event.text.as_deref(),
                )
            }
            WindowEvent::Ime(winit::event::Ime::Commit(text)) => s.char_input(text),
            WindowEvent::Focused(false) => {
                // Source WM_ACTIVATE releases the keyboard's directions; its
                // primary mouse channels survive while the OS cursor is free.
                let mouse_latches = std::mem::take(&mut self.mouse_latches);
                self.suspend(s);
                self.mouse_latches = mouse_latches;
                false
            }
            WindowEvent::CursorLeft { .. } => {
                self.leave(s);
                false
            }
            _ => false,
        }
    }
    fn wheel_notches(&mut self, s: &mut UiScript, whole: i32) {
        s.resolve();
        let step = whole.signum();
        for _ in 0..whole.unsigned_abs() {
            let world = self.pointer.map_or(true, |(x, y)| {
                s.mouse_wheel_bound(x, y, step as f32, !self.mods.super_key()) == WheelWalk::World
            });
            if world {
                self.to_world += step;
            }
        }
    }
    fn binding(&self, script: &UiScript, token: &str) -> Option<String> {
        let prefix = format!(
            "{}{}{}",
            if self.mods.alt_key() { "ALT-" } else { "" },
            if self.mods.control_key() { "CTRL-" } else { "" },
            if self.mods.shift_key() { "SHIFT-" } else { "" }
        );
        let chord = format!("{prefix}{token}");
        let keys = script.binding_keys();
        keys.iter()
            .find(|(key, _)| key == &chord)
            .or_else(|| {
                let fallback = if self.mods.alt_key() {
                    chord.strip_prefix("ALT-")
                } else if self.mods.control_key() {
                    chord.strip_prefix("CTRL-")
                } else if self.mods.shift_key() {
                    chord.strip_prefix("SHIFT-")
                } else {
                    None
                }?;
                keys.iter().find(|(key, _)| key == fallback)
            })
            .map(|(_, command)| command.clone())
    }
    fn key(
        &mut self,
        s: &mut UiScript,
        code: KeyCode,
        logical: &Key,
        down: bool,
        text: Option<&str>,
    ) -> bool {
        let code = if code == KeyCode::NumpadEnter {
            KeyCode::Enter
        } else {
            code
        };
        let token = key_names::fixed_name(code).or_else(|| match logical {
            Key::Character(text) => {
                let mut chars = text.chars();
                let first = chars.next()?;
                (chars.next().is_none()).then_some(KeyName::Char(first.to_ascii_uppercase()))
            }
            _ => None,
        });
        let name = token.map(|n| n.to_string()).or_else(|| {
            Some(
                match code {
                    KeyCode::ShiftLeft | KeyCode::ShiftRight => "SHIFT",
                    KeyCode::ControlLeft | KeyCode::ControlRight => "CTRL",
                    KeyCode::AltLeft | KeyCode::AltRight => "ALT",
                    KeyCode::ScrollLock | KeyCode::Pause => "UNKNOWN",
                    _ => return None,
                }
                .to_owned(),
            )
        });
        if !down {
            // Source key_leg/release runs the press-time command's up half
            // before delivering the release to the key's UI consumer.
            let command = self
                .binding_latches
                .iter()
                .position(|(key, _)| *key == code)
                .map(|index| self.binding_latches.remove(index).1);
            if let Some(command) = &command {
                if let Err(e) = s.execute_binding(command, false) {
                    self.errors.push(format!("binding release {command}: {e}"));
                }
            }
            let name = self.keys.remove(&code).or(name);
            let delivered = name.is_some_and(|name| s.key_up(&name).taken());
            return command.is_some() || delivered;
        }
        let Some(name) = name else {
            return false;
        };
        // KeyDownList's actual pressed set, not the platform repeat flag.
        let repeat = self.keys.insert(code, name.clone()).is_some();
        let walk = if repeat {
            s.key_repeat(&name)
        } else {
            s.key_down(&name)
        };
        let mut consumed = walk != KeyWalk::Declined;
        // Frame/EditBox walk then WorldFrame binding are separate source legs.
        // Dispatch the original registered body once per physical press.
        if walk == KeyWalk::Declined && !repeat && !self.mods.super_key() {
            if let Some(token) = token {
                let prefix = format!(
                    "{}{}{}",
                    if self.mods.alt_key() { "ALT-" } else { "" },
                    if self.mods.control_key() { "CTRL-" } else { "" },
                    if self.mods.shift_key() { "SHIFT-" } else { "" }
                );
                let chord = format!("{prefix}{token}");
                let keys = s.binding_keys();
                let command = keys
                    .iter()
                    .find(|(key, _)| key == &chord)
                    .or_else(|| {
                        // ExecuteBinding retries exactly once, dropping the
                        // leftmost modifier: ALT, then CTRL, then SHIFT.
                        let fallback = if self.mods.alt_key() {
                            chord.strip_prefix("ALT-")
                        } else if self.mods.control_key() {
                            chord.strip_prefix("CTRL-")
                        } else if self.mods.shift_key() {
                            chord.strip_prefix("SHIFT-")
                        } else {
                            None
                        }?;
                        keys.iter().find(|(key, _)| key == fallback)
                    })
                    .map(|(_, command)| command.clone());
                if let Some(command) = command {
                    s.note_world_key(&name);
                    if let Err(e) = s.execute_binding(&command, true) {
                        self.errors.push(format!("binding press {command}: {e}"));
                    }
                    self.binding_latches.push((code, command));
                    consumed = true;
                }
            }
        }
        if matches!(code, KeyCode::Enter | KeyCode::Escape | KeyCode::Tab) {
            return consumed;
        }
        let editing = matches!(
            code,
            KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown
                | KeyCode::Home
                | KeyCode::End
        );
        if walk == KeyWalk::Frame && editing {
            return consumed;
        }
        let mods = keymap::Mods {
            shift: self.mods.shift_key(),
            ctrl: self.mods.control_key(),
            alt: self.mods.alt_key(),
            sup: self.mods.super_key(),
        };
        let chord = keymap::chord(code, token, mods, cfg!(target_os = "macos"));
        if let Some(chord) = chord.filter(|_| walk == KeyWalk::Box) {
            match chord {
                keymap::Chord::Edit(action) => {
                    s.editbox_action(action);
                }
                keymap::Chord::Copy => {
                    if let Some(text) = s.editbox_copy() {
                        self.clipboard.push(ClipboardRequest::Write(text));
                    }
                }
                keymap::Chord::Cut => {
                    if let Some(text) = s.editbox_cut() {
                        self.clipboard.push(ClipboardRequest::Write(text));
                    }
                }
                keymap::Chord::Paste => self.clipboard.push(ClipboardRequest::Read),
            }
        } else if chord.is_none() && !(mods.sup || (mods.ctrl && !mods.alt)) {
            if let Some(text) = text {
                s.char_input(text);
            }
        }
        consumed
    }
}
