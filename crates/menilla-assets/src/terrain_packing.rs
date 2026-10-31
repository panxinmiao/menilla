//! Pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 ADT renderer input.
//! Source: benilla-assets/src/{adt.rs,terrain.rs}; MIT OR Apache-2.0, Sam (2026).
//! Source algorithms, with Bevy LoadContext/Image replaced by Chain and records.
//! Myth has no BC image format yet: use exactly source pack(..., false)'s RGBA
//! fallback. All authored mip levels and `_s` sheen masks remain intact.
use crate::terrain_data::{TerrainArray, TerrainChunk, TerrainTile, SOURCE_TERRAIN_VERSION};
use anyhow::{ensure, Result};
use benilla_formats::{blp_bytes_to_native_chain, BlpMipChain, Chain, ChunkMesh};
use glam::Vec3;
use std::collections::{HashMap, VecDeque};
const LAYER_TEX_SIZE: u32 = 256;
const LAYER_MIP_COUNT: u32 = 8;
struct LayerTexture {
    chain: Vec<u8>,
}

/// Per-map cache of the exact packed source layer, including negative lookups.
/// Across ADTs this avoids repeated MPQ read, BLP decode and nearest mip fill;
/// each tile still owns its original independently indexed array.
#[derive(Default)]
pub struct LayerCache {
    layers: HashMap<String, Option<Vec<u8>>>,
    order: VecDeque<String>,
}
impl LayerCache {
    fn read<'a>(&'a mut self, chain: &mut Chain, key: &str) -> Option<&'a [u8]> {
        self.order.retain(|entry| entry != key);
        self.order.push_back(key.to_owned());
        if !self.layers.contains_key(key) {
            let packed = read_layer(chain, key).map(|(layer, matte)| {
                let mut packed = chain_to_layer(layer.into_rgba8(), LAYER_TEX_SIZE);
                if matte {
                    packed
                        .chain
                        .iter_mut()
                        .skip(3)
                        .step_by(4)
                        .for_each(|a| *a = 0);
                }
                packed.chain
            });
            self.layers.insert(key.to_owned(), packed);
        }
        while self.order.len() > 128 {
            if let Some(old) = self.order.pop_front() {
                self.layers.remove(&old);
            }
        }
        self.layers[key].as_deref()
    }
}

/// Call once in the existing ADT read loop, before moving tile.chunks. The
/// input is the complete original chunk vector, not a baked/clipped mesh.
/// The caller may subsequently cull whole returned chunks without renumbering.
pub fn build_tile(
    chain: &mut Chain,
    source_path: &str,
    chunks: &[ChunkMesh],
) -> Result<TerrainTile> {
    build_tile_cached(chain, source_path, chunks, &mut LayerCache::default())
}

pub fn build_tile_cached(
    chain: &mut Chain,
    source_path: &str,
    chunks: &[ChunkMesh],
    cache: &mut LayerCache,
) -> Result<TerrainTile> {
    build_tile_inner(chain, source_path, chunks, None, cache)
}

/// Pack selected original MCNK slots without reading layers belonging only to
/// unselected chunks. `chunks` remains the complete ADT vector; output chunks
/// retain those original indices and source order.
pub fn build_tile_selected_cached(
    chain: &mut Chain,
    source_path: &str,
    chunks: &[ChunkMesh],
    selected: &[usize],
    cache: &mut LayerCache,
) -> Result<TerrainTile> {
    ensure!(chunks.len() <= 256, "ADT has too many terrain chunks");
    ensure!(
        selected.iter().all(|&index| index < chunks.len()),
        "selected terrain chunk is outside ADT"
    );
    let mut mask = [false; 256];
    for &index in selected {
        mask[index] = true;
    }
    build_tile_inner(chain, source_path, chunks, Some(&mask), cache)
}

fn build_tile_inner(
    chain: &mut Chain,
    source_path: &str,
    chunks: &[ChunkMesh],
    selected: Option<&[bool; 256]>,
    cache: &mut LayerCache,
) -> Result<TerrainTile> {
    ensure!(chunks.len() <= 256, "ADT has too many terrain chunks");
    let mut layer_bytes = solid_layer_chain([107, 133, 82, 0]).chain;
    let mut layer_index = HashMap::<String, u32>::new();
    let mut layer_count = 1u32;
    let mut alpha_bytes = Vec::new();
    let mut alpha_count = 0u32;
    let mut shadow_bytes = Vec::new();
    let mut shadow_count = 0u32;
    let mut output = Vec::new();
    let mut missing = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        if selected.is_some_and(|mask| !mask[index]) {
            continue;
        }
        if chunk.indices.len() < 3 {
            continue;
        }
        let mut li = [0u32; 4];
        for (slot, name) in chunk.layer_textures.iter().take(4).enumerate() {
            let key = name.replace('/', "\\").to_ascii_lowercase();
            li[slot] = if let Some(&i) = layer_index.get(&key) {
                i
            } else if let Some(packed) = cache.read(chain, &key) {
                layer_bytes.extend_from_slice(packed);
                let i = layer_count;
                layer_count += 1;
                layer_index.insert(key, i);
                i
            } else {
                missing.push(key);
                0
            };
        }
        for slot in chunk.layer_textures.len().min(4)..4 {
            li[slot] = li[0];
        }
        let ai = if let Some(rgba) = &chunk.alpha_map {
            ensure!(rgba.len() == 64 * 64 * 4, "invalid source MCAL map");
            alpha_bytes.extend_from_slice(rgba);
            alpha_count += 1;
            alpha_count - 1
        } else {
            0
        };
        let si = if let Some(shadow) = &chunk.shadow {
            ensure!(shadow.len() == 64 * 64, "invalid source MCSH map");
            shadow_bytes.extend_from_slice(shadow);
            shadow_count += 1;
            (shadow_count - 1) as i32
        } else {
            -1
        };
        let positions: Vec<[f32; 3]> = chunk.positions.iter().copied().map(render_axes).collect();
        ensure!(
            chunk.uvs.len() == positions.len()
                && chunk
                    .indices
                    .iter()
                    .all(|i| (*i as usize) < positions.len()),
            "invalid source terrain vertex streams"
        );
        let normals = if chunk.normals.len() == positions.len() {
            chunk.normals.iter().copied().map(render_axes).collect()
        } else {
            computed_normals(&positions, &chunk.indices)
        };
        output.push(TerrainChunk {
            index: index as u32,
            positions,
            normals,
            uvs: chunk.uvs.clone(),
            indices: chunk.indices.clone(),
            layers: li,
            alpha: ai,
            shadow: si,
        });
    }
    if alpha_count == 0 {
        alpha_bytes = vec![0; 64 * 64 * 4];
        alpha_count = 1;
    }
    if shadow_count == 0 {
        shadow_bytes = vec![0; 64 * 64];
        shadow_count = 1;
    }
    let tile = TerrainTile {
        version: SOURCE_TERRAIN_VERSION,
        source_path: source_path.to_owned(),
        chunks: output,
        layer_array: TerrainArray {
            edge: 256,
            layers: layer_count,
            mip_count: 8,
            channels: 4,
            bytes: layer_bytes,
        },
        alpha_array: TerrainArray {
            edge: 64,
            layers: alpha_count,
            mip_count: 1,
            channels: 4,
            bytes: alpha_bytes,
        },
        shadow_array: TerrainArray {
            edge: 64,
            layers: shadow_count,
            mip_count: 1,
            channels: 1,
            bytes: shadow_bytes,
        },
        missing_layers: missing,
    };
    ensure!(tile.validate(), "invalid packed source terrain");
    Ok(tile)
}

fn read_layer(chain: &mut Chain, key: &str) -> Option<(BlpMipChain, bool)> {
    if let Some(spec) = key.strip_suffix(".blp").map(|stem| format!("{stem}_s.blp")) {
        if let Ok(bytes) = chain.read(&spec) {
            if let Ok(layer) = blp_bytes_to_native_chain(&bytes) {
                return Some((layer, false));
            }
        }
    }
    let bytes = chain.read(key).ok()?;
    Some((blp_bytes_to_native_chain(&bytes).ok()?, true))
}

fn render_axes(p: [f32; 3]) -> [f32; 3] {
    [-p[1], p[2], -p[0]]
}

// Exact missing-MCNR fallback from pinned adt.rs::computed_normals.
fn computed_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let (va, vb, vc) = (
            Vec3::from(positions[a]),
            Vec3::from(positions[b]),
            Vec3::from(positions[c]),
        );
        let n = (vb - va).cross(vc - va);
        acc[a] += n;
        acc[b] += n;
        acc[c] += n;
    }
    acc.into_iter()
        .map(|n| n.normalize_or_zero().to_array())
        .collect()
}

fn chain_to_layer(blp: BlpMipChain, target_size: u32) -> LayerTexture {
    // Decoded chains only: the resample and the matte stomp are per-texel writes, so the block
    // passthrough is decided before this, in `pack_layers`.
    debug_assert!(
        blp.is_rgba8(),
        "terrain layer packing indexes texels; it needs a decoded chain"
    );
    let mut chain = Vec::with_capacity(mip_chain_byte_size(target_size, LAYER_MIP_COUNT));
    for level in 0..LAYER_MIP_COUNT {
        let level_w = (target_size >> level).max(1);
        let level_h = level_w; // tilesets are square in 1.12
        if blp.width >= level_w {
            // Source level `log2(width / level_w)`, clamped to the last authored level.
            let ratio = (blp.width / level_w).max(1);
            let src_level = (ratio.trailing_zeros() as usize).min(blp.mips.len() - 1);
            let (sw, sh) = blp.mip_size(src_level as u32);
            extend_nearest(&mut chain, &blp.mips[src_level], sw, sh, level_w, level_h);
        } else {
            // Authored smaller than this level: NEAREST-upsample mip 0.
            extend_nearest(
                &mut chain,
                &blp.mips[0],
                blp.width,
                blp.height,
                level_w,
                level_h,
            );
        }
    }
    LayerTexture { chain }
}

fn solid_layer_chain(rgba: [u8; 4]) -> LayerTexture {
    let mut chain = Vec::with_capacity(mip_chain_byte_size(LAYER_TEX_SIZE, LAYER_MIP_COUNT));
    for level in 0..LAYER_MIP_COUNT {
        let w = (LAYER_TEX_SIZE >> level).max(1);
        for _ in 0..(w * w) {
            chain.extend_from_slice(&rgba);
        }
    }
    LayerTexture { chain }
}

fn mip_chain_byte_size(top: u32, mip_count: u32) -> usize {
    (0..mip_count)
        .map(|i| {
            let w = (top >> i).max(1);
            (w * w * 4) as usize
        })
        .sum()
}

fn extend_nearest(out: &mut Vec<u8>, src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) {
    if sw == dw && sh == dh {
        out.extend_from_slice(src);
        return;
    }
    let Some(buf) = image::RgbaImage::from_raw(sw, sh, src.to_vec()) else {
        out.extend(std::iter::repeat_n(0u8, (dw * dh * 4) as usize));
        return;
    };
    let resized = image::imageops::resize(&buf, dw, dh, image::imageops::FilterType::Nearest);
    out.extend_from_slice(resized.as_raw());
}
