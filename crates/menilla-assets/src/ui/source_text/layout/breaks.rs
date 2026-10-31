//! The line-break classifier of the reference's line kernel (`0x5c7780`): whether a line may break
//! between two characters. [`super::wrap`] asks it about each glyph pair.

/// The reference's `iswspace` (`0x74006f` → `0x7458e4`) of a code point's low 16 bits. Below
/// U+0100 it reads the CRT's ctype table: `0x09`-`0x0d` and `0x20` (U+00A0 is none). From U+0100 it
/// defers to Windows' `GetStringTypeW` CT_CTYPE1 (`0x745918` → `0x413ed3`), whose C1_SPACE code
/// points above are U+1680, U+2000-U+200A, U+2028, U+2029, U+202F, U+205F and U+3000.
pub fn is_space(c: char) -> bool {
    matches!(
        c as u32 & 0xffff,
        0x09..=0x0d | 0x20 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000
    )
}

/// Whether a line may break between `prev` and `cur` (`0x5c7780(prev, cur)`), tested in the
/// reference's order. `None` is the kernel's 0, a glyph with nothing before it on the line:
/// - after `-`, `:` or `/`, whatever follows (`0x5c778e`, `0x5c779b`, `0x5c77a8`);
/// - never right after whitespace (`0x5c77c3`), always before it (`0x5c77d4`);
/// - never after an opening bracket or quote ([`is_opener`], from `0x5c77e8`) or before a closing
///   mark ([`is_closer`], from `0x5c7814`);
/// - before a character of the East Asian ranges, Hangul, CJK, compatibility and the half and
///   full width forms (`0x5c7974`-`0x5c79cc`);
/// - else not.
pub fn may_break(prev: Option<char>, cur: char) -> bool {
    let Some(prev) = prev else {
        return false; // 0x5c7785
    };
    if matches!(prev, '-' | ':' | '/') {
        return true;
    }
    if is_space(prev) {
        return false;
    }
    if is_space(cur) {
        return true;
    }
    if is_opener(prev) || is_closer(cur) {
        return false;
    }
    matches!(
        cur as u32,
        0x1100..=0x11ff | 0x3000..=0xd7af | 0xf900..=0xfaff | 0xff00..=0xff9f | 0xffa0..=0xffdc
    )
}

/// No break after these (the tree at `0x5c77e8` and the table at `0x5c7acc`).
pub fn is_opener(c: char) -> bool {
    matches!(
        c,
        '$' | '('
            | '['
            | '\\'
            | '{'
            | '\u{2018}'
            | '\u{201c}'
            | '\u{2035}'
            | '\u{3008}'
            | '\u{300a}'
            | '\u{300c}'
            | '\u{300e}'
            | '\u{3010}'
            | '\u{3014}'
            | '\u{301d}'
            | '\u{fe59}'
            | '\u{fe5b}'
            | '\u{fe5d}'
            | '\u{ff04}'
            | '\u{ff08}'
            | '\u{ff3b}'
            | '\u{ff5b}'
            | '\u{ffe1}'
            | '\u{ffe5}'
            | '\u{ffe6}'
    )
}

/// No break before these (the tree at `0x5c7814` and the tables at `0x5c7a2c`, `0x5c7bb4`,
/// `0x5c7bd8`, `0x5c7bf0` and `0x5c7ca8`).
pub fn is_closer(c: char) -> bool {
    matches!(
        c,
        '!' | '%' | ')' | ',' | '.' | ':' | ';' | '?' | ']' | '}' | '\u{b0}' | '\u{b7}'
            | '\u{2013}' | '\u{2014}' | '\u{2019}' | '\u{201d}' | '\u{2022}' | '\u{2026}'
            | '\u{2027}' | '\u{2032}' | '\u{2033}' | '\u{2103}' | '\u{3001}' | '\u{3002}'
            | '\u{3009}' | '\u{300b}' | '\u{300d}' | '\u{300f}' | '\u{3011}' | '\u{3015}'
            | '\u{301e}' | '\u{30fc}' | '\u{fe30}' | '\u{fe50}'..='\u{fe52}'
            | '\u{fe54}'..='\u{fe57}' | '\u{fe5a}' | '\u{fe5c}' | '\u{fe5e}' | '\u{ff01}'
            | '\u{ff05}' | '\u{ff09}' | '\u{ff0c}' | '\u{ff0e}' | '\u{ff1a}' | '\u{ff1b}'
            | '\u{ff1f}' | '\u{ff3d}' | '\u{ff5d}' | '\u{ff70}' | '\u{ff9e}' | '\u{ff9f}'
            | '\u{ffe0}'
    )
}
