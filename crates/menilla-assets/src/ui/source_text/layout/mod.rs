//! The emit pass: a laid-out string into [`UiQuad`]s. [`measure`] decides widths, wraps and fits
//! by the same per-character steps at one raster size, so the pen and its sum agree to the bit.

use crate::ui::source_text::Rect;

use benilla_ui::script::{JustifyH, JustifyV, Outline};

use crate::ui::source_text::{UiQuad, UvRect};

use super::engine::{GlyphRef, TextEngine};
use super::markup::{fontstring_lines, ColorRun};

mod breaks;
mod measure;
mod overflow;
mod wrap;

pub use measure::{
    ellipsize_text, ellipsize_to_fit, line_advances, line_origin, line_rows, measure_text,
    string_width, unwrapped_height,
};

/// A rect this narrow is no wrap constraint: an unsized single-point `FontString` resolves to ~0.
const WRAP_MIN_WIDTH: f32 = 1.0;

/// A rect this short is no height limit, never a zero-line box: a single-point rect is ~0 tall.
const HEIGHT_LIMIT_MIN: f32 = 1.0;

/// Which grid a text block's top lands on. The reference snaps every `FontString` to the UI grid
/// ([`snap_block_top`]); benilla's WorldFrame overlays (V-plates, chat bubbles, overhead names)
/// move on the device grid (the host device-pixel snap), where that snap jitters their text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextSeat {
    /// The block top takes [`snap_block_top`]: every interface `FontString`.
    UiGrid,
    /// The block top is exactly where `rect` puts it; only each glyph's device rounding moves it.
    Exact,
}

/// A `FontString`'s `justifyH` and `justifyV`.
#[derive(Clone, Copy)]
pub struct Justify {
    pub h: JustifyH,
    pub v: JustifyV,
}

/// The face and size a `FontString` draws with; `None`s fall back to Friz Quadrata at
/// [`super::DEFAULT_FONT_SIZE`].
#[derive(Clone, Copy)]
pub struct FontSpec<'a> {
    pub path: Option<&'a str>,
    /// The logical height, seam already folded in ([`super::drawn_px`]); the engine rounds it to
    /// whole device pixels ([`TextEngine::ppem`]).
    pub height: Option<f32>,
    /// The glyph outline: it picks the ring-and-fill cell and, for THICK only, the step law's
    /// extra `+1` (`GlyphStepBase` `0x5ca2b0`), so it changes measured width too.
    pub outline: Outline,
    /// The `monochrome` flag: glyphs draw from the 1-bit raster and its bakes
    /// ([`super::outline::mono_cell`]); widths do not change.
    pub monochrome: bool,
    /// The gap between lines in logical px, scaled like [`Self::height`]; the line step adds it
    /// rounded up to a whole device pixel ([`line_gap`]).
    pub spacing: f32,
    /// The drawn shadow's x offset in this spec's px, 0 for none: it seeds each laid-out row's pen
    /// (`0x5cddb1` passes it whenever a shadow is set, `0x5cd650`), so it moves the wrap and the
    /// justify. The draw scales it with the frame (`0x7726a4`: `[fs+0x108]·[fs+0x7c]`).
    pub shadow_x: f32,
    /// The `SetAlphaGradient` reveal `(start, length)`; on the spec, shadows fade with their fill.
    pub alpha_gradient: Option<(f32, f32)>,
    /// `nonspacewrap` (ui flag `0x1000`, the line kernel's flag `0x40`): a force-broken line then
    /// leaves the next its first break opportunity, and the ellipsis fit walk goes on past it
    /// (`0x5c76ea`-`0x5c76f5`, `0x5c22e8`-`0x5c22f5`).
    pub non_space_wrap: bool,
    /// `maxLines` (`+0x128`): the ellipsis fits the text into this many lines, with or without a
    /// height (`0x771f0f`, `0x771f48`-`0x771f61`); 0 for none.
    pub max_lines: u32,
}

/// The step law's bias over the whole-pixel advance ([`TextEngine::step`]): `+1` (glyph rasterizer
/// `0x5d1120`, `out[5]`), or `+2` for THICK, as `GlyphStepBase` (`0x5ca2b0`) tests the THICK flag
/// alone; a NORMAL outline steps like a plain font, though its cell grows.
fn step_extra_of(outline: Outline) -> f32 {
    match outline {
        Outline::Thick => 2.0,
        _ => 1.0,
    }
}

/// The line gap a `spacing` of logical px adds to the line step: whole device pixels, rounded up by
/// the reference's `+0.99999` truncation (`LayoutLines` `0x5cdce4`, the measure `0x5c214b`, the fit
/// walk `0x5c225a`), and none for a spacing of 0 or less.
fn line_gap(spacing: f32, dpi: f32) -> f32 {
    if spacing > 0.0 {
        (spacing * dpi + 0.999_99).trunc() / dpi
    } else {
        0.0
    }
}

/// The block top a UI `FontString` takes: the reference's snap plus [`UI_SEAT_NUDGE`].
fn snap_block_top(y: f32) -> f32 {
    snap_block_top_law(y) + UI_SEAT_NUDGE
}

/// The reference's one vertical anchor snap (`0x5cdf70` at `0x5ce051`): the block top rounds once,
/// and the line ladder and ascender add as integers after it. Rounding in y-up, a half-pixel tie
/// moves the block up: `ceil(y - 0.5)` in y-down, in logical units on the 768-tall design grid.
fn snap_block_top_law(y: f32) -> f32 {
    (y - 0.5).ceil()
}

/// Deviation: every UI text block sits 1 px below the reference's row, because at that row UI text
/// reads high. It moves the drawn ink only: measure, wrap and the Lua metrics never see it, and the
/// message-band scissor in the script host widens by it to admit the ink.
pub const UI_SEAT_NUDGE: f32 = 1.0;

/// `SetAlphaGradient`'s alpha at a character: opaque before `start`, linear to 0 over `length`.
fn gradient_alpha(index: usize, start: f32, length: f32) -> f32 {
    let i = index as f32;
    if i < start {
        1.0
    } else if length > 0.0 && i < start + length {
        1.0 - (i - start) / length
    } else {
        0.0
    }
}

/// One hyperlink's hit rect on one laid-out line (a wrapped link yields one per line), with the
/// payload and full `|H…|h…|h` markup `OnHyperlinkClick(link, markup, button)` receives.
pub struct LinkSpan {
    pub rect: Rect,
    pub link: String,
    pub markup: String,
}

/// Lays out `text` in `rect` (screen px, y-down), one [`UiQuad`] per non-blank glyph, all on the
/// region's `z_key` so push order breaks ties; `|c`/`|r` runs override `base_color`.
pub fn layout_text_quads(
    e: &mut TextEngine,
    text: &str,
    rect: Rect,
    base_color: [f32; 4],
    justify: Justify,
    z_key: u128,
    font: FontSpec,
    seat: TextSeat,
) -> Vec<UiQuad> {
    layout_text::<true>(e, text, rect, base_color, justify, z_key, font, seat, None)
}

/// [`layout_text_quads`], also collecting the [`LinkSpan`]s a message frame's link hit test reads.
pub fn layout_text_quads_links(
    e: &mut TextEngine,
    text: &str,
    rect: Rect,
    base_color: [f32; 4],
    justify: Justify,
    z_key: u128,
    font: FontSpec,
    seat: TextSeat,
    links_out: &mut Vec<LinkSpan>,
) -> Vec<UiQuad> {
    layout_text::<true>(
        e,
        text,
        rect,
        base_color,
        justify,
        z_key,
        font,
        seat,
        Some(links_out),
    )
}

pub(super) fn layout_text<const PAINT: bool>(
    e: &mut TextEngine,
    text: &str,
    rect: Rect,
    base_color: [f32; 4],
    justify: Justify,
    z_key: u128,
    font: FontSpec,
    seat: TextSeat,
    mut links_out: Option<&mut Vec<LinkSpan>>,
) -> Vec<UiQuad> {
    let gradient = font.alpha_gradient;
    let r = measure::resolve(e, &font);
    // One pass fills the caches, as `AllGlyphsCached` (`0x5c9fa0`); the layout below is lookups.
    e.ensure_str(r.face, r.ppem, r.bake, text);
    // Only an uppercase |H token can open a link. Let the normal parser
    // handle escapes, incomplete markup and wrapping whenever it might occur.
    if !PAINT && !text.contains("|H") {
        return Vec::new();
    }
    let e = &*e;
    let dpi = e.dpi();
    let sheet = e.sheet_image();
    // The pen walks device px, the line's origin rounds once, and each glyph adds integers to it,
    // so every edge lands on a device pixel; rounding each glyph's own `f32` sum instead splits
    // half-pixel ties by bearing at a fractional DPI, and a word's letters step.

    // The same lines the measure counted ([`fontstring_lines`]), or a MIDDLE block seats wrong.
    let lines = fontstring_lines(text, base_color);
    if !PAINT && !lines.iter().flatten().any(|run| run.link.is_some()) {
        return Vec::new();
    }
    // THICK ink sits 1 logical px above the plain baseline: the reference's THICK quad shift (-2,
    // `0x5cd0e1`) against its blit's baked seat; NORMAL cancels exactly.
    let thick_rise = f32::from(u8::from(matches!(font.outline, Outline::Thick)));

    // Wrap only within a pinned width; `rect` is in the pen's own space, so no conversion. Each
    // row keeps the source character after it, which prices its last glyph for the justify.
    let mut render_lines: Vec<(Vec<ColorRun>, Option<char>)> = if rect.width() > WRAP_MIN_WIDTH {
        measure::wrap_rows(e, r, &lines, rect.width(), font.non_space_wrap)
    } else {
        lines.into_iter().map(|line| (line, None)).collect()
    };
    // The line stack (`CGxString+0x40` in `0x5cdc20`): a height-pinned rect stops emitting lines
    // once the pitch sum passes it, even for a caller that skips the ellipsis seam.
    // The line step (`LayoutLines` `0x5cdc20`): `px(size) + px(spacing)`.
    let pitch = r.size + r.gap;
    if rect.height() > HEIGHT_LIMIT_MIN {
        render_lines.truncate(overflow::lines_allowed(rect.height(), pitch));
    }

    let mut quads = Vec::new();
    // `justifyV` seats the block in `rect` (`0x5cdf70`): `h = N·S + (N−1)·gap`, the outline's
    // `+2r` only in the atlas cell (`[font+0x178]`), never the block. A degenerate rect keeps the
    // top.
    let block_h = measure::block_height(render_lines.len(), r);
    let v_offset = if rect.height() > f32::EPSILON {
        match justify.v {
            JustifyV::Top => 0.0,
            JustifyV::Middle => (rect.height() - block_h) * 0.5,
            JustifyV::Bottom => rect.height() - block_h,
        }
    } else {
        0.0
    };
    // The first baseline hangs at the face's pixel ascender, `[CGxFont+0x17c] = round(size ·
    // asc/(asc+|desc|))`, as the placement kernel `0x5d1360` sets `baseline = cellTop + ascender`;
    // the FreeType hhea `asc/upem` is not on that path and seats text ~3 px low.
    let ascent_ratio = e.ascent_ratio_of(r.face);
    let baseline_in_cell = (f64::from(r.size) * f64::from(ascent_ratio) + 0.5).floor() as f32;
    let block_top = if seat == TextSeat::UiGrid && rect.height() > f32::EPSILON {
        snap_block_top(rect.min.y + v_offset)
    } else {
        rect.min.y + v_offset
    };
    let mut pen_y = block_top + baseline_in_cell;

    // A glyph laid at line origin 0, pending the justify shift; its offsets are whole device px.
    struct PendingGlyph {
        /// Horizontal offset from the line's rounded origin.
        x_dev: f32,
        /// Vertical offset from the line's rounded baseline.
        y_dev: f32,
        uv: Rect,
        px_w: f32,
        px_h: f32,
        color: [f32; 4],
    }

    // `SetAlphaGradient`'s character index counts drawn characters, markup stripped; it trails the
    // engine's source count by at most the newline count, a frame or two on the reveal's tail.
    let mut char_index: usize = 0;
    for (line, next) in &render_lines {
        // First pass: lay the line at origin 0.
        let mut pending: Vec<PendingGlyph> = Vec::new();
        // The line's link x-ranges, one per link: a link's runs are contiguous.
        let mut line_links: Vec<(std::sync::Arc<super::markup::LinkInfo>, f32, f32)> = Vec::new();
        // The pen in device px: every step is an integer, so the logical width is one division.
        // It walks characters, not a shaped buffer: each glyph steps to the next glyph on the row
        // ([`TextEngine::step`], kerned), across runs, as the line builder's pen does
        // (`0x5ccbe0` → `0x5ca2d0`).
        let mut pen_dev = 0.0f32;
        let row_glyphs: Vec<GlyphRef> = line
            .iter()
            .flat_map(|run| run.text.chars())
            .filter_map(|ch| e.char_cell(r.face, r.ppem, ch))
            .flat_map(|cc| cc.glyphs.iter().copied())
            .collect();
        let mut k = 0usize;
        for run in line {
            if run.text.is_empty() {
                continue;
            }
            let run_x0 = pen_dev / dpi;
            for ch in run.text.chars() {
                let Some(cc) = e.char_cell(r.face, r.ppem, ch) else {
                    // No face shapes it: it draws and steps nothing, as the measure says.
                    char_index += 1;
                    continue;
                };
                let mut color = run.color;
                if let Some((start, length)) = gradient {
                    color[3] *= gradient_alpha(char_index, start, length);
                }
                for g in &cc.glyphs {
                    if PAINT {
                        if let Some(info) = e.cell_for_glyph(r.ppem, r.bake, g) {
                            pending.push(PendingGlyph {
                                x_dev: pen_dev + info.bearing_x,
                                y_dev: g.y_off - info.bearing_top,
                                uv: info.uv,
                                px_w: info.px_w / dpi,
                                px_h: info.px_h / dpi,
                                color,
                            });
                        }
                    }
                    pen_dev += e.step(r.face, r.ppem, r.step_extra, g, row_glyphs.get(k + 1));
                    k += 1;
                }
                char_index += 1;
            }
            if let Some(info) = &run.link {
                match line_links
                    .iter_mut()
                    .find(|(a, _, _)| std::sync::Arc::ptr_eq(a, info))
                {
                    Some((_, _, x1)) => *x1 = pen_dev / dpi,
                    None => line_links.push((info.clone(), run_x0, pen_dev / dpi)),
                }
            }
        }

        // Second pass: shift the line by the justify offset and emit. The offset takes the line
        // builder's width (`0x5c7470` → `0x5cddf9`), not the pen's: the seed, and the last glyph
        // at its ink when nothing follows it in the source line.
        let line_width = || measure::row_width(e, r, line, *next);
        let origin_x = match justify.h {
            JustifyH::Left => rect.min.x,
            JustifyH::Center => rect.min.x + (rect.width() - line_width()) * 0.5,
            JustifyH::Right => rect.max.x - line_width(),
        };
        // The line's rounded device anchors; `thick_rise` (logical px) rounds with the baseline.
        let origin_dev_x = (origin_x * dpi).round();
        let baseline_dev_y = ((pen_y - thick_rise) * dpi).round();
        for g in &pending {
            let gx = (origin_dev_x + g.x_dev) / dpi;
            let gy = (baseline_dev_y + g.y_dev) / dpi;
            quads.push(UiQuad {
                rect: Rect::new(gx, gy, gx + g.px_w, gy + g.px_h),
                z_key,
                texture: Some(sheet.clone()),
                uv: UvRect::from_rect(g.uv),
                color: g.color,
                ..Default::default()
            });
        }
        // Link hit rects cover the glyph cells: one font height down from baseline minus ascender.
        if let Some(out) = links_out.as_deref_mut() {
            let cell_top = pen_y - baseline_in_cell;
            for (info, x0, x1) in line_links.drain(..) {
                out.push(LinkSpan {
                    rect: Rect::new(origin_x + x0, cell_top, origin_x + x1, cell_top + r.size),
                    link: info.link.clone(),
                    markup: info.markup.clone(),
                });
            }
        }
        pen_y += pitch;
    }

    quads
}
