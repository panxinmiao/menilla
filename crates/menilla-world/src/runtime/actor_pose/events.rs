//! Source metadata stays here; interval crossing is shared with Myth's mixer.
#[cfg(any(test, feature = "test-support"))]
use benilla_formats::{ModelAnimation, Skeleton};
#[cfg(any(test, feature = "test-support"))]
use myth::animation::{
    AnimationEvent, EventContext, EventInterval, LoopMode, sample_animation_events,
};
use myth::prelude::Vec3;

#[derive(Clone, Debug)]
pub struct CastAnimationEvent {
    pub attack_id: u64,
    pub instance: u64,
    /// Authored clip time, for provenance and offline timing verification.
    #[cfg(any(test, feature = "test-support"))]
    pub time: f32,
    pub ident: [u8; 4],
    /// Authored event payload; the source sound tags carry SoundEntries here.
    pub data: u32,
    pub bone: u16,
    pub offset: [f32; 3],
    /// Authored model-space event point, for EventFrame's missing-bone fallback.
    pub source_point: [f32; 3],
    /// Source EventFrame point captured before a display swap can replace the
    /// firing body. Readers must not resolve it against a later body instance.
    pub world_point: Option<[f32; 3]>,
    /// Actual current sequence and seconds left, not the event key timestamp.
    pub source_animation: Option<(u16, f32)>,
}

/// Independent visual readback. Audio keeps its own marker drain.
#[derive(Clone, Default)]
pub struct MissileReleaseFrame {
    pub owner: Option<myth::prelude::NodeHandle>,
    pub instance: u64,
    pub has_animation: bool,
    pub live: bool,
    pub ended: bool,
    pub markers: Vec<Vec3>,
    pub fallback: Option<Vec3>,
    pub prop_markers: Vec<crate::runtime::source_equipment::Marker>,
}

#[derive(Default)]
#[cfg(any(test, feature = "test-support"))]
pub struct CastEventState {
    bound: Option<(u64, u64)>,
    cursor: Option<(u64, f32)>,
    timeline: Vec<AnimationEvent>,
    pending: Vec<CastAnimationEvent>,
    emitted: u64,
}
#[cfg(any(test, feature = "test-support"))]
impl CastEventState {
    pub fn bind(&mut self, instance: u64, attack_id: u64) {
        self.bound = Some((instance, attack_id));
    }
    pub fn clear(&mut self) {
        self.bound = None;
        self.cursor = None;
        self.pending.clear();
        self.timeline.clear();
    }
    pub fn drain(&mut self) -> Vec<CastAnimationEvent> {
        std::mem::take(&mut self.pending)
    }
    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"emitted":self.emitted,"pending":self.pending.len(),"bound_attack":self.bound.map(|v|v.1),"clock":"actual live cast; no outgoing fades"})
    }
    #[allow(clippy::too_many_arguments)] // One actual evaluated pose interval.
    pub fn sample(
        &mut self,
        clip: &ModelAnimation,
        skeleton: &Skeleton,
        instance: u64,
        time: f32,
        masked: bool,
        audible: bool,
    ) {
        let Some((bound_instance, attack_id)) = self.bound else {
            return;
        };
        if bound_instance != instance {
            return;
        }
        if self.timeline.is_empty() {
            self.timeline = clip
                .events
                .iter()
                .map(|e| AnimationEvent::new(e.time, String::from_utf8_lossy(&e.ident)))
                .collect();
        }
        let previous = self.cursor.filter(|p| p.0 == instance).map(|p| p.1);
        if audible && previous.is_none() && time == 0. {
            return;
        }
        self.cursor = Some((instance, time));
        // Muted or interrupted layers advance their cursor silently, never
        // replaying old markers when visible again. A seek backwards is not a hit.
        if !audible || previous.is_some_and(|p| time < p) {
            return;
        }
        let mut fired = Vec::new();
        sample_animation_events(
            &self.timeline,
            "cast",
            EventInterval {
                previous: previous.unwrap_or(0.) as f64,
                current: time as f64,
                duration: clip.duration,
                loop_mode: LoopMode::Once,
                include_start: previous.is_none(),
            },
            EventContext {
                action: None,
                layer: u32::from(masked),
                instance,
            },
            &mut fired,
        );
        for event in fired {
            let source = &clip.events[event.event_index];
            let Some(bone) = skeleton.bones.get(source.bone as usize) else {
                continue;
            };
            let p = Vec3::from_array(source.position) - Vec3::from_array(bone.pivot);
            self.pending.push(CastAnimationEvent {
                attack_id,
                instance,
                ident: source.ident,
                data: source.data,
                #[cfg(any(test, feature = "test-support"))]
                time: source.time,
                bone: source.bone,
                offset: [-p.y, p.z, -p.x],
                source_point: [-source.position[1], source.position[2], -source.position[0]],
                world_point: None,
                source_animation: Some((clip.anim_id, clip.duration - time)),
            });
            self.emitted += 1;
        }
    }
}
