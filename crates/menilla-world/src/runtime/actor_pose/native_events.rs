//! Melee markers sample the accepted sequence on the actual Myth action clock.
#[cfg(test)]
#[path = "native_events_oracle_tests.rs"]
mod source_oracle_tests;
use super::CastAnimationEvent;
use myth::animation::{
    AnimationAction, AnimationEvent, EventContext, EventInterval, LoopMode,
    sample_animation_events, sample_frame_crossing_events,
};
use myth::prelude::Vec3;
use std::collections::BTreeMap;

struct ClipMarkers {
    events: Vec<(benilla_formats::AnimEvent, [f32; 3])>,
    timeline: Vec<AnimationEvent>,
    duration: f32,
    source_animation: Option<u16>,
}
pub struct NativeAttackEvents {
    clips: BTreeMap<String, ClipMarkers>,
    default_clip: Option<String>,
    current: Option<String>,
    instance: u64,
    attack: Option<u64>,
    cursor: Option<f64>,
    consumed_step: Option<(u64, u64)>,
    source_track: Option<(String, f32, bool)>,
}
impl NativeAttackEvents {
    pub fn new(model: &menilla_assets::DecodedModel) -> Self {
        let clips = model
            .clips
            .iter()
            .map(|clip| {
                let events = clip
                    .events
                    .iter()
                    .map(|event| {
                        let [x, y, z] = event.position;
                        // Source tags survive a missing attachment. The caller then
                        // resolves the marker position to the real attacker root.
                        let pivot = model
                            .bones
                            .get(event.bone as usize)
                            .map_or(Vec3::ZERO, |bone| {
                                bone.inverse_bind.inverse().transform_point3(Vec3::ZERO)
                            });
                        (*event, (Vec3::new(-y, z, -x) - pivot).to_array())
                    })
                    .collect::<Vec<_>>();
                let timeline = events
                    .iter()
                    .map(|(event, _)| {
                        AnimationEvent::new(event.time, String::from_utf8_lossy(&event.ident))
                    })
                    .collect();
                (
                    clip.name.clone(),
                    ClipMarkers {
                        events,
                        timeline,
                        duration: *clip.times.last().unwrap_or(&0.),
                        source_animation: model.metadata["source_animation_selection"]["sequences"]
                            .as_array()
                            .and_then(|rows| {
                                rows.iter().find(|row| {
                                    row["clip_name"].as_str() == Some(clip.name.as_str())
                                })
                            })
                            .and_then(|row| row["animation_id"].as_u64())
                            .and_then(|id| id.try_into().ok()),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let default_clip = model.metadata["clips"]["attack"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| clips.contains_key("attack").then(|| "attack".into()));
        Self {
            clips,
            default_clip,
            current: None,
            instance: 0,
            attack: None,
            cursor: None,
            consumed_step: None,
            source_track: None,
        }
    }
    /// Compatibility entry for the old fixed attack caller. Source drivers must
    /// bind the actual accepted canonical clip with `bind_clip` instead.
    pub fn bind(&mut self, attack: u64) {
        if let Some(clip) = self.default_clip.clone() {
            self.bind_clip(&clip, attack);
        } else {
            self.current = None;
            self.attack = None;
        }
    }
    pub fn bind_clip(&mut self, clip: &str, attack: u64) -> bool {
        if !self.clips.contains_key(clip) {
            self.current = None;
            self.attack = None;
            self.cursor = None;
            return false;
        }
        self.instance = self.instance.wrapping_add(1);
        self.current = Some(clip.to_owned());
        self.attack = Some(attack);
        self.cursor = None;
        self.consumed_step = None;
        true
    }
    pub fn current_clip(&self) -> Option<&str> {
        self.current.as_deref()
    }
    pub fn reset_update_observation(&mut self) {
        self.consumed_step = None;
    }
    pub(super) fn clear_source_track(&mut self) {
        self.source_track = None;
    }
    /// Pinned creature_anim/events.rs::advance_track + scan_events. This is
    /// deliberately distinct from Bevy's generic animation event crossing:
    /// the arm frame is silent and a following fresh arm opens at the head.
    pub fn sample_source_track(
        &mut self,
        clip_name: &str,
        node: &str,
        action: &AnimationAction,
        audible: bool,
    ) -> Vec<CastAnimationEvent> {
        if !audible {
            self.source_track = None;
            return vec![];
        }
        let previous = self
            .source_track
            .as_ref()
            .filter(|s| s.0 == node)
            .map(|s| (s.1, s.2));
        let cur = action.time;
        self.source_track = Some((node.to_owned(), cur, previous.is_none()));
        let Some((last, armed)) = previous else {
            return vec![];
        };
        let prev = if armed && last <= 0.25 { -1. } else { last };
        let Some(clip) = self.clips.get(clip_name) else {
            return vec![];
        };
        if cur == prev {
            return vec![];
        }
        let mut result = vec![];
        let mut scan = |lo, hi| {
            for (event, offset) in &clip.events {
                if event.time > lo && event.time <= hi {
                    result.push(CastAnimationEvent {
                        attack_id: self.attack.unwrap_or(0),
                        instance: self.instance,
                        ident: event.ident,
                        data: event.data,
                        bone: event.bone,
                        offset: *offset,
                        source_point: [-event.position[1], event.position[2], -event.position[0]],
                        world_point: None,
                        source_animation: clip
                            .source_animation
                            .map(|id| (id, action.clip().duration - cur)),
                        #[cfg(any(test, feature = "test-support"))]
                        time: event.time,
                    });
                }
            }
        };
        if cur >= prev {
            scan(prev, cur);
        } else {
            scan(prev, clip.duration + 1.);
            scan(-1., cur);
        }
        result
    }
    pub fn sample(&mut self, time: f32, audible: bool) -> Vec<CastAnimationEvent> {
        self.sample_phase(f64::from(time), false, audible)
    }
    /// Consume the source policy's actual update once. Muting still consumes
    /// that update; a repeated render drain cannot replay contact markers.
    pub fn sample_action(
        &mut self,
        action: &AnimationAction,
        audible: bool,
    ) -> Vec<CastAnimationEvent> {
        let Some(step) = action.frame_crossing_step() else {
            return vec![];
        };
        let key = (action.playback_instance(), step.update_index);
        if self.consumed_step.replace(key) == Some(key) || !audible {
            return vec![];
        }
        let Some(attack_id) = self.attack else {
            return vec![];
        };
        let Some(clip) = self.current.as_ref().and_then(|name| self.clips.get(name)) else {
            return vec![];
        };
        let mut fired = vec![];
        sample_frame_crossing_events(
            &clip.timeline,
            self.current.as_deref().unwrap(),
            step,
            EventContext {
                action: None,
                layer: 0,
                instance: self.instance,
            },
            &mut fired,
        );
        fired
            .into_iter()
            .map(|event| {
                let (source, offset) = &clip.events[event.event_index];
                CastAnimationEvent {
                    attack_id,
                    instance: self.instance,
                    ident: source.ident,
                    data: source.data,
                    bone: source.bone,
                    offset: *offset,
                    source_point: [-source.position[1], source.position[2], -source.position[0]],
                    world_point: None,
                    source_animation: clip
                        .source_animation
                        .map(|id| (id, action.clip().duration - action.time)),
                    #[cfg(any(test, feature = "test-support"))]
                    time: source.time,
                }
            })
            .collect()
    }
    /// `phase` is AnimationAction::playback_phase, never a second event timer.
    /// Count(N) uses loop sampling over the action's already-clamped phase.
    pub fn sample_phase(
        &mut self,
        phase: f64,
        looping: bool,
        audible: bool,
    ) -> Vec<CastAnimationEvent> {
        let Some(attack_id) = self.attack else {
            return vec![];
        };
        let Some(clip) = self.current.as_ref().and_then(|name| self.clips.get(name)) else {
            return vec![];
        };
        let previous = self.cursor.replace(phase);
        if !audible || !phase.is_finite() || previous.is_some_and(|p| phase < p) {
            return vec![];
        }
        let mut fired = vec![];
        sample_animation_events(
            &clip.timeline,
            self.current.as_deref().unwrap(),
            EventInterval {
                previous: previous.unwrap_or(0.),
                current: phase,
                duration: clip.duration,
                loop_mode: if looping {
                    LoopMode::Loop
                } else {
                    LoopMode::Once
                },
                include_start: previous.is_none(),
            },
            EventContext {
                action: None,
                layer: 0,
                instance: self.instance,
            },
            &mut fired,
        );
        fired
            .into_iter()
            .map(|event| {
                let (source, offset) = &clip.events[event.event_index];
                CastAnimationEvent {
                    attack_id,
                    instance: self.instance,
                    ident: source.ident,
                    data: source.data,
                    bone: source.bone,
                    offset: *offset,
                    source_point: [-source.position[1], source.position[2], -source.position[0]],
                    world_point: None,
                    source_animation: None,
                    #[cfg(any(test, feature = "test-support"))]
                    time: source.time,
                }
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> NativeAttackEvents {
        let source = benilla_formats::AnimEvent {
            ident: *b"$AH0",
            time: 0.3,
            data: 0,
            bone: 900,
            position: [0., 0., 0.],
        };
        NativeAttackEvents {
            clips: BTreeMap::from([(
                "actual-variation".into(),
                ClipMarkers {
                    events: vec![(source, [0., 1., 0.])],
                    timeline: vec![AnimationEvent::new(0.3, "$AH0")],
                    duration: 1.,
                    source_animation: Some(16),
                },
            )]),
            default_clip: Some("actual-variation".into()),
            current: None,
            instance: 0,
            attack: None,
            cursor: None,
            consumed_step: None,
            source_track: None,
        }
    }
    #[test]
    fn actual_clip_clock_emits_once_and_never_replays_muted_intervals() {
        let mut events = state();
        events.bind(7);
        assert!(events.sample(0.1, true).is_empty());
        let contact = events.sample(0.4, true);
        assert_eq!(contact.len(), 1);
        assert_eq!(contact[0].attack_id, 7);
        assert_eq!(contact[0].bone, 900);
        assert!(events.sample(0.4, true).is_empty());
        events.bind(9);
        assert!(events.sample(0.4, false).is_empty());
        assert!(events.sample(0.5, true).is_empty());
        assert!(!events.bind_clip("missing", 10));
        assert!(events.sample(0.5, true).is_empty());
        assert!(events.bind_clip("actual-variation", 11));
        assert_eq!(events.sample(0.4, true)[0].attack_id, 11);
    }
    #[test]
    fn actual_unwrapped_replay_clock_preserves_crossed_contacts() {
        let mut events = state();
        events.bind(1);
        assert_eq!(events.sample_phase(2.5, true, true).len(), 3);
        assert!(events.sample_phase(2.5, true, true).is_empty());
    }
    #[test]
    fn accepted_source_action_consumes_actual_frame_crossings_once() {
        use myth::animation::{AnimationClip, PlaybackPolicy};
        use std::sync::Arc;
        let mut action = AnimationAction::new(Arc::new(AnimationClip {
            name: "actual-variation".into(),
            duration: 1.,
            tracks: vec![],
            events: vec![],
        }));
        action.set_playback_policy(PlaybackPolicy::FrameCrossings);
        action.set_loop_limit(Some(2));
        let mut events = state();
        events.bind_clip("actual-variation", 100);
        action.update(3.5);
        // Source emits one tail/head pair, not all three physical cycles.
        assert_eq!(events.sample_action(&action, true).len(), 2);
        assert!(events.sample_action(&action, true).is_empty());
        action.update(1.);
        assert!(events.sample_action(&action, false).is_empty());
        assert!(events.sample_action(&action, true).is_empty());
        action.reset();
        events.bind_clip("actual-variation", 101);
        action.update(0.4);
        let contact = events.sample_action(&action, true);
        assert_eq!(contact.len(), 1);
        assert_eq!(contact[0].source_animation, Some((16, 0.6)));
        assert_eq!(contact[0].attack_id, 101);
    }
}
