// Source bindings/chord.rs::fixed_name; only the keycode type changes.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::KeyName;
use winit::keyboard::KeyCode;
pub(super) fn fixed_name(k: KeyCode) -> Option<KeyName> {
    use KeyCode::*;
    use KeyName::Word;
    Some(match k {
        F1 => Word("F1"),
        F2 => Word("F2"),
        F3 => Word("F3"),
        F4 => Word("F4"),
        F5 => Word("F5"),
        F6 => Word("F6"),
        F7 => Word("F7"),
        F8 => Word("F8"),
        F9 => Word("F9"),
        F10 => Word("F10"),
        F11 => Word("F11"),
        F12 => Word("F12"),
        // On a Mac F13 is print-screen: the Mac key table `0x5bf320` maps keycode `0x69` to
        // `0x212`, `PRINTSCREEN`, and macOS has no PrintScreen keycode.
        #[cfg(target_os = "macos")]
        F13 => Word("PRINTSCREEN"),
        // `IsValidBindingKeyString` accepts `F` + any digits (`0x846c04`) and the Mac table maps
        // keycode `0x6A` to `F16` (`0x30d`). Deviation: the Windows key table stops at `VK_F12`
        // and drops later F-keys; they are named here so a stored `F13`-`F24` can be pressed.
        #[cfg(not(target_os = "macos"))]
        F13 => Word("F13"),
        // On a Mac F14 and F15 are ScrollLock and Pause: keycodes `0x6B` and `0x71` map to
        // `0x210` and `0x211`, which the namer calls `UNKNOWN`, so they stay unbindable there.
        #[cfg(not(target_os = "macos"))]
        F14 => Word("F14"),
        #[cfg(not(target_os = "macos"))]
        F15 => Word("F15"),
        F16 => Word("F16"),
        F17 => Word("F17"),
        F18 => Word("F18"),
        F19 => Word("F19"),
        F20 => Word("F20"),
        F21 => Word("F21"),
        F22 => Word("F22"),
        F23 => Word("F23"),
        F24 => Word("F24"),
        Space => Word("SPACE"),
        Tab => Word("TAB"),
        Enter | NumpadEnter => Word("ENTER"),
        Escape => Word("ESCAPE"),
        Backspace => Word("BACKSPACE"),
        Insert => Word("INSERT"),
        Delete => Word("DELETE"),
        Home => Word("HOME"),
        End => Word("END"),
        PageUp => Word("PAGEUP"),
        PageDown => Word("PAGEDOWN"),
        ArrowUp => Word("UP"),
        ArrowDown => Word("DOWN"),
        ArrowLeft => Word("LEFT"),
        ArrowRight => Word("RIGHT"),
        Numpad0 => Word("NUMPAD0"),
        Numpad1 => Word("NUMPAD1"),
        Numpad2 => Word("NUMPAD2"),
        Numpad3 => Word("NUMPAD3"),
        Numpad4 => Word("NUMPAD4"),
        Numpad5 => Word("NUMPAD5"),
        Numpad6 => Word("NUMPAD6"),
        Numpad7 => Word("NUMPAD7"),
        Numpad8 => Word("NUMPAD8"),
        Numpad9 => Word("NUMPAD9"),
        NumpadAdd => Word("NUMPADPLUS"),
        NumpadSubtract => Word("NUMPADMINUS"),
        NumpadDivide => Word("NUMPADDIVIDE"),
        NumpadMultiply => Word("NUMPADMULTIPLY"),
        NumpadDecimal => Word("NUMPADDECIMAL"),
        // The Mac keypad's `=`: the namer's `0x30c`, and in `IsValidBindingKeyString`'s table.
        NumpadEqual => Word("NUMPADEQUALS"),
        NumLock => Word("NUMLOCK"),
        PrintScreen => Word("PRINTSCREEN"),
        // No ScrollLock or Pause: the namer (`0x4b66b0`) calls `0x210`/`0x211` `UNKNOWN`, and
        // `IsValidBindingKeyString` (`0x4b7890`) has neither name.
        CapsLock => Word("CAPSLOCK"),
        _ => return None,
    })
}
