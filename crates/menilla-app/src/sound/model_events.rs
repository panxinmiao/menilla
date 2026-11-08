//! Viewer output adapter for the shared source model-marker runtime.
use super::*;
use menilla_world::{
    effects::ModelEffectEvent,
    sound::{ModelSoundRuntime, Output, SourceSoundEvent},
};
use myth::prelude::{NodeHandle, Vec3};

struct Emitter {
    position: Vec3,
    voice: Option<(u32, VoiceId, f32)>,
}
#[derive(Default)]
pub(super) struct ModelSounds {
    pub(super) runtime: ModelSoundRuntime,
    emitters: HashMap<u64, Emitter>,
    next: u64,
}
impl ViewerAudio {
    /// Drain once after the engine samples the current pose. The shared runtime owns
    /// release/routing/pool order; this adapter owns only actual Kira voices.
    pub fn model_events(
        &mut self,
        events: Vec<ModelEffectEvent>,
        live: &[NodeHandle],
        dt: f32,
    ) -> Result<()> {
        let live: Vec<_> = live.iter().map(|root| format!("viewer:{root:?}")).collect();
        let events = events.into_iter().map(|marker| SourceSoundEvent {
            owner: format!("viewer:{:?}", marker.root),
            ident: marker.event.ident,
            kit: marker.event.data,
            position: marker.world_position.to_array(),
        });
        self.source_model_events(events, &live, dt)
    }
    /// Shared model-marker pool accepts actual namespaced independent M2
    /// identities as well as scene-node hosts; never invent a NodeHandle.
    pub fn source_model_events(
        &mut self,
        events: impl IntoIterator<Item = SourceSoundEvent>,
        live: &[String],
        dt: f32,
    ) -> Result<()> {
        let mut runtime = std::mem::take(&mut self.models.runtime);
        let result = runtime.sync(events, live, dt, self.listener, self);
        self.models.runtime = runtime;
        result
    }
    pub fn clear_model_sounds(&mut self) {
        for emitter in self.models.emitters.values() {
            if let Some((_, voice, _)) = emitter.voice {
                self.engine
                    .stop_voice_fade(voice, Duration::from_millis(15));
            }
        }
        self.models.emitters.clear();
        self.models.runtime = Default::default();
    }
    /// Map replacement removes model registrations, not the global ambient
    /// pool. Only the last record of an actual pooled loop starts its existing
    /// three-second fade; $SND/$DSO one-shots are never pool-owned here.
    pub fn release_model_sounds(&mut self) {
        self.models.runtime.release_all();
    }
    pub fn model_sound_stats(&self) -> serde_json::Value {
        self.models.runtime.stats()
    }
}
impl Output for ViewerAudio {
    fn one_shot(&mut self, kit: u32, position: Vec3) -> Result<()> {
        self.play_kit_source_lane(
            kit,
            Bus::Sfx,
            Some(position.to_array()),
            false,
            false,
            Some(0),
        )
        .map(|_| ())
    }
    fn cull(&mut self, listener: Vec3) {
        for emitter in self.models.emitters.values_mut() {
            if let Some((kit, voice, _)) = emitter.voice {
                if self.catalog.get(kit).is_some_and(|k| {
                    k.distance_cutoff > 0.
                        && emitter.position.distance_squared(listener) >= k.distance_cutoff.powi(2)
                }) {
                    self.engine.stop_voice(voice);
                    emitter.voice = None;
                }
            }
        }
    }
    fn available(&self) -> bool {
        true
    }
    fn has_kit(&self, id: u32) -> bool {
        self.catalog.get(id).is_some()
    }
    fn kit_looping(&self, id: u32) -> bool {
        self.catalog
            .get(id)
            .is_some_and(|kit| kit.flags & benilla_formats::sound_kit_flags::LOOPING != 0)
    }
    fn create(&mut self, position: Vec3) -> u64 {
        self.models.next += 1;
        let id = self.models.next;
        self.models.emitters.insert(
            id,
            Emitter {
                position,
                voice: None,
            },
        );
        id
    }
    fn reposition(&mut self, id: u64, position: Vec3) {
        if let Some(e) = self.models.emitters.get_mut(&id) {
            if e.position != position {
                e.position = position;
                if let Some((_, voice, _)) = e.voice {
                    self.engine.set_position(voice, position.to_array());
                }
            }
        }
    }
    fn playing(&self, id: u64, kit: u32) -> bool {
        self.models
            .emitters
            .get(&id)
            .and_then(|e| e.voice)
            .is_some_and(|(k, voice, _)| k == kit && self.engine.is_playing(voice))
    }
    fn gain(&mut self, id: u64, kit: u32, gain: f32) {
        if let Some((k, voice, base)) = self.models.emitters.get(&id).and_then(|e| e.voice) {
            if k == kit {
                self.engine
                    .set_voice_volume(voice, base * gain, Duration::ZERO);
            }
        }
    }
    fn stop(&mut self, id: u64) {
        if let Some(e) = self.models.emitters.remove(&id) {
            if let Some((_, voice, _)) = e.voice {
                self.engine.stop_voice(voice);
            }
        }
    }
    fn start(&mut self, id: u64, kit: u32, position: Vec3) {
        if let Ok(Some(voice)) =
            self.play_kit_lane(kit, Bus::Sfx, Some(position.to_array()), true, true)
        {
            let base = self.volumes.get(&voice).copied().unwrap_or(1.);
            if let Some(e) = self.models.emitters.get_mut(&id) {
                e.voice = Some((kit, voice, base));
            }
        }
    }
}
