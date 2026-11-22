//! Small game-independent audio runtime. Gameplay supplies bytes and committed
//! events; this crate never opens game archives or consumes a gameplay RNG.
mod output;
#[cfg(target_arch = "wasm32")]
mod web_remote;
#[cfg(target_arch = "wasm32")]
pub mod web_worker;

const DEFAULT_MIX_AHEAD_MS: u32 = 50;

#[cfg(not(target_arch = "wasm32"))]
use kira::sound::{
    FromFileError,
    streaming::{StreamingSoundData, StreamingSoundHandle},
};
use kira::{
    AudioManager, AudioManagerSettings, Capacities, Decibels, Frame, Tween,
    listener::ListenerHandle,
    sound::{
        PlaybackState,
        static_sound::{StaticSoundData, StaticSoundHandle, StaticSoundSettings},
    },
    track::{SpatialTrackBuilder, SpatialTrackHandle, TrackBuilder, TrackHandle},
};
use std::{
    collections::HashMap,
    fmt,
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Compare short alternate encodings of one recording, allowing codec quantization.
#[cfg(not(target_arch = "wasm32"))]
pub fn same_pcm_recording(first: &[u8], second: &[u8]) -> bool {
    if first == second {
        return !first.is_empty();
    }
    let (Ok(first), Ok(second)) = (
        StaticSoundData::from_cursor(Cursor::new(first)),
        StaticSoundData::from_cursor(Cursor::new(second)),
    ) else {
        return false;
    };
    if first.sample_rate != second.sample_rate || first.frames.len() != second.frames.len() {
        return false;
    }
    let (mut product, mut first_power, mut second_power) = (0., 0., 0.);
    for (a, b) in first.frames.iter().zip(second.frames.iter()) {
        for (a, b) in [(a.left, b.left), (a.right, b.right)] {
            let (a, b) = (f64::from(a), f64::from(b));
            product += a * b;
            first_power += a * a;
            second_power += b * b;
        }
    }
    let power = (first_power * second_power).sqrt();
    power > 0. && product > 0.9999 * power
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClipId(u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VoiceId(u64);

/// Explicit asynchronous failure of one stream, retained by its interested host.
/// EOF and requested stops are not failures. No global terminal history is kept.
#[derive(Clone, Default)]
pub struct VoiceFailureWatch(Arc<AtomicBool>);
impl VoiceFailureWatch {
    pub fn failed(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
    fn reject(&self, stopping: bool) {
        if !stopping {
            self.0.store(true, Ordering::Relaxed);
        }
    }
}

/// A prepared long sound. Native builds retain a decoder and decode PCM on its
/// worker during playback. Browsers prepare only bounded encoded bytes and header
/// metadata here; a separate decoder Worker prepares PCM without blocking either
/// the page or the independent Kira mixer Worker.
/// No archive or backend type leaks into hosts.
pub struct PreparedStream {
    #[cfg(not(target_arch = "wasm32"))]
    data: StreamingSoundData<FromFileError>,
    #[cfg(target_arch = "wasm32")]
    bytes: Arc<[u8]>,
    #[cfg(target_arch = "wasm32")]
    info: ClipInfo,
    encoded_bytes: usize,
}
impl PreparedStream {
    pub fn from_bytes(bytes: Arc<[u8]>) -> Result<Self, AudioError> {
        let encoded_bytes = bytes.len();
        #[cfg(not(target_arch = "wasm32"))]
        let data = StreamingSoundData::from_cursor(Cursor::new(bytes))
            .map_err(|error| AudioError::Decode(error.to_string()))?;
        #[cfg(target_arch = "wasm32")]
        let info = web_remote::probe_audio(bytes.clone())?;
        Ok(Self {
            #[cfg(not(target_arch = "wasm32"))]
            data,
            #[cfg(target_arch = "wasm32")]
            bytes,
            #[cfg(target_arch = "wasm32")]
            info,
            encoded_bytes,
        })
    }
    pub fn duration_seconds(&self) -> f64 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.data.duration().as_secs_f64()
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.info.duration_seconds
        }
    }
    pub fn encoded_bytes(&self) -> usize {
        self.encoded_bytes
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ClipInfo {
    pub sample_rate: u32,
    pub duration_seconds: f64,
    pub frames: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(usize)]
pub enum Bus {
    Ui,
    Sfx,
    Ambience,
    Music,
    /// Master gain without a category slider. Hosts may still mute this bus.
    Uncategorized,
}
impl Bus {
    const ALL: [Self; 5] = [Self::Ui, Self::Sfx, Self::Ambience, Self::Music, Self::Uncategorized];
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AudioConfig {
    pub max_voices: usize,
    pub max_clips: usize,
    pub max_decoded_bytes: usize,
    /// Conservative sum of encoded buffers retained by playing streams.
    pub max_stream_encoded_bytes: usize,
    pub sample_rate: u32,
    pub master_volume: f32,
}
impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            max_voices: 64,
            max_clips: 512,
            max_decoded_bytes: 128 * 1024 * 1024,
            max_stream_encoded_bytes: 32 * 1024 * 1024,
            sample_rate: 48_000,
            master_volume: 0.65,
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Playback {
    pub bus: Bus,
    pub owner: Option<u64>,
    /// Linear amplitude; limited to 0..=4 to protect the mix from bad content.
    pub volume: f32,
    pub looped: bool,
    pub position: Option<[f32; 3]>,
    pub min_distance: f32,
    pub max_distance: f32,
    pub playback_rate: f32,
    /// Disable distance gain when a caller owns its attenuation curve. Spatial
    /// panning remains active; existing consumers retain the backend curve.
    #[serde(default = "default_spatial_attenuation")]
    pub spatial_attenuation: bool,
}
fn default_spatial_attenuation() -> bool {
    true
}
impl Default for Playback {
    fn default() -> Self {
        Self {
            bus: Bus::Sfx,
            owner: None,
            volume: 1.0,
            looped: false,
            position: None,
            min_distance: 5.0,
            max_distance: 60.0,
            playback_rate: 1.0,
            spatial_attenuation: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioError {
    Device(String),
    Decode(String),
    InvalidInput(&'static str),
    UnknownClip,
    VoiceLimit,
    ClipLimit,
    DecodedBudget,
    StreamBudget,
    Backend(String),
    NotOffline,
}
impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AudioError {}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AudioStatus {
    pub device_active: bool,
    pub device_name: Option<String>,
    pub fallback_reason: Option<String>,
    pub sample_rate: u32,
    pub stream_errors: u64,
    pub output_frames: u64,
    /// Device frames replaced with silence because the mix ring ran empty.
    #[serde(default)]
    pub output_underrun_frames: u64,
}
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct AudioStats {
    pub active_voices: usize,
    pub loaded_clips: usize,
    pub decoded_bytes: usize,
    pub active_streams: usize,
    pub stream_encoded_bytes: usize,
    pub stream_decode_errors: u64,
    pub played: u64,
    pub rejected: u64,
    pub finished: u64,
    pub stopped: u64,
}

enum VoiceHandle {
    Static(StaticSoundHandle),
    #[cfg(not(target_arch = "wasm32"))]
    Stream(StreamingSoundHandle<FromFileError>),
}
impl VoiceHandle {
    fn state(&self) -> PlaybackState {
        match self {
            Self::Static(h) => h.state(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.state(),
        }
    }
    fn stop(&mut self, tween: Tween) {
        match self {
            Self::Static(h) => h.stop(tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.stop(tween),
        }
    }
    fn set_volume(&mut self, volume: Decibels, tween: Tween) {
        match self {
            Self::Static(h) => h.set_volume(volume, tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.set_volume(volume, tween),
        }
    }
    fn pause(&mut self, tween: Tween) {
        match self {
            Self::Static(h) => h.pause(tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.pause(tween),
        }
    }
    fn resume(&mut self, tween: Tween) {
        match self {
            Self::Static(h) => h.resume(tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.resume(tween),
        }
    }
    fn decode_failed(&mut self) -> bool {
        match self {
            Self::Static(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Stream(h) => h.pop_error().is_some(),
        }
    }
}
struct Voice {
    clip: Option<ClipId>,
    handle: VoiceHandle,
    encoded_bytes: usize,
    /// Browser music retains PCM rather than an OS-thread streaming decoder.
    decoded_bytes: usize,
    spatial: Option<SpatialTrackHandle>,
    bus: Bus,
    owner: Option<u64>,
    paused: bool,
    published_paused: bool,
    pending_pause: Option<(bool, Duration)>,
    stopping: bool,
    stop_fade: Duration,
    failure: Option<VoiceFailureWatch>,
}

pub struct AudioEngine {
    #[cfg(target_arch = "wasm32")]
    remote: Option<web_remote::Remote>,
    manager: AudioManager<output::Output>,
    listener: ListenerHandle,
    buses: Vec<TrackHandle>,
    clips: HashMap<ClipId, StaticSoundData>,
    voices: HashMap<VoiceId, Voice>,
    serial: u64,
    config: AudioConfig,
    stats: AudioStats,
    status: AudioStatus,
    offline_fraction: f64,
    world_paused: bool,
}

fn ramp() -> Tween {
    Tween {
        duration: Duration::from_millis(15),
        ..Default::default()
    }
}
fn snap() -> Tween {
    Tween {
        duration: Duration::ZERO,
        ..Default::default()
    }
}
fn gain(value: f32) -> Decibels {
    if value <= 0.0001 {
        Decibels::SILENCE
    } else {
        Decibels(20.0 * value.log10())
    }
}
fn point(v: [f32; 3]) -> mint::Vector3<f32> {
    mint::Vector3 {
        x: v[0],
        y: v[1],
        z: v[2],
    }
}

impl AudioEngine {
    /// Try the default output device. Call `default_or_silent` for non-fatal
    /// startup; explicit `new` preserves the device error for acceptance tools.
    pub fn new(config: AudioConfig) -> Result<Self, AudioError> {
        Self::new_with_mix_ahead(config, DEFAULT_MIX_AHEAD_MS)
    }

    fn new_with_mix_ahead(config: AudioConfig, mix_ahead_ms: u32) -> Result<Self, AudioError> {
        {
            #[cfg(target_arch = "wasm32")]
            {
                let mut engine = Self::create(config.clone(), false, mix_ahead_ms, false)?;
                engine.remote = Some(web_remote::Remote::new(config)?);
                return Ok(engine);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::create(config, true, mix_ahead_ms, false)
        }
    }

    /// Request a stereo 44.1 kHz shared stream on the default Windows endpoint.
    /// WASAPI converts it to the endpoint format without changing system settings.
    #[cfg(windows)]
    pub fn new_with_stereo_output(
        config: AudioConfig,
        mix_ahead_ms: Option<u32>,
    ) -> Result<Self, AudioError> {
        Self::create(config, true, mix_ahead_ms.unwrap_or(DEFAULT_MIX_AHEAD_MS), true)
    }

    pub fn silent(config: AudioConfig) -> Self {
        // Normalize caller-provided capacities exactly as device creation does;
        // this path has no fallible OS operation or game resource dependency.
        Self::create(config, false, DEFAULT_MIX_AHEAD_MS, false)
            .expect("offline mixer resources are reserved at creation")
    }

    pub fn default_or_silent(config: AudioConfig) -> Self {
        Self::default_or_silent_with_mix_ahead(config, DEFAULT_MIX_AHEAD_MS)
    }

    /// Choose the native device's PCM lead at startup. Offline and web
    /// playback retain their existing timelines.
    pub fn default_or_silent_with_mix_ahead(config: AudioConfig, mix_ahead_ms: u32) -> Self {
        match Self::new_with_mix_ahead(config.clone(), mix_ahead_ms) {
            Ok(engine) => engine,
            Err(error) => {
                let mut engine = Self::silent(config);
                engine.status.fallback_reason = Some(error.to_string());
                engine
            }
        }
    }

    fn create(
        mut config: AudioConfig,
        device: bool,
        _mix_ahead_ms: u32,
        _windows_stereo_output: bool,
    ) -> Result<Self, AudioError> {
        config.max_voices = config.max_voices.clamp(1, 512);
        config.max_clips = config.max_clips.max(1);
        config.sample_rate = config.sample_rate.clamp(8000, 192000);
        if !config.master_volume.is_finite() {
            config.master_volume = 0.65;
        }
        config.master_volume = config.master_volume.clamp(0.0, 1.0);
        let settings = AudioManagerSettings::<output::Output> {
            backend_settings: output::Settings {
                device,
                sample_rate: config.sample_rate,
                #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
                mix_ahead_ms: _mix_ahead_ms,
                #[cfg(all(windows, feature = "device"))]
                stereo_output: _windows_stereo_output,
            },
            capacities: Capacities {
                sub_track_capacity: Bus::ALL.len(),
                listener_capacity: 1,
                ..Default::default()
            },
            internal_buffer_size: 256,
            main_track_builder: kira::track::MainTrackBuilder::new()
                .volume(gain(config.master_volume)),
        };
        let mut manager = AudioManager::new(settings)?;
        let listener = manager
            .add_listener(
                point([0.0; 3]),
                mint::Quaternion {
                    v: point([0.0; 3]),
                    s: 1.0,
                },
            )
            .map_err(|e| AudioError::Backend(e.to_string()))?;
        let mut buses = Vec::with_capacity(Bus::ALL.len());
        for _ in Bus::ALL {
            buses.push(
                manager
                    .add_sub_track(
                        TrackBuilder::new()
                            // The logical voice cap is enforced before playback.
                            // Allow one callback's retired handles to remain in
                            // Kira's asynchronous resource queue until it drains.
                            .sound_capacity(config.max_voices * 2)
                            .sub_track_capacity(config.max_voices * 2),
                    )
                    .map_err(|e| AudioError::Backend(e.to_string()))?,
            );
        }
        let backend = manager.backend_mut();
        let status = AudioStatus {
            device_active: backend.device_active(),
            device_name: backend.device_name.clone(),
            fallback_reason: None,
            sample_rate: backend.sample_rate,
            stream_errors: 0,
            output_frames: 0,
            output_underrun_frames: 0,
        };
        Ok(Self {
            #[cfg(target_arch = "wasm32")]
            remote: None,
            manager,
            listener,
            buses,
            clips: HashMap::new(),
            voices: HashMap::new(),
            serial: 0,
            config,
            stats: AudioStats::default(),
            status,
            offline_fraction: 0.0,
            world_paused: false,
        })
    }

    /// Decode a short sound once. Encoded resource lookup and cache keys belong
    /// to the host; the returned clip can be shared by independent voices.
    pub fn load_clip(&mut self, bytes: &[u8]) -> Result<ClipId, AudioError> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.load_clip(bytes);
        }
        if self.clips.len() >= self.config.max_clips {
            return Err(AudioError::ClipLimit);
        }
        let data = StaticSoundData::from_cursor(Cursor::new(bytes))
            .map_err(|e| AudioError::Decode(e.to_string()))?;
        self.insert_clip(data)
    }

    pub fn load_pcm(
        &mut self,
        frames: &[[f32; 2]],
        sample_rate: u32,
    ) -> Result<ClipId, AudioError> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.load_pcm(frames, sample_rate);
        }
        if !(8000..=192000).contains(&sample_rate)
            || frames.iter().flatten().any(|n| !n.is_finite())
        {
            return Err(AudioError::InvalidInput("PCM format"));
        }
        self.insert_clip(StaticSoundData {
            sample_rate,
            frames: frames
                .iter()
                .map(|f| Frame::new(f[0], f[1]))
                .collect::<Vec<_>>()
                .into(),
            settings: StaticSoundSettings::default(),
            slice: None,
        })
    }

    fn insert_clip(&mut self, data: StaticSoundData) -> Result<ClipId, AudioError> {
        if self.clips.len() >= self.config.max_clips {
            return Err(AudioError::ClipLimit);
        }
        if data.frames.is_empty() {
            return Err(AudioError::InvalidInput("empty clip"));
        }
        let bytes = std::mem::size_of_val(data.frames.as_ref());
        if self.stats.decoded_bytes.saturating_add(bytes) > self.config.max_decoded_bytes {
            return Err(AudioError::DecodedBudget);
        }
        self.serial += 1;
        let id = ClipId(self.serial);
        self.clips.insert(id, data);
        self.stats.decoded_bytes += bytes;
        self.stats.loaded_clips = self.clips.len();
        Ok(id)
    }

    pub fn clip_duration(&self, clip: ClipId) -> Option<f64> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.clip_info(clip).map(|i| i.duration_seconds);
        }
        self.clips
            .get(&clip)
            .map(|data| data.duration().as_secs_f64())
    }
    pub fn clip_info(&self, clip: ClipId) -> Option<ClipInfo> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.clip_info(clip);
        }
        self.clips.get(&clip).map(|data| ClipInfo {
            sample_rate: data.sample_rate,
            duration_seconds: data.duration().as_secs_f64(),
            frames: data.frames.len(),
        })
    }

    pub fn unload_clip(&mut self, clip: ClipId) -> bool {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.unload_clip(clip);
        }
        self.reap();
        if self.voices.values().any(|voice| voice.clip == Some(clip)) {
            return false;
        }
        if let Some(data) = self.clips.remove(&clip) {
            self.stats.decoded_bytes -= std::mem::size_of_val(data.frames.as_ref());
            self.stats.loaded_clips = self.clips.len();
            true
        } else {
            false
        }
    }

    pub fn play(&mut self, clip: ClipId, playback: Playback) -> Result<VoiceId, AudioError> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.play(clip, playback);
        }
        let result = self.play_inner(clip, playback);
        if result.is_err() {
            self.stats.rejected += 1;
        }
        result
    }

    fn play_inner(&mut self, clip: ClipId, p: Playback) -> Result<VoiceId, AudioError> {
        self.reap();
        if !p.volume.is_finite()
            || !(0.0..=4.0).contains(&p.volume)
            || !p.playback_rate.is_finite()
            || p.playback_rate <= 0.0
            || p.position.is_some_and(|v| v.iter().any(|n| !n.is_finite()))
            || !p.min_distance.is_finite()
            || !p.max_distance.is_finite()
            || p.min_distance < 0.0
            || p.max_distance <= p.min_distance
        {
            return Err(AudioError::InvalidInput("playback parameters"));
        }
        if self.voices.len() >= self.config.max_voices {
            return Err(AudioError::VoiceLimit);
        }
        let mut data = self
            .clips
            .get(&clip)
            .ok_or(AudioError::UnknownClip)?
            .volume(gain(p.volume))
            .playback_rate(p.playback_rate as f64);
        if p.looped {
            data = data.loop_region(..).fade_in_tween(ramp());
        }
        let bus = &mut self.buses[p.bus as usize];
        let (mut handle, spatial) = if let Some(position) = p.position {
            let mut track = bus
                .add_spatial_sub_track(
                    self.listener.id(),
                    point(position),
                    SpatialTrackBuilder::new()
                        .sound_capacity(1)
                        .sub_track_capacity(0)
                        .distances(p.min_distance..=p.max_distance)
                        .attenuation_function(
                            p.spatial_attenuation.then_some(kira::Easing::Linear),
                        ),
                )
                .map_err(|e| AudioError::Backend(e.to_string()))?;
            let handle = track
                .play(data)
                .map_err(|e| AudioError::Backend(e.to_string()))?;
            (handle, Some(track))
        } else {
            (
                bus.play(data)
                    .map_err(|e| AudioError::Backend(e.to_string()))?,
                None,
            )
        };
        if self.world_paused && matches!(p.bus, Bus::Sfx | Bus::Ambience) {
            handle.pause(snap());
        }
        self.serial += 1;
        let id = VoiceId(self.serial);
        self.voices.insert(
            id,
            Voice {
                clip: Some(clip),
                handle: VoiceHandle::Static(handle),
                encoded_bytes: 0,
                decoded_bytes: 0,
                spatial,
                bus: p.bus,
                owner: p.owner,
                paused: false,
                published_paused: self.world_paused && matches!(p.bus, Bus::Sfx | Bus::Ambience),
                pending_pause: None,
                stopping: false,
                stop_fade: Duration::MAX,
                failure: None,
            },
        );
        self.stats.played += 1;
        self.stats.active_voices = self.voices.len();
        Ok(id)
    }

    /// Play long audio with the same voice, bus, listener and ownership rules.
    /// Native streams decode on a worker; browser tracks use the prepared PCM
    /// and count it against the decoded-memory budget. Authored fades are explicit.
    pub fn play_stream(
        &mut self,
        stream: PreparedStream,
        p: Playback,
    ) -> Result<VoiceId, AudioError> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.play_stream(stream, p);
        }
        let result = self.play_stream_inner(stream, p);
        if result.is_err() {
            self.stats.rejected += 1;
        }
        result
    }

    fn play_stream_inner(
        &mut self,
        stream: PreparedStream,
        p: Playback,
    ) -> Result<VoiceId, AudioError> {
        self.reap();
        if !p.volume.is_finite()
            || !(0.0..=4.0).contains(&p.volume)
            || !p.playback_rate.is_finite()
            || p.playback_rate <= 0.0
            || p.position.is_some_and(|v| v.iter().any(|n| !n.is_finite()))
            || !p.min_distance.is_finite()
            || !p.max_distance.is_finite()
            || p.min_distance < 0.0
            || p.max_distance <= p.min_distance
        {
            return Err(AudioError::InvalidInput("playback parameters"));
        }
        if self.voices.len() >= self.config.max_voices {
            return Err(AudioError::VoiceLimit);
        }
        if self
            .stats
            .stream_encoded_bytes
            .saturating_add(stream.encoded_bytes)
            > self.config.max_stream_encoded_bytes
        {
            return Err(AudioError::StreamBudget);
        }
        let encoded_bytes = stream.encoded_bytes;
        #[cfg(not(target_arch = "wasm32"))]
        let decoded_bytes = 0;
        #[cfg(target_arch = "wasm32")]
        let stream_data = StaticSoundData::from_cursor(Cursor::new(stream.bytes))
            .map_err(|error| AudioError::Decode(error.to_string()))?;
        #[cfg(target_arch = "wasm32")]
        let decoded_bytes = std::mem::size_of_val(stream_data.frames.as_ref());
        if self.stats.decoded_bytes.saturating_add(decoded_bytes) > self.config.max_decoded_bytes {
            return Err(AudioError::DecodedBudget);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let stream_data = stream.data;
        let mut data = stream_data
            .volume(gain(p.volume))
            .playback_rate(p.playback_rate as f64);
        if p.looped {
            data = data.loop_region(..);
        }
        let bus = &mut self.buses[p.bus as usize];
        let (mut handle, spatial) = if let Some(position) = p.position {
            let mut track = bus
                .add_spatial_sub_track(
                    self.listener.id(),
                    point(position),
                    SpatialTrackBuilder::new()
                        .sound_capacity(1)
                        .sub_track_capacity(0)
                        .distances(p.min_distance..=p.max_distance)
                        .attenuation_function(
                            p.spatial_attenuation.then_some(kira::Easing::Linear),
                        ),
                )
                .map_err(|e| AudioError::Backend(e.to_string()))?;
            let handle = track
                .play(data)
                .map_err(|e| AudioError::Backend(e.to_string()))?;
            (handle, Some(track))
        } else {
            (
                bus.play(data)
                    .map_err(|e| AudioError::Backend(e.to_string()))?,
                None,
            )
        };
        if self.world_paused && matches!(p.bus, Bus::Sfx | Bus::Ambience) {
            handle.pause(snap());
        }
        self.serial += 1;
        let id = VoiceId(self.serial);
        self.voices.insert(
            id,
            Voice {
                clip: None,
                #[cfg(not(target_arch = "wasm32"))]
                handle: VoiceHandle::Stream(handle),
                #[cfg(target_arch = "wasm32")]
                handle: VoiceHandle::Static(handle),
                encoded_bytes,
                decoded_bytes,
                spatial,
                bus: p.bus,
                owner: p.owner,
                paused: false,
                published_paused: self.world_paused && matches!(p.bus, Bus::Sfx | Bus::Ambience),
                pending_pause: None,
                stopping: false,
                stop_fade: Duration::MAX,
                failure: Some(VoiceFailureWatch::default()),
            },
        );
        self.stats.played += 1;
        self.stats.active_voices = self.voices.len();
        self.stats.active_streams += 1;
        self.stats.stream_encoded_bytes += encoded_bytes;
        self.stats.decoded_bytes += decoded_bytes;
        Ok(id)
    }

    pub fn stop_voice(&mut self, id: VoiceId) {
        self.stop_voice_fade(id, Duration::from_millis(15));
    }
    /// Pause or resume one voice with a 15 ms de-click fade. The voice retains
    /// its playback position and remains logically playing while paused.
    /// World pause independently holds Sfx/Ambience voices. Controls coalesce
    /// until `update` or offline rendering, so the last state in a frame wins.
    pub fn set_voice_paused(&mut self, id: VoiceId, paused: bool) {
        self.set_voice_paused_with_duration(id, paused, Duration::from_millis(15));
    }
    /// Set one voice's pause state with an explicit fade. A zero duration can
    /// hold a newly admitted voice before its first mix block. Native device
    /// hosts publish controls by calling `update` after their control phase.
    /// Unknown and stopping voices are ignored; a resume never revives a stop.
    pub fn set_voice_paused_with_duration(
        &mut self,
        id: VoiceId,
        paused: bool,
        duration: Duration,
    ) {
        let duration = duration.min(Duration::from_secs(60));
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_voice_paused(id, paused, duration);
            return;
        }
        if let Some(voice) = self.voices.get_mut(&id).filter(|v| !v.stopping) {
            let world_paused = self.world_paused && matches!(voice.bus, Bus::Sfx | Bus::Ambience);
            let was_paused = voice.paused || world_paused;
            voice.paused = paused;
            let paused = paused || world_paused;
            if was_paused != paused {
                voice.pending_pause =
                    (paused != voice.published_paused).then_some((paused, duration));
            }
        }
    }
    /// Set one voice's linear amplitude, leaving bus/user volume independent.
    /// Callers may drive a data-authored envelope rather than a decibel tween.
    pub fn set_voice_volume(&mut self, id: VoiceId, volume: f32, duration: Duration) {
        if !volume.is_finite() || !(0.0..=4.0).contains(&volume) {
            return;
        }
        let duration = duration.min(Duration::from_secs(60));
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_voice_volume(id, volume, duration);
            return;
        }
        if let Some(voice) = self.voices.get_mut(&id).filter(|v| !v.stopping) {
            voice.handle.set_volume(
                gain(volume),
                Tween {
                    duration,
                    ..Default::default()
                },
            );
        }
    }
    /// Stop over an explicit duration, e.g. a source-authored music crossfade.
    /// A later shorter stop (return to menu/restart) can shorten an existing fade.
    pub fn stop_voice_fade(&mut self, id: VoiceId, duration: Duration) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.stop_voice(id, duration);
            return;
        }
        if let Some(v) = self.voices.get_mut(&id) {
            let duration = duration.min(Duration::from_secs(60));
            // Repeated lifecycle commands must not keep restarting a fade.
            if v.stopping && duration >= v.stop_fade {
                return;
            }
            if !v.stopping {
                self.stats.stopped += 1;
            }
            v.handle.stop(Tween {
                duration,
                ..Default::default()
            });
            v.stopping = true;
            v.stop_fade = duration;
            v.pending_pause = None;
        }
    }
    pub fn stop_owner(&mut self, owner: u64) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.stop_owner(owner);
            return;
        }
        let ids: Vec<_> = self
            .voices
            .iter()
            .filter(|(_, v)| v.owner == Some(owner))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.stop_voice(id);
        }
    }
    pub fn stop_bus(&mut self, bus: Bus) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.stop_bus(bus);
            return;
        }
        let ids: Vec<_> = self
            .voices
            .iter()
            .filter(|(_, v)| v.bus == bus)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.stop_voice(id);
        }
    }
    pub fn stop_all(&mut self) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.stop_all();
            return;
        }
        let ids: Vec<_> = self.voices.keys().copied().collect();
        for id in ids {
            self.stop_voice(id);
        }
    }
    pub fn is_playing(&self, id: VoiceId) -> bool {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.is_playing(id);
        }
        self.voices
            .get(&id)
            .is_some_and(|v| !v.stopping && v.handle.state() != PlaybackState::Stopped)
    }

    /// Whether the real backend voice still exists, including an authored stop
    /// fade. A source owner holding its handle through Stopping must not use
    /// is_playing, which deliberately reports logical playback admission.
    pub fn voice_active(&self, id: VoiceId) -> bool {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.voice_active(id);
        }
        self.voices
            .get(&id)
            .is_some_and(|v| v.handle.state() != PlaybackState::Stopped)
    }

    /// The native backend's playback clock, independent of the host's frames.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn voice_playback_seconds(&self, id: VoiceId) -> Option<f64> {
        let voice = self.voices.get(&id)?;
        if voice.stopping || voice.handle.state() == PlaybackState::Stopped {
            return None;
        }
        Some(match &voice.handle {
            VoiceHandle::Static(handle) => handle.position(),
            VoiceHandle::Stream(handle) => handle.position(),
        })
    }

    /// Streams still admitted for playback, including paused and browser
    /// pending-decode voices. Requested stop fades relinquish admission at once;
    /// `stats().active_streams` counts their resources until actual completion.
    pub fn allocated_streams(&self) -> usize {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.allocated_streams();
        }
        self.voices
            .values()
            .filter(|v| {
                v.clip.is_none() && !v.stopping && v.handle.state() != PlaybackState::Stopped
            })
            .count()
    }

    /// Subscribe while a stream handle is live. The watch survives removal of
    /// that voice, and unrelated voices cannot evict its failure receipt.
    pub fn voice_failure_watch(&self, id: VoiceId) -> Option<VoiceFailureWatch> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.voice_failure_watch(id);
        }
        self.voices.get(&id)?.failure.clone()
    }

    pub fn set_position(&mut self, id: VoiceId, position: [f32; 3]) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_position(id, position);
            return;
        }
        if position.iter().any(|n| !n.is_finite()) {
            return;
        }
        if let Some(track) = self.voices.get_mut(&id).and_then(|v| v.spatial.as_mut()) {
            track.set_position(point(position), ramp());
        }
    }
    /// Reposition a spatial voice without the default de-click glide. Hosts
    /// with a source-defined position clock retain that clock on every backend.
    pub fn set_position_immediate(&mut self, id: VoiceId, position: [f32; 3]) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_position_immediate(id, position);
            return;
        }
        if position.iter().any(|n| !n.is_finite()) {
            return;
        }
        if let Some(track) = self.voices.get_mut(&id).and_then(|v| v.spatial.as_mut()) {
            track.set_position(point(position), snap());
        }
    }
    pub fn set_listener(&mut self, position: [f32; 3], orientation_xyzw: [f32; 4]) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_listener(position, orientation_xyzw);
            return;
        }
        if position
            .iter()
            .chain(orientation_xyzw.iter())
            .any(|n| !n.is_finite())
        {
            return;
        }
        let length = orientation_xyzw.iter().map(|n| n * n).sum::<f32>().sqrt();
        if length < 0.0001 {
            return;
        }
        self.listener.set_position(point(position), ramp());
        self.listener.set_orientation(
            mint::Quaternion {
                v: point([
                    orientation_xyzw[0] / length,
                    orientation_xyzw[1] / length,
                    orientation_xyzw[2] / length,
                ]),
                s: orientation_xyzw[3] / length,
            },
            ramp(),
        );
    }
    pub fn set_bus_volume(&mut self, bus: Bus, volume: f32) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_bus_volume(bus, volume);
            return;
        }
        if volume.is_finite() {
            self.buses[bus as usize].set_volume(gain(volume.clamp(0.0, 1.0)), ramp());
        }
    }
    pub fn set_master_volume(&mut self, volume: f32) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.set_master_volume(volume);
            return;
        }
        if volume.is_finite() {
            self.manager
                .main_track()
                .set_volume(gain(volume.clamp(0.0, 1.0)), ramp());
        }
    }
    /// Hold Sfx/Ambience independently of explicit per-voice pause. Like the
    /// per-voice controls, this publishes at `update` or offline rendering.
    pub fn pause_world(&mut self, paused: bool) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.pause_world(paused);
            return;
        }
        if self.world_paused == paused {
            return;
        }
        self.world_paused = paused;
        // Pause individual sounds, not their parent mixer tracks: a paused
        // parent would freeze the stop fade and retain old-run loops forever.
        for voice in self
            .voices
            .values_mut()
            .filter(|v| matches!(v.bus, Bus::Sfx | Bus::Ambience) && !v.paused && !v.stopping)
        {
            voice.pending_pause =
                (paused != voice.published_paused).then_some((paused, Duration::from_millis(15)));
        }
    }
    fn publish_pause_controls(&mut self) {
        // Kira consumes separate pause/resume slots in a fixed order. Publish
        // only the final effective state from this host control phase.
        for voice in self.voices.values_mut().filter(|v| !v.stopping) {
            if let Some((paused, duration)) = voice.pending_pause.take() {
                let tween = Tween {
                    duration,
                    ..Default::default()
                };
                if paused {
                    voice.handle.pause(tween);
                } else {
                    voice.handle.resume(tween);
                }
                voice.published_paused = paused;
            }
        }
    }
    pub fn update(&mut self, delta_seconds: f32) {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            remote.update();
            return;
        }
        self.publish_pause_controls();
        if self.manager.backend_mut().offline() && delta_seconds.is_finite() && delta_seconds > 0.0
        {
            let frames = f64::from(delta_seconds.min(1.0)) * f64::from(self.status.sample_rate)
                + self.offline_fraction;
            self.offline_fraction = frames.fract();
            self.manager.backend_mut().advance(frames as usize);
        }
        self.reap();
        let backend = self.manager.backend_mut();
        self.status.device_active = backend.device_active();
        self.status.stream_errors = backend.errors.load(Ordering::Relaxed);
        self.status.output_frames = backend.frames.load(Ordering::Relaxed);
        self.status.output_underrun_frames = backend.underrun_frames.load(Ordering::Relaxed);
    }
    fn reap(&mut self) {
        let previous = self.voices.len();
        let previous_pcm: usize = self.voices.values().map(|voice| voice.decoded_bytes).sum();
        for voice in self.voices.values_mut() {
            if voice.handle.decode_failed() {
                self.stats.stream_decode_errors += 1;
                if let Some(failure) = &voice.failure {
                    failure.reject(voice.stopping);
                }
            }
        }
        self.voices
            .retain(|_, v| v.handle.state() != PlaybackState::Stopped);
        let retained_pcm: usize = self.voices.values().map(|voice| voice.decoded_bytes).sum();
        self.stats.decoded_bytes -= previous_pcm - retained_pcm;
        self.stats.finished += (previous - self.voices.len()) as u64;
        self.stats.active_voices = self.voices.len();
        self.stats.active_streams = self.voices.values().filter(|v| v.clip.is_none()).count();
        self.stats.stream_encoded_bytes = self.voices.values().map(|v| v.encoded_bytes).sum();
    }
    pub fn render_offline_frames(&mut self, frames: usize) -> Result<Vec<[f32; 2]>, AudioError> {
        #[cfg(target_arch = "wasm32")]
        if self.remote.is_some() {
            return Err(AudioError::NotOffline);
        }
        if frames > self.status.sample_rate as usize * 60 {
            return Err(AudioError::InvalidInput(
                "offline capture exceeds 60 seconds",
            ));
        }
        self.publish_pause_controls();
        let mut pcm = vec![0.0; frames * 2];
        self.manager.backend_mut().render(&mut pcm)?;
        self.update(0.0);
        Ok(pcm.as_chunks::<2>().0.to_vec())
    }
    pub fn status(&self) -> AudioStatus {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.status();
        }
        self.status.clone()
    }
    pub fn stats(&self) -> AudioStats {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_ref() {
            return remote.stats();
        }
        self.stats
    }

    /// Resume a browser-suspended output from a trusted pointer/key event.
    /// Desktop/offline outputs are already ready, so this is a no-op there.
    /// The browser also installs direct DOM listeners for subsequent gestures.
    pub fn resume_from_user_gesture(&mut self) -> Result<(), AudioError> {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.resume();
        }
        self.manager.backend_mut().resume_from_user_gesture()
    }

    /// True while browser autoplay policy is keeping the AudioContext suspended.
    pub fn needs_user_gesture(&mut self) -> bool {
        #[cfg(target_arch = "wasm32")]
        if let Some(remote) = self.remote.as_mut() {
            return remote.needs_user_gesture();
        }
        self.manager.backend_mut().needs_user_gesture()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        for voice in self.voices.values_mut() {
            voice.handle.stop(snap());
        }
    }
}

#[cfg(test)]
mod tests;
