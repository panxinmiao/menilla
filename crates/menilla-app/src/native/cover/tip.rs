//! GameTips.dbc is selected on the glue entry edge and painted between art and bar.
//! Pinned Benilla game_tip.rs and loading_screen.rs (0x46b662, 0x406630).
use std::sync::Arc;

use benilla_formats::{Chain, GameTipsCatalog};
use benilla_ui::script::{BlendMode, JustifyH, JustifyV, Outline};
use menilla_assets::ui::{
    source_text::{layout_text_quads, CellUpload, FontSpec, Justify, Rect, TextSeat, UiFontAtlas},
    Draw, FONT_ATLAS_TEXTURE,
};

const COLOR: [f32; 4] = [200. / 255., 200. / 255., 200. / 255., 215. / 255.];
const SHADOW: [f32; 4] = [0., 0., 0., 215. / 255.];

#[derive(Default)]
pub(super) struct Tip {
    catalog: GameTipsCatalog,
    font: Option<UiFontAtlas>,
    font_attempted: bool,
    path: &'static str,
    shown: Option<usize>,
    laid: Option<Laid>,
}

struct Laid {
    size: (u32, u32),
    aspect: f32,
    generation: u64,
    draws: Vec<Draw>,
}

impl Tip {
    pub(super) fn load(&mut self, chain: &mut Chain) {
        self.catalog = match benilla_formats::load_game_tips(chain) {
            Ok(catalog) => catalog,
            Err(error) => {
                log::warn!("GameTips.dbc unavailable: {error:#}");
                GameTipsCatalog::default()
            }
        };
        self.path = match chain.locale().index() {
            1 => r"Fonts\2002.TTF",
            4 | 5 => r"Fonts\FZLBJW.TTF",
            _ => r"Fonts\FRIZQT__.TTF",
        };
    }

    pub(super) fn show(
        &mut self,
        chain: Arc<Chain>,
        enabled: bool,
        new_character: bool,
        stored: i64,
    ) -> Option<u32> {
        self.clear();
        if !enabled || new_character || self.catalog.is_empty() {
            return None;
        }
        // 0x46b682 clamps an out-of-range index to the first record. It never uses row IDs.
        let index = usize::try_from(stored)
            .ok()
            .filter(|&index| index < self.catalog.len())
            .unwrap_or(0);
        self.shown = Some(index);
        if !self.font_attempted {
            self.font_attempted = true;
            // The cover owns its own GPU font sheet. Its viewport is already in device pixels.
            self.font = UiFontAtlas::load(chain, 1.);
        }
        Some(index as u32 + 1)
    }

    pub(super) fn clear(&mut self) {
        self.shown = None;
        self.laid = None;
    }

    #[cfg(test)]
    pub(super) fn shown_text(&self) -> Option<&str> {
        self.catalog.get(self.shown?)
    }

    pub(super) fn append_draws(
        &mut self,
        draws: &mut Vec<Draw>,
        size: (u32, u32),
        aspect: f32,
        clip: [f32; 4],
    ) -> Vec<CellUpload> {
        let Some(text) = self.shown.and_then(|index| self.catalog.get(index)) else {
            return Vec::new();
        };
        let Some(font) = &mut self.font else {
            return Vec::new();
        };
        font.begin_frame(1.);
        if !self.laid.as_ref().is_some_and(|cache| {
            cache.size == size && cache.aspect == aspect && cache.generation == font.generation
        }) {
            self.laid = Some(Laid {
                size,
                aspect,
                generation: font.generation,
                draws: layout(font, self.path, text, size, aspect, clip),
            });
        }
        draws.extend_from_slice(&self.laid.as_ref().unwrap().draws);
        font.take_uploads().1
    }
}

fn layout(
    font: &UiFontAtlas,
    path: &str,
    text: &str,
    size: (u32, u32),
    aspect: f32,
    clip: [f32; 4],
) -> Vec<Draw> {
    let (w, h) = (size.0 as f32, size.1 as f32);
    if w <= 0. || h <= 0. {
        return Vec::new();
    }
    // Unlike the bar, the tip's wrap width and baseline use window coordinates.
    let width = (515. / 1024.) * w / aspect;
    let x = ((w - width) * 0.5).floor();
    let bottom = h - ((0.1 + (1. - aspect).max(0.) * 0.5) * h).floor();
    let dx = (w * 0.001).round();
    let dy = (h * 0.001).round();
    let spec = FontSpec {
        path: Some(path),
        height: Some(h * 0.018),
        outline: Outline::None,
        monochrome: false,
        spacing: h * 0.005,
        shadow_x: dx,
        alpha_gradient: None,
        non_space_wrap: false,
        max_lines: 0,
    };
    let justify = Justify {
        h: JustifyH::Left,
        v: JustifyV::Bottom,
    };
    let text = text.trim_end_matches(['\r', '\n']);
    let mut engine = font.lock();
    let glyphs = |engine: &mut _, left, bottom, color| {
        layout_text_quads(
            engine,
            text,
            Rect::new(left, bottom - h, left + width, bottom),
            color,
            justify,
            0,
            spec,
            TextSeat::Exact,
        )
    };
    let shadow = glyphs(&mut engine, x + dx, bottom + dy, SHADOW);
    let fill = glyphs(&mut engine, x, bottom, COLOR);
    shadow
        .into_iter()
        .map(|q| (q, Some(SHADOW)))
        .chain(fill.into_iter().map(|q| (q, None)))
        .map(|(glyph, tint)| {
            let min = glyph.rect.min;
            let max = glyph.rect.max;
            Draw {
                corners: [
                    [min.x, min.y],
                    [max.x, min.y],
                    [max.x, max.y],
                    [min.x, max.y],
                ],
                uv: glyph.uv.corners,
                colors: [tint.unwrap_or(glyph.color); 4],
                texture: FONT_ATLAS_TEXTURE,
                blend: BlendMode::Blend,
                circular: false,
                desaturated: false,
                clip,
                circle_rect: None,
            }
        })
        .collect()
}
