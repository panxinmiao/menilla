"""Extract the pinned creature event scanner for an independent backend oracle.

The two algorithm bodies are copied byte-for-byte from Git. Only Bevy storage,
world-point and diagnostic sinks are replaced by test-local, deterministic types.
No production Myth scanner or event crossing implementation is read.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

PIN = "7a403d0506fc4958f9aedb1f358d8032e3720240"
SOURCE = "crates/benilla-app/src/creature_anim/events.rs"
HERE = Path(__file__).resolve().parent


def item(text, marker):
    start = text.index(marker)
    brace = text.index("{", start)
    depth = 1
    end = brace + 1
    while depth:
        depth += (text[end] == "{") - (text[end] == "}")
        end += 1
    return text[start:end]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", type=Path, required=True)
    args = parser.parse_args()
    raw = subprocess.check_output(["git", "-C", str(args.source), "show", f"{PIN}:{SOURCE}"])
    text = raw.decode("utf-8")
    advance = item(text, "pub(crate) fn advance_track(")
    scan = item(text, "pub(crate) fn scan_events(")
    rust = HEADER + advance + "\n\n" + scan + "\n"
    (HERE / "scanner.rs").write_text(rust, encoding="utf-8")
    (HERE / "sources.json").write_text(json.dumps({
        "pin": PIN, "source": SOURCE,
        "git_blob": subprocess.check_output(["git", "-C", str(args.source), "rev-parse", f"{PIN}:{SOURCE}"], text=True).strip(),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "functions": {name: hashlib.sha256(body.encode()).hexdigest() for name, body in [("advance_track", advance), ("scan_events", scan)]},
        "adaptation": "Algorithm bodies unchanged; test-local storage, point and trace sink. Event selection/window/order are original. World position and ECS schedule excluded.",
    }, indent=2) + "\n", encoding="utf-8")


HEADER = '''// Generated from pinned benilla; MIT OR Apache-2.0, Copyright (c) 2026 Sam.
// Regenerate with generate_reference.py; no production implementation is imported.
#![allow(dead_code)]
use std::collections::BTreeMap;
type Entity = u64;
type AnimationNodeIndex = u32;
const FRESH_CLIP_HEAD: f32 = 0.25;
#[derive(Clone, Copy)]
pub(crate) struct TrackSeek { node: AnimationNodeIndex, seek: f32, armed: bool }
pub(crate) type TrackMemory = BTreeMap<Entity, TrackSeek>;
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Point { pub x: f32, pub y: f32, pub z: f32 }
impl Point { fn distance(self, _: Self) -> f32 { 0. } }
pub(crate) struct World;
impl World { fn translation(&self) -> Point { Point::default() } }
pub(crate) struct EventFrame<'a> { pub world: &'a World }
impl EventFrame<'_> { fn point(&self, _: &Event) -> Point { Point::default() } }
pub(crate) struct Event { pub time: f32, pub ident: [u8; 4], pub data: u32, pub bone: u32 }
pub(crate) struct AnimClip { pub events: Vec<Event>, pub anim_id: u16, pub duration: f32, pub looping: bool }
#[derive(Debug)]
pub(crate) struct AnimSoundEvent { pub entity: Entity, pub ident: [u8; 4], pub data: u32, pub anim_id: u16, pub pos: Option<Point> }
pub(crate) struct MessageWriter<'a, T>(pub &'a mut Vec<T>);
impl<T> MessageWriter<'_, T> { fn write(&mut self, value: T) { self.0.push(value); } }
mod benilla_assets { pub mod trace {
    pub fn enabled_for(_: &str) -> bool { false }
    pub fn line(_: &str, _: &str) {}
} }

'''

if __name__ == "__main__":
    main()
