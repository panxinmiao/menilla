//! Source model-event IO. The model host alone emits markers; no second timer.
use super::{
    emitter_pool::{AmbientEmitterPool, Output},
    *,
};
use menilla_world::effects::ModelEffectEvent;
use myth::prelude::{NodeHandle, Vec3};

struct Emitter {
    position: Vec3,
    voice: Option<(u32, VoiceId, f32)>,
}
#[derive(Default)]
pub(super) struct ModelSounds {
    pub(super) pool: AmbientEmitterPool,
    emitters: HashMap<u64, Emitter>,
    owners: HashMap<NodeHandle, u64>,
    next: u64,
}
impl ViewerAudio {
    /// Drain once after the engine samples the current animation pose. Removing
    /// a resident owner releases its actual registration, including silent pools.
    pub fn model_events(
        &mut self,
        events: Vec<ModelEffectEvent>,
        live: &[NodeHandle],
        dt: f32,
    ) -> Result<()> {
        let mut pool = std::mem::take(&mut self.models.pool);
        self.models.owners.retain(|root, id| {
            if live.contains(root) {
                true
            } else {
                pool.release(*id);
                false
            }
        });
        let mut failure = None;
        for marker in events {
            let owner = *self.models.owners.entry(marker.root).or_insert_with(|| {
                self.models.next += 1;
                self.models.next
            });
            match &marker.event.ident {
                b"$DSL" if marker.event.data != 0 => pool.register(
                    owner,
                    marker.event.data,
                    marker.world_position,
                    self.listener,
                ),
                b"$DSE" => pool.release(owner),
                b"$SND" | b"$DSO" if marker.event.data != 0 => {
                    if let Err(e) = self.play_kit_lane(
                        marker.event.data,
                        Bus::Sfx,
                        Some(marker.world_position.to_array()),
                        false,
                        false,
                    ) {
                        failure = Some(e);
                    }
                }
                _ => {}
            }
        }
        for emitter in self.models.emitters.values_mut() {
            if let Some((kit, voice, _)) = emitter.voice {
                if self.catalog.get(kit).is_some_and(|k| {
                    k.distance_cutoff > 0.
                        && emitter.position.distance_squared(self.listener)
                            >= k.distance_cutoff.powi(2)
                }) {
                    self.engine.stop_voice(voice);
                    emitter.voice = None;
                }
            }
        }
        pool.pump(dt, self.listener, self);
        self.models.pool = pool;
        if let Some(e) = failure {
            Err(e)
        } else {
            Ok(())
        }
    }
    pub fn model_sound_stats(&self) -> serde_json::Value {
        self.models.pool.stats()
    }
}
impl Output for ViewerAudio {
    fn available(&self) -> bool {
        true
    }
    fn has_kit(&self, id: u32) -> bool {
        self.catalog.get(id).is_some()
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
                if let Some((_, v, _)) = e.voice {
                    self.engine.set_position(v, position.to_array());
                }
            }
        }
    }
    fn playing(&self, id: u64, kit: u32) -> bool {
        self.models
            .emitters
            .get(&id)
            .and_then(|e| e.voice)
            .is_some_and(|(k, v, _)| k == kit && self.engine.is_playing(v))
    }
    fn gain(&mut self, id: u64, kit: u32, gain: f32) {
        if let Some((k, v, base)) = self.models.emitters.get(&id).and_then(|e| e.voice) {
            if k == kit {
                self.engine.set_voice_volume(v, base * gain, Duration::ZERO);
            }
        }
    }
    fn stop(&mut self, id: u64) {
        if let Some(e) = self.models.emitters.remove(&id) {
            if let Some((_, v, _)) = e.voice {
                self.engine.stop_voice(v);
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
