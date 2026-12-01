//! The engine-independent chat subset of pinned Benilla `text_filter.rs`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{Chain, FilterPattern};
use regex::{Regex, RegexSet};
use std::sync::OnceLock;

/// `.rdata 0x806458`: the eight mask bytes, in order.
const MASK_TOKENS: &[u8; 8] = b"!@#$%^&*";

/// The body of the client's word class: the characters with bit `0x10` in the ctype table
/// (`.data 0x873e80`), which PCRE reads as `md->ctypes` (`0x724512`, the default tables `0x873b40`
/// plus `0x340`). ASCII digits, letters and `_`, and Latin-1 `0xC0..=0xFF` without `×` (`D7`),
/// `Þ` (`DE`) and `÷` (`F7`); `ª µ º` (`AA B5 BA`) are not in it. Nothing from `0x100` up is.
const WORD_CLASS: &str = r"0-9A-Z_a-z\x{C0}-\x{D6}\x{D8}-\x{DD}\x{DF}-\x{F6}\x{F8}-\x{FF}";

/// The body of the client's space class: bit `0x01` of the same table, `\t \n \f \r`, the space and
/// `NBSP` (`A0`). Not `\v`, not `NEL`, nothing from `0x100` up.
const SPACE_CLASS: &str = r"\t\n\x0C\r \x{A0}";

/// `\b` over [`WORD_CLASS`]: a word character on exactly one side, the ends of the subject being
/// non-word. `regex` has no look-around and its `\b` is Unicode's (or ASCII's), so this is for
/// `fancy_regex`.
fn boundary() -> String {
    format!("(?:(?<=[{WORD_CLASS}])(?![{WORD_CLASS}])|(?<![{WORD_CLASS}])(?=[{WORD_CLASS}]))")
}

/// One shipped pattern, translated: the `exact` expression, and the `relaxed` one with its word
/// boundaries dropped, which matches wherever `exact` does and cheaply, for the set.
struct Translated {
    exact: String,
    relaxed: String,
    /// `exact` holds a boundary, so only `fancy_regex` can run it.
    bounded: bool,
}

/// One row's matcher: `regex` where the pattern has no word boundary, `fancy_regex` where it has.
enum Matcher {
    Plain(Regex),
    /// Compiled on first use: a `fancy_regex` look-around costs milliseconds to build, and the
    /// set rules out nearly every row before one is asked. The pattern parsed at startup.
    Bounded {
        exact: String,
        re: OnceLock<Option<fancy_regex::Regex>>,
    },
}

impl Matcher {
    fn compile(t: &Translated) -> Result<Self, String> {
        if t.bounded {
            fancy_regex::Expr::parse_tree(&t.exact)
                .map(|_| Matcher::Bounded {
                    exact: t.exact.clone(),
                    re: OnceLock::new(),
                })
                .map_err(|e| e.to_string())
        } else {
            Regex::new(&t.exact)
                .map(Matcher::Plain)
                .map_err(|e| e.to_string())
        }
    }

    /// The first match at or after byte `at`, with the text before `at` still in view of a
    /// boundary, as `pcre_exec`'s start offset leaves it. A backtracking limit counts as no match,
    /// as an error from `pcre_exec` does.
    fn find_at(&self, subject: &str, at: usize) -> Option<(usize, usize)> {
        match self {
            Matcher::Plain(re) => re.find_at(subject, at).map(|m| (m.start(), m.end())),
            Matcher::Bounded { exact, re } => re
                .get_or_init(|| {
                    fancy_regex::Regex::new(exact)
                        .inspect_err(|e| log::warn!("text filter expression {exact:?}: {e}"))
                        .ok()
                })
                .as_ref()?
                .find_from_pos(subject, at)
                .ok()
                .flatten()
                .map(|m| (m.start(), m.end())),
        }
    }

    fn is_match(&self, subject: &str) -> bool {
        self.find_at(subject, 0).is_some()
    }
}

/// One compiled list: the set for the cheap pass beside the matchers, in list order.
struct PatternList {
    /// Over the `relaxed` expressions: a superset of the rows that match.
    set: RegexSet,
    each: Vec<Matcher>,
}

impl PatternList {
    /// Compile a list, skipping and naming a row that fails, as `0x6c94cf` does.
    fn compile(rows: &[FilterPattern], list: &str) -> Self {
        let mut patterns = Vec::with_capacity(rows.len());
        let mut each = Vec::with_capacity(rows.len());
        for row in rows {
            let translated = translate(&row.pattern);
            match Matcher::compile(&translated) {
                Ok(m) => {
                    patterns.push(translated.relaxed);
                    each.push(m);
                }
                Err(e) => log::warn!(
                    "skipping {list} expression {:?} (record ID {}): {e}",
                    row.pattern,
                    row.id
                ),
            }
        }
        // Built from the strings that compiled, so it agrees with `each`.
        let set = RegexSet::new(&patterns).unwrap_or_else(|e| {
            log::error!("{list}: the pattern set would not build ({e}) — the filter is off");
            RegexSet::empty()
        });
        PatternList { set, each }
    }

    fn len(&self) -> usize {
        self.each.len()
    }

    /// The rows that may match `subject`, already folded by [`ascii_lower`], in list order: the
    /// set's candidates, which a bounded row still has to confirm.
    fn candidates(&self, subject: &str) -> Vec<usize> {
        self.set.matches(subject).iter().collect()
    }

    /// Whether any row matches `subject`, already folded by [`ascii_lower`].
    fn any(&self, subject: &str) -> bool {
        self.len() != 0
            && self
                .set
                .matches(subject)
                .iter()
                .any(|p| match &self.each[p] {
                    Matcher::Plain(_) => true,
                    bounded => bounded.is_match(subject),
                })
    }
}

/// Translate one shipped PCRE pattern to `regex`/`fancy_regex`: `\<`, `\>` and `\b` become a
/// boundary over the client's word class and `\s` its space class, other escapes stay verbatim
/// (never lowercased: `\S` is not `\s`), and literal ASCII is lowercased. A `\s` inside a bracket
/// class contributes its members; a boundary there is left as written (PCRE's `\b` is a backspace
/// in a class, and no shipped row has one).
fn translate(pattern: &str) -> Translated {
    let mut exact = String::with_capacity(pattern.len());
    let mut relaxed = String::with_capacity(pattern.len());
    let mut bounded = false;
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            match c {
                '[' if !in_class => in_class = true,
                ']' => in_class = false,
                _ => {}
            }
            let c = c.to_ascii_lowercase();
            exact.push(c);
            relaxed.push(c);
            continue;
        }
        match chars.next() {
            // The patched escape table: all three are `\b`.
            Some('<' | '>' | 'b') if !in_class => {
                exact.push_str(&boundary());
                bounded = true;
            }
            Some('s') => {
                let class = if in_class {
                    SPACE_CLASS.to_owned()
                } else {
                    format!("[{SPACE_CLASS}]")
                };
                exact.push_str(&class);
                relaxed.push_str(&class);
            }
            Some(next) => {
                exact.push('\\');
                exact.push(next);
                relaxed.push('\\');
                relaxed.push(next);
            }
            // A trailing backslash is a compile error in PCRE too.
            None => {
                exact.push('\\');
                relaxed.push('\\');
            }
        }
    }
    Translated {
        exact,
        relaxed,
        bounded,
    }
}

/// The reference's ASCII-only `CASELESS` fold, byte-aligned with the original.
fn ascii_lower(text: &str) -> String {
    let mut s = text.to_owned();
    s.make_ascii_lowercase();
    s
}

pub(in crate::client) struct Filters {
    profanity: PatternList,
    spam: PatternList,
    // One rotating token index across the bound chat display inputs.
    mask_index: std::cell::Cell<usize>,
    // The dl=1 callers share masked text (and misses) by exact original spelling, 0x4a1c4f.
    cache: std::cell::RefCell<std::collections::HashMap<String, Option<String>>>,
}

impl Filters {
    pub(super) fn load(chain: &mut Chain) -> Self {
        let profanity = benilla_formats::load_chat_profanity(chain)
            .inspect_err(|e| log::warn!("chat profanity table: {e:#}"))
            .unwrap_or_default();
        let spam = benilla_formats::load_spam_messages(chain)
            .inspect_err(|e| log::warn!("chat spam table: {e:#}"))
            .unwrap_or_default();
        Self {
            profanity: PatternList::compile(&profanity, "chat profanity filter"),
            spam: PatternList::compile(&spam, "chat spam filter"),
            mask_index: std::cell::Cell::new(0),
            cache: Default::default(),
        }
    }

    pub(super) fn is_spam(&self, text: &str) -> bool {
        self.spam.any(&ascii_lower(text))
    }

    pub(in crate::client) fn mask_cached(&self, text: &mut String) {
        if text.is_empty() {
            return;
        }
        if let Some(hit) = self.cache.borrow().get(text.as_str()) {
            if let Some(masked) = hit {
                text.clone_from(masked);
            }
            return;
        }
        let original = text.clone();
        let masked = self.mask(text).then(|| text.clone());
        self.cache.borrow_mut().insert(original, masked);
    }

    /// Source list order and the rotating byte mask.
    pub(in crate::client) fn mask(&self, text: &mut String) -> bool {
        if text.is_empty() || self.profanity.len() == 0 {
            return false;
        }
        let mut changed = false;
        let mut subject = ascii_lower(text);
        let mut candidates = self.profanity.candidates(&subject);
        let mut at = 0;
        while at < candidates.len() {
            let pattern = candidates[at];
            let mut wrote = false;
            let mut cursor = 0;
            while let Some((start, end)) = self.profanity.each[pattern].find_at(&subject, cursor) {
                if start == end {
                    break;
                }
                let at = self.mask_index.get();
                let tokens = MASK_TOKENS.iter().copied().cycle().skip(at);
                let run: String = tokens.take(end - start).map(char::from).collect();
                self.mask_index.set((at + end - start) % MASK_TOKENS.len());
                text.replace_range(start..end, &run);
                subject.replace_range(start..end, &run);
                wrote = true;
                cursor = end;
                if cursor >= subject.len() {
                    break;
                }
            }
            if wrote {
                changed = true;
                candidates = self
                    .profanity
                    .candidates(&subject)
                    .into_iter()
                    .filter(|&candidate| candidate > pattern)
                    .collect();
                at = 0;
            } else {
                at += 1;
            }
        }
        changed
    }
}
