//! Main-thread browser proxy. The authoritative Kira mixer lives in a dedicated
//! Worker; this object only validates commands and tracks logical voice handles.
use crate::*;
use js_sys::{Float32Array, Function, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue};

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Command {
    Play {
        voice: u32,
        clip: u32,
        playback: Playback,
        transient: bool,
    },
    Unload {
        clip: u32,
    },
    Stop {
        voice: u32,
        millis: u32,
    },
    VoiceVolume {
        voice: u32,
        volume: f32,
        millis: u32,
    },
    VoicePause {
        voice: u32,
        paused: bool,
        millis: u32,
    },
    Position {
        voice: u32,
        position: [f32; 3],
    },
    PositionImmediate {
        voice: u32,
        position: [f32; 3],
    },
    Listener {
        position: [f32; 3],
        orientation: [f32; 4],
    },
    BusVolume {
        bus: Bus,
        volume: f32,
    },
    MasterVolume {
        volume: f32,
    },
    Pause {
        paused: bool,
    },
    DecodeFailed {
        clip: u32,
    },
}

pub(crate) fn probe_audio(bytes: Arc<[u8]>) -> Result<ClipInfo, AudioError> {
    if bytes.is_empty() || bytes.len() > 32 * 1024 * 1024 {
        return Err(AudioError::StreamBudget);
    }
    let media = symphonia::core::io::MediaSourceStream::new(
        Box::new(Cursor::new(bytes)),
        Default::default(),
    );
    let reader = symphonia::default::get_probe()
        .probe(
            &Default::default(),
            media,
            Default::default(),
            Default::default(),
        )
        .map_err(|error| AudioError::Decode(error.to_string()))?;
    let track = reader
        .default_track(symphonia::core::formats::TrackType::Audio)
        .ok_or_else(|| AudioError::Decode("audio track unavailable".into()))?;
    let sample_rate = track
        .codec_params
        .as_ref()
        .and_then(|c| c.audio())
        .and_then(|c| c.sample_rate)
        .ok_or_else(|| AudioError::Decode("audio sample rate unavailable".into()))?;
    let frames = track
        .num_frames
        .ok_or_else(|| AudioError::Decode("audio frame count unavailable".into()))?;
    if !(8000..=192000).contains(&sample_rate)
        || frames == 0
        || frames > (128 * 1024 * 1024 / std::mem::size_of::<Frame>()) as u64
    {
        return Err(AudioError::DecodedBudget);
    }
    Ok(ClipInfo {
        sample_rate,
        frames: frames as usize,
        duration_seconds: frames as f64 / f64::from(sample_rate),
    })
}

struct RemoteVoice {
    clip: Option<ClipId>,
    playback: Playback,
    encoded_bytes: usize,
    pcm_bytes: usize,
    paused: bool,
    stopping: bool,
    fade: Duration,
    failure: Option<VoiceFailureWatch>,
}

pub(super) struct Remote {
    bridge: JsValue,
    config: AudioConfig,
    serial: u32,
    clips: HashMap<ClipId, ClipInfo>,
    voices: HashMap<VoiceId, RemoteVoice>,
    stats: AudioStats,
    status: AudioStatus,
}

fn js_error(error: JsValue) -> AudioError {
    AudioError::Device(error.as_string().unwrap_or_else(|| format!("{error:?}")))
}

impl Remote {
    pub(super) fn new(mut config: AudioConfig) -> Result<Self, AudioError> {
        config.max_voices = config.max_voices.clamp(1, 512);
        config.max_clips = config.max_clips.max(1);
        config.sample_rate = config.sample_rate.clamp(8000, 192000);
        config.master_volume = if config.master_volume.is_finite() {
            config.master_volume.clamp(0.0, 1.0)
        } else {
            0.65
        };
        let window = web_sys::window()
            .ok_or_else(|| AudioError::Device("audio proxy requires Window".into()))?;
        let create = Reflect::get(&window, &JsValue::from_str("__myth_audio_create"))
            .map_err(js_error)?
            .dyn_into::<Function>()
            .map_err(js_error)?;
        let bridge = create
            .call1(
                &JsValue::NULL,
                &JsValue::from_str(&serde_json::to_string(&config).unwrap()),
            )
            .map_err(js_error)?;
        let sample_rate = Reflect::get(&bridge, &JsValue::from_str("sampleRate"))
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::from(config.sample_rate)) as u32;
        Ok(Self {
            bridge,
            config,
            serial: 0,
            clips: HashMap::new(),
            voices: HashMap::new(),
            stats: AudioStats::default(),
            status: AudioStatus {
                device_active: false,
                device_name: Some("WebAudio / Kira Worker / AudioWorklet".into()),
                fallback_reason: None,
                sample_rate,
                stream_errors: 0,
                output_frames: 0,
                output_underrun_frames: 0,
            },
        })
    }

    fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue, AudioError> {
        let method = Reflect::get(&self.bridge, &JsValue::from_str(name))
            .map_err(js_error)?
            .dyn_into::<Function>()
            .map_err(js_error)?;
        let args: js_sys::Array = args.iter().collect();
        method.apply(&self.bridge, &args).map_err(js_error)
    }
    fn send(&self, command: Command) {
        let _ = self.call(
            "command",
            &[JsValue::from_str(&serde_json::to_string(&command).unwrap())],
        );
    }
    fn next(&mut self) -> Result<u32, AudioError> {
        self.serial = self.serial.checked_add(1).ok_or(AudioError::VoiceLimit)?;
        Ok(self.serial)
    }
    fn reserve_clip(&mut self, info: ClipInfo) -> Result<ClipId, AudioError> {
        self.update();
        if self.clips.len() >= self.config.max_clips {
            return Err(AudioError::ClipLimit);
        }
        if self.stats.decoded_bytes.saturating_add(info.frames * 8) > self.config.max_decoded_bytes
        {
            return Err(AudioError::DecodedBudget);
        }
        let id = ClipId(u64::from(self.next()?));
        self.clips.insert(id, info);
        self.stats.loaded_clips = self.clips.len();
        self.stats.decoded_bytes += info.frames * 8;
        Ok(id)
    }
    pub(super) fn load_clip(&mut self, bytes: &[u8]) -> Result<ClipId, AudioError> {
        let info = probe_audio(Arc::from(bytes))?;
        let id = self.reserve_clip(info)?;
        let encoded = Uint8Array::from(bytes);
        if let Err(error) = self.call("decode", &[JsValue::from_f64(id.0 as f64), encoded.into()]) {
            self.forget_clip(id);
            return Err(error);
        }
        Ok(id)
    }
    pub(super) fn load_pcm(
        &mut self,
        frames: &[[f32; 2]],
        sample_rate: u32,
    ) -> Result<ClipId, AudioError> {
        if !(8000..=192000).contains(&sample_rate)
            || frames.is_empty()
            || frames.iter().flatten().any(|n| !n.is_finite())
        {
            return Err(AudioError::InvalidInput("PCM format"));
        }
        let info = ClipInfo {
            sample_rate,
            frames: frames.len(),
            duration_seconds: frames.len() as f64 / f64::from(sample_rate),
        };
        let id = self.reserve_clip(info)?;
        let pcm = Float32Array::from(frames.as_flattened());
        if let Err(error) = self.call(
            "pcm",
            &[
                JsValue::from_f64(id.0 as f64),
                pcm.into(),
                JsValue::from_f64(f64::from(sample_rate)),
            ],
        ) {
            self.forget_clip(id);
            return Err(error);
        }
        Ok(id)
    }
    pub(super) fn clip_info(&self, clip: ClipId) -> Option<ClipInfo> {
        self.clips.get(&clip).copied()
    }
    fn forget_clip(&mut self, clip: ClipId) {
        if let Some(info) = self.clips.remove(&clip) {
            self.stats.decoded_bytes = self.stats.decoded_bytes.saturating_sub(info.frames * 8);
        }
        self.stats.loaded_clips = self.clips.len();
    }
    pub(super) fn unload_clip(&mut self, clip: ClipId) -> bool {
        self.update();
        if self.voices.values().any(|v| v.clip == Some(clip)) || !self.clips.contains_key(&clip) {
            return false;
        }
        self.send(Command::Unload {
            clip: clip.0 as u32,
        });
        self.forget_clip(clip);
        true
    }
    fn validate_playback(&self, p: &Playback) -> Result<(), AudioError> {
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
        Ok(())
    }
    pub(super) fn play(&mut self, clip: ClipId, p: Playback) -> Result<VoiceId, AudioError> {
        self.update();
        if let Err(e) = self.validate_playback(&p) {
            self.stats.rejected += 1;
            return Err(e);
        }
        if !self.clips.contains_key(&clip) {
            return Err(AudioError::UnknownClip);
        }
        let id = VoiceId(u64::from(self.next()?));
        self.send(Command::Play {
            voice: id.0 as u32,
            clip: clip.0 as u32,
            playback: p.clone(),
            transient: false,
        });
        self.voices.insert(
            id,
            RemoteVoice {
                clip: Some(clip),
                playback: p,
                encoded_bytes: 0,
                pcm_bytes: 0,
                paused: false,
                stopping: false,
                fade: Duration::MAX,
                failure: None,
            },
        );
        self.stats.played += 1;
        self.recount();
        Ok(id)
    }
    pub(super) fn play_stream(
        &mut self,
        stream: PreparedStream,
        p: Playback,
    ) -> Result<VoiceId, AudioError> {
        self.update();
        if let Err(e) = self.validate_playback(&p) {
            self.stats.rejected += 1;
            return Err(e);
        }
        if self
            .stats
            .stream_encoded_bytes
            .saturating_add(stream.encoded_bytes)
            > self.config.max_stream_encoded_bytes
        {
            return Err(AudioError::StreamBudget);
        }
        let pcm_bytes = stream.info.frames * 8;
        if self.stats.decoded_bytes.saturating_add(pcm_bytes) > self.config.max_decoded_bytes {
            return Err(AudioError::DecodedBudget);
        }
        let clip = self.next()?;
        let id = VoiceId(u64::from(self.next()?));
        self.call(
            "decode",
            &[
                JsValue::from_f64(f64::from(clip)),
                Uint8Array::from(stream.bytes.as_ref()).into(),
            ],
        )?;
        self.send(Command::Play {
            voice: id.0 as u32,
            clip,
            playback: p.clone(),
            transient: true,
        });
        self.voices.insert(
            id,
            RemoteVoice {
                clip: None,
                playback: p,
                encoded_bytes: stream.encoded_bytes,
                pcm_bytes,
                paused: false,
                stopping: false,
                fade: Duration::MAX,
                failure: Some(VoiceFailureWatch::default()),
            },
        );
        self.stats.decoded_bytes += pcm_bytes;
        self.stats.played += 1;
        self.recount();
        Ok(id)
    }
    pub(super) fn stop_voice(&mut self, id: VoiceId, duration: Duration) {
        if let Some(v) = self.voices.get_mut(&id) {
            let duration = duration.min(Duration::from_secs(60));
            if v.stopping && duration >= v.fade {
                return;
            }
            if !v.stopping {
                self.stats.stopped += 1;
            }
            v.stopping = true;
            v.fade = duration;
            self.send(Command::Stop {
                voice: id.0 as u32,
                millis: duration.as_millis() as u32,
            });
        }
    }
    pub(super) fn set_voice_volume(&mut self, id: VoiceId, volume: f32, duration: Duration) {
        if let Some(v) = self.voices.get_mut(&id).filter(|v| !v.stopping) {
            v.playback.volume = volume;
            self.send(Command::VoiceVolume {
                voice: id.0 as u32,
                volume,
                millis: duration.as_millis() as u32,
            });
        }
    }
    pub(super) fn set_voice_paused(&mut self, id: VoiceId, paused: bool, duration: Duration) {
        if let Some(v) = self
            .voices
            .get_mut(&id)
            .filter(|v| !v.stopping && v.paused != paused)
        {
            v.paused = paused;
            self.send(Command::VoicePause {
                voice: id.0 as u32,
                paused,
                millis: duration.as_millis() as u32,
            });
        }
    }
    pub(super) fn stop_owner(&mut self, owner: u64) {
        let ids: Vec<_> = self
            .voices
            .iter()
            .filter(|(_, v)| v.playback.owner == Some(owner))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.stop_voice(id, Duration::from_millis(15));
        }
    }
    pub(super) fn stop_bus(&mut self, bus: Bus) {
        let ids: Vec<_> = self
            .voices
            .iter()
            .filter(|(_, v)| v.playback.bus == bus)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.stop_voice(id, Duration::from_millis(15));
        }
    }
    pub(super) fn stop_all(&mut self) {
        let ids: Vec<_> = self.voices.keys().copied().collect();
        for id in ids {
            self.stop_voice(id, Duration::from_millis(15));
        }
    }
    pub(super) fn is_playing(&self, id: VoiceId) -> bool {
        self.voices.get(&id).is_some_and(|v| !v.stopping)
    }
    pub(super) fn voice_active(&self, id: VoiceId) -> bool {
        // update removes exactly the worker's Ended/Rejected receipt. A stop
        // request alone cannot impersonate completion of the real fade.
        self.voices.contains_key(&id)
    }
    pub(super) fn allocated_streams(&self) -> usize {
        self.voices
            .values()
            .filter(|v| v.clip.is_none() && !v.stopping)
            .count()
    }
    pub(super) fn voice_failure_watch(&self, id: VoiceId) -> Option<VoiceFailureWatch> {
        self.voices.get(&id)?.failure.clone()
    }
    pub(super) fn set_position(&self, id: VoiceId, position: [f32; 3]) {
        if position.iter().all(|v| v.is_finite()) {
            self.send(Command::Position {
                voice: id.0 as u32,
                position,
            });
        }
    }
    pub(super) fn set_position_immediate(&self, id: VoiceId, position: [f32; 3]) {
        if position.iter().all(|v| v.is_finite()) {
            self.send(Command::PositionImmediate {
                voice: id.0 as u32,
                position,
            });
        }
    }
    pub(super) fn set_listener(&self, position: [f32; 3], orientation: [f32; 4]) {
        if position
            .iter()
            .chain(orientation.iter())
            .all(|v| v.is_finite())
        {
            self.send(Command::Listener {
                position,
                orientation,
            });
        }
    }
    pub(super) fn set_bus_volume(&self, bus: Bus, volume: f32) {
        if volume.is_finite() {
            self.send(Command::BusVolume { bus, volume });
        }
    }
    pub(super) fn set_master_volume(&self, volume: f32) {
        if volume.is_finite() {
            self.send(Command::MasterVolume { volume });
        }
    }
    pub(super) fn pause_world(&self, paused: bool) {
        self.send(Command::Pause { paused });
    }
    fn recount(&mut self) {
        self.stats.active_voices = self.voices.len();
        self.stats.active_streams = self.voices.values().filter(|v| v.clip.is_none()).count();
        self.stats.stream_encoded_bytes = self.voices.values().map(|v| v.encoded_bytes).sum();
    }
    pub(super) fn update(&mut self) {
        let Ok(snapshot) = self.call("snapshot", &[]).and_then(|v| {
            v.as_string()
                .ok_or(AudioError::InvalidInput("audio snapshot"))
        }) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&snapshot) else {
            return;
        };
        self.status.device_active = value["running"].as_bool().unwrap_or(false);
        self.status.output_frames = value["frames"].as_u64().unwrap_or(0);
        self.status.stream_errors = value["errors"].as_u64().unwrap_or(0);
        self.status.fallback_reason = value["error"].as_str().map(str::to_owned);
        if let Some(events) = value["events"].as_array() {
            for event in events {
                match event["type"].as_str() {
                    Some("finished") | Some("rejected") => {
                        if let Some(v) = self
                            .voices
                            .remove(&VoiceId(event["voice"].as_u64().unwrap_or(0)))
                        {
                            self.stats.decoded_bytes =
                                self.stats.decoded_bytes.saturating_sub(v.pcm_bytes);
                            if event["type"] == "rejected" {
                                if let Some(failure) = &v.failure {
                                    failure.reject(v.stopping);
                                }
                                self.stats.rejected += 1;
                                self.stats.stream_decode_errors += 1;
                            } else {
                                self.stats.finished += 1;
                            }
                        }
                    }
                    Some("decode_error") => {
                        self.forget_clip(ClipId(event["clip"].as_u64().unwrap_or(0)))
                    }
                    _ => (),
                }
            }
        }
        self.recount();
    }
    pub(super) fn status(&self) -> AudioStatus {
        self.status.clone()
    }
    pub(super) fn stats(&self) -> AudioStats {
        self.stats
    }
    pub(super) fn resume(&self) -> Result<(), AudioError> {
        self.call("resume", &[]).map(|_| ())
    }
    pub(super) fn needs_user_gesture(&self) -> bool {
        self.call("suspended", &[])
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
}
impl Drop for Remote {
    fn drop(&mut self) {
        let _ = self.call("close", &[]);
    }
}
