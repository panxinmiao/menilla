//! Pinned631 server NPC text expansion over actual player identity and world states.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::collections::HashMap;
impl WorldStates {
    pub(crate) fn event(&mut self, event: &benilla_protocol::SessionEvent) -> bool {
        match event {
            benilla_protocol::SessionEvent::WorldStates { scope, states } => {
                if let Some((map, area)) = scope {
                    self.init_scope(*map, *area);
                }
                self.write(states);
                true
            }
            benilla_protocol::SessionEvent::Disconnected { .. } => {
                self.values.clear();
                self.scope = None;
                true
            }
            _ => false,
        }
    }
}
/// The unit a `$`-macro expands against: the self player, or a chat line's subject at the
/// reference's four chat sites.
pub(crate) struct Subject {
    pub name: String,
    /// `UNIT_FIELD_BYTES_0` bytes 0 and 1 resolved through `ChrRaces` and `ChrClasses`, at the
    /// client's locale column; empty for an id with no row, which the reference faults on.
    pub race: String,
    pub class: String,
    /// `UNIT_FIELD_BYTES_0` byte 2; `$G` takes the first arm on 0, the second on anything else.
    pub gender: u8,
    /// A player: a unit with the player type bit, or a name-cache record. `$R` and `$C` print any
    /// other unit's name instead (`0x50715d`-`0x50716b`, `0x5071ea`-`0x5071f7`).
    pub player: bool,
}

/// Everything a `$`-token can read; `states` is the reference's global world-state table
/// (`[0xb71ec8]`).
pub(crate) struct MacroContext<'a> {
    /// `None` is the reference's no-subject case.
    pub subject: Option<&'a Subject>,
    pub states: &'a WorldStates,
}

/// Expands the macros in `text`. With no subject every person-token re-emits its `$`, so a name
/// not yet known shows `$N` until the feeds re-substitute.
pub(crate) fn substitute(text: &str, ctx: &MacroContext) -> String {
    substitute_checked(text, ctx).0
}

/// [`substitute`] plus `0x506f70`'s return flag, `true` when no token failed (no subject, or a
/// token outside the set). Panels ignore it; chat must not, since the reference's chat path drops
/// or defers a line rather than show a `$`.
pub(crate) fn substitute_checked(text: &str, ctx: &MacroContext) -> (String, bool) {
    let subject = ctx.subject;
    let mut clean = true;
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // An unaccepted `$5X` loses its digits too.
        let mut j = i + 1;
        while chars.get(j).is_some_and(char::is_ascii_digit) {
            j += 1;
        }
        // On a fail the `$` comes back and the letter is copied as text.
        let mut fail = false;
        match chars.get(j).copied() {
            // Exactly one `\n`, no CR.
            Some('B' | 'b') => {
                out.push('\n');
                i = j + 1;
            }
            // The world-state table (`SMSG_INIT_WORLD_STATES`, `SMSG_UPDATE_WORLD_STATE`); `E`
            // reads the negated key; both render `%d`, and a miss prints "0".
            Some(tok @ ('W' | 'w' | 'E' | 'e')) => {
                // `SStrToInt` over the prefix. No digits reads an uninitialized buffer in the
                // reference; we take key 0, as for an id too wide for a dword.
                let n: u32 = chars[i + 1..j]
                    .iter()
                    .collect::<String>()
                    .parse()
                    .unwrap_or(0);
                let key = if matches!(tok, 'E' | 'e') {
                    n.wrapping_neg()
                } else {
                    n
                };
                out.push_str(&ctx.states.get(key).to_string());
                i = j + 1;
            }
            Some('N' | 'n') => match subject {
                Some(s) => {
                    out.push_str(&s.name);
                    i = j + 1;
                }
                None => fail = true,
            },
            Some(tok @ ('R' | 'r' | 'C' | 'c')) => match subject {
                // A unit that is not a player prints its name, straight to the tail: the
                // lower-casing (`0x5071a3`) is on the table arm only.
                Some(s) if !s.player => {
                    out.push_str(&s.name);
                    i = j + 1;
                }
                Some(s) => {
                    // An id outside the table faults the reference; we emit nothing.
                    let name = if matches!(tok, 'R' | 'r') {
                        s.race.as_str()
                    } else {
                        s.class.as_str()
                    };
                    if tok.is_ascii_lowercase() {
                        out.push_str(&name.to_ascii_lowercase());
                    } else {
                        out.push_str(name);
                    }
                    i = j + 1;
                }
                None => fail = true,
            },
            // `$T` is the PvP rank title, falling back to this gender branch, never lower-cased,
            // when the `PVP_RANK_<rank>_<team>` GlobalString misses. We ship no rank titles, so it
            // always misses.
            Some('G' | 'g' | 'T' | 't') => match subject {
                Some(s) => {
                    let mut k = j + 1;
                    while chars.get(k) == Some(&' ') {
                        k += 1;
                    }
                    match parse_branch(&chars, k) {
                        Some((first, second, end)) => {
                            out.extend(if s.gender == 0 { first } else { second });
                            i = end;
                        }
                        // Malformed: the marker and its spaces go, the argument stays as text.
                        None => i = k,
                    }
                }
                None => fail = true,
            },
            // Not in `B C E G N R T W`, or the string ended on the `$`.
            _ => fail = true,
        }
        if fail {
            out.push('$');
            i = j;
            clean = false;
        }
    }
    (out, clean)
}

/// Whether `text`'s expansion fails with no subject: it holds a person token, or one outside the
/// set. Only such a failure makes the chat path wait on the subject's name (`0x49dac2`). The
/// world-state tokens never refuse, a missing key reading 0 (`0x507537`, `0x507544`, `0x4c5810`),
/// so the empty table answers as the live one would.
pub(crate) fn needs_subject(text: &str) -> bool {
    let states = WorldStates::default();
    let ctx = MacroContext {
        subject: None,
        states: &states,
    };
    !substitute_checked(text, &ctx).1
}

/// Parses a `first:second;` branch body: the two arms and the index past the `;`.
fn parse_branch(chars: &[char], start: usize) -> Option<(&[char], &[char], usize)> {
    let colon = (start..chars.len()).find(|&j| chars[j] == ':' || chars[j] == ';')?;
    if chars[colon] != ':' {
        return None;
    }
    let semi = (colon + 1..chars.len()).find(|&j| chars[j] == ';')?;
    Some((
        trim_spaces(&chars[start..colon]),
        trim_spaces(&chars[colon + 1..semi]),
        semi + 1,
    ))
}

/// Trims leading and trailing `' '` only, as the reference's branch copy does.
fn trim_spaces(arm: &[char]) -> &[char] {
    let start = arm.iter().position(|&c| c != ' ').unwrap_or(arm.len());
    let end = arm.iter().rposition(|&c| c != ' ').map_or(start, |p| p + 1);
    &arm[start..end]
}

/// The live world-state table, keyed and valued by raw wire dwords.
#[derive(Default)]
pub(crate) struct WorldStates {
    values: HashMap<u32, u32>,
    scope: Option<(u32, u32)>,
}

impl WorldStates {
    /// The reference's getter (`0x4c5810`): a missing key reads 0 (`0x4c5867`). Signed, as the
    /// reference prints it through `"%d"`.
    pub(crate) fn get(&self, key: u32) -> i32 {
        self.values.get(&key).copied().unwrap_or(0) as i32
    }

    /// Every pair, unordered, for instruments only (`capture::ProbeBgPlugin`); the reference
    /// never enumerates the table.
    pub(crate) fn pairs(&self) -> impl Iterator<Item = (u32, i32)> + '_ {
        self.values.iter().map(|(&k, &v)| (k, v as i32))
    }

    /// The `(map, area)` of the last init, `[0xb71e84]`/`[0xb71ea8]`; `None` before any init, the
    /// reference's `-1`.
    pub(crate) fn scope(&self) -> Option<(u32, u32)> {
        self.scope
    }

    /// An init's leading half (`0x4c5650`): drops every entry, then records the filter. The caller
    /// applies the pairs after.
    pub(crate) fn init_scope(&mut self, map: u32, area: u32) {
        self.values.clear();
        self.scope = Some((map, area));
    }

    /// Writes `(id, value)` pairs, the reference's setter (`0x4c5870`) for both opcodes. Init's
    /// trailing `(0, 0)` is written as data; a zero value is stored, not deleted (`edx` is never
    /// tested in `[0x4c5870, 0x4c5a31)`); a repeated key overwrites in place (`0x4c58bb`).
    pub(crate) fn write(&mut self, states: &[(u32, u32)]) {
        self.values.extend(states.iter().copied());
    }
}
