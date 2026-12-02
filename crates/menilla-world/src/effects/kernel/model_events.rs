//! Source model markers sample the same owner clock as the posed FX palette.
use super::{InstanceSource, Model};
use benilla_formats::{AnimEvent, ModelAnimation};
use myth::animation::{
    sample_animation_events, AnimationEvent, EventContext, EventInterval, LoopMode,
};

pub(super) struct ModelClock<'a> {
    pub clip: Option<&'a ModelAnimation>,
    pub time: f32,
    pub phase: f32,
    pub looping: bool,
    pub arm: u8,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::kernel::Stage;
    #[test]
    fn actual_owner_phase_crosses_wraps_once_without_replaying_culled_keys() {
        let clip = ModelAnimation {
            anim_id: 0,
            seq_index: 0,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.,
            looping: true,
            move_speed: 0.,
            blend_time: 0.,
            bounds_center: [0.; 3],
            bounds_radius: 0.,
            bounds_min: [0.; 3],
            bounds_max: [0.; 3],
            frequency: 1,
            variation_next: None,
            min_replay: 1,
            max_replay: 1,
            bones: vec![],
            events: [(0.05, *b"$SHK"), (0.5, *b"$FSD"), (0.95, *b"$SHK")]
                .into_iter()
                .map(|(time, ident)| AnimEvent {
                    time,
                    ident,
                    data: 9,
                    bone: 0,
                    position: [0.; 3],
                })
                .collect(),
        };
        let model = Model {
            path: String::new(),
            bounds: None,
            owner_reach: 0.,
            meshes: vec![],
            skeleton: Default::default(),
            globals: vec![],
            animations: vec![clip],
            idle_seq: None,
            emitters: vec![],
            ribbons: vec![],
        };
        let mut owner = InstanceSource {
            object_clock: None,
            age: 0.9,
            duration: 10.,
            decay_age: None,
            stage: Stage::Area,
            hold_birth: false,
        };
        let mut events = ModelEventCursor::default();
        assert_eq!(events.sample(&model, &owner, true).len(), 1);
        owner.age = 1.1;
        assert!((model.clock(&owner).1 - 0.1).abs() < 1e-5);
        assert_eq!(events.sample(&model, &owner, true).len(), 2);
        assert!(events.sample(&model, &owner, true).is_empty());
        owner.age = 1.96;
        assert!(events.sample(&model, &owner, false).is_empty());
        owner.age = 2.1;
        assert_eq!(events.sample(&model, &owner, true).len(), 1);
        owner.age = 0.1;
        assert!(
            events.sample(&model, &owner, true).is_empty(),
            "seek is not a replay"
        );
    }
}
impl<'a> ModelClock<'a> {
    pub fn new(clip: Option<&'a ModelAnimation>, phase: f32, looping: bool, arm: u8) -> Self {
        Self {
            clip,
            phase,
            looping,
            arm,
            time: clip.map_or(phase, |c| super::sequence_time(phase, c.duration, looping)),
        }
    }
}

#[derive(Default)]
pub struct ModelEventCursor {
    previous: Option<(usize, u8, f32)>,
    timeline: Vec<AnimationEvent>,
    sequence: Option<usize>,
}
impl ModelEventCursor {
    /// Does not advance animation. Hidden/parked owners advance silently and
    /// never replay old markers when visible again; an arm/seek starts anew.
    pub fn sample(
        &mut self,
        model: &Model,
        owner: &InstanceSource,
        exposed: bool,
    ) -> Vec<AnimEvent> {
        let clock = model.model_clock(owner);
        let Some(clip) = clock.clip else {
            self.previous = None;
            return Vec::new();
        };
        let previous = self
            .previous
            .filter(|(seq, arm, _)| *seq == clip.seq_index && *arm == clock.arm);
        self.previous = Some((clip.seq_index, clock.arm, clock.phase));
        if !exposed || previous.is_some_and(|(_, _, time)| clock.phase < time) {
            return Vec::new();
        }
        if self.sequence != Some(clip.seq_index) {
            self.timeline = clip
                .events
                .iter()
                .map(|e| AnimationEvent::new(e.time, String::from_utf8_lossy(&e.ident)))
                .collect();
            self.sequence = Some(clip.seq_index);
        }
        let mut fired = Vec::new();
        sample_animation_events(
            &self.timeline,
            "source_model",
            EventInterval {
                previous: previous.map_or(0., |(_, _, time)| time) as f64,
                current: clock.phase as f64,
                duration: clip.duration,
                loop_mode: if clock.looping {
                    LoopMode::Loop
                } else {
                    LoopMode::Once
                },
                include_start: previous.is_none(),
            },
            EventContext {
                action: None,
                layer: 0,
                instance: 0,
            },
            &mut fired,
        );
        fired
            .into_iter()
            .map(|event| clip.events[event.event_index])
            .filter(|event| {
                matches!(
                    &event.ident,
                    b"$SHK" | b"$SND" | b"$DSO" | b"$DSL" | b"$DSE"
                ) || crate::sound::gameobject::event_slot(&event.ident).is_some()
            })
            .collect()
    }
}
