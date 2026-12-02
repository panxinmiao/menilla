//! The viewer's MPQ/Kira binding. No game simulation or combat policy crosses this boundary.
use anyhow::{Context, Result};
use benilla_formats::{Chain, SoundKitCatalog};
use benilla_ui::script::{MusicRequest, SoundRequest};
use menilla_assets::addon_files::AddonFiles;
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
mod error_speech;
mod model_events;
#[cfg(all(feature = "native-client", not(target_arch = "wasm32")))]
pub(crate) mod liquid_loop;
pub(crate) mod source_channels;
pub(crate) mod zone;
pub use menilla_world::sound::music;
pub use menilla_world::sound::stream_source;

/// Audio device and read-only archive binding used by the independent viewer.
pub struct ViewerAudio {
    chain: Arc<Chain>,
    engine: AudioEngine,
    catalog: SoundKitCatalog,
    clips: HashMap<String, ClipId>,
    retired_clips: Vec<ClipId>,
    finished_at_clip_reap: u64,
    remaining: HashMap<u32, Vec<u32>>,
    rng: u32,
    active: Vec<(VoiceId, String, u32)>,
    source_lanes: HashMap<VoiceId, u8>,
    source_channels: source_channels::SourceChannels,
    music: Option<VoiceId>,
    models: model_events::ModelSounds,
    listener: myth::prelude::Vec3,
    volumes: HashMap<VoiceId, f32>,
    applied_gains: Option<menilla_world::sound::host::SoundGains>,
    source_config: menilla_world::sound::host::SourceSoundConfig,
    error_speech: Option<error_speech::ErrorSpeech>,
    glue: glue::GlueMusic,
    stream_source: stream_source::SharedStreamSource,
    zone: Option<zone::ZoneAudio>,
}

impl ViewerAudio {
    pub fn open(data: &Path) -> Result<Self> {
        Self::from_chain_source(
            Chain::open(data)?,
            glue::GlueStreamSource::for_data(data),
            None,
        )
    }

    pub fn from_chain(chain: Chain) -> Result<Self> {
        Self::from_chain_source(chain, glue::GlueStreamSource::install(), None)
    }
    /// Bind loose sound opens to an explicit --data installation as well.
    pub fn from_chain_at(chain: Chain, data: &Path) -> Result<Self> {
        Self::from_chain_source(chain, glue::GlueStreamSource::for_data(data), None)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn from_chain_at_with_sound_buffer(
        chain: Chain,
        data: &Path,
        size_ms: Option<&str>,
        addons: AddonFiles,
    ) -> Result<Self> {
        // Pinned Benilla's mixer latches SoundBufferSize in ms when opening the device.
        let mix_ahead_ms = size_ms
            .and_then(|value| value.trim().parse::<f64>().ok())
            .filter(|ms| ms.is_finite())
            .map(|ms| ms.round().clamp(10.0, 1000.0) as u32);
        Self::from_chain_source(
            chain,
            glue::GlueStreamSource::for_data_with_addons(data, addons),
            mix_ahead_ms,
        )
    }
    fn from_chain_source(
        mut chain: Chain,
        source: stream_source::SharedStreamSource,
        mix_ahead_ms: Option<u32>,
    ) -> Result<Self> {
        let catalog = benilla_formats::load_sound_kit_catalog(&mut chain)?;
        let areas = benilla_formats::load_area_sound_catalog(&mut chain)
            .map_err(|error| log::warn!("area sound catalogs unavailable: {error:#}"))
            .ok();
        let error_speech = benilla_formats::load_vocal_ui_sounds(&mut chain)
            .map(error_speech::ErrorSpeech::new)
            .map_err(|error| log::warn!("VocalUISounds unavailable: {error:#}"))
            .ok();
        let chain = Arc::new(chain);
        let glue = glue::GlueMusic::new(chain.clone(), source.clone())?;
        let zone = Some(zone::ZoneAudio::new(areas, chain.clone())?);
        let config = AudioConfig {
            master_volume: 1.,
            ..Default::default()
        };
        let engine = if std::env::var("WOW_NOSOUND").as_deref() == Ok("1") {
            AudioEngine::silent(config)
        } else {
            open_native_audio(config, mix_ahead_ms)
        };
        Ok(Self {
            chain,
            engine,
            catalog,
            clips: HashMap::new(),
            retired_clips: Vec::new(),
            finished_at_clip_reap: 0,
            remaining: HashMap::new(),
            rng: 0x9e37_79b9,
            active: Vec::new(),
            source_lanes: HashMap::new(),
            source_channels: Default::default(),
            music: None,
            models: Default::default(),
            listener: myth::prelude::Vec3::ZERO,
            volumes: HashMap::new(),
            applied_gains: None,
            source_config: Default::default(),
            error_speech,
            glue,
            stream_source: source,
            zone,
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
            SoundRequest::File(path) => match self.source_play_file(&path) {
                Err(error) if AddonFiles::is_addon_path(&path) => {
                    log::debug!("add-on sound {path}: {error:#}");
                    Ok(None)
                }
                result => result,
            },
        }
    }

    pub fn play_kit(&mut self, id: u32) -> Result<Option<VoiceId>> {
        self.play_kit_lane(id, Bus::Ui, None, false, false)
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn play_ui_sound(&mut self, request: SoundRequest) {
        if let Err(error) = self.play_request(request) {
            log::debug!("UI sound: {error:#}");
        }
    }
    /// The stock loot click and purse watcher play the same 2D SFX kit.
    pub(crate) fn play_coin_sound(&mut self) {
        let Some(kit) = self.catalog.interface_sound("LOOTWINDOWCOINSOUND") else {
            return;
        };
        if let Err(error) = self.source_play_kit(kit.id, None, Bus::Sfx, Default::default()) {
            log::debug!("coin sound: {error:#}");
        }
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
        self.source_play_kit(
            id,
            position,
            bus,
            source_channels::SourcePlay {
                bus: source_lane.unwrap_or(0),
                force_loop,
                dedupe_exempt: pool_lane,
                ..Default::default()
            },
        )
    }

    fn clip(&mut self, path: &str) -> Result<ClipId> {
        let key = path.to_ascii_lowercase();
        if let Some(&clip) = self.clips.get(&key) {
            return Ok(clip);
        }
        let bytes = self
            .stream_source
            .read(&self.chain, path)
            .with_context(|| format!("reading audio {path}"))?;
        let clip = self
            .engine
            .load_clip(&bytes)
            .with_context(|| format!("decoding audio {path}"))?;
        self.clips.insert(key, clip);
        Ok(clip)
    }

    pub fn play_file(&mut self, path: &str) -> Result<VoiceId> {
        self.source_play_file(path)?
            .context("PlaySoundFile channel refused")
    }

    pub fn music_request(&mut self, request: MusicRequest) -> Result<()> {
        if let Some(voice) = self.music.take() {
            self.engine.stop_voice_fade(voice, Duration::from_secs(4));
        }
        if let MusicRequest::Play(path) = request {
            let bytes: Arc<[u8]> = self.stream_source.read(&self.chain, &path)?.into();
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

    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn start_glue_movie_audio(&mut self, mp3: Vec<u8>) -> Result<Option<VoiceId>> {
        if !self.source_config.enabled || !self.engine.status().device_active {
            return Ok(None);
        }
        let stream = PreparedStream::from_bytes(mp3.into())?;
        Ok(Some(self.engine.play_stream(stream, Playback {
            bus: Bus::Uncategorized,
            ..Default::default()
        })?))
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn glue_movie_audio_seconds(&self, voice: VoiceId) -> Option<f64> {
        self.engine.voice_playback_seconds(voice)
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "native-client"))]
    pub(crate) fn stop_glue_movie_audio(&mut self, voice: VoiceId) {
        self.engine.stop_voice_fade(voice, Duration::ZERO);
    }

    pub fn set_listener(&mut self, position: [f32; 3], orientation: [f32; 4]) {
        self.listener = position.into();
        self.engine.set_listener(position, orientation);
    }

    /// The standalone viewer has no embodied mover; its complete camera pose is
    /// the source fallback. Source CVars still share the same output policy.
    pub fn sync_source_cvars(&mut self, script: &benilla_ui::script::UiScript, focused: bool) {
        let config = menilla_world::sound::host::SourceSoundConfig::read(script);
        if self.applied_gains.is_none() || config.enabled != self.source_config.enabled {
            self.engine.set_bus_volume(Bus::Uncategorized, if config.enabled { 1. } else { 0. });
        }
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
        if !self.retired_clips.is_empty()
            && self.engine.stats().finished != self.finished_at_clip_reap
        {
            self.unload_retired_clips();
        }
    }

    /// A new map decodes its own samples. Voices still playing keep their old PCM until EOF.
    #[cfg(any(test, all(not(target_arch = "wasm32"), feature = "native-client")))]
    pub(crate) fn evict_map_clips(&mut self) {
        self.retired_clips
            .extend(self.clips.drain().map(|(_, clip)| clip));
        self.unload_retired_clips();
    }

    fn unload_retired_clips(&mut self) {
        self.finished_at_clip_reap = self.engine.stats().finished;
        self.retired_clips
            .retain(|&clip| !self.engine.unload_clip(clip));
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
            .retain(|(voice, _, _)| self.engine.voice_active(*voice));
        self.volumes
            .retain(|voice, _| self.engine.voice_active(*voice));
        self.source_lanes
            .retain(|voice, _| self.engine.voice_active(*voice));
        self.source_channels
            .channels
            .retain(|voice, _| self.engine.voice_active(*voice));
    }

    pub fn stop_all(&mut self) {
        self.source_zone_leave();
        self.models.runtime.release_all();
        self.engine.stop_all();
        self.active.clear();
        self.source_channels.channels.clear();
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

fn open_native_audio(config: AudioConfig, mix_ahead_ms: Option<u32>) -> AudioEngine {
    #[cfg(windows)]
    if std::env::var("WOW_AUDIO_STEREO").as_deref() == Ok("1") {
        match AudioEngine::new_with_stereo_output(config.clone(), mix_ahead_ms) {
            Ok(engine) => {
                log::info!("opened Windows shared audio at 44.1 kHz stereo");
                return engine;
            }
            Err(error) => log::warn!("44.1 kHz stereo output unavailable ({error}); using default"),
        }
    }
    match mix_ahead_ms {
        Some(ms) => AudioEngine::default_or_silent_with_mix_ahead(config, ms),
        None => AudioEngine::default_or_silent(config),
    }
}
