// Generated from pinned benilla; MIT OR Apache-2.0, Copyright (c) 2026 Sam.
// Regenerate with generate_reference.py; no production implementation is imported.
#![allow(dead_code)]
use std::collections::BTreeMap;
type Entity = u64;
type AnimationNodeIndex = u32;
const FRESH_CLIP_HEAD: f32 = 0.25;
#[derive(Clone, Copy)]
pub(crate) struct TrackSeek {
    node: AnimationNodeIndex,
    seek: f32,
    armed: bool,
}
pub(crate) type TrackMemory = BTreeMap<Entity, TrackSeek>;
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Point {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
impl Point {
    fn distance(self, _: Self) -> f32 {
        0.
    }
}
pub(crate) struct World;
impl World {
    fn translation(&self) -> Point {
        Point::default()
    }
}
pub(crate) struct EventFrame<'a> {
    pub world: &'a World,
}
impl EventFrame<'_> {
    fn point(&self, _: &Event) -> Point {
        Point::default()
    }
}
pub(crate) struct Event {
    pub time: f32,
    pub ident: [u8; 4],
    pub data: u32,
    pub bone: u32,
}
pub(crate) struct AnimClip {
    pub events: Vec<Event>,
    pub anim_id: u16,
    pub duration: f32,
    pub looping: bool,
}
#[derive(Debug)]
pub(crate) struct AnimSoundEvent {
    pub entity: Entity,
    pub ident: [u8; 4],
    pub data: u32,
    pub anim_id: u16,
    pub pos: Option<Point>,
}
pub(crate) struct MessageWriter<'a, T>(pub &'a mut Vec<T>);
impl<T> MessageWriter<'_, T> {
    fn write(&mut self, value: T) {
        self.0.push(value);
    }
}
mod benilla_assets {
    pub mod trace {
        pub fn enabled_for(_: &str) -> bool {
            false
        }
        pub fn line(_: &str, _: &str) {}
    }
}

pub(crate) fn advance_track(
    last: &mut TrackMemory,
    entity: Entity,
    node: AnimationNodeIndex,
    cur: f32,
) -> Option<f32> {
    let was = last.get(&entity).copied().filter(|t| t.node == node);
    last.insert(
        entity,
        TrackSeek {
            node,
            seek: cur,
            armed: was.is_none(),
        },
    );
    let was = was?; // the arm frame itself: recorded, scanned never
    Some(if was.armed && was.seek <= FRESH_CLIP_HEAD {
        -1.0
    } else {
        was.seek
    })
}

pub(crate) fn scan_events(
    clip: &AnimClip,
    entity: Entity,
    prev: f32,
    cur: f32,
    frame: &EventFrame<'_>,
    out: &mut MessageWriter<AnimSoundEvent>,
) {
    if clip.events.is_empty() || cur == prev {
        return;
    }
    let traced = benilla_assets::trace::enabled_for("aev");
    let mut fire = |lo: f32, hi: f32| {
        for e in clip.events.iter() {
            if e.time > lo && e.time <= hi {
                let pos = frame.point(e);
                if traced {
                    benilla_assets::trace::line(
                        "aev",
                        &format!(
                            "{} unit={entity} anim={} key={:.3}s data={} clip={:.3}s{} \
                             bone={} at=[{:.2},{:.2},{:.2}] off={:.2}",
                            String::from_utf8_lossy(&e.ident),
                            clip.anim_id,
                            e.time,
                            e.data,
                            clip.duration,
                            if clip.looping { " loop" } else { "" },
                            e.bone,
                            pos.x,
                            pos.y,
                            pos.z,
                            // Distance from the model's origin; 0 is the model-root fallback.
                            pos.distance(frame.world.translation()),
                        ),
                    );
                }
                out.write(AnimSoundEvent {
                    entity,
                    ident: e.ident,
                    data: e.data,
                    anim_id: clip.anim_id,
                    pos: Some(pos),
                });
            }
        }
    };
    if cur >= prev {
        fire(prev, cur);
    } else {
        fire(prev, clip.duration + 1.0);
        fire(-1.0, cur);
    }
}
