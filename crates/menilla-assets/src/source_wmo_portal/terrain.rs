//! Raw ADT sampling using pinned formats/terrain.rs height_at arithmetic.
//! Source revision 7a403d0506fc4958f9aedb1f358d8032e3720240.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::environment_data::TerrainGeometry;
use benilla_formats::{triangle_z_at, world_to_tile, CHUNK_SIZE, TILE_SIZE};
use glam::Vec3;
use std::collections::HashMap;

pub(super) struct TerrainIndex {
    tiles: HashMap<(i32, i32), Vec<usize>>,
}
impl TerrainIndex {
    pub fn new(chunks: &[TerrainGeometry]) -> Self {
        let mut tiles: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, c) in chunks.iter().enumerate() {
            tiles.entry((c.tile[0], c.tile[1])).or_default().push(i);
        }
        Self { tiles }
    }
    pub fn height_at(&self, chunks: &[TerrainGeometry], wow: [f32; 3]) -> Option<f32> {
        self.sample_at(chunks, wow).map(|hit| hit.0)
    }
    pub fn sample_at(&self, chunks: &[TerrainGeometry], wow: [f32; 3]) -> Option<(f32, Vec3)> {
        let (tx, ty) = world_to_tile(wow[0], wow[1]);
        let ids = self.tiles.get(&(tx as i32, ty as i32))?;
        // Same fast full-tile chunk selection as formats::terrain::chunk_at.
        if ids.len() == 256 {
            let nw = *chunks[*ids.first()?].positions.first()?;
            let row = (nw[0] - wow[0]) / CHUNK_SIZE;
            let col = (nw[1] - wow[1]) / CHUNK_SIZE;
            if (0.0..16.0).contains(&row) && (0.0..16.0).contains(&col) {
                return chunk_sample_at(&chunks[ids[row as usize * 16 + col as usize]], wow);
            }
        }
        ids.iter().find_map(|&i| chunk_sample_at(&chunks[i], wow))
    }

    /// Pinned terrain_stream/queries::doodad_ground_shade on resident raw
    /// chunks. A missing resident tile reads lit; pending decode is a host
    /// lifecycle state and must not be passed as a prepared environment.
    pub fn shadow_at(&self, chunks: &[TerrainGeometry], wow: [f32; 3]) -> bool {
        let (tx, ty) = world_to_tile(wow[0], wow[1]);
        let Some(ids) = self.tiles.get(&(tx as i32, ty as i32)) else {
            return false;
        };
        sample_tile_shadow(ids.len(), |i| &chunks[ids[i]], wow)
    }
}
/// Sample one resident ADT in its original chunk order, before the full
/// prepared environment for this streaming generation is available.
pub fn tile_ground_shadow(chunks: &[TerrainGeometry], wow: [f32; 3]) -> bool {
    sample_tile_shadow(chunks.len(), |i| &chunks[i], wow)
}

fn sample_tile_shadow<'a>(
    len: usize, chunk: impl Fn(usize) -> &'a TerrainGeometry, wow: [f32; 3],
) -> bool {
    if len == 256 {
        if let Some(nw) = chunk(0).positions.first() {
            let row = (nw[0] - wow[0]) / CHUNK_SIZE;
            let col = (nw[1] - wow[1]) / CHUNK_SIZE;
            if (0.0..16.0).contains(&row) && (0.0..16.0).contains(&col) {
                return chunk_shadow_at(chunk(row as usize * 16 + col as usize), wow).unwrap_or(false);
            }
        }
    }
    (0..len).find_map(|i| chunk_shadow_at(chunk(i), wow)).unwrap_or(false)
}
/// formats::ChunkMesh::mcsh_shadowed_at, including inclusive chunk edges and
/// byte threshold. MCSH is sampled regardless of the MCNK holes bitmap.
fn chunk_shadow_at(chunk: &TerrainGeometry, wow: [f32; 3]) -> Option<bool> {
    let nw = *chunk.positions.first()?;
    let south = (nw[0] - wow[0]) / TILE_SIZE * 16.0;
    let east = (nw[1] - wow[1]) / TILE_SIZE * 16.0;
    if !(0.0..=1.0).contains(&south) || !(0.0..=1.0).contains(&east) {
        return None;
    }
    let Some(shadow) = &chunk.shadow else {
        return Some(false);
    };
    let row = ((south * 64.) as usize).min(63);
    let col = ((east * 64.) as usize).min(63);
    Some(shadow.get(row * 64 + col).copied().unwrap_or(0) >= 128)
}
fn chunk_sample_at(chunk: &TerrainGeometry, wow: [f32; 3]) -> Option<(f32, Vec3)> {
    let nw = *chunk.positions.first()?;
    let south = (nw[0] - wow[0]) / TILE_SIZE * 16.0;
    let east = (nw[1] - wow[1]) / TILE_SIZE * 16.0;
    if !(0.0..=1.0).contains(&south) || !(0.0..=1.0).contains(&east) {
        return None;
    }
    // Only the covering cell's four fan triangles, with the corners, order and hole rule
    // `adt_to_tile_mesh` indexes, so the answer is the full walk's.
    if chunk.positions.len() == 145 {
        let row = ((south * 8.0) as u32).min(7);
        let col = ((east * 8.0) as u32).min(7);
        if chunk.holes & (1u16 << ((row >> 1) * 4 + (col >> 1))) != 0 {
            return None;
        }
        let tl = (row * 17 + col) as usize;
        let (tr, bl, br, ctr) = (tl + 1, tl + 17, tl + 18, (row * 17 + 9 + col) as usize);
        let p = |i: usize| chunk.positions[i];
        return [
            [p(ctr), p(tl), p(bl)],
            [p(ctr), p(bl), p(br)],
            [p(ctr), p(br), p(tr)],
            [p(ctr), p(tr), p(tl)],
        ]
        .iter()
        .find_map(|tri| triangle_sample(tri, wow));
    }
    chunk.indices.as_chunks::<3>().0.iter().find_map(|t| {
        let tri = [
            *chunk.positions.get(t[0] as usize)?,
            *chunk.positions.get(t[1] as usize)?,
            *chunk.positions.get(t[2] as usize)?,
        ];
        triangle_sample(&tri, wow)
    })
}

// WorldCollision::ray_body's source one-sided facing gate. The height and
// normal are from one authored triangle, not a resampled heightfield gradient.
pub(super) fn triangle_sample(tri: &[[f32; 3]; 3], wow: [f32; 3]) -> Option<(f32, Vec3)> {
    let height = triangle_z_at(tri, wow[0], wow[1])?;
    down_facing_normal(tri).map(|normal| (height, normal))
}

pub(super) fn down_facing_normal(tri: &[[f32; 3]; 3]) -> Option<Vec3> {
    let axis = |p: [f32; 3]| Vec3::new(-p[1], p[2], -p[0]);
    let [a, b, c] = tri.map(axis);
    let normal = (b - a).cross(c - a).normalize_or_zero();
    if normal.dot(Vec3::NEG_Y) > f32::from_bits(0xb727_c5ac) {
        return None;
    }
    Some(normal)
}
