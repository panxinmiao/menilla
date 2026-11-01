//! Pinned benilla-app `go_anim.rs`: GameObject rest poses and missing-animation remap.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! Source: benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3, `0x5f3b40` and
//! `0x5f3c30`. The caller owns the actual object state and animation clock.
use benilla_m2::M2Model;

pub const READY: u32 = 1;

/// The motion fallback's frozen arms hold frame zero instead of a missing rest pose.
pub fn remap_missing(id: u16, owns: impl Fn(u16) -> bool) -> (u16, bool) {
    if owns(id) {
        return (id, false);
    }
    match id {
        146 if owns(148) => (146, false),
        146 => (147, false),
        147 if owns(146) => (147, false),
        147 if owns(148) => (148, true),
        147 => (0, false),
        148 if owns(146) => (148, false),
        148 if owns(150) => (150, false),
        148 => (149, false),
        149 if owns(148) => (149, false),
        149 if owns(146) => (146, true),
        149 => (151, false),
        other => (other, false),
    }
}

/// The held rest pose for a source `GAMEOBJECT_STATE`.
pub fn rest_animation(state: u32) -> Option<u16> {
    match state {
        0 => Some(149),     // ACTIVE -> Opened
        READY => Some(147), // READY -> Closed
        2 => Some(151),     // ALT -> Destroyed
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RestingAnimation {
    pub requested: u16,
    pub resolved: u16,
    pub slot: Option<usize>,
    pub frozen: bool,
}

/// Rest state -> missing-animation remap -> playable-id indirection -> sequence slot.
pub fn resolve_rest(model: &M2Model, state: u32) -> Option<RestingAnimation> {
    let (requested, frozen) = remap_missing(rest_animation(state)?, |id| model.owns_animation(id));
    let resolved = model
        .playable_animation_lookup
        .get(requested as usize)
        .map_or(requested, |p| p.resolved_id);
    let slot = model
        .animation_lookup
        .get(resolved as usize)
        .copied()
        .filter(|&slot| slot != u16::MAX)
        .map(usize::from);
    Some(RestingAnimation {
        requested,
        resolved,
        slot,
        frozen,
    })
}
