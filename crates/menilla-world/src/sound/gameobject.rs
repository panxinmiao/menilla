//! Pinned benilla-app `sound/gameobject.rs`: animation-event display sound slots.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! Source: benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3, `0x5f3e20` and
//! `0x5f4010`. Hosts supply an actual GO's display row and the sampled event world point.
use super::SourceSoundEvent;

/// `$GO0..5` names Sound[0..5]; `$GC0..3` names the four custom slots [6..9].
pub fn event_slot(ident: &[u8; 4]) -> Option<usize> {
    match ident {
        [b'$', b'G', b'O', digit @ b'0'..=b'5'] => Some((digit - b'0') as usize),
        [b'$', b'G', b'C', digit @ b'0'..=b'3'] => Some(6 + (digit - b'0') as usize),
        _ => None,
    }
}

/// An unfilled display column is silent. State changes themselves never synthesize a sound.
pub fn marker(
    owner: String,
    ident: [u8; 4],
    slots: &[u32; 10],
    position: [f32; 3],
) -> Option<SourceSoundEvent> {
    let kit = slots[event_slot(&ident)?];
    (kit != 0).then_some(SourceSoundEvent {
        owner,
        ident,
        kit,
        position,
    })
}
