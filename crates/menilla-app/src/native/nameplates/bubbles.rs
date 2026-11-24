//! WorldFrame chat-bubble presentation, from pinned Benilla chat_bubble.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::client::{
    chat_bubbles::{Line, RANGE_SQUARED},
    NativeSession,
};
use benilla_ui::script::{BubbleGeometry, BubbleState};
use menilla_world::WorldView;
use myth::{assets::SceneHandle, prelude::*, scene::Frustum};
use std::collections::{BTreeMap, BTreeSet};

const FADE_MS: u64 = 250;

/// The lifetime in ms (`0x4b1810`) over the displayed text: the base, plus the per-word step for
/// each space or tab that ends a word, 2750/750 for others and 1500/500 for the local player. An
/// empty text lasts 0; separators alone, the base.
fn duration_ms(text: &str, is_self: bool) -> u64 {
    if text.is_empty() {
        return 0;
    }
    let (base, per) = if is_self { (1500, 500) } else { (2750, 750) };
    let mut ms = base;
    // Starts as if after a separator, so a leading run adds nothing.
    let mut after_sep = true;
    for b in text.bytes() {
        let sep = b == b' ' || b == b'\t';
        if sep && !after_sep {
            ms += per;
        }
        after_sep = sep;
    }
    ms
}

/// The bubble's copy of the line (`0x4b1600`, into a 0x800-byte buffer): `||` stays escaped for the
/// text's markup parser; any other `|` jumps to the next `[`, or ends the text if there is none;
/// from there the brackets drop, and a `|h` then a `|r` right after the `]` skip. So a link shows
/// its bare name and a colour code with no link after it cuts the line short.
fn sanitize(text: &str) -> String {
    const BUF: usize = 0x800 - 1;
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() && out.len() < BUF {
        if b[i] != b'|' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        if b.get(i + 1) == Some(&b'|') {
            out.extend_from_slice(b"||");
            i += 2;
            continue;
        }
        let Some(open) = b[i..].iter().position(|&c| c == b'[') else {
            break;
        };
        i += open;
        while i < b.len() {
            match b[i] {
                b'[' => i += 1,
                b']' => {
                    i += 1;
                    for skip in [b"|h", b"|r"] {
                        if b[i..].starts_with(skip) {
                            i += 2;
                        }
                    }
                    break;
                }
                c => {
                    out.push(c);
                    i += 1;
                }
            }
        }
    }
    out.truncate(BUF);
    // Cut only at ASCII bytes, so whole characters, but for the buffer cap.
    String::from_utf8_lossy(&out).into_owned()
}

/// `[bubble+0x320]` bit 1: fading in.
const FADING_IN: u8 = 0x1;
/// Bit 2: fading out.
const FADING_OUT: u8 = 0x2;
/// Bit 4: the fade out is the last, at the end of the line's life.
const FINAL: u8 = 0x4;

/// A bubble's fade (`0x4b0ea0`, `0x4b0ee0`, the middle of `0x4b0c30`): the flags, the fade's start
/// time, the frame's alpha byte and its shown bit.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fade {
    flags: u8,
    /// `[bubble+0x33c]`, the current fade's start.
    since: u64,
    /// The frame's alpha byte (`+0xc8`); a new frame starts opaque.
    alpha: u8,
    /// The own-shown bit (`+0xd0`).
    shown: bool,
}

impl Fade {
    /// A line's start (`0x4b17da`, then `0x4b17f7`): the flags reset, then the fade in. The alpha
    /// is a new frame's (`0x7690d2`); a reused frame keeps what its last fade left, which this
    /// does not track, and which matters only to a line whose first frame fades out.
    fn spawn(now: u64) -> Self {
        let mut f = Fade {
            flags: 0,
            since: now,
            alpha: 255,
            shown: true,
        };
        f.fade_in(now);
        f
    }

    /// `0x4b0ea0`: unless fading in or on the last fade out, start fading in and show.
    fn fade_in(&mut self, now: u64) {
        if self.flags & (FADING_IN | FINAL) != 0 {
            return;
        }
        self.flags = (self.flags & !FADING_OUT) | FADING_IN;
        self.since = now;
        self.shown = true;
    }

    /// `0x4b0ee0`: unless on the last fade out, mark it final if asked, and start fading out
    /// unless already.
    fn fade_out(&mut self, now: u64, last: bool) {
        if self.flags & FINAL != 0 {
            return;
        }
        if last {
            self.flags |= FINAL;
        }
        if self.flags & FADING_OUT == 0 {
            self.flags = (self.flags & !FADING_IN) | FADING_OUT;
            self.since = now;
        }
    }

    /// One frame of `0x4b0c30` past its residency gates; `false` when the last fade out ends and
    /// the bubble goes back to the pool.
    fn tick(&mut self, now: u64, in_range: bool, born: u64, duration: u64) -> bool {
        if !in_range {
            if self.alpha != 0 {
                self.fade_out(now, false);
            }
        } else if self.alpha != 255 {
            self.fade_in(now);
        }
        if self.flags & FADING_OUT == 0 && now.saturating_sub(born) > duration + FADE_MS {
            self.fade_out(now, true);
        }
        // `elapsed · 255 / 250`, truncated (`0x4b0d5b`-`0x4b0d68`).
        let ramp = |e: u64| (e * 255 / FADE_MS) as u8;
        let e = now.saturating_sub(self.since);
        if self.flags & FADING_IN != 0 {
            if e > FADE_MS {
                self.alpha = 255;
                self.flags &= !FADING_IN;
            } else {
                self.alpha = ramp(e);
            }
        } else if self.flags & FADING_OUT != 0 {
            if e > FADE_MS {
                if self.flags & FINAL != 0 {
                    return false;
                }
                // An out-of-range fade ends hidden (`0x4b0d95`).
                self.flags &= !(FADING_OUT | FINAL);
                self.shown = false;
            } else {
                self.alpha = 255 - ramp(e);
            }
        }
        true
    }
}

struct Bubble {
    allocation: u64,
    line: u64,
    text: String,
    color: [f32; 3],
    born: u64,
    duration: u64,
    lift: f32,
    fade: Fade,
    depth: Option<f32>,
}

#[derive(Default)]
pub(super) struct DrawnBubbles {
    units: BTreeSet<(u64, u64)>,
    scene: Option<SceneHandle>,
}

#[derive(Default)]
pub(super) struct Bubbles {
    live: BTreeMap<u64, Bubble>,
    stack: Vec<u64>,
    drawn: BTreeSet<(u64, u64)>,
    drawn_scene: Option<SceneHandle>,
    scene: Option<(SceneHandle, u64)>,
    eye: Option<Vec3>,
    next_line: u64,
    #[cfg(test)]
    painted: BTreeSet<u64>,
}

impl Bubbles {
    pub(super) fn swap_drawn(&mut self, witness: &mut DrawnBubbles) {
        std::mem::swap(&mut self.drawn, &mut witness.units);
        std::mem::swap(&mut self.drawn_scene, &mut witness.scene);
    }

    pub(super) fn has_live(&self, guid: u64) -> bool {
        self.live.contains_key(&guid)
    }

    #[cfg(test)]
    pub(super) fn shows(&self, guid: u64) -> bool {
        self.painted.contains(&guid)
    }

    pub(super) fn capture(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &NativeSession,
        covered: bool,
    ) {
        self.drawn.clear();
        self.drawn_scene = None;
        let Some(world) = world.filter(|_| !covered) else {
            return;
        };
        let Some(ui) = session.world_ui.as_ref() else {
            return;
        };
        if self.live.is_empty()
            && ui
                .script
                .cvar_int("ChatBubbles")
                .is_some_and(|value| value == 0)
            && ui
                .script
                .cvar_int("ChatBubblesParty")
                .is_none_or(|value| value == 0)
        {
            return;
        }
        let Some(projection) = world.client_camera_projection(engine, engine.size()) else {
            return;
        };
        let objects = session.objects();
        let Some(here) = objects
            .active_player()
            .and_then(|guid| objects.object(guid)?.pose())
        else {
            return;
        };
        let from = Vec3::from_array(here.position);
        let frustum = Frustum::from_matrix(projection.view_projection);
        self.drawn_scene = Some(world.client_actor_scene_handle());
        for (guid, object) in objects.objects() {
            if !object.is_unit() {
                continue;
            }
            let Some(pose) = object.pose() else {
                continue;
            };
            if from.distance_squared(Vec3::from_array(pose.position)) < RANGE_SQUARED
                && world
                    .client_nameplate_drawn_body(engine, guid, object.allocation, &frustum)
                    .is_some()
            {
                self.drawn.insert((guid, object.allocation));
            }
        }
    }

    pub(super) fn sync(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &mut NativeSession,
        covered: bool,
        elapsed: f64,
    ) {
        let lines = session.drain_chat_bubbles();
        let scene = world
            .zip(session.world_ui.as_ref())
            .map(|(world, ui)| (world.client_actor_scene_handle(), ui.script.session()));
        let scene_changed = self.scene != scene;
        if scene_changed {
            self.scene = scene;
            self.live.clear();
            self.stack.clear();
            self.eye = None;
        }
        #[cfg(test)]
        self.painted.clear();
        let Some(world) = world else {
            return;
        };
        let Some(ui) = session.world_ui.as_ref() else {
            return;
        };
        if !scene_changed && self.live.is_empty() && lines.is_empty() {
            return;
        }
        let screen = ui.source_screen();
        let dpi = ui.font_atlas.dpi().max(f32::MIN_POSITIVE);
        let size = screen.size / dpi;
        let seam = size.y / 768.;
        if seam <= 0. {
            return;
        }
        let basis = menilla_world::ui::nameplates::plate_basis(size);
        let gx = |value: f32| (basis * value).round();
        let geometry = BubbleGeometry {
            border: gx(benilla_ui::screencoord::LayoutUnits::from_aspect(screen.aspect).store(16.))
                .max(1.)
                / seam,
            margin: gx(0.01) / seam,
            wrap_cap: gx(0.2) / seam,
            text_height: gx(0.01).min(32.) / seam,
            device_px: seam * dpi,
        };
        let projection = world.client_camera_projection(engine, engine.size());
        let now = (elapsed * 1000.) as u64;
        let drawn = self.drawn_scene == Some(world.client_actor_scene_handle());
        let states = {
            let objects = session.objects();
            let local = objects
                .active_player()
                .and_then(|guid| objects.object(guid)?.pose());
            let find = |guid| {
                let unit = objects.object(guid).filter(|unit| unit.is_unit())?;
                Some((unit.allocation, Vec3::from_array(unit.pose()?.position)))
            };
            let local = local.map(|pose| Vec3::from_array(pose.position));
            for line in lines {
                if ui.shows_nameplate(line.guid)
                    || !find(line.guid).is_some_and(|(allocation, _)| allocation == line.allocation)
                {
                    continue;
                }
                let lift = world.client_chat_bubble_height(line.guid).unwrap_or(0.) + 0.7;
                self.spawn(line, now, lift);
            }
            self.live.retain(|&guid, bubble| {
                let Some(((allocation, pos), local)) = find(guid).zip(local) else {
                    return false;
                };
                if allocation != bubble.allocation {
                    return false;
                }
                let in_range = drawn
                    && self.drawn.contains(&(guid, allocation))
                    && pos.distance_squared(local) < RANGE_SQUARED;
                bubble
                    .fade
                    .tick(now, in_range, bubble.born, bubble.duration)
            });
            let to_local = |pos: Vec3| {
                menilla_assets::wow_to_myth(pos.to_array())
                    - projection.map_or(Vec3::ZERO, |p| p.origin)
            };
            self.restack(projection.map(|projection| projection.eye), |guid| {
                find(guid).map(|(_, pos)| to_local(pos))
            });
            if covered {
                Vec::new()
            } else {
                self.stack
                    .iter()
                    .filter_map(|&guid| {
                        let bubble = self.live.get(&guid)?;
                        let (_, pos) = find(guid)?;
                        let anchor = to_local(pos) + Vec3::Y * bubble.lift;
                        let seat = projection.map_or((0., 0.), |p| {
                            bubble_seat(p.view_projection, anchor, size / seam)
                        });
                        Some(BubbleState {
                            key: guid,
                            line: bubble.line,
                            text: bubble.text.clone(),
                            colour: bubble.color,
                            shown: bubble.fade.shown,
                            alpha: bubble.fade.alpha,
                            seat,
                        })
                    })
                    .collect()
            }
        };
        if let Some(ui) = &mut session.world_ui {
            ui.script.hosted(&mut ui.host, |script| {
                script.sync_chat_bubbles(geometry, &states)
            });
        }
        #[cfg(test)]
        self.painted.extend(
            states
                .iter()
                .filter(|state| state.shown && state.alpha > 0)
                .map(|state| state.key),
        );
    }

    fn spawn(&mut self, line: Line, now: u64, lift: f32) {
        let text = sanitize(&line.text);
        let duration = duration_ms(&text, line.local);
        self.stack.retain(|&guid| guid != line.guid);
        self.stack.push(line.guid);
        self.live.insert(
            line.guid,
            Bubble {
                allocation: line.allocation,
                line: self.next_line,
                text,
                color: line.color,
                born: now,
                duration,
                lift,
                fade: Fade::spawn(now),
                depth: None,
            },
        );
        self.next_line = self.next_line.wrapping_add(1);
    }

    fn restack(&mut self, eye: Option<Vec3>, position: impl Fn(u64) -> Option<Vec3>) {
        let moved = eye.is_some() && eye != self.eye;
        if moved {
            self.eye = eye;
        }
        self.stack.retain(|guid| self.live.contains_key(guid));
        let dirty: Vec<u64> = self
            .stack
            .iter()
            .copied()
            .filter(|guid| moved || self.live[guid].depth.is_none())
            .collect();
        self.stack.retain(|guid| !dirty.contains(guid));
        for guid in dirty {
            let Some(pos) = position(guid) else {
                continue;
            };
            let depth = self.eye.map_or(0., |eye| eye.distance_squared(pos));
            self.live
                .get_mut(&guid)
                .expect("stack retains only live speakers")
                .depth = Some(depth);
            let index = self
                .stack
                .iter()
                .position(|other| self.live[other].depth.is_some_and(|d| d < depth))
                .unwrap_or(self.stack.len());
            self.stack.insert(index, guid);
        }
    }
}

fn bubble_seat(view_projection: Mat4, anchor: Vec3, size: Vec2) -> (f32, f32) {
    let clip = view_projection * anchor.extend(1.);
    if !clip.is_finite() || clip.w <= 0. {
        return (0., 0.);
    }
    let point = clip.truncate() / clip.w;
    if !(0. ..=1.).contains(&point.z) {
        return (0., 0.);
    }
    ((point.x + 1.) * size.x * 0.5, (point.y + 1.) * size.y * 0.5)
}
