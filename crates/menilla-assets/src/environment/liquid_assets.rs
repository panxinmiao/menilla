//! Pinned benilla liquid surface image preparation, CPU-only loading worker.
//! Algorithms from world_assets/images.rs and liquid/surface.rs at
//! 7a403d0506fc4958f9aedb1f358d8032e3720240. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{environment_data::RegionEnvironment, terrain_data::TerrainArray};
use anyhow::{ensure, Result};
use benilla_formats::{BlpMipChain, Chain, LiquidKind};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LiquidFrames {
    pub kind: LiquidKind,
    pub array: TerrainArray,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LiquidAssets {
    pub frames: Vec<LiquidFrames>,
    /// Includes the first unreadable or mismatched frame, even when the source
    /// accepts a shorter loop. Never supply a fabricated replacement sheet.
    pub missing: Vec<String>,
}
impl LiquidAssets {
    pub fn validate_transport(&self) -> Result<()> {
        ensure!(self.frames.len() <= 5, "too many source liquid frame sets");
        for (i, frame) in self.frames.iter().enumerate() {
            let a = &frame.array;
            ensure!(
                a.edge > 0
                    && a.edge <= 2048
                    && a.layers > 0
                    && a.layers <= 30
                    && a.channels == 4
                    && a.mip_count == 32 - a.edge.leading_zeros()
                    && a.bytes.len() == a.bytes_per_layer() * a.layers as usize,
                "invalid source liquid frame array"
            );
            ensure!(
                !self.frames[..i].iter().any(|f| f.kind == frame.kind),
                "duplicate source liquid frame set"
            );
        }
        Ok(())
    }
}

pub fn load_liquid_assets(chain: &mut Chain, environment: &RegionEnvironment) -> LiquidAssets {
    let mut out = LiquidAssets::default();
    let uses = |kind| {
        environment
            .adt_liquids
            .iter()
            .any(|l| l.mesh.kind == kind && !l.mesh.indices.is_empty())
            || environment
                .wmo_models
                .iter()
                .flat_map(|m| &m.groups)
                .flatten()
                .filter_map(|g| g.liquid.as_ref())
                .any(|l| l.kind == kind && !l.indices.is_empty())
    };
    for (kind, dir, stem, count) in [
        (LiquidKind::Still, "river", "lake_a", 30),
        (LiquidKind::Rapids, "river", "fast_a", 16),
        (LiquidKind::Ocean, "ocean", "ocean_h", 30),
        (LiquidKind::Magma, "lava", "lava", 30),
        (LiquidKind::Slime, "slime", "slime", 30),
    ] {
        if !uses(kind) {
            continue;
        }
        let mut frames = Vec::new();
        let mut size = 0;
        for i in 1..=count {
            let path = format!("XTextures\\{dir}\\{stem}.{i}.blp");
            let image = match benilla_formats::read_texture_mip_chain(chain, &path) {
                Ok(image) => image,
                Err(e) => {
                    out.missing.push(format!("{path}: {e:#}"));
                    break;
                }
            };
            if image.width != image.height
                || (size != 0 && image.width != size)
                || image.mips.is_empty()
            {
                out.missing
                    .push(format!("{path}: source square/frame dimensions differ"));
                break;
            }
            size = image.width;
            frames.push(image);
        }
        if !frames.is_empty() {
            out.frames.push(LiquidFrames {
                kind,
                array: pack_frames(frames, !kind.is_fullbright()),
            });
        }
    }
    out
}

/// Source layer-major mip packing; the GPU adapter reorders upload bytes only.
/// The source's default water DC normalization is retained; lava/slime remain raw.
pub fn pack_frames(frames: Vec<BlpMipChain>, normalize_dc: bool) -> TerrainArray {
    let size = frames[0].width;
    let mip_level_count = {
        let (mut n, mut s) = (1u32, size);
        while s > 1 {
            s >>= 1;
            n += 1;
        }
        n
    };
    let mut data = Vec::new();
    let mut spans = Vec::new();
    for blp in &frames {
        let mut per_level = Vec::new();
        for level in 0..mip_level_count {
            let lw = (size >> level).max(1);
            let src_level = if blp.width >= lw {
                let ratio = (blp.width / lw).max(1);
                (ratio.trailing_zeros() as usize).min(blp.mips.len() - 1)
            } else {
                0
            };
            let (sw, sh) = blp.mip_size(src_level as u32);
            let start = data.len();
            extend_nearest(&mut data, &blp.mips[src_level], sw, sh, lw, lw);
            per_level.push((start, data.len() - start));
        }
        spans.push(per_level);
    }
    if normalize_dc {
        flatten_frame_dc(&mut data, &spans, mip_level_count as usize);
    }
    TerrainArray {
        edge: size,
        layers: frames.len() as u32,
        mip_count: mip_level_count,
        channels: 4,
        bytes: data,
    }
}
fn flatten_frame_dc(data: &mut [u8], spans: &[Vec<(usize, usize)>], levels: usize) {
    for level in 0..levels {
        // The loop's target sum per texel for this level, over every frame.
        let mut sums = [0i64; 4];
        let mut texels = 0usize;
        for frame in spans {
            let (start, len) = frame[level];
            for px in data[start..start + len].as_chunks::<4>().0 {
                for c in 0..4 {
                    sums[c] += i64::from(px[c]);
                }
            }
            texels += len / 4;
        }
        if texels == 0 {
            continue;
        }
        for frame in spans {
            let (start, len) = frame[level];
            let n = len / 4;
            if n == 0 {
                continue;
            }
            for c in 0..4 {
                let have: i64 = data[start..start + len]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|px| i64::from(px[c]))
                    .sum();
                // The exact integer total this channel must move by to sit on the loop mean.
                let want = (sums[c] * n as i64).div_euclid(texels as i64);
                let mut delta = want - have;
                if delta == 0 {
                    continue;
                }
                // Spend the delta in ±1 steps on a stride coprime with the texel count, so the
                // touched texels scatter and each pass adds at most 1 LSB per texel; railed texels
                // are skipped, and a pass that moves nothing ends the walk.
                let stride = if n % 7 == 0 { 1 } else { 7 };
                let mut progress = true;
                while delta != 0 && progress {
                    progress = false;
                    for k in 0..n {
                        if delta == 0 {
                            break;
                        }
                        let b = &mut data[start + ((k * stride) % n) * 4 + c];
                        if delta > 0 && *b < 255 {
                            *b += 1;
                            delta -= 1;
                            progress = true;
                        } else if delta < 0 && *b > 0 {
                            *b -= 1;
                            delta += 1;
                            progress = true;
                        }
                    }
                }
            }
        }
    }
}

pub fn extend_nearest(out: &mut Vec<u8>, src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) {
    if sw == dw && sh == dh {
        out.extend_from_slice(src);
        return;
    }
    let Some(buf) = image::RgbaImage::from_raw(sw, sh, src.to_vec()) else {
        // A shape mismatch gives a black layer rather than a panic.
        out.extend(std::iter::repeat_n(0u8, (dw * dh * 4) as usize));
        return;
    };
    let resized = image::imageops::resize(&buf, dw, dh, image::imageops::FilterType::Nearest);
    out.extend_from_slice(resized.as_raw());
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(value: u8) -> BlpMipChain {
        BlpMipChain {
            width: 2,
            height: 2,
            texels: benilla_formats::BlpTexels::Rgba8Unorm,
            mips: vec![vec![value; 16]],
        }
    }
    #[test]
    fn source_water_dc_mean_is_per_channel_and_level_while_lava_keeps_its_pulse() {
        let input = vec![image(10), image(30)];
        let water = pack_frames(input.clone(), true);
        assert_eq!((water.edge, water.layers, water.mip_count), (2, 2, 2));
        assert_eq!(water.bytes, vec![20; 40]);
        let lava = pack_frames(input, false);
        assert_eq!(&lava.bytes[..20], vec![10; 20]);
        assert_eq!(&lava.bytes[20..], vec![30; 20]);
    }
    #[test]
    fn missing_small_mip_uses_source_nearest_without_gamma_averaging() {
        let mut b = image(0);
        b.mips[0] = vec![
            10, 11, 12, 13, 20, 21, 22, 23, 30, 31, 32, 33, 40, 41, 42, 43,
        ];
        let packed = pack_frames(vec![b.clone()], false);
        assert_eq!(&packed.bytes[..16], b.mips[0]);
        assert_eq!(&packed.bytes[16..], [40, 41, 42, 43]);
    }
    #[test]
    fn malformed_and_duplicate_frames_do_not_enter_worker_publication() {
        let f = LiquidFrames {
            kind: LiquidKind::Still,
            array: pack_frames(vec![image(20)], true),
        };
        let mut data = LiquidAssets {
            frames: vec![f.clone()],
            missing: vec![],
        };
        assert!(data.validate_transport().is_ok());
        data.frames.push(f);
        assert!(data.validate_transport().is_err());
        data.frames.pop();
        data.frames[0].array.bytes.pop();
        assert!(data.validate_transport().is_err());
    }
}
