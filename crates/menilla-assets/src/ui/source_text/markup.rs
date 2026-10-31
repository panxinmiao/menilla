/// The `|H<link>|h<text>|h` hyperlink a run sits in: the payload (`item:2000:0:0:0`) and the
/// rebuilt markup, `OnHyperlinkClick`'s `arg2`. Every run of the link's text shares one, so spans
/// group by pointer identity.
#[derive(Debug, PartialEq)]
pub struct LinkInfo {
    pub link: String,
    pub markup: String,
}

/// One colour run of a line: its text, its straight-alpha RGBA in 0..1 (as
/// [`crate::ui::source_text::UiQuad::color`]), and its link.
#[derive(Clone)]
pub struct ColorRun {
    pub text: String,
    pub color: [f32; 4],
    pub link: Option<std::sync::Arc<LinkInfo>>,
    /// How many colour, restore and link codes sit just before the text in the raw string (or, on
    /// an empty run, at the line's end): they draw nothing, but the reference's line kernel
    /// steps over each as a token of its own (`0x5c7580`).
    pub marks: u32,
}

/// Resolve `input`'s inline markup, whose grammar is [`benilla_ui::markup`]'s, into lines of
/// [`ColorRun`]s. `|n` breaks the line in every box. The reference skips it in a single-line box
/// (`K & 0x200`, set by `SetMultiLine` at `0x77a5e2`), though its cursor model still parses it; no
/// stock string carries `|n`, and a typed `|` becomes `||` (`0x77c200`).
pub fn parse_markup(input: &str, base_color: [f32; 4]) -> Vec<Vec<ColorRun>> {
    use benilla_ui::markup::TokenKind as T;

    let mut lines: Vec<Vec<ColorRun>> = Vec::new();
    let mut runs: Vec<ColorRun> = Vec::new();
    let mut color = base_color;
    let mut cur = String::new();
    // The open hyperlink: payload, visible text, and the runs flushed under it, which get the
    // `Arc` built at the closing `|h`.
    let mut link: Option<(String, String, Vec<usize>)> = None;
    // The codes seen since the last text, which the next run (or the line's end) carries.
    let mut marks = 0u32;

    for (_, token) in benilla_ui::markup::tokens(input) {
        match token.kind {
            T::Color(rgba) => {
                flush(&mut runs, &mut cur, color, &mut link, &mut marks);
                marks += 1;
                // At the string's alpha: the escape's `AA` is discarded (`0x5c2ab2`) and the
                // emitter patches in the FontString's own (`0x5cceb0`), so a fading link fades.
                color = rgba.to_f32_at(base_color[3]);
            }
            T::ColorReset => {
                flush(&mut runs, &mut cur, color, &mut link, &mut marks);
                marks += 1;
                color = base_color;
            }
            T::LineBreak => {
                end_line(&mut runs, &mut cur, color, &mut link, &mut marks);
                lines.push(std::mem::take(&mut runs));
            }
            T::EscapedPipe => push_visible('|', &mut cur, &mut link),
            T::LinkOpen { payload } => {
                flush(&mut runs, &mut cur, color, &mut link, &mut marks);
                marks += 1;
                link = Some((payload.to_string(), String::new(), Vec::new()));
            }
            T::LinkClose => {
                flush(&mut runs, &mut cur, color, &mut link, &mut marks);
                marks += 1;
                // A close with no open is a stray token: nothing to back-patch, nothing drawn.
                if let Some((payload, visible, idxs)) = link.take() {
                    let info = std::sync::Arc::new(LinkInfo {
                        markup: format!("|H{payload}|h{visible}|h"),
                        link: payload,
                    });
                    for idx in idxs {
                        runs[idx].link = Some(info.clone());
                    }
                }
            }
            T::Char(c) => push_visible(c, &mut cur, &mut link),
        }
    }
    // An unterminated link's runs stay plain text: the `|H` is consumed, the text still shows.
    end_line(&mut runs, &mut cur, color, &mut link, &mut marks);
    lines.push(runs);
    lines
}

/// [`parse_markup`] under the FontString line-count law of `GxuFont_GetTextBlockHeight`
/// (`0x5c2070`): a line's terminating break is consumed with it, so a trailing break opens no line
/// (a `<BR/>` block, `"\n"`, is one blank line), and an empty string is zero lines of height 0.
/// Not the EditBox's law, hence a seam of its own: a multiline EditBox ending in a break shows the
/// empty row its caret sits on, through `line_rows` (`0x77da80`).
pub fn fontstring_lines(input: &str, base_color: [f32; 4]) -> Vec<Vec<ColorRun>> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut lines = parse_markup(input, base_color);
    // A line of codes alone is a line: the kernel lays a row for its bytes (`0x5cddeb`).
    if lines.len() > 1
        && lines
            .last()
            .is_some_and(|l| l.iter().all(|r| r.text.is_empty() && r.marks == 0))
    {
        lines.pop();
    }
    lines
}

/// Accumulate one drawn char into the current run, and into the open link's visible text.
fn push_visible(c: char, cur: &mut String, link: &mut Option<(String, String, Vec<usize>)>) {
    if let Some((_, visible, _)) = link {
        visible.push(c);
    }
    cur.push(c);
}

fn flush(
    runs: &mut Vec<ColorRun>,
    cur: &mut String,
    color: [f32; 4],
    link: &mut Option<(String, String, Vec<usize>)>,
    marks: &mut u32,
) {
    if !cur.is_empty() {
        if let Some((_, _, idxs)) = link {
            idxs.push(runs.len());
        }
        runs.push(ColorRun {
            text: std::mem::take(cur),
            color,
            link: None, // back-patched at the closing |h
            marks: std::mem::take(marks),
        });
    }
}

/// [`flush`] at a line's end: codes with no text after them ride an empty run.
fn end_line(
    runs: &mut Vec<ColorRun>,
    cur: &mut String,
    color: [f32; 4],
    link: &mut Option<(String, String, Vec<usize>)>,
    marks: &mut u32,
) {
    flush(runs, cur, color, link, marks);
    if *marks > 0 {
        runs.push(ColorRun {
            text: String::new(),
            color,
            link: None,
            marks: std::mem::take(marks),
        });
    }
}

/// `input`'s drawn text, as [`parse_markup`] draws it, with the raw byte offset of every boundary:
/// `bounds[k]` is the raw offset before drawn byte `k`, and `bounds.len() == drawn.len() + 1`. The
/// EditBox stores the raw string and draws only its visible text, so its advance table charges
/// escape bytes zero width: a glyph ending at drawn byte `e` files its width at raw `bounds[e]`,
/// just past the glyph and before any escape after it, and `||` draws one byte from two.
pub fn visible_map(input: &str) -> (String, Vec<usize>) {
    use benilla_ui::markup::TokenKind as T;

    let mut drawn = String::new();
    let mut bounds: Vec<usize> = Vec::new();
    let mut last_end = 0usize;
    for (at, token) in benilla_ui::markup::tokens(input) {
        let c = match token.kind {
            T::Char(c) => c,
            T::EscapedPipe => '|',
            T::LineBreak => '\n',
            // Zero-width: no drawn byte, so no boundary of its own.
            T::Color(_) | T::ColorReset | T::LinkOpen { .. } | T::LinkClose => continue,
        };
        // The boundary before this char is where the previous drawn token ended, before any escape
        // in between; a multi-byte char's interior boundaries are its own raw bytes.
        bounds.push(last_end);
        bounds.extend((1..c.len_utf8()).map(|k| at + k));
        last_end = at + token.byte_len;
        drawn.push(c);
    }
    bounds.push(last_end);
    (drawn, bounds)
}
