//! Pinned creature animation selectors and mode/play state machine.
//! Backend inputs are snapshots of real mixer actions; no local clock advances.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub mod backend;
mod driver;
mod driver_helpers;
mod mode;
mod model;
mod play;
mod rng;
pub mod select;
mod sheath;
#[cfg(test)]
mod tests;
mod wound;
#[cfg(test)]
mod wound_contract;
use backend::{AnimationPlayer, AnimationTransitions, Entity};
use benilla_formats::AnimDataCatalog;
pub use driver::run_ground_frame_with_sheath;
pub use driver::{run_ground_frame, Frame, Request};
pub use driver_helpers::oneshot_is_live;
use driver_helpers::*;
pub(crate) use model::publish_sequence_directory;
pub use model::{
    find_resolved, pick_linked_variation, publish_animation_selection_metadata, ModelAnimations, ModelClip, Variation,
    PreparedAnimations, ResolvedAnim,
};
pub use rng::AnimRng;
pub use select::{move_flags, MovementState};
use select::{Mode, STAND};
pub use sheath::{
    holds_the_toggle, sheath_arm_node, toggle_sheath_next, CommittedSheath, DisarmPlacement,
    SheathAnimations, SheathEvent, SheathInput, SheathRequest, ToggleModel, UnitSheath,
    VisualSheath,
};
pub use wound::{WoundEdge, WoundRequest};

const ONESHOT_OVERLAY_WEIGHT: f32 = 8.;
const ONESHOT_RELEASE_FADE: f32 = 0.150;

#[derive(Clone, Copy, Debug)]
struct Overlay {
    node: usize,
    id: u16,
    looping: bool,
}
#[derive(Clone, Copy, Debug)]
struct OverlayFade {
    out: Option<usize>,
    left: f32,
    total: f32,
}

/// The source bone secondary slot, independent of the base and one-shot clocks.
#[derive(Clone, Copy, Debug)]
struct Wound {
    node: usize,
    span: f32,
    masked: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct CastHold {
    pub anim_id: u16,
}

/// Equipped class/subclass facts supplied by the source equipment catalog.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wielded {
    pub main: Option<(u8, u8)>,
    pub off: Option<(u8, u8)>,
    pub ranged: Option<(u8, u8)>,
    pub disarmed: bool,
    pub main_sheath: u8,
    pub off_sheath: u8,
    pub ranged_sheath: u8,
    pub ranged_inv: u8,
    pub materials: [u8; 3],
}
impl Wielded {
    fn disarmed_hand(&self) -> Option<usize> {
        if !self.disarmed {
            None
        } else if self.main.is_some_and(|(c, _)| c == 2) {
            Some(0)
        } else if self.off.is_some_and(|(c, _)| c == 2) {
            Some(1)
        } else {
            None
        }
    }
    pub fn armed_main(&self) -> Option<(u8, u8)> {
        self.main.filter(|_| self.disarmed_hand() != Some(0))
    }
    pub fn armed_off(&self) -> Option<(u8, u8)> {
        self.off.filter(|_| self.disarmed_hand() != Some(1))
    }
}

#[derive(Clone, Debug)]
pub struct AnimDriver {
    sheath_swap: Option<sheath::SheathSwap>,
    mode: Mode,
    gait: Option<u16>,
    gait_pinned: bool,
    gait_flags: u32,
    base_lock: play::BaseAnimLock,
    overlay: Option<Overlay>,
    overlay_fade: Option<OverlayFade>,
    wound: Option<Wound>,
    deferred: Option<u16>,
    loop_window: Option<(usize, u32)>,
    frozen: Option<usize>,
    gait_rate: f32,
    interact_hold: bool,
    was_falling: bool,
    last_vertical_speed: f32,
    jump_arc: bool,
    mounted_rider: bool,
    mount_body: bool,
    state_kit_pin: Option<u16>,
    state_recompute: Option<u16>,
    /// The host's existing source Time.elapsed_secs(), never a local dt sum.
    frame_time: f32,
    /// Source +0xcb4 is stamped after this Death pass's selected duration.
    death_end: Option<f32>,
    death_stamp: Option<f32>,
}
impl Default for AnimDriver {
    fn default() -> Self {
        Self {
            sheath_swap: None,
            mode: Mode::Gait,
            gait: None,
            gait_pinned: false,
            gait_flags: 0,
            base_lock: Default::default(),
            overlay: None,
            overlay_fade: None,
            wound: None,
            deferred: None,
            loop_window: None,
            frozen: None,
            gait_rate: 1.,
            interact_hold: false,
            was_falling: false,
            last_vertical_speed: 0.,
            jump_arc: false,
            mounted_rider: false,
            mount_body: false,
            state_kit_pin: None,
            state_recompute: None,
            frame_time: 0.,
            death_end: None,
            death_stamp: None,
        }
    }
}
impl AnimDriver {
    pub fn set_mounted_rider(&mut self, mounted: bool) {
        if std::mem::replace(&mut self.mounted_rider, mounted) != mounted {
            self.mode = Mode::Gait;
            self.gait = None;
            self.gait_pinned = false;
            self.base_lock = Default::default();
        }
    }

    pub fn set_mount_body(&mut self) {
        self.mount_body = true;
    }

    pub fn set_source_time(&mut self, now: f32) {
        self.frame_time = now;
    }
    /// One real driver edge; the loot reader consumes it at its next prepare.
    pub fn take_death_stamp(&mut self) -> Option<f32> {
        self.death_stamp.take()
    }
    /// Actual state-slot head and the last add-edge Stage-2 recompute. This is
    /// source ObjectStore/StateKitPins input, not a new animation request.
    pub fn set_aura_state(&mut self, pin: Option<u16>, recompute: Option<u16>) {
        self.state_kit_pin = pin;
        self.state_recompute = recompute;
    }
    /// A stage-2 kit compares its id without replacing the armed aura pin.
    pub fn queue_state_recompute(&mut self, anim_id: u16) {
        self.state_recompute = Some(anim_id);
    }

    pub fn active_anim(&self) -> Option<u16> {
        match self.mode {
            Mode::Gait => self.gait,
            Mode::Entering(sp) => Some(sp.enter()),
            Mode::Looping(sp) => Some(sp.loop_id()),
            Mode::Exiting(_, exit) => Some(exit),
            Mode::Land { id, .. } | Mode::Swing { id, .. } => Some(id),
        }
    }
    fn resolved_anim(
        &self,
        anims: &ModelAnimations,
        catalog: Option<&AnimDataCatalog>,
    ) -> Option<u16> {
        self.active_anim()
            .map(|id| catalog.map_or(id, |catalog| anims.resolve(id, catalog).id))
    }
    pub fn upper_anim(&self) -> Option<u16> {
        self.overlay.map(|o| o.id)
    }
    pub fn upper_node(&self) -> Option<usize> {
        self.overlay.map(|overlay| overlay.node)
    }
    /// Readback only: the active one-shot may transplant from full body to its
    /// masked twin while preserving its existing cursor and identity.
    pub fn one_shot_node(&self, base: Option<usize>) -> Option<usize> {
        self.upper_node().or_else(|| {
            matches!(self.mode, Mode::Swing { .. })
                .then_some(base)
                .flatten()
        })
    }
    pub fn playback_rate(&self) -> f32 {
        self.gait_rate
    }
}

fn wrap_pi(angle: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    PI - (PI - angle).rem_euclid(TAU)
}

/// The source trace calls carry no runtime semantics. Host diagnostics report
/// requests and actual mixer observations instead of writing a second trace log.
mod trace {
    pub fn enabled() -> bool {
        false
    }
    pub fn enabled_for(_: &str) -> bool {
        false
    }
    pub fn line(_: &str, _: &str) {}
}

#[cfg(test)]
#[path = "impact_contract.rs"]
mod impact_contract;
