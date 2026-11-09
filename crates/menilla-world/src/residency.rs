//! Client source windows over the WDT; the standalone viewer retains its tile radius.
use crate::{runtime::source_stream_window::StreamWindow, WorldView};
use std::collections::BTreeSet;

impl WorldView {
    pub fn residency_diagnostics(&self) -> serde_json::Value {
        let at = self.client_focus_wow.unwrap_or_else(|| self.camera_wow());
        let wanted = self.wanted_tiles(at);
        let window = self.source_window(at);
        let inner = window.map(|w| {
            w.inner_tiles()
                .into_iter()
                .map(|(x, y)| (x as u32, y as u32))
                .filter(|t| wanted.contains(t))
                .collect::<Vec<_>>()
        });
        serde_json::json!({"policy":if self.client_mode {"source farclip"} else {"viewer tile radius"},
            "farclip":if self.client_mode {self.client_window_farclip} else {self.source_config.farclip},
            "farclip_nonfinite":self.client_mode && !self.client_window_farclip.is_finite(),
            "gpu_farclip":self.source_config.farclip,"viewer_tile_radius":self.options.tile_radius,
            "chunk":window.map(|w|w.focus),"inner_chunks":window.map(|w|w.inner),
            "outer_chunks":window.map(|w|w.outer),"keep_band_chunks":window.map(|_|1),
            "wanted":wanted,"inner":inner,"resident":self.tiles.keys().copied().collect::<Vec<_>>()})
    }
    pub(crate) fn source_window(&self, at: [f32; 3]) -> Option<StreamWindow> {
        (self.client_mode && self.map_tiles.is_some())
            .then(|| StreamWindow::at(self.client_window_farclip, at[0], at[1]))
    }
    pub(crate) fn wanted_tiles(&self, at: [f32; 3]) -> Vec<(u32, u32)> {
        let Some(map) = &self.map_tiles else {
            return Vec::new();
        };
        let Some(window) = self.source_window(at) else {
            return map.existing_in_radius(at[0], at[1], self.options.tile_radius);
        };
        // Valid source farclip [177,777] touches at most +/-2 tiles, including
        // the one-chunk keep band. Reuse the existing WDT filter unchanged.
        let existing: BTreeSet<_> = map
            .existing_in_radius(at[0], at[1], 2)
            .into_iter()
            .collect();
        window
            .wanted_tiles()
            .into_iter()
            .map(|(x, y)| (x as u32, y as u32))
            .filter(|tile| existing.contains(tile))
            .collect()
    }
    pub(crate) fn keeps_tile(&self, at: [f32; 3], tile: (u32, u32)) -> bool {
        self.source_window(at).map_or_else(
            || self.wanted_tiles(at).contains(&tile),
            |window| window.keeps((tile.0 as i32, tile.1 as i32)),
        )
    }
    pub(crate) fn prioritize_tiles(&self, at: [f32; 3], tiles: &mut [(u32, u32)]) {
        if let Some(window) = self.source_window(at) {
            let inner = window.inner_tiles();
            let (x, y) = window.focus_tile();
            tiles.sort_by_key(|&(tx, ty)| {
                (
                    !inner.contains(&(tx as i32, ty as i32)),
                    (tx as i32 - x).abs().max((ty as i32 - y).abs()),
                )
            });
        }
    }
}
