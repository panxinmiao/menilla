// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Current source actor roots, attachment points and actual ground for sound hosts.
//! Identity comes from the caller's confirmed receipt, never a position search.
pub trait SoundSpace {
    /// `None` is the player; `Some` is an actual host actor identity.
    fn unit_origin(&self, owner: Option<u64>) -> Option<[f32; 3]>;
    fn ground_origin(&self, point: [f32; 2]) -> [f32; 3];
    fn attachment(&self, _owner: Option<u64>, _tag: u32) -> Option<[f32; 3]> {
        None
    }
    fn at(&self, owner: Option<u64>, point: [f32; 2]) -> [f32; 3] {
        self.unit_origin(owner)
            .unwrap_or_else(|| self.ground_origin(point))
    }
}
