//! Shared Myth backend for pinned benilla FFXGlow.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Hosts resolve their own world/liquid state and submit this crate's scalar
//! frame. Native MPQ and browser Worker/HTTP schemas do not cross this boundary.
mod gpu;
pub mod graph;
mod state;
pub use gpu::{FfxExit, SourceFfxGpu};
pub use state::{quarter_size, wave_lut_texels, FfxFrame, WAVE_LUT_EDGE};
