//! Source world look session and click/attack gates; hosts retain command ownership.
//! Fixed benilla camera.rs/run_look_session, PressGesture and target/cursor_mode.rs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookButton {
    Left,
    Right,
}
#[derive(Clone, Debug)]
pub struct LookSession {
    left: bool,
    right: bool,
    active: Option<LookButton>,
    focused: bool,
    both_engaged: bool,
}
impl Default for LookSession {
    fn default() -> Self {
        Self {
            left: false,
            right: false,
            active: None,
            focused: true,
            both_engaged: false,
        }
    }
}
impl LookSession {
    pub fn held(&self, button: LookButton) -> bool {
        match button {
            LookButton::Left => self.left,
            LookButton::Right => self.right,
        }
    }
    pub fn button(&mut self, button: LookButton, down: bool) {
        let was_both = self.both();
        match button {
            LookButton::Left => self.left = down,
            LookButton::Right => self.right = down,
        }
        if down && self.active.is_none() {
            self.active = Some(button);
        }
        if self.active == Some(button) && !down {
            let other = match button {
                LookButton::Left => LookButton::Right,
                LookButton::Right => LookButton::Left,
            };
            self.active = self.held(other).then_some(other);
        }
        // input::both_engaged / controller::hands_off: the press completing
        // both world channels hands pitch on even without mouse motion.
        if self.focused && down && !was_both && self.both() {
            self.both_engaged = true;
        }
    }
    pub fn focus(&mut self, focused: bool) {
        self.focused = focused;
        if !focused {
            self.both_engaged = false;
        }
    }
    pub fn focused(&self) -> bool {
        self.focused
    }
    pub fn looking(&self) -> bool {
        self.active.is_some()
    }
    pub fn active(&self) -> Option<LookButton> {
        self.active
    }
    pub fn wants_capture(&self) -> bool {
        self.focused && self.looking()
    }
    pub fn body_looking(&self) -> bool {
        self.active == Some(LookButton::Right) || (self.looking() && self.left && self.right)
    }
    pub fn both(&self) -> bool {
        self.left && self.right
    }
    /// Consume the second world-button press once, retaining it until the host
    /// submits the handoff rather than reconstructing it from held buttons.
    pub fn take_both_engaged(&mut self) -> bool {
        std::mem::take(&mut self.both_engaged)
    }
    pub fn cancel(&mut self) {
        self.left = false;
        self.right = false;
        self.active = None;
        self.both_engaged = false;
    }
}

/// Source 0x514ae0 up-edge predicate. Travel is charged before pitch clamping.
#[derive(Clone, Copy, Debug)]
pub struct PressGesture {
    at: f64,
    yaw: f32,
    pitch: f32,
}
impl PressGesture {
    pub fn new(now: f64) -> Self {
        Self {
            at: now,
            yaw: 0.,
            pitch: 0.,
        }
    }
    pub fn add_travel(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch += pitch;
    }
    pub fn is_click(&self, now: f64) -> bool {
        let elapsed = now - self.at;
        elapsed < 0.2
            || (elapsed < 0.8
                && self.yaw < 2.25_f32.to_radians()
                && self.pitch < 2_f32.to_radians())
    }
}

/// The source Attack fork; the caller already resolved CanAttack/CanInteract.
#[derive(Clone, Copy, Debug)]
pub struct AttackCursorFacts {
    pub can_attack: bool,
    pub dead_or_ghost: bool,
    pub mounted: bool,
    pub pacified: bool,
    pub control_lost: bool,
    pub distance_squared: f32,
}
/// None is Point, Some(true) is UnableAttack; boundary inclusive, real XYZ.
pub fn attack_cursor(f: AttackCursorFacts) -> Option<bool> {
    if !f.can_attack
        || f.dead_or_ghost
        || f.mounted
        || f.pacified
        || f.control_lost
        || !f.distance_squared.is_finite()
    {
        None
    } else {
        Some(f.distance_squared > 109.2025)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_button_handoff_is_a_single_press_edge_in_either_order() {
        for (first, second) in [
            (LookButton::Left, LookButton::Right),
            (LookButton::Right, LookButton::Left),
        ] {
            let mut s = LookSession::default();
            s.button(first, true);
            assert!(!s.take_both_engaged());
            s.button(second, true);
            s.button(second, true);
            assert!(s.take_both_engaged());
            assert!(!s.take_both_engaged());
            s.button(first, false);
            s.button(first, true);
            s.focus(false);
            s.focus(true);
            assert!(!s.take_both_engaged());
            s.button(first, false);
            s.button(first, true);
            s.cancel();
            assert!(!s.take_both_engaged());
        }
    }

    #[test]
    fn look_hands_off_without_releasing_and_focus_only_lends_the_cursor() {
        let mut s = LookSession::default();
        s.button(LookButton::Left, true);
        assert!(s.wants_capture());
        assert!(!s.body_looking());
        s.button(LookButton::Right, true);
        assert!(s.both());
        assert!(s.body_looking());
        s.button(LookButton::Left, false);
        assert_eq!(s.active(), Some(LookButton::Right));
        assert!(s.wants_capture());
        s.focus(false);
        assert!(!s.wants_capture());
        assert!(s.looking());
        s.focus(true);
        assert!(s.wants_capture());
        s.button(LookButton::Right, false);
        assert!(!s.looking());
        assert!(!s.wants_capture());
    }
    #[test]
    fn click_uses_source_time_windows_and_absolute_axis_travel() {
        let mut p = PressGesture::new(10.);
        p.add_travel(1., 1.);
        assert!(p.is_click(10.199));
        assert!(!p.is_click(10.201));
        let mut p = PressGesture::new(0.);
        p.add_travel(1_f32.to_radians(), 0.);
        p.add_travel(1.3_f32.to_radians(), 0.);
        assert!(!p.is_click(0.5));
        assert!(PressGesture::new(0.).is_click(0.799));
        assert!(!PressGesture::new(0.).is_click(0.8));
    }
    #[test]
    fn attack_cursor_uses_xyz_range_and_source_player_legs() {
        let mut f = AttackCursorFacts {
            can_attack: true,
            dead_or_ghost: false,
            mounted: false,
            pacified: false,
            control_lost: false,
            distance_squared: 109.2025,
        };
        assert_eq!(attack_cursor(f), Some(false));
        f.distance_squared = 10_f32.powi(2) + 4_f32.powi(2);
        assert_eq!(attack_cursor(f), Some(true));
        f.pacified = true;
        assert_eq!(attack_cursor(f), None);
    }
}

/// The source cursor stems currently admitted by a world host. Unavailable
/// service/corpse verbs are not manufactured by this subset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CursorKind {
    Point,
    Attack,
    UnableAttack,
    Interact,
    UnableInteract,
}
impl CursorKind {
    pub const ALL: [Self; 5] = [
        Self::Point,
        Self::Attack,
        Self::UnableAttack,
        Self::Interact,
        Self::UnableInteract,
    ];
    pub fn stem(self) -> &'static str {
        match self {
            Self::Point => "Point",
            Self::Attack => "Attack",
            Self::UnableAttack => "UnableAttack",
            Self::Interact => "Interact",
            Self::UnableInteract => "UnableInteract",
        }
    }
}
