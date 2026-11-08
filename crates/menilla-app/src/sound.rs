//! The viewer's MPQ/Kira binding. No game simulation or combat policy crosses this boundary.
use anyhow::{Context, Result};
use benilla_formats::{Chain, SoundKitCatalog};
use benilla_ui::script::{MusicRequest, SoundRequest};
use menilla_audio::{
    AudioConfig, AudioEngine, AudioStats, AudioStatus, Bus, ClipId, Playback, PreparedStream,
    VoiceId,
};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

pub mod ambience;
mod glue;
pub(crate) mod spell_fx;
#[cfg(target_arch = "wasm32")]
pub use menilla_world::sound::browser;
pub(crate) mod body_events;
mod model_events;
pub use menilla_world::sound::music;
pub use menilla_world::sound::stream_source;

/// Audio device and read-only archive binding used by the independent viewer.
pub struct ViewerAudio {
    chain: Arc<Chain>,
    engine: AudioEngine,
    catalog: SoundKitCatalog,
    clips: HashMap<String, ClipId>,
    remaining: HashMap<u32, Vec<u32>>,
    rng: u32,
    active: Vec<(VoiceId, String, u32)>,
    source_lanes: HashMap<VoiceId, u8>,
    music: Option<VoiceId>,
    models: model_events::ModelSounds,
    listener: myth::prelude::Vec3,
    volumes: HashMap<VoiceId, f32>,
    applied_gains: Option<menilla_world::sound::host::SoundGains>,
    source_config: menilla_world::sound::host::SourceSoundConfig,
    glue: glue::GlueMusic,
}

impl ViewerAudio {
    pub fn open(data: &Path) -> Result<Self> {
        Self::from_chain_source(Chain::open(data)?, glue::GlueStreamSource::for_data(data))
    }

    pub fn from_chain(chain: Chain) -> Result<Self> {
        Self::from_chain_source(chain, glue::GlueStreamSource::install())
    }
    /// Bind loose sound opens to an explicit --data installation as well.
    pub fn from_chain_at(chain: Chain, data: &Path) -> Result<Self> {
        Self::from_chain_source(chain, glue::GlueStreamSource::for_data(data))
    }
    fn from_chain_source(
        mut chain: Chain,
        source: stream_source::SharedStreamSource,
    ) -> Result<Self> {
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain)?;
        let chain = Arc::new(chain);
        let glue = glue::GlueMusic::new(chain.clone(), source)?;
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
            source_lanes: HashMap::new(),
            music: None,
            models: Default::default(),
            listener: myth::prelude::Vec3::ZERO,
            volumes: HashMap::new(),
            applied_gains: None,
            source_config: Default::default(),
            glue,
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
        self.play_kit_source_lane(id, bus, position, force_loop, pool_lane, None)
    }
    fn play_kit_source_lane(
        &mut self,
        id: u32,
        bus: Bus,
        position: Option<[f32; 3]>,
        force_loop: bool,
        pool_lane: bool,
        source_lane: Option<u8>,
    ) -> Result<Option<VoiceId>> {
        self.reap();
        let Some(kit) = self.catalog.get(id) else {
            return Ok(None);
        };
        let Some(selected) = menilla_world::sound::kit::select(
            kit,
            self.remaining.entry(id).or_default(),
            &mut self.rng,
            menilla_world::sound::kit::PlayRequest {
                position,
                listener: self.listener.to_array(),
                force_loop,
                dedupe_exempt: pool_lane,
                ..Default::default()
            },
        ) else {
            return Ok(None);
        };
        if source_lane.is_none()
            && selected.duplicate_blocked(self.active.iter().map(|(_, file, _)| file.as_str()))
        {
            return Ok(None);
        }
        let path = selected.path.clone();
        // Source play_kit_ext selects before its bus and duplicate admission
        // gates, then decodes and draws variation volume/pitch only afterwards.
        if let Some(lane) = source_lane {
            if (lane == 9 && self.source_lanes.values().filter(|&&b| b == 9).count() >= 6)
                || selected.duplicate_blocked(self.active.iter().map(|(_, file, _)| file.as_str()))
                || (!pool_lane && self.active.iter().filter(|(_, _, kit)| *kit == id).count() >= 2)
            {
                return Ok(None);
            }
        }
        let clip = self.clip(&path)?;
        let parameters = selected.playback(
            self.engine
                .clip_info(clip)
                .context("decoded kit sample rate")?
                .sample_rate,
            &mut self.rng,
        );
        let volume = parameters.volume;
        let voice = self.engine.play(
            clip,
            Playback {
                bus,
                volume,
                position: parameters.position,
                min_distance: parameters.min_distance,
                max_distance: parameters.max_distance,
                playback_rate: parameters.playback_rate,
                looped: parameters.looped,
                ..Default::default()
            },
        )?;
        self.volumes.insert(voice, volume);
        self.active.push((voice, path, id));
        if let Some(lane) = source_lane {
            self.source_lanes.insert(voice, lane);
        }
        Ok(Some(voice))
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

    /// The standalone viewer has no embodied mover; its complete camera pose is
    /// the source fallback. Source CVars still share the same output policy.
    pub fn sync_source_cvars(&mut self, script: &benilla_ui::script::UiScript, focused: bool) {
        let config = menilla_world::sound::host::SourceSoundConfig::read(script);
        self.source_config = config;
        let gains = config.gains(Default::default(), focused);
        if self.applied_gains == Some(gains) {
            return;
        }
        self.engine.set_master_volume(gains.master);
        for (bus, gain) in [
            (Bus::Sfx, gains.sfx),
            (Bus::Music, gains.music),
            (Bus::Ambience, gains.ambience),
            (Bus::Ui, gains.ui),
        ] {
            self.engine.set_bus_volume(bus, gain);
        }
        self.applied_gains = Some(gains);
    }

    pub fn update(&mut self, dt: f32) {
        self.engine.update(dt);
        self.reap();
    }

    /// Consume the stock GlueXML verbs separately from world PlayMusic.
    pub fn glue_request(&mut self, request: &benilla_ui::script::GlueRequest) -> bool {
        self.glue
            .request(&mut self.engine, request, self.source_config.music_enabled)
    }
    /// Called for every native frame, including the loading cover and world.
    pub fn glue_frame(&mut self, in_world: bool, world_hold: bool) {
        self.glue.update(&mut self.engine, in_world, world_hold);
    }
    pub fn glue_diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"music":self.glue.evidence(&self.engine),"source_cvars":self.source_config,
            "gains":self.applied_gains,"audio":self.engine.status(),"stats":self.engine.stats()})
    }

    fn reap(&mut self) {
        self.active
            .retain(|(voice, _, _)| self.engine.is_playing(*voice));
        self.volumes
            .retain(|voice, _| self.engine.is_playing(*voice));
        self.source_lanes
            .retain(|voice, _| self.engine.is_playing(*voice));
    }

    pub fn stop_all(&mut self) {
        self.models.runtime.release_all();
        self.engine.stop_all();
        self.active.clear();
        self.source_lanes.clear();
        self.music = None;
        self.glue.clear();
    }

    pub fn status(&self) -> AudioStatus {
        self.engine.status()
    }
    pub fn stats(&self) -> AudioStats {
        self.engine.stats()
    }
}
