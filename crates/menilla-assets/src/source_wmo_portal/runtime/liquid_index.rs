//! Ordered wet-footprint broadphase from benilla 63167449 liquid/spatial.rs.
//! The original surface query remains the only wet-cell/claim/height authority.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::source_liquid::WaterChunkInfo;
use std::collections::HashMap;

// One source MCNK, as in the upstream per-draw WaterIndex.
const CELL: f32 = 100.0 / 3.0;
// A preparation-memory bound only: larger inputs keep the original full walk.
const MAX_CELL_REFERENCES: u64 = 1 << 18;

pub(super) struct LiquidIndex {
    cells: Option<HashMap<[i32; 2], Vec<usize>>>,
}

impl LiquidIndex {
    pub(super) fn new(liquids: &[WaterChunkInfo]) -> Self {
        let mut cells: HashMap<[i32; 2], Vec<usize>> = HashMap::new();
        let mut references = 0_u64;
        for (index, liquid) in liquids.iter().enumerate() {
            let Some([lo, hi]) = liquid.xy_bounds() else {
                continue;
            };
            let (Some([x0, y0]), Some([x1, y1])) =
                (Self::cell_of(lo[0], lo[1]), Self::cell_of(hi[0], hi[1]))
            else {
                return Self { cells: None };
            };
            let width = (i64::from(x1) - i64::from(x0) + 1) as u64;
            let height = (i64::from(y1) - i64::from(y0) + 1) as u64;
            let Some(next) = width.checked_mul(height).and_then(|n| references.checked_add(n)) else {
                return Self { cells: None };
            };
            if next > MAX_CELL_REFERENCES {
                return Self { cells: None };
            }
            references = next;
            // Each bucket retains the original surface order, including ties.
            for x in x0..=x1 {
                for y in y0..=y1 {
                    cells.entry([x, y]).or_default().push(index);
                }
            }
        }
        Self { cells: Some(cells) }
    }

    fn cell_of(x: f32, y: f32) -> Option<[i32; 2]> {
        let convert = |value: f32| {
            let cell = (value / CELL).floor();
            (cell.is_finite()
                && f64::from(cell) >= f64::from(i32::MIN)
                && f64::from(cell) <= f64::from(i32::MAX))
                .then_some(cell as i32)
        };
        Some([convert(x)?, convert(y)?])
    }

    /// None retains the full walk for unindexable input; an empty slice is dry.
    pub(super) fn over(&self, x: f32, y: f32) -> Option<&[usize]> {
        let cells = self.cells.as_ref()?;
        let cell = Self::cell_of(x, y)?;
        Some(cells.get(&cell).map_or(&[], Vec::as_slice))
    }
}
