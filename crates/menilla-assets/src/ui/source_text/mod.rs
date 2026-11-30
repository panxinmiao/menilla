//! Text rendering for `QuadContent::Text`: an on-demand glyph cache over the client's own TTFs,
//! shaped through `cosmic-text` 0.16 and emitted as [`crate::ui::source_text::UiQuad`]s.
//!
//! Glyphs are shaped one character at a time ([`engine::TextEngine::ensure_char`]) and the pen
//! steps by the reference's law: the advance in whole px plus 1 (`(FT_advance>>6)+1.0` at
//! `0x5d1120`), plus 1 more under a THICK outline (`0x5ca2b0`), and the pair's negative kern, the
//! sum rounded up (`ComputeStep`, `0x5ca2d0`). Advances and kerns come off the face's own tables
//! with FreeType's fixed point (`engine::sfnt`), not the shaper's floats. The four client faces
//! have no ligature or contextual substitution, which `engine::differential_tests` asserts. A width
//! is then a pure function of its characters, so one table answers a measure and a draw, even
//! inside a Lua call.
//!
//! The reference loads every glyph unhinted: both its load-flag words (`0x208a`/`0x20c2`, at
//! `0x5d1324`) carry FreeType's `FT_LOAD_NO_HINTING` (`0x2`), as `FT_Load_Glyph` (`0x7cdb40`) reads
//! it. The measure and the cells both read the unhinted outline: the face's own tables as FreeType
//! scales them (`engine::sfnt`), rasterized 1-bit or smooth as the font's flags say.

mod engine;
mod layout;
mod markup;
mod measurer;
mod outline;
mod pack;

pub use engine::{FontLayoutVersion, UiFontAtlas};
mod backend;
pub mod extract;
pub use backend::{Rect, UiQuad, UvRect};
pub use pack::{CellUpload, SHEET_SIZE};

use benilla_ui::script::Outline;
use benilla_ui::widget::RegionHandle;
pub use measurer::{editbox_advances, AtlasMeasurer};

pub use layout::{
    ellipsize_text, ellipsize_to_fit, layout_text_quads, layout_text_quads_links, line_advances,
    line_origin, line_rows, measure_text, string_width, unwrapped_height, FontSpec, Justify,
    TextSeat, UI_SEAT_NUDGE,
};

/// A glyph quad's cell in the glyph sheet's texels: the `ImageNode::rect` that draws it from a
/// `bevy_ui` node one to one.
pub fn glyph_texels(uv: &crate::ui::source_text::UvRect) -> crate::ui::source_text::Rect {
    let side = pack::SHEET_SIZE as f32;
    let [tl, _, br, _] = uv.corners;
    crate::ui::source_text::Rect::new(tl[0] * side, tl[1] * side, br[0] * side, br[1] * side)
}

/// The text size in logical px of a FontString with no font object: `GameFontNormal`'s 12.
const DEFAULT_FONT_SIZE: f32 = 12.0;

/// The one-to-one raster cap. Every `CSimpleFontString` sets the one-to-one bit (`+0x120` bit
/// `0x200`, ctor `0x770d30` default `0x212`), which only `SetTextHeight` clears (`0x771600`), so it
/// draws at its raster size (getter `0x7727b0(1)`), which is
/// `min(32, max(2, round((height/768)·deviceH)))` (`0x5ca030` → `[CGxFont+0x24c]`): a FontHeight
/// of 32 or more draws 32 px, and nothing in the text pipeline scales to fit.
///
/// Deviation: the cap is 32 logical units, not 32 device px, because the reference's raster-memory
/// ceiling draws all big text at the same 32 device px on a modern display; at the 768-tall design
/// height the two agree. UI FontStrings only: world text (combat labels and nameplates)
/// renders crisp above it, where the reference stretched a 32 px raster.
pub const FONTSTRING_EM_CAP: f32 = 32.0;

/// Apply [`FONTSTRING_EM_CAP`] to a UI FontString's requested height. Render and measure both cap,
/// so `GetStringWidth` reports the width at the capped size, as the reference does (`0x772890`).
pub fn fontstring_em(height: Option<f32>) -> Option<f32> {
    height.map(|h| h.min(FONTSTRING_EM_CAP))
}

/// The drawn pixel height of a UI FontString at `s`, the seam scale `windowH/768`
/// (window height divided by 768) times the owner's effective scale, the UI scale included,
/// under the reference's two size regimes (getter `0x7727b0`): one-to-one, the default, draws the
/// raster size ([`FONTSTRING_EM_CAP`] applied in units), and a `SetTextHeight` size
/// (`text_height`) draws uncapped, the reference magnifying the raster to it (`0x771600` clears bit
/// `0x200`; the drawn em is `round(size/768·deviceH)`).
pub fn drawn_px(font_height: Option<f32>, text_height: Option<f32>, s: f32) -> Option<f32> {
    match text_height {
        Some(t) => Some(t * s),
        None => Some(fontstring_em(font_height).unwrap_or(DEFAULT_FONT_SIZE) * s),
    }
}

// Line pitch has no line-height factor: the reference's `LayoutLines` (`0x5cdc20`) steps
// `px(size) + px(spacing)`, the spacing defaulting to 0. Cosmic buffers take `size` as their line
// height too, unused: every run shapes single-line (`Wrap::None`).

/// The FontString display string, the ellipsis seam's answer, remembered per region. The reference
/// builds it once (`0x771ec0`, into `CGxString+0xf8`) and rebuilds it only when the guard
/// `[fontstring+0x60] & 1` is cleared: by `SetFont` (`0x7715e0`), `SetTextHeight` (`0x771666`),
/// `SetText` (`0x771ea4`) or a resolved-rect size change (`0x768d20`), and a spacing change
/// rebuilds at once (`0x77228f` → `0x7724a0`); nothing per frame reaches `0x771ec0` or `0x7724a0`.
/// This compares those inputs instead of keeping a dirty flag, sizes at the reference's `1e-5`, and
/// not position, as a move rebuilds nothing.
#[derive(Default)]
pub struct EllipsisMemo {
    entries: std::collections::HashMap<RegionHandle, Remembered>,
}

/// Every input [`layout::ellipsize_to_fit`] reads, and its answer.
struct Remembered {
    text: String,
    box_w: f32,
    box_h: f32,
    font: Option<String>,
    height: Option<f32>,
    outline: Outline,
    /// The line gap moves the fit, so it moves the answer.
    spacing: f32,
    /// So do the flag that stops the fit walk and the line limit.
    non_space_wrap: bool,
    max_lines: u32,
    /// The answer; `None` means the text fits and draws raw, also worth remembering.
    display: Option<String>,
}

/// The reference's rect-change tolerance (`0x768d20`): edges moving less than this rebuild nothing.
const RECT_EPS: f32 = 1e-5;

/// Entries past which the map is dropped whole, for handle churn: a `/reload` builds a new frame
/// tree, and the old regions' handles never come back.
const MEMO_CAP: usize = 4096;

impl EllipsisMemo {
    /// The remembered display string for `region`, if none of these inputs moved.
    fn get(
        &self,
        region: RegionHandle,
        text: &str,
        box_w: f32,
        box_h: f32,
        font: &FontSpec,
    ) -> Option<&Option<String>> {
        let e = self.entries.get(&region)?;
        (e.text == text
            && (e.box_w - box_w).abs() < RECT_EPS
            && (e.box_h - box_h).abs() < RECT_EPS
            && e.font.as_deref() == font.path
            && e.height == font.height
            && e.outline == font.outline
            && e.spacing.to_bits() == font.spacing.to_bits()
            && e.non_space_wrap == font.non_space_wrap
            && e.max_lines == font.max_lines)
            .then_some(&e.display)
    }

    fn put(
        &mut self,
        region: RegionHandle,
        text: &str,
        box_w: f32,
        box_h: f32,
        font: &FontSpec,
        display: Option<String>,
    ) {
        if self.entries.len() >= MEMO_CAP {
            self.entries.clear();
        }
        self.entries.insert(
            region,
            Remembered {
                text: text.to_string(),
                box_w,
                box_h,
                font: font.path.map(str::to_string),
                height: font.height,
                outline: font.outline,
                spacing: font.spacing,
                non_space_wrap: font.non_space_wrap,
                max_lines: font.max_lines,
                display,
            },
        );
    }
}

/// [`EllipsisMemo`]'s invalidation set, the reference's: a hit after an input moved would draw a
/// stale string, so each input gets its own test.

/// Open the original four client faces directly from the shared MPQ chain.
pub fn load_chain(chain: std::sync::Arc<benilla_formats::Chain>) -> anyhow::Result<UiFontAtlas> {
    UiFontAtlas::load(chain, 1.0)
        .ok_or_else(|| anyhow::anyhow!("Original WoW font faces could not be opened"))
}

/// Font transport is shared; the host may supply its explicit localization fallback.
/// Bundled client CJK faces retain priority over an OS or downloaded fallback.
pub fn load_with_fallback(
    data: &std::path::Path,
    fallback: Option<(String, Vec<u8>)>,
) -> anyhow::Result<UiFontAtlas> {
    let chain = std::sync::Arc::new(benilla_formats::Chain::open(data)?);
    let bundled = [
        r"Fonts\ARKai_T.TTF",
        r"Fonts\ARKai_C.TTF",
        r"Fonts\ARHei.TTF",
    ]
    .into_iter()
    .find_map(|path| chain.read(path).ok().map(|bytes| (path.to_owned(), bytes)));
    let atlas = load_chain(chain)?;
    if let Some((label, bytes)) = bundled.or(fallback) {
        atlas.lock().register_fallback(bytes, &label);
    }
    Ok(atlas)
}
