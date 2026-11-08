//! WASM Worker entrypoints. They deliberately use the existing offline Kira
//! backend, so every bus, spatial track, fade and pause keeps desktop semantics.
use crate::{
    web_remote::{probe_audio, Command},
    *,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
};
use wasm_bindgen::JsValue;

struct Pending {
    voice: u32,
    playback: Playback,
    transient: bool,
    paused: bool,
}
struct Running {
    local: VoiceId,
    transient_clip: Option<u32>,
}
struct PcmUpload {
    frames: Arc<[std::mem::MaybeUninit<Frame>]>,
    initialized: usize,
    expected: usize,
    sample_rate: u32,
}
struct WorkerState {
    engine: AudioEngine,
    clips: HashMap<u32, ClipId>,
    voices: HashMap<u32, Running>,
    pending: HashMap<u32, Vec<Pending>>,
    discarded: HashSet<u32>,
    failed: HashSet<u32>,
    uploads: HashMap<u32, PcmUpload>,
    events: Vec<serde_json::Value>,
}
thread_local! {
    static MIXER: RefCell<Option<WorkerState>> = const { RefCell::new(None) };
    static DECODE_RATE: Cell<u32> = const { Cell::new(0) };
}
fn js_error(e: impl fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}
fn with_mixer<T>(f: impl FnOnce(&mut WorkerState) -> Result<T, AudioError>) -> Result<T, JsValue> {
    MIXER.with(|slot| {
        let mut slot = slot.borrow_mut();
        f(slot
            .as_mut()
            .ok_or_else(|| js_error("audio Worker is not initialized"))?)
        .map_err(js_error)
    })
}
impl WorkerState {
    fn start(&mut self, clip: u32, pending: Pending) {
        if self.voices.contains_key(&pending.voice)
            || self
                .pending
                .values()
                .flatten()
                .any(|v| v.voice == pending.voice)
        {
            // Never replace a live Kira handle with a repeated message.
            return;
        }
        if self.failed.contains(&clip) {
            self.events
                .push(serde_json::json!({"type":"rejected", "voice":pending.voice}));
            return;
        }
        let Some(local_clip) = self.clips.get(&clip).copied() else {
            self.pending.entry(clip).or_default().push(pending);
            return;
        };
        match self.engine.play(local_clip, pending.playback) {
            Ok(local) => {
                if pending.paused {
                    self.engine
                        .set_voice_paused_with_duration(local, true, Duration::ZERO);
                }
                self.voices.insert(
                    pending.voice,
                    Running {
                        local,
                        transient_clip: pending.transient.then_some(clip),
                    },
                );
            }
            Err(error) => {
                self.events.push(serde_json::json!({"type":"rejected", "voice":pending.voice, "error":error.to_string()}));
                if pending.transient {
                    self.unload(clip);
                }
            }
        }
    }
    fn unload(&mut self, clip: u32) {
        if let Some(local) = self.clips.get(&clip).copied() {
            if self.engine.unload_clip(local) {
                self.clips.remove(&clip);
            }
        }
    }
    fn reap(&mut self) {
        // is_playing intentionally becomes false as soon as stop is requested;
        // resource retirement must instead wait for the actual Kira fade/EOF.
        let done: Vec<_> = self
            .voices
            .iter()
            .filter(|(_, v)| !self.engine.voices.contains_key(&v.local))
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            if let Some(v) = self.voices.remove(&id) {
                if let Some(clip) = v.transient_clip {
                    self.unload(clip);
                }
                self.events
                    .push(serde_json::json!({"type":"finished", "voice":id}));
            }
        }
    }
}

pub fn audio_worker_init(config_json: String) -> Result<(), JsValue> {
    if web_sys::window().is_some() {
        return Err(js_error("audio mixer must run in Worker"));
    }
    let mut config: AudioConfig = serde_json::from_str(&config_json).map_err(js_error)?;
    // Prepared music consumes temporary clip slots but the same decoded budget.
    config.max_clips = config.max_clips.saturating_add(config.max_voices);
    MIXER.with(|slot| {
        if slot.borrow().is_some() {
            return Err(js_error("audio mixer already initialized"));
        }
        *slot.borrow_mut() = Some(WorkerState {
            engine: AudioEngine::silent(config),
            clips: HashMap::new(),
            voices: HashMap::new(),
            pending: HashMap::new(),
            discarded: HashSet::new(),
            failed: HashSet::new(),
            uploads: HashMap::new(),
            events: Vec::new(),
        });
        Ok(())
    })
}

pub fn audio_worker_command(command_json: String) -> Result<(), JsValue> {
    let command: Command = serde_json::from_str(&command_json).map_err(js_error)?;
    with_mixer(|state| {
        match command {
            Command::Play {
                voice,
                clip,
                playback,
                transient,
            } => state.start(
                clip,
                Pending {
                    voice,
                    playback,
                    transient,
                    paused: false,
                },
            ),
            Command::Unload { clip } => {
                if state.clips.contains_key(&clip) {
                    state.unload(clip);
                } else {
                    state.discarded.insert(clip);
                }
            }
            Command::Stop { voice, millis } => {
                if let Some(v) = state.voices.get(&voice) {
                    state
                        .engine
                        .stop_voice_fade(v.local, Duration::from_millis(u64::from(millis)));
                } else {
                    let mut cancelled_transient = Vec::new();
                    for (&clip, values) in &mut state.pending {
                        values.retain(|p| {
                            if p.voice != voice {
                                return true;
                            }
                            if p.transient {
                                cancelled_transient.push(clip);
                            }
                            false
                        });
                    }
                    state.discarded.extend(cancelled_transient);
                    state
                        .events
                        .push(serde_json::json!({"type":"finished", "voice":voice}));
                }
            }
            Command::VoiceVolume {
                voice,
                volume,
                millis,
            } => {
                if volume.is_finite() && (0.0..=4.0).contains(&volume) {
                    if let Some(v) = state.voices.get(&voice) {
                        state.engine.set_voice_volume(
                            v.local,
                            volume,
                            Duration::from_millis(u64::from(millis)),
                        );
                    } else {
                        // The main thread can advance an envelope while the
                        // decode worker is still preparing this exact voice.
                        for values in state.pending.values_mut() {
                            for pending in values.iter_mut().filter(|p| p.voice == voice) {
                                pending.playback.volume = volume;
                            }
                        }
                    }
                }
            }
            Command::VoicePause {
                voice,
                paused,
                millis,
            } => {
                if let Some(v) = state.voices.get(&voice) {
                    state.engine.set_voice_paused_with_duration(
                        v.local,
                        paused,
                        Duration::from_millis(u64::from(millis)),
                    );
                } else {
                    for pending in state
                        .pending
                        .values_mut()
                        .flatten()
                        .filter(|p| p.voice == voice)
                    {
                        pending.paused = paused;
                    }
                }
            }
            Command::Position { voice, position } => {
                if let Some(v) = state.voices.get(&voice) {
                    state.engine.set_position(v.local, position);
                }
                for pending in state
                    .pending
                    .values_mut()
                    .flatten()
                    .filter(|p| p.voice == voice)
                {
                    pending.playback.position = Some(position);
                }
            }
            Command::PositionImmediate { voice, position } => {
                if let Some(v) = state.voices.get(&voice) {
                    state.engine.set_position_immediate(v.local, position);
                }
                for pending in state
                    .pending
                    .values_mut()
                    .flatten()
                    .filter(|p| p.voice == voice)
                {
                    pending.playback.position = Some(position);
                }
            }
            Command::Listener {
                position,
                orientation,
            } => state.engine.set_listener(position, orientation),
            Command::BusVolume { bus, volume } => state.engine.set_bus_volume(bus, volume),
            Command::MasterVolume { volume } => state.engine.set_master_volume(volume),
            Command::Pause { paused } => state.engine.pause_world(paused),
            Command::DecodeFailed { clip } => {
                state.failed.insert(clip);
                state.uploads.remove(&clip);
                state.discarded.remove(&clip);
                if let Some(pending) = state.pending.remove(&clip) {
                    for p in pending {
                        state
                            .events
                            .push(serde_json::json!({"type":"rejected", "voice":p.voice}));
                    }
                }
                state
                    .events
                    .push(serde_json::json!({"type":"decode_error", "clip":clip}));
            }
        }
        Ok(())
    })
}

pub fn audio_worker_pcm(id: u32, pcm: Vec<f32>, sample_rate: u32) -> Result<(), JsValue> {
    if pcm.len() % 2 != 0 {
        return Err(js_error("stereo PCM has an odd length"));
    }
    with_mixer(|state| {
        if state.discarded.remove(&id) {
            return Ok(());
        }
        if state.clips.contains_key(&id) || state.uploads.contains_key(&id) {
            return Err(AudioError::InvalidInput("duplicate PCM clip id"));
        }
        let local = state.engine.load_pcm(pcm.as_chunks::<2>().0, sample_rate)?;
        state.clips.insert(id, local);
        if let Some(pending) = state.pending.remove(&id) {
            for p in pending {
                state.start(id, p);
            }
        }
        Ok(())
    })
}

pub fn audio_worker_render(frames: u32) -> Result<Vec<f32>, JsValue> {
    if frames == 0 || frames > 4096 {
        return Err(js_error("audio mix block exceeds 4096 frames"));
    }
    with_mixer(|state| {
        // No OS timers, archive I/O, decoder, JS Window or GPU on this path.
        let pcm = state.engine.render_offline_frames(frames as usize)?;
        state.reap();
        Ok(pcm.into_flattened())
    })
}

pub fn audio_worker_status() -> String {
    MIXER.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut() else {
            return "{}".into();
        };
        serde_json::json!({ "frames":state.engine.status().output_frames,
            "events":std::mem::take(&mut state.events), "stats":state.engine.stats() })
        .to_string()
    })
}

/// Run only in the separate decoder Worker. MP3 preparation never blocks Kira.
pub fn audio_decode(bytes: Vec<u8>) -> Result<Vec<f32>, JsValue> {
    if web_sys::window().is_some() {
        return Err(js_error("audio decode must run in Worker"));
    }
    let bytes: Arc<[u8]> = bytes.into();
    probe_audio(bytes.clone()).map_err(js_error)?;
    let data = StaticSoundData::from_cursor(Cursor::new(bytes)).map_err(js_error)?;
    if data.frames.len() > 128 * 1024 * 1024 / 8 {
        return Err(js_error("decoded PCM budget"));
    }
    DECODE_RATE.set(data.sample_rate);
    Ok(data
        .frames
        .iter()
        .flat_map(|frame| [frame.left, frame.right])
        .collect())
}
pub fn audio_decode_sample_rate() -> u32 {
    DECODE_RATE.get()
}

/// Incremental PCM installation yields between small batches in the JS Worker.
/// A completed allocation becomes one shared Kira clip; no intermediate decoder or
/// source file is retained by the real-time mixer.
pub fn audio_worker_pcm_begin(id: u32, frames: u32, sample_rate: u32) -> Result<(), JsValue> {
    with_mixer(|state| {
        if state.discarded.contains(&id) {
            return Ok(());
        }
        if frames == 0
            || !(8000..=192000).contains(&sample_rate)
            || state.uploads.contains_key(&id)
            || state.clips.contains_key(&id)
        {
            return Err(AudioError::InvalidInput("PCM upload header"));
        }
        let bytes = (frames as usize)
            .checked_mul(std::mem::size_of::<Frame>())
            .ok_or(AudioError::DecodedBudget)?;
        let pending: usize = state
            .uploads
            .values()
            .map(|u| u.expected * std::mem::size_of::<Frame>())
            .sum();
        if state
            .engine
            .stats
            .decoded_bytes
            .saturating_add(pending)
            .saturating_add(bytes)
            > state.engine.config.max_decoded_bytes
        {
            return Err(AudioError::DecodedBudget);
        }
        state.uploads.insert(
            id,
            PcmUpload {
                frames: Arc::<[Frame]>::new_uninit_slice(frames as usize),
                initialized: 0,
                expected: frames as usize,
                sample_rate,
            },
        );
        Ok(())
    })
}
pub fn audio_worker_pcm_append(id: u32, pcm: Vec<f32>) -> Result<(), JsValue> {
    with_mixer(|state| {
        if state.discarded.contains(&id) {
            return Ok(());
        }
        let upload = state
            .uploads
            .get_mut(&id)
            .ok_or(AudioError::InvalidInput("PCM upload missing"))?;
        if pcm.len() % 2 != 0
            || pcm.len() > 8192 * 2
            || pcm.iter().any(|v| !v.is_finite())
            || upload.initialized + pcm.len() / 2 > upload.expected
        {
            return Err(AudioError::InvalidInput("PCM upload chunk"));
        }
        // The uninitialized Arc is uniquely owned until end(); write each
        // element once in bounded batches. Kira receives this same allocation.
        let frames = Arc::get_mut(&mut upload.frames)
            .ok_or(AudioError::InvalidInput("PCM upload unexpectedly shared"))?;
        for frame in pcm.as_chunks::<2>().0 {
            frames[upload.initialized].write(Frame::new(frame[0], frame[1]));
            upload.initialized += 1;
        }
        Ok(())
    })
}
pub fn audio_worker_pcm_end(id: u32) -> Result<(), JsValue> {
    with_mixer(|state| {
        let upload = state.uploads.remove(&id);
        if state.discarded.remove(&id) {
            return Ok(());
        }
        let upload = upload.ok_or(AudioError::InvalidInput("PCM upload missing"))?;
        if upload.initialized != upload.expected {
            return Err(AudioError::InvalidInput("PCM upload incomplete"));
        }
        let data = StaticSoundData {
            sample_rate: upload.sample_rate,
            // SAFETY: append() bounds-checks each batch and initializes every
            // index exactly once. The equality above proves the whole slice
            // is initialized; no clone escapes while it contains MaybeUninit.
            frames: unsafe { upload.frames.assume_init() },
            settings: StaticSoundSettings::default(),
            slice: None,
        };
        let local = state.engine.insert_clip(data)?;
        state.clips.insert(id, local);
        if let Some(pending) = state.pending.remove(&id) {
            for p in pending {
                state.start(id, p);
            }
        }
        Ok(())
    })
}
