//! GameObject animation from the live descriptor and authored M2 sequences.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::sync::{Arc, Weak};

use menilla_assets::{
    source_creature_animation::AnimRng,
    source_gameobject::{remap_missing, resolve_rest, rest_animation, RestingAnimation},
    PreparedRig, PublishedModel,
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
}

/// Benilla's arm_sequence_clock starts every GameObject on the model's idle.
/// An object without a state handler keeps this clip for its whole lifetime.
pub(super) fn seed_idle(model: &PublishedModel, mixer: &mut AnimationMixer) {
    if let Some(clip) = model
        .clips
        .iter()
        .find(|clip| Some(clip.sequence) == model.idle_sequence)
    {
        if let Some(action) = mixer.action(&clip.name) {
            action.play().set_loop_mode(if clip.looping {
                LoopMode::Loop
            } else {
                LoopMode::Once
            });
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

const CUSTOM0: u16 = 153;
const DESPAWN: u16 = 157;

/// An application's access to the same state the animation driver reads.
/// The host also verifies its live object allocation before using this handle.
#[derive(Clone)]
pub struct GameObjectAnimationHandle(Weak<Mutex<Driver>>);

impl GameObjectAnimationHandle {
    pub fn facts(&self) -> Option<(u32, Option<u16>)> {
        let driver = self.0.upgrade()?;
        let driver = driver.lock();
        Some((driver.state, driver.substate))
    }

    pub fn set_state(&self, state: u32) {
        if let Some(driver) = self.0.upgrade() {
            driver.lock().state = state;
        }
    }

    pub fn custom(&self, index: u32) {
        if let Some(driver) = self.0.upgrade().filter(|_| index < 4) {
            driver.lock().one_shot = Some(CUSTOM0 + index as u16);
        }
    }

    /// Slot 15 uses one pending request, shared with Custom0..3.
    pub fn despawn(&self) {
        if let Some(driver) = self.0.upgrade() {
            driver.lock().one_shot = Some(DESPAWN);
        }
    }

    /// The packet's release decision, including work the drive has yet to arm.
    pub fn will_hold(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|driver| driver.lock().will_hold())
    }

    /// The current transient play after the drive has observed clip completion.
    pub fn holds(&self) -> bool {
        self.0.upgrade().is_some_and(|driver| driver.lock().holds())
    }

    /// A completed Custom of a pending object leaves the model at its endpoint.
    pub fn set_release_pending(&self, pending: bool) {
        if let Some(driver) = self.0.upgrade() {
            driver.lock().release_pending = pending;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    Rest,      // Re-roll the rest pose at the end of the window.
    Transient, // Pin the object while a motion or an owned one-shot plays.
    Settled,   // Keep the last pose, without a callback or a pin.
}

struct Window {
    slot: usize,
    remapped_id: u16,
    kind: WindowKind,
}

struct Fade {
    slot: usize,
    start_time: f32,
    start_weight: f32,
    duration: f32,
}

pub(super) struct GameObjectAnimation(Arc<Mutex<Driver>>);

impl GameObjectAnimation {
    pub(super) fn new(
        sequences: Arc<Sequences>,
        state: u32,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) -> Self {
        // Upstream's owns(id) && find(id) excludes even authored zero-length
        // sequences. Cache the five slot-15 answers for the packet-time read.
        let playable_one_shots = std::array::from_fn(|slot| {
            let id = CUSTOM0 + slot as u16;
            sequences.owns(id) && rig.animations.iter().any(|clip| clip.anim_id == id)
        });
        let mut driver = Driver {
            sequences,
            state,
            shown: None,
            substate: None,
            one_shot: None,
            playable_one_shots,
            release_pending: false,
            window: None,
            outgoing: Vec::new(),
        };
        driver.tick(mixer, rig, rng);
        Self(Arc::new(Mutex::new(driver)))
    }

    pub(super) fn handle(&self) -> GameObjectAnimationHandle {
        GameObjectAnimationHandle(Arc::downgrade(&self.0))
    }

    pub(super) fn wire_state(&self, state: u32) {
        self.0.lock().state = state;
    }

    pub(super) fn tick(
        &mut self,
        mixer: &mut AnimationMixer,
        rig: &PreparedRig,
        rng: &mut AnimRng,
    ) {
        self.0.lock().tick(mixer, rig, rng);
    }
}

struct Driver {
    sequences: Arc<Sequences>,
    state: u32,
    shown: Option<u32>,
    substate: Option<u16>,
    one_shot: Option<u16>,
    playable_one_shots: [bool; 5],
    release_pending: bool,
    window: Option<Window>,
    outgoing: Vec<Fade>,
}

impl Driver {
    /// The state arm's requested id and, for a rest pose, its descriptor state.
    fn state_arm(&self) -> Option<(u16, Option<u32>)> {
        if let Some(id) = self.shown.and_then(|old| motion(old, self.state)) {
            Some((id, None))
        } else {
            rest_animation(self.state).map(|id| (id, Some(self.state)))
        }
    }

    fn already_playing(&self, requested: u16, remapped: u16) -> bool {
        remapped != 0
            && !self.sequences.owns(requested)
            && self
                .window
                .as_ref()
                .is_some_and(|window| window.remapped_id == remapped)
    }

    fn holds(&self) -> bool {
        self.window
            .as_ref()
            .is_some_and(|window| window.kind == WindowKind::Transient)
    }

    fn will_hold(&self) -> bool {
        let mut holds = self.holds();
        if self.shown != Some(self.state) {
            holds = self.state_arm().is_some_and(|(id, rest)| {
                let (remapped, _) = remap_missing(id, |id| self.sequences.owns(id));
                if self.already_playing(id, remapped) {
                    holds
                } else {
                    rest.is_none()
                }
            });
        }
        holds
            || self
                .one_shot
                .is_some_and(|id| self.playable_one_shots[usize::from(id - CUSTOM0)])
    }

    fn tick(&mut self, mixer: &mut AnimationMixer, rig: &PreparedRig, rng: &mut AnimRng) {
        self.update_blend(mixer, rig);
        if let Some(window) = &mut self.window {
            if window.kind != WindowKind::Settled
                && mixer
                    .get_action(&rig.names[&window.slot])
                    .is_none_or(|a| a.is_finished())
            {
                // Slot 14 retires Despawn without redispatching the state.
                // A Custom also keeps its final pose when release is pending.
                let keep_endpoint = window.kind == WindowKind::Transient
                    && (window.remapped_id == DESPAWN
                        || (self.release_pending
                            && (CUSTOM0..DESPAWN).contains(&window.remapped_id)));
                window.kind = WindowKind::Settled;
                // A wire-state edge already waiting this tick owns the next
                // transition. Retiring its previous window must not turn an
                // Open or Close into a freshly streamed rest pose.
                if !keep_endpoint && self.shown == Some(self.state) {
                    self.shown = None;
                }
            }
        }
        if self.shown != Some(self.state) {
            let state_arm = self.state_arm();
            self.shown = Some(self.state);
            if let Some((id, rest)) = state_arm {
                self.substate = Some(id);
                self.arm(id, rest, false, mixer, rig, rng);
            } else if let Some(window) = &mut self.window {
                window.kind = WindowKind::Settled;
            }
        }
        // Slot 15 runs after the state arm. Only the latest request is tested
        // for ownership, so even an unplayable Custom can replace a queued 157.
        if let Some(id) = self.one_shot.take().filter(|&id| self.sequences.owns(id)) {
            self.substate = Some(id);
            self.arm(id, None, true, mixer, rig, rng);
        }
    }

    fn update_blend(&mut self, mixer: &mut AnimationMixer, rig: &PreparedRig) {
        let Some(window) = &self.window else { return };
        if self.outgoing.is_empty() {
            return;
        }
        // Benilla's AnimationTransitions advances the outgoing layers newest
        // first. Their clocks continue across interruptions and clip restarts.
        let mut remaining = 1.;
        self.outgoing.retain(|fade| {
            let weight =
                (fade.start_weight - (mixer.time - fade.start_time) / fade.duration).max(0.);
            let name = &rig.names[&fade.slot];
            if weight <= 0. {
                mixer.stop(name);
                return false;
            }
            if let Some(action) = mixer.action(name) {
                let share = weight * remaining;
                action.set_weight(share);
                remaining -= share;
            }
            true
        });
        if let Some(incoming) = mixer.action(&rig.names[&window.slot]) {
            incoming.set_weight(remaining);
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
        if self.already_playing(requested, id) {
            return;
        }
        if !custom {
            if let Some(window) = &mut self.window {
                window.kind = WindowKind::Settled;
            }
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
            return;
        };
        let Some(name) = rig.names.get(&clip.seq_index) else {
            return;
        };
        if mixer.get_action(name).is_none() {
            return;
        }
        self.outgoing.retain(|fade| fade.slot != clip.seq_index);
        if let Some(old) = self.window.as_ref() {
            if old.slot != clip.seq_index {
                let previous = &rig.names[&old.slot];
                let weight = mixer
                    .get_action(previous)
                    .filter(|a| a.enabled)
                    .map_or(0., |a| a.weight);
                if rest.is_none() && clip.blend_time > 0. && weight > 0. {
                    self.outgoing.insert(
                        0,
                        Fade {
                            slot: old.slot,
                            start_time: mixer.time,
                            start_weight: weight,
                            duration: clip.blend_time,
                        },
                    );
                } else {
                    mixer.stop(previous);
                }
            }
        } else {
            mixer.stop_all(); // End any loader-seeded default animation on the first state arm.
        }
        mixer
            .action(name)
            .unwrap()
            .play()
            .set_loop_mode(LoopMode::Once)
            .set_time_scale(if frozen { 0. } else { 1. });
        self.window = Some(Window {
            slot: clip.seq_index,
            remapped_id: id,
            kind: if frozen {
                WindowKind::Settled
            } else if rest.is_some() {
                WindowKind::Rest
            } else {
                WindowKind::Transient
            },
        });
        self.update_blend(mixer, rig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myth::animation::{AnimationAction, AnimationClip};
    use myth::scene::Scene;

    fn fixture(path: &str) -> (Arc<Sequences>, Arc<PreparedRig>, AnimationMixer) {
        let chain = benilla_formats::open_chain(&benilla_formats::wow_data().unwrap()).unwrap();
        let sequences = Arc::new(Sequences::read(&chain.read(path).unwrap()).unwrap());
        let model = menilla_assets::decode_model(&chain, path, &[], false).unwrap();
        let rig = model.source_rig.unwrap();
        let mut mixer = AnimationMixer::new();
        for clip in rig.animations.iter() {
            mixer.add_action(AnimationAction::new(Arc::new(AnimationClip {
                name: rig.names[&clip.seq_index].clone(),
                duration: clip.duration,
                tracks: vec![],
                events: vec![],
            })));
        }
        (sequences, rig, mixer)
    }

    #[test]
    #[ignore = "requires installed read-only WoW MPQs; original M2 and CPU animation mixer"]
    fn installed_egg_holds_the_selected_one_shot_and_preserves_its_endpoint() {
        let (sequences, rig, mut mixer) = fixture(r"World\Goober\G_DragonEggFreeze.m2");
        let rig = &*rig;
        let name = |id| {
            let slot = rig
                .animations
                .iter()
                .find(|c| c.anim_id == id)
                .unwrap()
                .seq_index;
            &rig.names[&slot]
        };
        let mut scene = Scene::new();
        let mut rng = AnimRng::default();
        let mut animation = GameObjectAnimation::new(sequences, 1, &mut mixer, rig, &mut rng);
        let handle = animation.handle();

        // One slot: an unowned Custom1 replaces the pending Despawn before
        // either drives. The egg owns Custom0, but it does not own Custom1.
        handle.despawn();
        assert!(handle.will_hold() && !handle.holds());
        handle.custom(1);
        assert!(!handle.will_hold());
        animation.tick(&mut mixer, rig, &mut rng);
        assert_eq!(handle.facts(), Some((1, Some(147))));

        handle.custom(0);
        handle.despawn();
        animation.tick(&mut mixer, rig, &mut rng);
        assert!(handle.holds());
        assert_eq!(handle.facts(), Some((1, Some(157))));
        let duration = mixer.get_action(name(DESPAWN)).unwrap().clip().duration;
        assert!((duration - 2.667).abs() < 1e-5);
        mixer.update(2.65, &mut scene);
        animation.tick(&mut mixer, rig, &mut rng);
        assert!(handle.holds());
        mixer.update(0.03, &mut scene);
        animation.tick(&mut mixer, rig, &mut rng);
        assert!(!handle.holds() && !handle.will_hold());
        mixer.update(1., &mut scene);
        animation.tick(&mut mixer, rig, &mut rng);
        let final_action = mixer.get_action(name(DESPAWN)).unwrap();
        assert!(final_action.enabled && final_action.is_finished());
        assert_eq!(final_action.time, duration);
        assert_eq!(handle.facts(), Some((1, Some(157))));

        // A new wire state can replace the settled egg pose, and the later
        // one-shot in the same frame can replace the state's opening motion.
        handle.set_state(0);
        assert!(handle.will_hold());
        handle.despawn();
        animation.tick(&mut mixer, rig, &mut rng);
        assert_eq!(handle.facts(), Some((0, Some(157))));
        mixer.update(0.1, &mut scene);
        handle.custom(0);
        handle.set_release_pending(true);
        animation.tick(&mut mixer, rig, &mut rng);
        assert_eq!(handle.facts(), Some((0, Some(CUSTOM0))));
        assert!(handle.holds());
        mixer.update(1.01, &mut scene);
        animation.tick(&mut mixer, rig, &mut rng);
        assert!(!handle.will_hold());
        assert!(mixer.get_action(name(CUSTOM0)).unwrap().is_finished());
        assert_eq!(handle.facts(), Some((0, Some(CUSTOM0))));

        // Missing motion 150 is predicted at the release packet and unpins
        // when the drive finds no clip. A later unknown descriptor keeps
        // the last requested substate.
        handle.set_state(1);
        animation.tick(&mut mixer, rig, &mut rng);
        handle.set_state(2);
        assert!(handle.will_hold());
        animation.tick(&mut mixer, rig, &mut rng);
        assert!(!handle.holds());
        assert_eq!(handle.facts(), Some((2, Some(150))));
        handle.set_state(9);
        animation.tick(&mut mixer, rig, &mut rng);
        assert_eq!(handle.facts(), Some((9, Some(150))));
    }
    #[test]
    #[ignore = "requires installed read-only WoW MPQs; original M2 and CPU animation mixer"]
    fn installed_necropolis_despawn_interrupts_custom_and_can_restart() {
        let (sequences, rig, mut mixer) = fixture(r"World\Goober\G_Necropolis.m2");
        let mut scene = Scene::new();
        let mut rng = AnimRng::default();
        let mut animation = GameObjectAnimation::new(sequences, 1, &mut mixer, &rig, &mut rng);
        let handle = animation.handle();
        let name = |id| {
            let slot = rig
                .animations
                .iter()
                .find(|c| c.anim_id == id)
                .unwrap()
                .seq_index;
            &rig.names[&slot]
        };

        handle.custom(0);
        animation.tick(&mut mixer, &rig, &mut rng);
        mixer.update(0.05, &mut scene);
        animation.tick(&mut mixer, &rig, &mut rng);
        let weight = |m: &AnimationMixer, id| m.get_action(name(id)).unwrap().weight;
        let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "got {a}, expected {b}");
        close(weight(&mixer, 0), 2. / 3.);
        close(weight(&mixer, CUSTOM0), 1. / 3.);

        // The latest outgoing layer takes its current share first. Each older
        // transition continues to contribute to the remaining weight.
        handle.despawn();
        animation.tick(&mut mixer, &rig, &mut rng);
        close(weight(&mixer, CUSTOM0), 1. / 3.);
        close(weight(&mixer, 0), 4. / 9.);
        close(weight(&mixer, DESPAWN), 2. / 9.);

        mixer.update(0.03, &mut scene);
        animation.tick(&mut mixer, &rig, &mut rng);
        let action = mixer.get_action(name(DESPAWN)).unwrap();
        assert!(action.time > 0.);
        let previous_instance = action.playback_instance();
        handle.despawn();
        animation.tick(&mut mixer, &rig, &mut rng);
        let action = mixer.get_action(name(DESPAWN)).unwrap();
        assert!(action.playback_instance() != previous_instance && action.time == 0.);
        mixer.update(0.16, &mut scene);
        animation.tick(&mut mixer, &rig, &mut rng);
        assert!(!mixer.get_action(name(0)).unwrap().enabled);
        assert!(!mixer.get_action(name(CUSTOM0)).unwrap().enabled);
        close(weight(&mixer, DESPAWN), 1.);
        assert!(handle.holds());
    }
}
