//! Fixed benilla terrain_stream/residency.rs bitmap query, without ECS publication.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
/// The tile grid's half extent, `0x7ffab4`: a world coordinate maps to `17066.666 − c`.
const GRID_ORIGIN: f32 = 17066.666;
/// The tile grid's extent, `0x7ffab0`: a mapped coordinate must lie below it.
const GRID_SPAN: f32 = 34133.332;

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
        self.box_resident_or(min, max, |_| false)
    }

    pub(crate) fn box_resident_or(
        &self,
        min: [f32; 2],
        max: [f32; 2],
        extra: impl Fn((i32, i32)) -> bool,
    ) -> bool {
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
        let (col0, row0) = crate::GatherReadiness::chunk(max[0], max[1]);
        let (col1, row1) = crate::GatherReadiness::chunk(min[0], min[1]);
        let (row0, row1, col0, col1) = (row0 >> 4, row1 >> 4, col0 >> 4, col1 >> 4);
        (row0..=row1).all(|row| (col0..=col1).all(|col| self.tile(col, row) || extra((col, row))))
    }
}
