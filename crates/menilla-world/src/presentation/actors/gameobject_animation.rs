//! GameObject animation from the live descriptor and authored M2 sequences.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::sync::Arc;

use menilla_assets::{
    PreparedRig,
    source_creature_animation::AnimRng,
    source_gameobject::{RestingAnimation, remap_missing, resolve_rest, rest_animation},
};
use myth::animation::{AnimationMixer, LoopMode};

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

struct Window {
    slot: usize,
    remapped_id: u16,
    frozen: bool,
    outgoing: Option<(usize, f32)>,
}

pub(super) struct GameObjectAnimation {
    sequences: Arc<Sequences>,
    state: u32,
    window: Option<Window>,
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
            sequences,
            state,
            window: None,
        };
        animation.arm(None, mixer, rig, rng);
        animation
    }

    pub(super) fn update_state(
        &mut self,
        state: u32,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        if self.state == state {
            return;
        }
        let old = std::mem::replace(&mut self.state, state);
        self.arm(motion(old, state), mixer, rig, rng);
    }

    pub(super) fn tick(
        &mut self,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        let Some(window) = &mut self.window else {
            return;
        };
        if window.frozen {
            return;
        }
        let name = &rig.names[&window.slot];
        let Some(action) = mixer.get_action(name) else {
            self.window = None;
            return;
        };
        if action.is_finished() {
            self.arm(None, mixer, rig, rng);
        } else if let Some((outgoing_slot, blend)) = window.outgoing {
            let outgoing = &rig.names[&outgoing_slot];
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
    }

    fn arm(
        &mut self,
        transition: Option<u16>,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        let Some(requested) = transition.or_else(|| rest_animation(self.state)) else {
            self.window = None;
            return;
        };
        let (id, frozen) = remap_missing(requested, |id| self.sequences.owns(id));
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
            if transition.is_some() {
                return None;
            }
            let rest = self.sequences.rests.get(self.state as usize)?.as_ref()?;
            rig.animations
                .iter()
                .find(|clip| Some(clip.seq_index) == rest.slot)
        }) else {
            self.window = None;
            return;
        };
        let Some(name) = rig.names.get(&clip.seq_index) else {
            return;
        };
        let outgoing = self.window.as_mut().and_then(|old| {
            if let Some((earlier, _)) = old.outgoing.take() {
                mixer.stop(&rig.names[&earlier]);
            }
            (transition.is_some() && clip.blend_time > 0. && old.slot != clip.seq_index)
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
