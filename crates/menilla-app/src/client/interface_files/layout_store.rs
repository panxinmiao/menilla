//! Adapted from Benilla 63167449, ui_layout.rs.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::{AnchorLayout, FrameLayout, LayoutPoint};

/// The screen root as a target in the anchor form, where `GetPoint` answers `nil`.
const SCREEN_TOKEN: &str = "-";

/// The file's header, a `#` line the parser skips.
const HEADER: &str = "\
# benilla window layout: every frame the player has moved or resized, as layout-cache.txt has it.
";

/// Render the cache as [`parse`] reads it, frames in the order the engine hands them; a field
/// the row does not carry has no line, as the writer's flag gates leave it (`0x490f99`,
/// `0x49109f`).
pub(super) fn render(frames: &[FrameLayout]) -> String {
    let mut out = String::from(HEADER);
    for f in frames {
        out.push_str(&format!("Frame: {}\n", f.name));
        let fields = [
            ("FrameLevel", f.level.map(i32::from)),
            ("X", f.x),
            ("Y", f.y),
            ("W", f.width),
            ("H", f.height),
        ];
        for (key, value) in fields {
            if let Some(v) = value {
                out.push_str(&format!("{key}: {v}\n"));
            }
        }
    }
    out
}

/// What a layout file holds.
#[derive(Debug, PartialEq)]
pub(super) enum Layout {
    /// The reference's rect form.
    Rect(Vec<FrameLayout>),
    /// benilla's earlier anchor form, which carries `Point:` lines.
    Anchors(Vec<AnchorLayout>),
}

/// Parse the cache: keys match case-insensitively, and an unknown key costs only its own line. A
/// value reads as `atoi` reads it (`0x64ac60`). The value lines before any `Frame:`, or after one
/// with no name, belong to no frame and are dropped, as the reference applies them to a null frame
/// (`0x4905e6`); a name no frame has drops its lines at the restore the same way.
///
/// Deviation: a record's fields start empty because the reference's parser clears X, Y, W and the
/// level at each `Frame:` (`ebx`, `edi`, `esi`, `[ebp-0x4]` at `0x49045b`–`0x490469`) but not H
/// (`[ebp-0xc]`), so a record with no `H:` takes the one before's; benilla writes `H:` whenever it
/// writes `W:`, so only a hand-edited file reaches the slip, which would size a window from
/// another window's row.
pub(super) fn parse(text: &str) -> Layout {
    if lines(text).any(|(key, _)| key.eq_ignore_ascii_case("Point")) {
        return Layout::Anchors(parse_anchor_form(text));
    }
    let mut out: Vec<FrameLayout> = Vec::new();
    let mut current = false;
    for (key, rest) in lines(text) {
        if key.eq_ignore_ascii_case("Frame") {
            current = !rest.is_empty();
            if current {
                out.push(FrameLayout {
                    name: rest.to_owned(),
                    ..FrameLayout::default()
                });
            }
            continue;
        }
        let Some(frame) = out.last_mut().filter(|_| current) else {
            continue; // no frame owns the line
        };
        let v = atoi(rest);
        if key.eq_ignore_ascii_case("FrameLevel") {
            // Below zero is the parser's "none" (`0x490462`), which the apply skips (`0x4905f0`).
            frame.level = (v >= 0).then(|| u16::try_from(v).unwrap_or(u16::MAX));
        } else if key.eq_ignore_ascii_case("X") {
            frame.x = Some(v);
        } else if key.eq_ignore_ascii_case("Y") {
            frame.y = Some(v);
        } else if key.eq_ignore_ascii_case("W") {
            frame.width = Some(v);
        } else if key.eq_ignore_ascii_case("H") {
            frame.height = Some(v);
        }
    }
    Layout::Rect(out)
}

/// The file's `Key: value` lines, trimmed, with blanks and `#` lines skipped.
fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (key, rest) = line.split_once(':')?;
        Some((key.trim(), rest.trim()))
    })
}

/// C's `atoi`: an optional sign and the leading digits, zero when there are none.
fn atoi(s: &str) -> i32 {
    let (neg, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let n = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, d| {
            (n * 10 + i64::from(d - b'0')).min(i64::from(i32::MAX) + 1)
        });
    let n = if neg { -n } else { n };
    n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The anchor form: `W:`, `H:` and one `Point: <point> <relativeTo> <relativePoint> <x> <y>` line
/// per anchor, `-` for the screen root. A malformed `Point:` costs only its own line.
fn parse_anchor_form(text: &str) -> Vec<AnchorLayout> {
    let mut out: Vec<AnchorLayout> = Vec::new();
    let mut current = false;
    for (key, rest) in lines(text) {
        if key.eq_ignore_ascii_case("Frame") {
            current = !rest.is_empty();
            if current {
                out.push(AnchorLayout {
                    name: rest.to_owned(),
                    width: 0.0,
                    height: 0.0,
                    points: Vec::new(),
                });
            }
            continue;
        }
        let Some(frame) = out.last_mut().filter(|_| current) else {
            continue;
        };
        if key.eq_ignore_ascii_case("W") {
            frame.width = rest.parse().unwrap_or(0.0);
        } else if key.eq_ignore_ascii_case("H") {
            frame.height = rest.parse().unwrap_or(0.0);
        } else if key.eq_ignore_ascii_case("Point") {
            let f: Vec<&str> = rest.split_whitespace().collect();
            if f.len() != 5 {
                log::warn!("layout: malformed Point line ignored: {key}: {rest}");
                continue;
            }
            let (Ok(x), Ok(y)) = (f[3].parse::<f32>(), f[4].parse::<f32>()) else {
                log::warn!("layout: Point line with unparsable offsets ignored: {key}: {rest}");
                continue;
            };
            frame.points.push(LayoutPoint {
                point: f[0].to_owned(),
                relative_to: (f[1] != SCREEN_TOKEN).then(|| f[1].to_owned()),
                relative_point: f[2].to_owned(),
                x,
                y,
            });
        }
    }
    out
}
