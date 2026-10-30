//! Transport-free output of the source FFX state resolver.
//! Source: benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 ffx_glow.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

#[derive(Clone, Copy, Debug)]
pub struct FfxFrame {
    pub uniform: [f32; 8],
    pub wave: bool,
    pub filter: bool,
}

/// prepare_textures source integer sizing; no ceil or half-resolution stage.
pub fn quarter_size(viewport: [u32; 2]) -> [u32; 2] {
    [(viewport[0] / 4).max(8), (viewport[1] / 4).max(8)]
}

/// The wave LUT is 128×128 texels (`[0xce89a0]`'s descriptor).
pub const WAVE_LUT_EDGE: u32 = 128;

/// Authored glow-wave displacement map: unsigned truncating sine pack.
pub fn wave_lut_texels() -> Vec<u8> {
    let pack = |s: f32| ((s * 0.5 + 0.5) * 255.0).clamp(0.0, 255.0) as u8;
    let sine = |i: u32| (std::f32::consts::TAU * i as f32 / WAVE_LUT_EDGE as f32).sin();
    let mut texels = Vec::with_capacity((WAVE_LUT_EDGE * WAVE_LUT_EDGE * 2) as usize);
    for y in 0..WAVE_LUT_EDGE {
        let dv = pack(sine(y));
        for x in 0..WAVE_LUT_EDGE {
            texels.push(pack(sine(x)));
            texels.push(dv);
        }
    }
    texels
}
