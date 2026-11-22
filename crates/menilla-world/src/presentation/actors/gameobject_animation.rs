//! GameObject animation from the live descriptor and authored M2 sequences.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::sync::{Arc, Weak};

use menilla_assets::{
    PreparedRig,
    source_creature_animation::AnimRng,
    source_gameobject::{RestingAnimation, remap_missing, resolve_rest, rest_animation},
};
use myth::animation::{AnimationMixer, LoopMode};
use parking_lot::Mutex;

pub(super) struct Sequences {
    lookup: Vec<u16>,
    rests: [Option<RestingAnimation>; 3],
}

impl Sequences {
    pub(super) fn read(bytes: &[u8]) -> anyhow::Result<Self> {
        let format = benilla_m2::parse_m2(&mut std::io::Cursor::new(bytes))
            .map_err(|error| anyhow::anyhow!("GameObject animation model: {error}"))?;
        let model = format.model();
        Ok(Self {
            lookup: model.animation_lookup.clone(),
            rests: std::array::from_fn(|state| resolve_rest(model, state as u32)),
        })
    }

    fn owns(&self, id: u16) -> bool {
        self.lookup
            .get(usize::from(id))
            .is_some_and(|&slot| slot != u16::MAX)
    }

    pub(super) fn seat(&self, state: u32, mixer: &mut AnimationMixer, rig: &PreparedRig) {
        let Some(rest) = self.rests.get(state as usize).copied().flatten() else {
            return;
        };
        if let Some(action) = rest
            .slot
            .and_then(|slot| rig.names.get(&slot))
            .and_then(|name| mixer.action(name))
        {
            action
                .play()
                .set_loop_mode(LoopMode::Once)
                .set_time(0.)
                .set_time_scale(if rest.frozen { 0. } else { 1. });
        }
    }
}

/// The handler table in go_anim::go_animates, including the wire's default Door (type 0).
pub(super) fn handles(kind: i32) -> bool {
    matches!(
        kind,
        0 | 1 | 2 | 3 | 6 | 8 | 9 | 10 | 12 | 16 | 17 | 18 | 19 | 23 | 24 | 26 | 27 | 28 | 29 | 30
    )
}

fn motion(old: u32, new: u32) -> Option<u16> {
    match (old, new) {
        (1, 0) => Some(148),
        (0, 1) => Some(146),
        (1, 2) => Some(150),
        (2, 1) => Some(152),
        _ => None,
    }
}

/// Authoritative client-side state for an attached GameObject.
struct Control {
    state: u32,
    substate: Option<u16>,
    custom: Option<u16>,
}

/// An application's access to the same state the animation driver reads.
/// The host also verifies its live object allocation before using this handle.
#[derive(Clone)]
pub struct GameObjectAnimationHandle(Weak<Mutex<Control>>);

impl GameObjectAnimationHandle {
    pub fn facts(&self) -> Option<(u32, Option<u16>)> {
        let control = self.0.upgrade()?;
        let control = control.lock();
        Some((control.state, control.substate))
    }

    pub fn set_state(&self, state: u32) {
        if let Some(control) = self.0.upgrade() {
            control.lock().state = state;
        }
    }

    pub fn custom(&self, index: u32) {
        if let Some(control) = self.0.upgrade().filter(|_| index < 4) {
            control.lock().custom = Some(153 + index as u16);
        }
    }
}

struct Window {
    slot: usize,
    remapped_id: u16,
    frozen: bool,
    outgoing: Option<(usize, f32)>,
}

pub(super) struct GameObjectAnimation {
    control: Arc<Mutex<Control>>,
    driver: Driver,
}

impl GameObjectAnimation {
    pub(super) fn new(
        sequences: Arc<Sequences>,
        state: u32,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) -> Self {
        let mut animation = Self {
            control: Arc::new(Mutex::new(Control {
                state,
                substate: None,
                custom: None,
            })),
            driver: Driver {
                sequences,
                shown: None,
                window: None,
            },
        };
        animation.tick(mixer, rig, rng);
        animation
    }

    pub(super) fn handle(&self) -> GameObjectAnimationHandle {
        GameObjectAnimationHandle(Arc::downgrade(&self.control))
    }

    pub(super) fn wire_state(&self, state: u32) {
        self.control.lock().state = state;
    }

    pub(super) fn tick(
        &mut self,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        self.driver.tick(&mut self.control.lock(), mixer, rig, rng);
    }
}

struct Driver {
    sequences: Arc<Sequences>,
    shown: Option<u32>,
    window: Option<Window>,
}

impl Driver {
    fn tick(
        &mut self,
        control: &mut Control,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        if self.shown == Some(control.state)
            && self.window.as_ref().is_some_and(|window| {
                !window.frozen
                    && mixer
                        .get_action(&rig.names[&window.slot])
                        .is_none_or(|action| action.is_finished())
            })
        {
            self.shown = None;
        }
        if self.shown != Some(control.state) {
            let transition = self
                .shown
                .replace(control.state)
                .and_then(|old| motion(old, control.state));
            let id = transition.or_else(|| rest_animation(control.state));
            control.substate = id;
            if let Some(id) = id {
                let rest = transition.is_none().then_some(control.state);
                self.arm(id, rest, false, mixer, rig, rng);
            } else {
                self.window = None;
            }
        } else {
            self.update_blend(mixer, rig);
        }
        // Slot 15 runs after the state arm, so Custom0 wins a same-frame state flip.
        if let Some(id) = control.custom.take().filter(|&id| self.sequences.owns(id)) {
            control.substate = Some(id);
            self.arm(id, None, true, mixer, rig, rng);
        }
    }

    fn update_blend(&mut self, mixer: &mut AnimationMixer, rig: &PreparedRig) {
        let Some(window) = &mut self.window else {
            return;
        };
        let Some((outgoing_slot, blend)) = window.outgoing else {
            return;
        };
        let name = &rig.names[&window.slot];
        let outgoing = &rig.names[&outgoing_slot];
        let Some(action) = mixer.get_action(name) else {
            return;
        };
        let weight = (action.time / blend).clamp(0., 1.);
        if let Some(incoming) = mixer.action(name) {
            incoming.set_weight(weight);
        }
        if weight >= 1. {
            mixer.stop(outgoing);
            window.outgoing = None;
        } else if let Some(outgoing) = mixer.action(outgoing) {
            outgoing.set_weight(1. - weight);
        }
    }

    fn arm(
        &mut self,
        requested: u16,
        rest: Option<u32>,
        custom: bool,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        let (id, frozen) = if custom {
            (requested, false)
        } else {
            remap_missing(requested, |id| self.sequences.owns(id))
        };
        if id != 0
            && !self.sequences.owns(requested)
            && self
                .window
                .as_ref()
                .is_some_and(|window| window.remapped_id == id)
        {
            return; // The remap's already-playing skip leaves the current arm in place.
        }
        let mut roll = i32::from(rng.draw());
        let family = || rig.animations.iter().filter(|clip| clip.anim_id == id);
        let choice = family()
            .find(|clip| {
                let hits = roll < i32::from(clip.frequency);
                roll -= i32::from(clip.frequency);
                hits
            })
            .or_else(|| family().next());
        let Some(clip) = choice.or_else(|| {
            // Keep the existing published rest-slot fallback for rows whose
            // playable-id directory resolves to a different animation family.
            let rest = self.sequences.rests.get(rest? as usize)?.as_ref()?;
            rig.animations
                .iter()
                .find(|clip| Some(clip.seq_index) == rest.slot)
        }) else {
            if !custom {
                self.window = None;
            }
            return;
        };
        let Some(name) = rig.names.get(&clip.seq_index) else {
            return;
        };
        let outgoing = self.window.as_mut().and_then(|old| {
            if let Some((earlier, _)) = old.outgoing.take() {
                mixer.stop(&rig.names[&earlier]);
            }
            (rest.is_none() && clip.blend_time > 0. && old.slot != clip.seq_index)
                .then_some((old.slot, clip.blend_time))
        });
        if play(
            mixer,
            name,
            frozen,
            outgoing.map(|(slot, _)| rig.names[&slot].as_str()),
        ) {
            self.window = Some(Window {
                slot: clip.seq_index,
                remapped_id: id,
                frozen,
                outgoing,
            });
        }
    }
}

fn play(mixer: &mut AnimationMixer, name: &str, frozen: bool, outgoing: Option<&str>) -> bool {
    if mixer.get_action(name).is_none() {
        return false;
    }
    // The model loader may already have seated a default animation.
    if let Some(previous) = outgoing {
        if let Some(previous) = mixer.action(previous) {
            previous.set_weight(1.);
        }
    } else {
        mixer.stop_all();
    }
    mixer
        .action(name)
        .unwrap()
        .play()
        .set_loop_mode(LoopMode::Once)
        .set_weight(if outgoing.is_some() { 0. } else { 1. })
        .set_time_scale(if frozen { 0. } else { 1. });
    true
}
