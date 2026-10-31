//! The pure side of the wrap: the reference's line kernel (`0x5c7470`) over a markup line's
//! characters. [`super::measure::wrap_lines`] binds the real width law; the tests run on stubs.

use crate::ui::source_text::markup::ColorRun;

use super::breaks::{is_space, may_break};

/// A hyperlink handle, shared by every run or piece the link's visible text splits into.
type Link = Option<std::sync::Arc<crate::ui::source_text::markup::LinkInfo>>;

/// Two handles name the same link by pointer identity: markup shares one `Arc` per link.
fn same_link(a: &Link, b: &Link) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => std::sync::Arc::ptr_eq(x, y),
        _ => false,
    }
}

/// Append `ch` under `run`'s style, extending the last piece when the style matches: the one place
/// a piece opens, so none is empty.
fn push_char(pieces: &mut Vec<ColorRun>, ch: char, run: &ColorRun) {
    match pieces.last_mut() {
        Some(last) if last.color == run.color && same_link(&last.link, &run.link) => {
            last.text.push(ch);
        }
        _ => pieces.push(ColorRun {
            text: ch.to_string(),
            color: run.color,
            link: run.link.clone(),
            marks: 0,
        }),
    }
}

/// The fit test's bound in device px: the row's width rounded up to a whole pixel, as the line
/// builder takes it (`0x5c752a`-`0x5c7530`, a ceil); a row priced within it fits.
pub fn row_limit(max_width: f32, dpi: f32) -> f32 {
    (max_width * dpi).ceil()
}

/// The width law of a row as it grows, one character at a time: the kernel prices every glyph
/// with its kern and advance against the bound (`0x5c761b`-`0x5c762b`).
pub trait RowPricer {
    /// Open an empty row.
    fn reset(&mut self);
    /// Append `c`; whether it has a glyph. The kernel skips one without (`0x5c759e`-`0x5c75a0`).
    fn push(&mut self, c: char) -> bool;
    /// The row's width so far, its last glyph looking past itself to `next`, the source character
    /// after the row's last one, `None` at the line's end (`0x5c6b70`).
    fn width(&self, next: Option<char>) -> f32;
}

/// One row of a wrapped text.
pub struct Row {
    pub runs: Vec<ColorRun>,
    /// The source character after the row, `None` at a line's end: it prices the row's last glyph
    /// in the justify.
    pub next: Option<char>,
    /// The row was cut mid-run with no break opportunity (`0x5c76ea`).
    pub forced: bool,
    /// Text follows the row, past the whitespace its end skipped.
    pub more: bool,
    /// The index of the row's first element in the text, where a character, a line break and a
    /// code each count one: the cursor the kernel starts it at.
    pub start: usize,
}

/// The rows of a wrapped text, and where the layout ended short of it.
pub struct Laid {
    pub rows: Vec<Row>,
    /// The element index ([`Row::start`]) of the row no byte of which fit, which ended the layout
    /// (`0x5cdddb`, `0x5c22c0`); its row is not in `rows`.
    pub bailed_at: Option<usize>,
}

/// An element of the text: `(char, line, run)`.
type Elem = (char, u32, u32);

/// The run index of a line break, which no run holds.
const BREAK: u32 = u32::MAX;

/// The character of a code (`|c…`, `|r`, a link's): it draws and prices nothing, but the kernel
/// steps over it as a token of its own and a row holding only codes has bytes (`0x5c7580`).
const MARK: char = '\0';

/// The elements of the lines laid end to end: each run's codes, then its characters, and a line
/// break after each line (the last line's is the text's end), read as far as the kernel needs.
struct Text<'a> {
    lines: &'a [Vec<ColorRun>],
    iter: Box<dyn Iterator<Item = Elem> + 'a>,
    buf: Vec<Elem>,
}

impl<'a> Text<'a> {
    fn new(lines: &'a [Vec<ColorRun>]) -> Self {
        let iter = lines.iter().enumerate().flat_map(|(l, line)| {
            let l = l as u32;
            line.iter()
                .enumerate()
                .flat_map(move |(r, run)| {
                    let r = r as u32;
                    (0..run.marks)
                        .map(move |_| (MARK, l, r))
                        .chain(run.text.chars().map(move |c| (c, l, r)))
                })
                .chain(std::iter::once(('\n', l, BREAK)))
        });
        Self {
            lines,
            iter: Box::new(iter),
            buf: Vec::new(),
        }
    }

    fn at(&mut self, i: usize) -> Option<Elem> {
        while self.buf.len() <= i {
            let e = self.iter.next()?;
            self.buf.push(e);
        }
        Some(self.buf[i])
    }

    fn char_at(&mut self, i: usize) -> Option<char> {
        self.at(i).map(|e| e.0)
    }

    /// The character the glyph before `i` looks ahead to: the next one past any codes, none at a
    /// line break (`0x5c6bad`-`0x5c6bba`).
    fn literal_from(&mut self, mut i: usize) -> Option<char> {
        while self.char_at(i) == Some(MARK) {
            i += 1;
        }
        self.char_at(i).filter(|&c| c != '\n')
    }

    /// The runs of `[a, b)`, which `at` has read.
    fn runs(&self, a: usize, b: usize) -> Vec<ColorRun> {
        let mut out = Vec::new();
        for &(c, l, r) in &self.buf[a..b] {
            if c != MARK {
                push_char(&mut out, c, &self.lines[l as usize][r as usize]);
            }
        }
        out
    }

    /// The first index at or after `at` not skipped as whitespace (`0x5c7708`-`0x5c7734`): the
    /// loop reads raw characters, so it crosses line breaks and the next line's indent, and
    /// stops at a code, which is not one.
    fn skip_space(&mut self, mut at: usize) -> usize {
        while self.at(at).is_some_and(|e| is_space(e.0)) {
            at += 1;
        }
        at
    }
}

/// Wrap the `lines` of one text into rows within `limit`, the reference's line kernel
/// (`0x5c7470`) run down the whole text by its caller (`0x5cdd37`...), until `max_rows` are laid.
/// Each row walks glyph by glyph (a code or a character without one is skipped, `0x5c759e`): the
/// pair (previous glyph, this one) asks the classifier ([`may_break`]) for a break before this
/// glyph (`0x5c75db`), then the glyph is priced and, when it passes `limit`, the row ends. It ends
/// at the last break recorded (`0x5c76cc`-`0x5c76e6`), else cut before the glyph that did not
/// fit; the next row opens past the whitespace there. A line break ends a row and is consumed with
/// it (`0x5c764d`); a row of no bytes at all ends the layout (`0x5cdddb`).
///
/// The kernel's carry byte starts set and runs through all the rows: while it is clear, the first
/// break opportunity of a row is not recorded (`0x5c75e4`-`0x5c75f5`). A row cut with no
/// opportunity sets it to `non_space_wrap` (`0x5c76ea`-`0x5c76f5`, the flag `0x40`), so the
/// default leaves the next row without its first one.
pub fn wrap_text<P: RowPricer>(
    lines: &[Vec<ColorRun>],
    limit: f32,
    non_space_wrap: bool,
    max_rows: usize,
    pricer: &mut P,
) -> Laid {
    let mut text = Text::new(lines);
    let mut broke = true;
    let mut rows = Vec::new();
    let mut bailed_at = None;
    let mut start = 0usize;
    while rows.len() < max_rows {
        let Some((first, ..)) = text.at(start) else {
            break;
        };
        if first == '\n' {
            // A blank line takes a row.
            rows.push(Row {
                runs: Vec::new(),
                next: None,
                forced: false,
                more: text.at(start + 1).is_some(),
                start,
            });
            start += 1;
            continue;
        }
        pricer.reset();
        let mut prev: Option<char> = None;
        // The last break opportunity recorded: the character the next row would open on.
        let mut at_break: Option<usize> = None;
        let mut i = start;
        let cut = loop {
            let c = text.char_at(i).expect("a line break ends every line");
            if c == '\n' {
                break None;
            }
            if c == MARK || !pricer.push(c) {
                i += 1;
                continue;
            }
            if may_break(prev, c) {
                if broke || at_break.is_some() {
                    at_break = Some(i);
                }
                broke = true;
            }
            let next = text.literal_from(i + 1);
            if pricer.width(next) > limit {
                break Some(i);
            }
            prev = Some(c);
            i += 1;
        };
        let Some(cut) = cut else {
            // The line's end (`0x5c7744`): the rest is the row, whitespace and all.
            rows.push(Row {
                runs: text.runs(start, i),
                next: None,
                forced: false,
                more: text.at(i + 1).is_some(),
                start,
            });
            start = i + 1;
            continue;
        };
        let (end, forced) = match at_break {
            Some(b) => (b, false),
            None => {
                broke = non_space_wrap;
                (cut, true)
            }
        };
        let after = text.skip_space(end);
        if end == start && (after == start || text.at(after).is_none()) {
            // No byte fits: the builder bails and the layout ends here (`0x5cdddb`), and an
            // empty row with nothing after it is not laid (`0x5cddeb`-`0x5cddf3`).
            bailed_at = Some(start);
            break;
        }
        rows.push(Row {
            runs: text.runs(start, end),
            next: text.char_at(end),
            forced,
            more: text.at(after).is_some(),
            start,
        });
        start = after;
    }
    Laid { rows, bailed_at }
}
