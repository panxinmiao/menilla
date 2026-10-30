//! Source ADT terrain renderer input, independent of Myth/Bevy and game rules.
//! Packed textures retain authored gamma values and authored mip levels. This
//! schema must never be populated from the game's old near/far baked atlases.
use serde::{Deserialize, Serialize};

pub const SOURCE_TERRAIN_VERSION: u32 = 1;

/// Uncompressed array texture. Layers are contiguous, each with all its mips
/// largest first (the pinned source's TextureDataOrder::LayerMajor).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TerrainArray {
    pub edge: u32,
    pub layers: u32,
    pub mip_count: u32,
    /// 4 for layer/alpha RGBA8, 1 for shadow R8.
    pub channels: u32,
    pub bytes: Vec<u8>,
}
impl TerrainArray {
    pub fn bytes_per_layer(&self) -> usize {
        (0..self.mip_count)
            .map(|level| {
                let edge = (self.edge >> level).max(1) as usize;
                edge * edge * self.channels as usize
            })
            .sum()
    }
    pub fn validate(&self) -> bool {
        self.edge.is_power_of_two()
            && self.edge <= 256
            && self.layers > 0
            && self.layers <= 1025
            && self.mip_count > 0
            && self.mip_count <= self.edge.ilog2() + 1
            && (self.channels == 1 || self.channels == 4)
            && self.bytes.len() == self.bytes_per_layer() * self.layers as usize
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TerrainChunk {
    /// Index in the original decoded ADT chunk vector, before holes/culling.
    pub index: u32,
    /// Absolute source render axes (-WoW Y, WoW Z, -WoW X).
    pub positions: Vec<[f32; 3]>,
    /// Authored MCNR transformed to source render axes, computed only if absent.
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// The exact integer attributes the source stores in vertex COLOR/UV1.
    pub layers: [u32; 4],
    pub alpha: u32,
    /// -1 absent; zero is a real MCSH slice, not an absence sentinel.
    pub shadow: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TerrainTile {
    pub version: u32,
    pub source_path: String,
    pub chunks: Vec<TerrainChunk>,
    pub layer_array: TerrainArray,
    pub alpha_array: TerrainArray,
    pub shadow_array: TerrainArray,
    /// Source-permitted fallback references; preserve this extraction evidence.
    pub missing_layers: Vec<String>,
}
impl TerrainTile {
    pub fn validate(&self) -> bool {
        self.version == SOURCE_TERRAIN_VERSION
            && self.chunks.len() <= 256
            && self.layer_array.validate()
            && self.alpha_array.validate()
            && self.shadow_array.validate()
            && self.layer_array.edge == 256
            && self.layer_array.channels == 4
            && self.layer_array.mip_count == 8
            && self.alpha_array.edge == 64
            && self.alpha_array.channels == 4
            && self.alpha_array.mip_count == 1
            && self.shadow_array.edge == 64
            && self.shadow_array.channels == 1
            && self.shadow_array.mip_count == 1
            && self.chunks.iter().all(|c| {
                c.index < 256
                    && c.positions.len() == c.normals.len()
                    && c.positions.len() == c.uvs.len()
                    && c.indices.len() % 3 == 0
                    && c.positions
                        .iter()
                        .chain(&c.normals)
                        .flatten()
                        .all(|v| v.is_finite())
                    && c.uvs.iter().flatten().all(|v| v.is_finite())
                    && c.indices.iter().all(|i| (*i as usize) < c.positions.len())
                    && c.layers.iter().all(|i| *i < self.layer_array.layers)
                    && c.alpha < self.alpha_array.layers
                    && c.shadow >= -1
                    && c.shadow < self.shadow_array.layers as i32
            })
    }
}
