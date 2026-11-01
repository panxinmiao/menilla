//! Fixed benilla terrain_stream/residency.rs bitmap query, without ECS publication.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
/// The tile grid's half extent, `0x7ffab4`: a world coordinate maps to `17066.666 − c`.
const GRID_ORIGIN: f32 = 17066.666;
/// The tile grid's extent, `0x7ffab0`: a mapped coordinate must lie below it.
const GRID_SPAN: f32 = 34133.332;
/// Cells per yard, `0x810ae4`: eight cells to a chunk, sixteen chunks to a tile.
const CELLS_PER_YARD: f32 = 0.24;

/// The tiles whose terrain the mover's world query may gather, as of the last stream stage.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TerrainResidency {
    /// Bit `tile_x` of row `tile_y` (the [`benilla_formats::world_to_tile`] key): the tile is
    /// spawned and its terrain and fence colliders are attached, or its ADT failed to load.
    rows: [u64; 64],
    /// The map is one object (WDT `MPHD` bit 0, `[0xc9e384]`): after the map-object leg its query
    /// returns 1 without testing terrain (`0x6aa919`), so terrain gates nothing there.
    one_object: bool,
}

impl Default for TerrainResidency {
    /// Nothing resident: before the first stream stage, and after leaving the world.
    fn default() -> Self {
        Self {
            rows: [0; 64],
            one_object: false,
        }
    }
}

impl TerrainResidency {
    /// A residency with exactly `tiles` resident, for tests and tools.
    pub fn with_tiles(tiles: impl IntoIterator<Item = (i32, i32)>) -> Self {
        let mut r = Self::default();
        for (tx, ty) in tiles {
            r.insert(tx, ty);
        }
        r
    }

    /// A one-object map's residency, whose terrain gates nothing.
    pub fn one_object() -> Self {
        Self {
            one_object: true,
            ..Self::default()
        }
    }

    fn insert(&mut self, tx: i32, ty: i32) {
        if (0..64).contains(&tx) && (0..64).contains(&ty) {
            self.rows[ty as usize] |= 1 << tx;
        }
    }

    /// Whether the tile `(tile_x, tile_y)` is resident.
    pub fn tile(&self, tx: i32, ty: i32) -> bool {
        (0..64).contains(&tx) && (0..64).contains(&ty) && self.rows[ty as usize] & (1 << tx) != 0
    }

    /// The terrain leg of `0x6aa8b0` for the WoW-space box `min..max` (x, y; z is not read): every
    /// chunk the box's cells touch must be loaded (`0x6aadc0` returns 0 for a null tile at
    /// `0x6aadfa` and a null chunk at `0x6aae1f`), and the box must lie on the grid (`0x6aa967`,
    /// `0x6aa98c`). benilla loads whole tiles, so a chunk is loaded when its tile is resident.
    pub fn box_resident(&self, min: [f32; 2], max: [f32; 2]) -> bool {
        if self.one_object {
            return true;
        }
        // `fsub 17066.666; fchs` per corner, so the max corner gives the low cell.
        let lo = [-(max[0] - GRID_ORIGIN), -(max[1] - GRID_ORIGIN)];
        let hi = [-(min[0] - GRID_ORIGIN), -(min[1] - GRID_ORIGIN)];
        // `0x6aa967`: off the grid's north or west edge. The reference passes a NaN on; no
        // finite position makes one, and it is refused here.
        if !(lo[0] >= 0.0 && lo[1] >= 0.0) {
            return false;
        }
        // `0x6aa98c`: off the south or east edge.
        if !(hi[0] < GRID_SPAN && hi[1] < GRID_SPAN) {
            return false;
        }
        // `0x6aa9b4`: the product stored as a float, less 0.5 on the x87 stack and `fistp`'d to
        // nearest-even, then `>> 3` to the chunk (`0x6aaa23`) and `>> 4` to the tile (`0x6aaddc`).
        let cell = |v: f32| (f64::from(v * CELLS_PER_YARD) - 0.5).round_ties_even() as i32;
        let tile = |v: f32| (cell(v) >> 3) >> 4;
        // Rows run along x and columns along y; the tile key is (column, row).
        let (row0, row1) = (tile(lo[0]), tile(hi[0]));
        let (col0, col1) = (tile(lo[1]), tile(hi[1]));
        (row0..=row1).all(|row| (col0..=col1).all(|col| self.tile(col, row)))
    }
}
