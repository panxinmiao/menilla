//! The font engine as the script VM holds it: the app's half of
//! [`benilla_ui::script::TextMeasure`], so `GetStringWidth` answers inline, as in the reference.
//! It holds the very [`TextEngine`] the render path holds, behind the same lock, and fills only
//! the metrics half ([`TextEngine::ensure_metrics`]). [`measure_request`] is the one measuring
//! body: the batch pass (`ui_script::extract::measure_fontstrings`) and [`AtlasMeasurer`] call it.

use std::sync::{Arc, Mutex};

use benilla_ui::script::{EditBoxAdvanceRequest, MeasureRequest, TextMeasure};

use super::engine::TextEngine;

/// Answer one [`MeasureRequest`] as `(laid_out_w, laid_out_h, natural_w)` in frame-local units. It
/// measures at the drawn raster size, the host's `seam` ([`crate::ui_script::seam_scale`]) times
/// the owner frame's `effective_scale`, and divides that back out: whole-pixel glyph steps do not
/// commute with scaling.
pub fn measure_request(
    e: &mut TextEngine,
    seam: f32,
    r: &MeasureRequest,
) -> (f32, f32, f32) {
    let rs = seam * r.scale;
    let spec = request_spec(r, rs);
    let wrap = r.wrap_width.map(|w| w * rs);
    // `GetStringWidth` answers the unwrapped width (the extent measure `0x5c6940`), its line seeded
    // with the shadow's x offset at the seam alone: `0x772890` leaves `[fs+0x108]` unscaled.
    let natural = super::string_width(e, &r.text, spec, r.shadow_x * seam);
    // Unwrapped, the laid-out width is that same measure (`[fs+0xfc]`).
    let (w, h) = match wrap {
        Some(w) => {
            // `0x7729b0` measures the string `0x771ec0` returns: with `maxLines` the text is cut
            // to that many lines first, and a FontString with no height takes its own from it.
            let cut = (r.max_lines > 0)
                .then(|| super::ellipsize_text(e, &r.text, w, 0.0, spec))
                .flatten();
            super::measure_text(e, cut.as_deref().unwrap_or(&r.text), wrap, spec)
        }
        None => (natural, super::unwrapped_height(e, &r.text, spec)),
    };
    (w / rs, h / rs, natural / rs)
}

/// `r`'s font at the drawn raster size `rs`, the seam times the owner's scale.
fn request_spec(r: &MeasureRequest, rs: f32) -> super::FontSpec<'_> {
    super::FontSpec {
        path: r.font.as_deref(),
        // The render pass's drawn px: `GetStringWidth` and `GetStringHeight` report the drawn
        // size (`0x772890`).
        height: super::drawn_px(r.height, r.text_height, rs),
        // THICK adds 1 px per glyph to the step law (`0x5ca2b0`), so the measure needs it.
        outline: r.outline,
        monochrome: false,
        // The gap between wrapped lines, scaled as the height is (`0x5c2070`).
        spacing: r.spacing * rs,
        // The drawn rows' seed rides the frame scale, as the draw's does (`0x7726a4`).
        shadow_x: r.shadow_x * rs,
        alpha_gradient: None, // alpha never changes metrics
        non_space_wrap: r.non_space_wrap,
        max_lines: r.max_lines,
    }
}

/// The widest of the first `max_pieces` pieces of `r`'s text split at its wrap width, laid out at
/// the size [`measure_request`] measures at. A piece runs from its row's start (`0x5c2430`) to the
/// next one's, the last to the text's end (`0x530884`-`0x5308a8`), so it keeps the whitespace the
/// wrap skipped (`0x5c24fe`); it is measured with `GetStringWidth`'s kernel and seed (`0x772ae0`).
pub fn piece_width(
    e: &mut TextEngine,
    seam: f32,
    r: &MeasureRequest,
    max_pieces: usize,
) -> f32 {
    let rs = seam * r.scale;
    let spec = request_spec(r, rs);
    let wrap = r.wrap_width.map_or(0.0, |w| w * rs);
    let mut starts = super::line_rows(e, &r.text, wrap, spec).0;
    starts.truncate(max_pieces);
    // Kept only when wider, from 0 (`0x53086d`, `0x5308ad`).
    let mut widest = 0.0f32;
    for (i, &at) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(r.text.len());
        let piece = r.text.get(at..end).unwrap_or("");
        let w = super::string_width(e, piece, spec, r.shadow_x * seam);
        if w > widest {
            widest = w;
        }
    }
    widest / rs
}

/// Answer one EditBox advance table as `(cumulative widths, row starts, row pitch)` in screen UI
/// units: measured at the drawn size, the seam times the box's scale, and divided by the seam
/// alone, like the mouse feed. A multi-line box also gets the draw's row starts and pitch. The one
/// body for the extract's round trip and [`AtlasMeasurer`]'s inline answer.
pub fn editbox_advances(
    e: &mut TextEngine,
    seam: f32,
    req: &EditBoxAdvanceRequest,
) -> (Vec<f32>, Vec<usize>, f32) {
    let spec = super::FontSpec {
        path: req.font.as_deref(),
        height: super::drawn_px(req.height, None, seam * req.scale),
        outline: req.outline,
        monochrome: false,
        // A multiline box's row pitch adds the gap (`0x77d161`).
        spacing: req.spacing * seam * req.scale,
        // The draw's row seed, at the box's drawn scale.
        shadow_x: req.shadow_x * seam * req.scale,
        alpha_gradient: None, // alpha never changes metrics
        // A multi-line box's text is nonspacewrap (`0x77a58f`); a single line never wraps.
        non_space_wrap: true,
        max_lines: 0,
    };
    let cum = super::line_advances(e, &req.text, spec)
        .iter()
        .map(|a| a / seam)
        .collect();
    let (rows, cell_h) = match req.wrap_width {
        Some(w) => super::line_rows(e, &req.text, w * seam, spec),
        None => (vec![0], 0.0),
    };
    (cum, rows, cell_h / seam)
}

/// The measurer installed into the VM: the shared engine and the host's screen seam. It answers
/// only for the seam it was built under, so the host installs a fresh one when the seam moves
/// (`ui_script::extract::seat_text_measurer`).
pub struct AtlasMeasurer {
    engine: Arc<Mutex<TextEngine>>,
    seam: f32,
}

impl AtlasMeasurer {
    pub fn new(engine: Arc<Mutex<TextEngine>>, seam: f32) -> Self {
        Self { engine, seam }
    }
}

impl TextMeasure for AtlasMeasurer {
    fn measure(&mut self, req: &MeasureRequest) -> (f32, f32, f32) {
        // Taken and released inside this call: a VM tick can land here, so nothing on the app side
        // may hold the engine lock across one.
        let mut e = self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        measure_request(&mut e, self.seam, req)
    }

    fn editbox_advances(
        &mut self,
        req: &EditBoxAdvanceRequest,
    ) -> Option<(Vec<f32>, Vec<usize>, f32)> {
        let mut e = self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(editbox_advances(&mut e, self.seam, req))
    }

    fn piece_width(&mut self, req: &MeasureRequest, max_pieces: usize) -> Option<f32> {
        let mut e = self
            .engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(piece_width(&mut e, self.seam, req, max_pieces))
    }
}
