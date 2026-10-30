//! The viewer's MPQ/Kira binding. No game simulation or combat policy crosses this boundary.
use anyhow::{Context, Result};
use benilla_formats::{sound_kit_flags, Chain, SoundKitCatalog};
use benilla_ui::script::{MusicRequest, SoundRequest};
use menilla_audio::{
    AudioConfig, AudioEngine, AudioStats, AudioStatus, Bus, ClipId, Playback, PreparedStream,
    VoiceId,
};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

pub mod ambience;
#[cfg(target_arch = "wasm32")]
pub mod browser;
pub mod emitter_pool;
mod model_events;
pub mod music;
pub mod rooms;
pub mod stream_source;
pub mod variation;

/// Audio device and read-only archive binding used by the independent viewer.
pub struct ViewerAudio {
    chain: Arc<Chain>,
    engine: AudioEngine,
    catalog: SoundKitCatalog,
    clips: HashMap<String, ClipId>,
    remaining: HashMap<u32, Vec<u32>>,
    rng: u32,
    active: Vec<(VoiceId, String, u32)>,
    music: Option<VoiceId>,
    models: model_events::ModelSounds,
    listener: myth::prelude::Vec3,
    volumes: HashMap<VoiceId, f32>,
}

impl ViewerAudio {
    pub fn open(data: &Path) -> Result<Self> {
        Self::from_chain(Chain::open(data)?)
    }

    pub fn from_chain(mut chain: Chain) -> Result<Self> {
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain)?;
        let chain = Arc::new(chain);
        let config = AudioConfig::default();
        let engine = if std::env::var("WOW_NOSOUND").as_deref() == Ok("1") {
            AudioEngine::silent(config)
        } else {
            AudioEngine::default_or_silent(config)
        };
        Ok(Self {
            chain,
            engine,
            catalog,
            clips: HashMap::new(),
            remaining: HashMap::new(),
            rng: 0x16be_8aa9,
            active: Vec::new(),
            music: None,
            models: Default::default(),
            listener: myth::prelude::Vec3::ZERO,
            volumes: HashMap::new(),
        })
    }

    pub fn play_request(&mut self, request: SoundRequest) -> Result<Option<VoiceId>> {
        match request {
            SoundRequest::KitName(name) => {
                let id = self.catalog.interface_sound(&name).map(|kit| kit.id);
                match id {
                    Some(id) => self.play_kit(id),
                    None => Ok(None),
                }
            }
            SoundRequest::File(path) => self.play_file(&path).map(Some),
        }
    }

    /// `sound/kit.rs::pick_variation`: the same depleting weighted pool, kept per kit.
    fn pick(&mut self, id: u32, weights: &[u32]) -> usize {
        if weights.len() == 1 {
            return 0;
        }
        let state = self.remaining.entry(id).or_insert_with(|| weights.to_vec());
        let mut total: u32 = state.iter().sum();
        if total == 0 {
            state.copy_from_slice(weights);
            total = state.iter().sum();
        }
        if total == 0 {
            return 0;
        }
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        let draw = x % total;
        let mut sum = 0u32;
        for (index, weight) in state.iter_mut().enumerate() {
            sum += *weight;
            if sum > draw {
                *weight -= 1;
                return index;
            }
        }
        state.len() - 1
    }

    pub fn play_kit(&mut self, id: u32) -> Result<Option<VoiceId>> {
        self.play_kit_lane(id, Bus::Ui, None, false, false)
    }
    fn play_kit_lane(
        &mut self,
        id: u32,
        bus: Bus,
        position: Option<[f32; 3]>,
        force_loop: bool,
        pool_lane: bool,
    ) -> Result<Option<VoiceId>> {
        self.reap();
        let Some(kit) = self.catalog.get(id) else {
            return Ok(None);
        };
        if kit.files.is_empty() {
            return Ok(None);
        }
        let weights: Vec<_> = kit.files.iter().map(|(_, weight)| *weight).collect();
        let flags = kit.flags;
        let base_volume = kit.volume;
        let min_distance = kit.min_distance;
        let cutoff = kit.distance_cutoff;
        if position.is_some_and(|p| {
            cutoff > 0.
                && myth::prelude::Vec3::from(p).distance_squared(self.listener) >= cutoff * cutoff
        }) {
            return Ok(None);
        }
        let index = self.pick(id, &weights);
        let path = self.catalog.get(id).unwrap().files[index].0.clone();
        if !pool_lane
            && flags & sound_kit_flags::NO_DUPLICATES != 0
            && self
                .active
                .iter()
                .any(|(_, file, _)| file.eq_ignore_ascii_case(&path))
        {
            return Ok(None);
        }
        let clip = self.clip(&path)?;
        let volume = if flags & sound_kit_flags::VARY_VOLUME != 0 {
            (f64::from(base_volume) + f64::from(self.variation_draw() - 15) * 0.01).clamp(0.0, 1.0)
                as f32
        } else {
            base_volume.clamp(0.0, 1.0)
        };
        let playback_rate = if flags & sound_kit_flags::VARY_PITCH != 0 {
            let frequency = 22050i32.wrapping_mul(self.variation_draw().wrapping_add(0x55)) / 100;
            frequency as f32 / self.engine.clip_info(clip).unwrap().sample_rate as f32
        } else {
            1.0
        };
        let voice = self.engine.play(
            clip,
            Playback {
                bus,
                volume,
                position: position.filter(|_| cutoff > 0.),
                min_distance: min_distance.max(0.001),
                max_distance: cutoff.max(min_distance + 0.001),
                playback_rate,
                looped: force_loop || flags & sound_kit_flags::LOOPING != 0,
                ..Default::default()
            },
        )?;
        self.volumes.insert(voice, volume);
        self.active.push((voice, path, id));
        Ok(Some(voice))
    }

    fn variation_draw(&mut self) -> i32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        ((u64::from(x) * 31) >> 32) as i32
    }

    fn clip(&mut self, path: &str) -> Result<ClipId> {
        let key = path.to_ascii_lowercase();
        if let Some(&clip) = self.clips.get(&key) {
            return Ok(clip);
        }
        let bytes = self
            .chain
            .read(path)
            .with_context(|| format!("reading audio {path}"))?;
        let clip = self
            .engine
            .load_clip(&bytes)
            .with_context(|| format!("decoding audio {path}"))?;
        self.clips.insert(key, clip);
        Ok(clip)
    }

    pub fn play_file(&mut self, path: &str) -> Result<VoiceId> {
        self.reap();
        // The original PlaySoundFile lane has two simultaneous channels.
        if self.active.iter().filter(|(_, _, kit)| *kit == 0).count() >= 2 {
            anyhow::bail!("PlaySoundFile lane is full");
        }
        let clip = self.clip(path)?;
        let voice = self.engine.play(
            clip,
            Playback {
                bus: Bus::Ui,
                ..Default::default()
            },
        )?;
        self.active.push((voice, path.to_string(), 0));
        Ok(voice)
    }

    pub fn music_request(&mut self, request: MusicRequest) -> Result<()> {
        if let Some(voice) = self.music.take() {
            self.engine.stop_voice_fade(voice, Duration::from_secs(4));
        }
        if let MusicRequest::Play(path) = request {
            let bytes: Arc<[u8]> = self.chain.read(&path)?.into();
            let stream = PreparedStream::from_bytes(bytes)?;
            self.music = Some(self.engine.play_stream(
                stream,
                Playback {
                    bus: Bus::Music,
                    looped: true,
                    ..Default::default()
                },
            )?);
        }
        Ok(())
    }

    pub fn set_listener(&mut self, position: [f32; 3], orientation: [f32; 4]) {
        self.listener = position.into();
        self.engine.set_listener(position, orientation);
    }

    pub fn update(&mut self, dt: f32) {
        self.engine.update(dt);
        self.reap();
    }

    fn reap(&mut self) {
        self.active
            .retain(|(voice, _, _)| self.engine.is_playing(*voice));
        self.volumes
            .retain(|voice, _| self.engine.is_playing(*voice));
    }

    pub fn stop_all(&mut self) {
        self.models.pool.release_all();
        self.engine.stop_all();
        self.active.clear();
        self.music = None;
    }

    pub fn status(&self) -> AudioStatus {
        self.engine.status()
    }
    pub fn stats(&self) -> AudioStats {
        self.engine.stats()
    }
}
