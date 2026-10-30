//! Engine-free transaction buffer for the copied source mode/play code.
//! The host imports the actual mixer clocks each frame. This module never
//! advances time. Every arm/rate/seek is recorded for a real backend to apply.
use std::{collections::BTreeMap, time::Duration};
pub type Entity = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatAnimation {
    Never,
    Count(u32),
    Forever,
}

#[derive(Clone, Debug)]
pub enum Edit {
    Arm { node: usize, blend: f32 },
    Stop { node: usize },
}

#[derive(Clone, Debug)]
pub struct ActiveAnimation {
    pub elapsed: f32,
    pub rate: f32,
    pub weight: f32,
    pub completed: u32,
    pub finished: bool,
    pub repeat: RepeatAnimation,
    pub replayed: bool,
    pub sought: bool,
    pub paused: bool,
}
impl Default for ActiveAnimation {
    fn default() -> Self {
        Self {
            elapsed: 0.,
            rate: 1.,
            weight: 1.,
            completed: 0,
            finished: false,
            repeat: RepeatAnimation::Never,
            replayed: false,
            sought: false,
            paused: false,
        }
    }
}
impl ActiveAnimation {
    pub fn is_finished(&self) -> bool {
        self.finished
    }
    pub fn seek_time(&self) -> f32 {
        self.elapsed
    }
    pub fn speed(&self) -> f32 {
        self.rate
    }
    pub fn completions(&self) -> u32 {
        self.completed
    }
    pub fn set_speed(&mut self, rate: f32) -> &mut Self {
        self.rate = rate;
        self
    }
    pub fn set_weight(&mut self, weight: f32) -> &mut Self {
        self.weight = weight;
        self
    }
    pub fn set_repeat(&mut self, repeat: RepeatAnimation) -> &mut Self {
        self.repeat = repeat;
        self
    }
    pub fn repeat(&mut self) -> &mut Self {
        self.set_repeat(RepeatAnimation::Forever)
    }
    pub fn seek_to(&mut self, time: f32) -> &mut Self {
        self.elapsed = time;
        self.sought = true;
        self
    }
    pub fn replay(&mut self) -> &mut Self {
        self.elapsed = 0.;
        self.completed = 0;
        self.finished = false;
        self.replayed = true;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct AnimationPlayer {
    pub active: BTreeMap<usize, ActiveAnimation>,
    pub edits: Vec<Edit>,
}
impl AnimationPlayer {
    pub fn animation(&self, node: usize) -> Option<&ActiveAnimation> {
        self.active.get(&node)
    }
    pub fn animation_mut(&mut self, node: usize) -> Option<&mut ActiveAnimation> {
        self.active.get_mut(&node)
    }
    pub fn play(&mut self, node: usize) -> &mut ActiveAnimation {
        self.active.entry(node).or_default()
    }
    pub fn stop(&mut self, node: usize) {
        self.active.remove(&node);
        self.edits.push(Edit::Stop { node });
    }
}

#[derive(Clone, Debug, Default)]
pub struct AnimationTransitions {
    pub main: Option<usize>,
    fades: Vec<Transition>,
}
#[derive(Clone, Debug)]
struct Transition {
    current_weight: f32,
    decline: f32,
    node: usize,
}
impl AnimationTransitions {
    pub fn get_main_animation(&self) -> Option<usize> {
        self.main
    }
    pub fn play<'a>(
        &mut self,
        p: &'a mut AnimationPlayer,
        node: usize,
        blend: Duration,
    ) -> &'a mut ActiveAnimation {
        // Bevy 0.18.1 AnimationTransitions::play, with graph index replaced by
        // the stable sequence/layer key. Playback clocks stay on Myth actions.
        if let Some(old) = self.main.replace(node) {
            if let Some(active) = p.animation(old).filter(|active| !active.paused) {
                self.fades.push(Transition {
                    current_weight: active.weight,
                    decline: 1.0 / blend.as_secs_f32(),
                    node: old,
                });
            }
        }
        self.fades.retain(|fade| fade.node != node);
        p.edits.push(Edit::Arm {
            node,
            blend: blend.as_secs_f32(),
        });
        p.play(node).replay()
    }

    /// Exact Bevy advance_transitions followed by expire_completed_transitions.
    /// Only weights advance here; every clip clock remains a real mixer action.
    pub fn advance_weights(&mut self, player: &mut AnimationPlayer, dt: f32) {
        let mut remaining = 1.0;
        for fade in self.fades.iter_mut().rev() {
            fade.current_weight = (fade.current_weight - fade.decline * dt).max(0.0);
            let Some(animation) = player.animation_mut(fade.node) else {
                continue;
            };
            animation.weight = fade.current_weight * remaining;
            remaining -= animation.weight;
        }
        if let Some(animation) = self.main.and_then(|node| player.animation_mut(node)) {
            animation.weight = remaining;
        }
        self.fades.retain(|fade| {
            let expire = fade.current_weight <= 0.0;
            if expire {
                player.stop(fade.node);
            }
            !expire
        });
    }
}

/// Explicit source descriptor facts. Offline callers use None if this input
/// does not exist; these wrappers introduce no server/network behavior.
#[derive(Clone, Copy)]
pub struct Descriptor {
    pub emote_state: u32,
}
impl Descriptor {
    pub fn unit_emote_state(&self) -> u32 {
        self.emote_state
    }
}
#[derive(Clone, Copy)]
pub struct ObjectStore(pub Descriptor);
#[derive(Clone, Default)]
pub struct EmoteSounds {
    pub states: BTreeMap<u32, (Option<u32>, u32)>,
}
impl EmoteSounds {
    pub fn state_anim(&self, id: u32) -> Option<u32> {
        self.states.get(&id).and_then(|v| v.0)
    }
    pub fn emote_flags(&self, id: u32) -> Option<u32> {
        self.states.get(&id).map(|v| v.1)
    }
}
