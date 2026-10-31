// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The per-OS text-editing keymap: a keypress and modifiers to an engine [`EditAction`] or a
//! host-side clipboard operation. The Windows/Linux table is the reference's key handler
//! (`0x77b160`: Ctrl+arrows by word, Ctrl+HOME/END to the text's edge, Ctrl+A/C/X/V, the Emacs
//! set Ctrl+B/F/D/W/U/K/P/N, Ctrl/Shift+Insert, Shift+Delete).
//! Deviation: macOS takes the Cocoa text-field chords for Cmd and Option, because editing follows
//! each OS's own text fields. Ctrl is its own key there, and its letters and word deletes are the
//! reference's.

use benilla_ui::script::{EditAction, EditUnit};
use winit::keyboard::KeyCode;

use super::KeyName;

/// The modifier snapshot a chord is read against; `sup` is Cmd on macOS, the OS key elsewhere.
#[derive(Clone, Copy, Default)]
pub(crate) struct Mods {
    pub(crate) shift: bool,
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) sup: bool,
}

/// What a keypress means for the focused box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Chord {
    /// A semantic edit for `UiScript::editbox_action`.
    Edit(EditAction),
    /// Copy the selection to the OS clipboard (`UiScript::editbox_copy` + host write).
    Copy,
    /// Copy, then delete the selection.
    Cut,
    /// Paste the OS clipboard (host read + `UiScript::paste`).
    Paste,
}

/// What `key`, which the layout names `name`, means under `m`; `None` falls through to character
/// input.
pub(crate) fn chord(key: KeyCode, name: Option<KeyName>, m: Mods, mac: bool) -> Option<Chord> {
    // The keys the layout names A, C, X and V under Cmd on a Mac, and the reference's Ctrl set
    // under Ctrl on both: the reference's handler switches on the key's code (`0x77b1fb`), the
    // name its bindings use, so on AZERTY select-all is the key labelled A. `!m.alt` excludes
    // AltGr on the PC, which arrives as Ctrl+Alt and types letters on European layouts (Polish
    // AltGr+A is `ą`), and Option on a Mac likewise; Cmd+Ctrl is no Ctrl chord there. Must agree
    // with the char-input branch in `input.rs`, which types nothing for a Ctrl or Cmd letter.
    if let Some(KeyName::Char(letter)) = name {
        if mac && m.sup {
            if let Some(chord) = clipboard_letter(letter) {
                return Some(chord);
            }
        } else if m.ctrl && !m.alt {
            if let Some(chord) = clipboard_letter(letter).or_else(|| ctrl_letter(letter, m)) {
                return Some(chord);
            }
        }
    }
    if mac {
        chord_mac(key, m)
    } else {
        chord_pc(key, m)
    }
}

/// Select-all and the clipboard: A, C, X and V of the jump table at `0x77b69c`.
fn clipboard_letter(letter: char) -> Option<Chord> {
    match letter {
        'A' => Some(Chord::Edit(EditAction::SelectAll)),
        'C' => Some(Chord::Copy),
        'X' => Some(Chord::Cut),
        'V' => Some(Chord::Paste),
        _ => None,
    }
}

/// The Emacs-style Ctrl+letter arms, the rest of the jump table at `0x77b69c` (letters
/// `0x77b6cc`; every other letter does nothing, `0x77b35e`). Each arm tests Ctrl alone
/// (`0x41f8f0(1)`), so Shift reaches only B and F, as the extend flag of the arrows' own helpers.
fn ctrl_letter(letter: char, m: Mods) -> Option<Chord> {
    use EditUnit::{Char, Word};
    let edit = |action| Some(Chord::Edit(action));
    match letter {
        // Back and forward a character (`0x77c870`, `0x77c750`).
        'B' | 'F' => edit(EditAction::Move {
            unit: Char,
            back: letter == 'B',
            extend: m.shift,
        }),
        // The selection or the character after the caret (`0x77c2e0`), as Delete does.
        'D' => edit(EditAction::Delete {
            unit: Char,
            back: false,
        }),
        // The selection or the spaces and the word before the caret (`0x77c3f0`), as Ctrl+Backspace.
        'W' => edit(EditAction::Delete {
            unit: Word,
            back: true,
        }),
        // To the text's start and end (`0x77c4a0`, `0x77c4d0`).
        'U' | 'K' => edit(EditAction::DeleteToEdge {
            back: letter == 'U',
        }),
        // The history line before and after (`0x77d030`, `0x77cfd0`), multi-line boxes included.
        'P' | 'N' => edit(EditAction::History {
            older: letter == 'P',
        }),
        _ => None,
    }
}

/// macOS, the Cocoa text-field chords: Option+Left/Right is a word and Cmd+Left/Right the line's
/// edge; Cmd+Up/Down and Shift+Up/Down go to the text's edge, and Up/Down, plain or with Option,
/// move a row, or recall history in a single-line box. Ctrl is the reference's: its letters are in
/// [`chord`], and Ctrl+Backspace/Delete delete a word (`0x77c3f0`, `0x77c310`). Ctrl+Left/Right
/// (Spaces) and Ctrl+Up/Down (Mission Control) are the OS's: the first stay a character step and
/// the second unbound.
fn chord_mac(key: KeyCode, m: Mods) -> Option<Chord> {
    use EditUnit::{Char, Edge, Line, Row, Word};
    let mv = |unit, back| {
        Some(Chord::Edit(EditAction::Move {
            unit,
            back,
            extend: m.shift,
        }))
    };
    let del = |unit, back| Some(Chord::Edit(EditAction::Delete { unit, back }));
    match key {
        KeyCode::ArrowLeft | KeyCode::ArrowRight => {
            let back = key == KeyCode::ArrowLeft;
            if m.sup {
                mv(Line, back)
            } else if m.alt {
                mv(Word, back)
            } else {
                mv(Char, back)
            }
        }
        // Cmd+Up/Down go to the text's start or end and Shift+Up/Down select to it, as a Cocoa
        // text field's do. Option is the reference's Alt, which its UP and DOWN arms do not read
        // (`0x77b64e`, `0x77b675`), and the one modifier that keeps the arrows in an alt-arrow box
        // (`0x77b1b3`): the chat box's history recall.
        KeyCode::ArrowUp | KeyCode::ArrowDown => {
            let back = key == KeyCode::ArrowUp;
            if m.sup || m.shift {
                mv(Edge, back)
            } else if m.ctrl {
                None
            } else {
                mv(Row, back)
            }
        }
        KeyCode::Home => mv(Edge, true),
        KeyCode::End => mv(Edge, false),
        KeyCode::Backspace => {
            if m.sup {
                del(Edge, true)
            } else if m.alt || m.ctrl {
                del(Word, true)
            } else {
                del(Char, true)
            }
        }
        KeyCode::Delete => {
            if m.sup {
                del(Edge, false)
            } else if m.alt || m.ctrl {
                del(Word, false)
            } else {
                del(Char, false)
            }
        }
        _ => None,
    }
}

/// Windows/Linux: the reference's chords (`0x77b160`); its Ctrl+letter arms are [`ctrl_letter`].
fn chord_pc(key: KeyCode, m: Mods) -> Option<Chord> {
    use EditUnit::{Char, Edge, Line, Row, Word};
    let mv = |unit, back| {
        Some(Chord::Edit(EditAction::Move {
            unit,
            back,
            extend: m.shift,
        }))
    };
    let del = |unit, back| Some(Chord::Edit(EditAction::Delete { unit, back }));
    match key {
        // Ctrl picks the word helper, as the reference forks on its Ctrl test `0x41f8f0(1)`.
        KeyCode::ArrowLeft | KeyCode::ArrowRight => {
            let back = key == KeyCode::ArrowLeft;
            if m.ctrl {
                mv(Word, back)
            } else {
                mv(Char, back)
            }
        }
        // UP/DOWN read only Shift, as the extend flag (`0x77b65d`, `0x77b684`): a row in a
        // multi-line box, history in a single-line one.
        KeyCode::ArrowUp | KeyCode::ArrowDown if !m.sup => mv(Row, key == KeyCode::ArrowUp),
        // HOME/END stop at a newline; Ctrl goes to the text's edge (`0x77b49e`, `0x77b4de`).
        KeyCode::Home | KeyCode::End => mv(if m.ctrl { Edge } else { Line }, key == KeyCode::Home),
        KeyCode::Backspace => {
            if m.ctrl {
                del(Word, true)
            } else {
                del(Char, true)
            }
        }
        // Shift is tested before Ctrl (`0x77b56e`), so Ctrl+Shift+Delete cuts too.
        KeyCode::Delete => {
            if m.shift {
                Some(Chord::Cut)
            } else if m.ctrl {
                del(Word, false)
            } else {
                del(Char, false)
            }
        }
        // The reference's other CUA mirrors: Ctrl+Insert copies, Shift+Insert pastes.
        KeyCode::Insert if m.ctrl => Some(Chord::Copy),
        KeyCode::Insert if m.shift => Some(Chord::Paste),
        _ => None,
    }
}
