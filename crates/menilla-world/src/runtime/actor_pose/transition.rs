//! Pinned Bevy 0.18.1 AnimationTransitions weights, evaluated on source-local M2 tracks.
//! Copyright (c) Bevy contributors. SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[derive(Clone, Debug)]
pub struct BaseSample {
    pub name: String,
    pub node: usize,
    pub time: f32,
    pub rate: f32,
    pub duration: f32,
    pub looping: bool,
    pub paused: bool,
    pub weight: f32,
}
impl BaseSample {
    pub fn from_action(action: &AnimationAction, node: usize) -> Self {
        Self {
            name: action.clip().name.clone(),
            node,
            time: action.time,
            rate: action.time_scale,
            duration: action.clip().duration,
            looping: action.loop_mode == LoopMode::Loop,
            // Myth pauses completed Once actions; Bevy's completed one-shot still
            // contributes its held pose and is eligible for transition fade-out.
            paused: action.paused && !action.is_finished(),
            weight: 1.,
        }
    }

    fn advance(&mut self, dt: f32) {
        if self.paused || self.duration <= 0. {
            return;
        }
        let time = self.time + dt * self.rate;
        self.time = if self.looping {
            time.rem_euclid(self.duration)
        } else {
            time.clamp(0., self.duration)
        };
    }
}

#[derive(Clone)]
struct Fading {
    sample: BaseSample,
    current_weight: f32,
    decline: f32,
}

#[derive(Default)]
pub struct BaseTransitions {
    main: Option<usize>,
    main_weight: f32,
    fades: Vec<Fading>,
    pub arms: u64,
    pub interruptions: u64,
    pub frozen_exits: u64,
}
impl BaseTransitions {
    pub fn clear(&mut self) {
        self.main = None;
        self.main_weight = 1.;
        self.fades.clear();
    }

    pub fn arm(&mut self, mut old: BaseSample, next: usize, blend: f32, freeze: bool) {
        self.arms += 1;
        self.interruptions += u64::from(!self.fades.is_empty());
        old.weight = if self.main == Some(old.node) {
            self.main_weight
        } else {
            1.
        };
        if freeze {
            old.rate = 0.;
            self.frozen_exits += 1;
        }
        if !old.paused {
            self.fades.push(Fading {
                current_weight: if blend > 0. { old.weight } else { 0. },
                decline: if blend > 0. { 1. / blend } else { 0. },
                sample: old,
            });
        }
        // A restarted/returned node is no longer an outgoing transition. Source
        // IDs, not semantic names, identify it (JumpLandRun can resolve to Run).
        self.fades.retain(|f| f.sample.node != next);
        self.main = Some(next);
        self.main_weight = 1.;
    }

    pub fn samples(&mut self, mut current: BaseSample, dt: f32) -> Vec<BaseSample> {
        let mut remaining = 1.;
        // Exact source greedy layers: the newest outgoing layer gets its share
        // first. Interrupted transitions retain their own clocks and decline.
        // This intentionally is NOT a frozen blended-pose snapshot: at dt=0,
        // A=.7/B=.3 -> C redistributes to A=.49/B=.3/C=.21, just as Bevy does.
        for fade in self.fades.iter_mut().rev() {
            fade.sample.advance(dt);
            fade.current_weight = (fade.current_weight - fade.decline * dt).max(0.);
            fade.sample.weight = fade.current_weight * remaining;
            remaining -= fade.sample.weight;
        }
        self.fades.retain(|f| f.current_weight > 0.);
        self.main = Some(current.node);
        self.main_weight = remaining;
        current.weight = remaining;
        let mut samples: Vec<_> = self.fades.iter().map(|f| f.sample.clone()).collect();
        samples.push(current);
        samples.retain(|s| s.weight > 0.);
        samples.sort_by_key(|s| s.node);
        samples
    }

    pub fn stats(&self) -> Value {
        json!({"enabled":true,"arms":self.arms,"interruptions":self.interruptions,
            "frozen_arc_exits":self.frozen_exits,"main_weight":self.main_weight,
            "outgoing":self.fades.iter().map(|f|json!({"clip":f.sample.name,"time":f.sample.time,
                "rate":f.sample.rate,"weight":f.sample.weight,"raw_weight":f.current_weight})).collect::<Vec<_>>(),
            "interruption_contract":"Bevy 0.18.1 newest-first greedy layers; no pose snapshot"})
    }
}
