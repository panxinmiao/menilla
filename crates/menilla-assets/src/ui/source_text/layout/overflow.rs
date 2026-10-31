//! The pure side of the FontString overflow law: the height-limit line stack (`CGxString+0x40`)
//! and the ellipsis truncate (`CSimpleFontString` `0x771ec0`). The tests run on stub
//! row counts; [`super::ellipsize_to_fit`] binds the real one.

/// The reference's truncation marker, three ASCII dots (`.rdata 0x800188`), not the `…` glyph.
const ELLIPSIS: &str = "...";

/// Slack on a rect height before the line counts: an auto-height rect is its measured block plus
/// anchor-graph arithmetic, and a stray `1e-4` must not start or lose a line.
const HEIGHT_EPS: f32 = 0.25;

/// How many wrapped lines a `box_h`-tall box draws, the reference's line stack (`0x5cdc20`: stop
/// at `accum ≥ +0x40`, `accum` gaining `size + gap` a line): the smallest `n` with `n·pitch ≥
/// box_h`, never 0, `pitch` being the font height plus the line gap. The render law: fitting by it
/// lets a four-line name overflow a three-line box.
pub fn lines_allowed(box_h: f32, pitch: f32) -> usize {
    (((box_h - HEIGHT_EPS) / pitch).ceil() as usize).max(1)
}

/// How many wrapped lines fit wholly inside a `box_h`-tall box, the ellipsis's law:
/// `GxuFont_GetMaxCharsWithinHeight` (`0x5c21c0`, via `0x44d960`) stops when
/// `boxH + 2⁻²⁰ < accumH + lineH`, `accumH` gaining `lineH + gap` a line (`0x5c22da`), so the
/// largest `n` with `n·size + (n−1)·gap ≤ box_h`: it floors where [`lines_allowed`] ceils. Its 0
/// under one line is never acted on ([`ellipsize_in_box`]). The slack is [`HEIGHT_EPS`], not
/// `2⁻²⁰`: `box_h` is anchor-graph arithmetic, and `12.0 - 1e-6` must not lose a line.
pub fn lines_fitting(box_h: f32, size: f32, gap: f32) -> usize {
    ((box_h + gap + HEIGHT_EPS) / (size + gap)).floor().max(0.0) as usize
}

/// [`ellipsize`] by the fit law ([`lines_fitting`]), chosen here under test as
/// [`super::ellipsize_to_fit`] needs a real atlas. The box first clamps up to one pitch, as
/// `0x771ec0` does with `maxLines` 0 (`boxH := max(boxH, lineH+gap)`, `0x771f9e..0x771faa`), so a
/// box under one line still draws it, like the 36×10 action-button hotkey under a 12 px font.
pub fn ellipsize_in_box<F: FnMut(&str) -> usize>(
    text: &str,
    box_h: f32,
    size: f32,
    gap: f32,
    rows: F,
) -> Option<String> {
    ellipsize(text, lines_fitting(box_h.max(size + gap), size, gap), rows)
}

/// The ellipsis truncate (`0x771ec0`): past `allowed` rows, back off one char at a
/// time (the reference skips UTF-8 continuation bytes) behind [`ELLIPSIS`] until `rows` fits; an
/// empty prefix ships the bare `"..."`. `None`: the text fits and draws raw. The caller owns the
/// gate (a width, and a height or `maxLines`) and the box's height ([`super::ellipsize_text`]).
pub fn ellipsize<F: FnMut(&str) -> usize>(
    text: &str,
    allowed: usize,
    mut rows: F,
) -> Option<String> {
    if rows(text) <= allowed {
        return None;
    }
    let mut cut: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    while let Some(end) = cut.pop() {
        let candidate = format!("{}{ELLIPSIS}", &text[..end]);
        if rows(&candidate) <= allowed {
            return Some(candidate);
        }
    }
    Some(ELLIPSIS.to_string())
}
