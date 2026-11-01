//! Area music transport adapted from pinned benilla sound/zone.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
//!
//! Tables and scheduling are source mechanisms. Bounded background archive I/O,
//! neutral Myth voices, and the host's explicit daytime/area inputs are adapters.
use crate::sound::music_schedule::{phase, Schedule};
use anyhow::Result;
use benilla_formats::{self as bf, AreaSoundCatalog, Chain, SoundKitCatalog};
use benilla_ui::script::MusicRequest;
use menilla_audio::{AudioEngine, Bus, Playback, PreparedStream, VoiceFailureWatch, VoiceId};
use serde_json::{json, Value};
#[cfg(target_arch = "wasm32")]
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    time::Duration,
};

const MUSIC_FADE: Duration = Duration::from_secs(4);
const WORLD_FADE: Duration = Duration::from_millis(250);
const MAX_ENCODED: usize = 16 * 1024 * 1024;
// GlueParent.lua / AccountLogin.lua / CharacterSelect.lua in the original MPQs.
pub const GLUE_THEME: &str = r"Sound\Music\GlueScreenMusic\wow_main_theme.mp3";
// Pinned benilla sound/glue.rs: the theme uses MusicVolume * 0.8 and the world
// load-drained transition fades it over 3 seconds. Myth's first world snapshot
// is the equivalent handoff: its current scene has already finished loading.
const GLUE_VOLUME: f32 = 0.8;
const GLUE_FADE: Duration = Duration::from_secs(3);
const MAX_GLUE_RETRIES: u8 = 4;

#[derive(Default)]
struct GlueRecovery {
    retries: u8,
    failure: Option<VoiceFailureWatch>,
    last_error: Option<String>,
}
impl GlueRecovery {
    fn retry(&mut self, now: f64, error: String) -> Option<f64> {
        self.last_error = Some(error);
        if self.retries == MAX_GLUE_RETRIES {
            return None;
        }
        self.retries += 1;
        Some(now + 0.25 * f64::from(1u32 << (self.retries - 1)))
    }
    fn take_failure(&mut self) -> bool {
        if self.failure.as_ref().is_some_and(VoiceFailureWatch::failed) {
            self.failure = None;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Zone,
    Lua,
    Glue,
}
struct Opening {
    serial: u64,
    slot: Slot,
    path: String,
    volume: f32,
    kit: u32,
    intro: Option<u32>,
}
pub struct OpenRequest {
    pub serial: u64,
    pub path: String,
}
pub struct OpenResult {
    pub serial: u64,
    pub stream: std::result::Result<PreparedStream, String>,
}

/// One worker with one queued request/result. An invalidated request may finish,
/// but never lands in a new area/run or starts a stale Lua song.
pub struct OpenWorker {
    send: SyncSender<OpenRequest>,
    receive: Receiver<OpenResult>,
    #[cfg(target_arch = "wasm32")]
    browser: BrowserOpenWorker,
}

#[cfg(target_arch = "wasm32")]
struct BrowserOpenWorker {
    chain: Arc<Chain>,
    requests: Rc<RefCell<Receiver<OpenRequest>>>,
    results: SyncSender<OpenResult>,
    busy: Rc<Cell<bool>>,
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_stream(
    chain: &Chain,
    supplemental: &super::stream_source::SharedStreamSource,
    request: OpenRequest,
) -> OpenResult {
    let stream = supplemental
        .read(chain, &request.path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            if bytes.len() > MAX_ENCODED {
                return Err("encoded music exceeds 16 MiB adapter budget".into());
            }
            PreparedStream::from_bytes(Arc::from(bytes)).map_err(|e| e.to_string())
        });
    OpenResult {
        serial: request.serial,
        stream,
    }
}
impl OpenWorker {
    pub fn new(
        chain: Arc<Chain>,
        supplemental: super::stream_source::SharedStreamSource,
    ) -> Result<Self> {
        #[cfg(target_arch = "wasm32")]
        let _ = supplemental;
        let (send, requests) = mpsc::sync_channel::<OpenRequest>(1);
        let (results, receive) = mpsc::sync_channel(1);
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::Builder::new()
            .name("myth-music-open".into())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    if results
                        .send(prepare_stream(&chain, &supplemental, request))
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            send,
            receive,
            #[cfg(target_arch = "wasm32")]
            browser: BrowserOpenWorker {
                chain,
                requests: Rc::new(RefCell::new(requests)),
                results,
                busy: Rc::new(Cell::new(false)),
            },
        })
    }

    pub fn try_send(&mut self, request: OpenRequest) -> Result<(), ()> {
        self.send.try_send(request).map_err(|_| ())?;
        #[cfg(target_arch = "wasm32")]
        self.dispatch_browser()?;
        Ok(())
    }

    pub fn try_recv(&mut self) -> Result<OpenResult, mpsc::TryRecvError> {
        let result = self.receive.try_recv();
        #[cfg(target_arch = "wasm32")]
        if result.is_ok() {
            // Keep busy through result consumption, so the bounded response
            // channel can never block the browser's single main thread.
            self.browser.busy.set(false);
            let _ = self.dispatch_browser();
        }
        result
    }

    #[cfg(target_arch = "wasm32")]
    fn dispatch_browser(&mut self) -> Result<(), ()> {
        if self.browser.busy.replace(true) {
            return Ok(());
        }
        let request = match self.browser.requests.borrow().try_recv() {
            Ok(request) => request,
            Err(_) => {
                self.browser.busy.set(false);
                return Ok(());
            }
        };
        let url = self.browser.chain.url_for_name(&request.path);
        let results = self.browser.results.clone();
        let busy = self.browser.busy.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let stream = match url {
                Some(url) => fetch_browser_audio(&url, MAX_ENCODED)
                    .await
                    .and_then(|bytes| {
                        PreparedStream::from_bytes(Arc::from(bytes)).map_err(|e| e.to_string())
                    }),
                None => Err(format!(
                    "music is not in the independent asset index: {}",
                    request.path
                )),
            };
            // Serial validation in land() still rejects stale area/run/Lua results.
            if results
                .try_send(OpenResult {
                    serial: request.serial,
                    stream,
                })
                .is_err()
            {
                busy.set(false);
            }
        });
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
pub use super::browser::fetch_browser_audio;

pub struct MusicController {
    areas: AreaSoundCatalog,
    kits: SoundKitCatalog,
    chain: Arc<Chain>,
    supplemental: super::stream_source::SharedStreamSource,
    worker: OpenWorker,
    schedule: Schedule,
    now: f64,
    run: Option<u64>,
    in_world: bool,
    area: Option<u32>,
    interior: Option<crate::sound::rooms::InteriorAudio>,
    minute: u16,
    zone: Option<VoiceId>,
    lua: Option<VoiceId>,
    lua_path: Option<String>,
    lua_waiting: Option<String>,
    glue: Option<VoiceId>,
    glue_requested: bool,
    glue_retry_at: f64,
    glue_recovery: GlueRecovery,
    automatic_enabled: bool,
    zone_music_no_delay: bool,
    opening: Vec<Opening>,
    serial: u64,
    intro_last: HashMap<u32, f64>,
    pools: HashMap<u32, Vec<u32>>,
    rng: u32,
    failures: BTreeMap<String, String>,
    played: BTreeMap<String, u64>,
    current_path: String,
    current_kit: u32,
    stale_opens: u64,
}
impl MusicController {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(data: &Path) -> Result<Self> {
        Self::new_with_source(data, Arc::new(super::stream_source::ChainStreamSource))
    }
    pub fn new_with_source(
        data: &Path,
        supplemental: super::stream_source::SharedStreamSource,
    ) -> Result<Self> {
        let mut chain = bf::open_chain(data)?;
        let areas = bf::load_area_sound_catalog(&mut chain)?;
        let kits = bf::load_sound_kit_catalog(&mut chain)?;
        let chain = Arc::new(chain);
        let worker = OpenWorker::new(Arc::clone(&chain), supplemental.clone())?;
        Ok(Self {
            areas,
            kits,
            chain,
            supplemental,
            worker,
            schedule: Schedule::default(),
            now: 0.0,
            run: None,
            in_world: false,
            area: None,
            interior: None,
            minute: 720,
            zone: None,
            lua: None,
            lua_path: None,
            lua_waiting: None,
            glue: None,
            glue_requested: false,
            glue_retry_at: 0.,
            glue_recovery: GlueRecovery::default(),
            automatic_enabled: true,
            zone_music_no_delay: false,
            opening: vec![],
            serial: 0,
            intro_last: HashMap::new(),
            pools: HashMap::new(),
            rng: 0x635f_3032,
            failures: BTreeMap::new(),
            played: BTreeMap::new(),
            current_path: String::new(),
            current_kit: 0,
            stale_opens: 0,
        })
    }

    /// `dt` is presentation time, including pause/choice overlays. The host
    /// supplies area and game-clock minute; this adapter never reads OS time.
    #[allow(clippy::too_many_arguments)] // Source location, clock and lifecycle are independent inputs.
    pub fn update(
        &mut self,
        engine: &mut AudioEngine,
        run: u64,
        area: Option<u32>,
        interior: Option<crate::sound::rooms::InteriorAudio>,
        minute: u16,
        in_world: bool,
        dt: f32,
    ) {
        if dt.is_finite() && dt > 0.0 {
            self.now += f64::from(dt);
        }
        if self.run.is_some_and(|old| old != run) || (self.in_world && !in_world) {
            self.leave_world(engine);
        }
        if !self.in_world && in_world {
            self.leave_glue(engine);
        }
        self.run = Some(run);
        self.in_world = in_world;
        self.minute = minute;
        // Web stream acceptance precedes Worker decode. Only its explicit
        // rejection receipt permits a retry; normal EOF stays single-play.
        if !in_world && self.glue_recovery.take_failure() {
            if let Some(voice) = self.glue.take() {
                engine.stop_voice(voice);
            }
            self.retry_glue("stream rejected after asynchronous admission".into());
        }
        // This cold-entry check is intentional: WowAudio starts in Phase::Menu,
        // so relying on a phase-change event would silence the first screen.
        if !in_world
            && self.automatic_enabled
            && !self.glue_requested
            && self.now >= self.glue_retry_at
        {
            self.glue_requested = self.request(Slot::Glue, GLUE_THEME.into(), GLUE_VOLUME, 0, None)
                || self.failures.contains_key(GLUE_THEME);
        }
        if in_world && self.automatic_enabled && (area != self.area || interior != self.interior) {
            self.area = area;
            self.interior = interior;
            let resolved = crate::sound::rooms::resolve(
                &self.areas,
                crate::sound::rooms::AudioLocation { area, interior },
                phase(minute),
            );
            let row = resolved.music;
            let intro = resolved.intro;
            if self.schedule.enter(row, self.now) {
                self.opening.retain(|p| p.slot != Slot::Zone);
                if let Some(old) = self.zone.take() {
                    engine.stop_voice_fade(old, MUSIC_FADE);
                }
                self.current_path.clear();
                self.current_kit = 0;
                if !self.lua_live() {
                    if let Some((id, kit, delay)) = intro {
                        if self
                            .intro_last
                            .get(&id)
                            .is_none_or(|last| self.now >= last + f64::from(delay) * 60.0)
                        {
                            self.open_kit(kit, Some(id));
                        }
                    }
                }
            }
        }
        self.land(engine);
        if self.lua.is_some_and(|voice| !engine.is_playing(voice)) {
            self.lua = None;
            // The Lua slot is an endless stream. A stopped decoder must not
            // leave a silent override permanently holding the zone scheduler.
            self.lua_waiting = self.lua_path.take();
        }
        self.try_lua_open();
        if !in_world || !self.automatic_enabled {
            return;
        }
        // Actual decoder EOF, not guessed duration, starts the authored silence.
        if self.zone.is_some_and(|voice| !engine.is_playing(voice)) {
            self.zone = None;
            self.schedule.natural_end(
                self.areas.zone_music(self.schedule.row),
                phase(minute),
                self.now,
                self.zone_music_no_delay,
            );
        }
        let busy = self.zone.is_some()
            || self.lua_live()
            || self.opening.iter().any(|p| p.slot == Slot::Zone);
        if self.schedule.due(self.now, busy) {
            match self.areas.zone_music(self.schedule.row) {
                Some(row) => {
                    self.open_kit(row.sounds[phase(minute)], None);
                }
                None => self.schedule.next_at = None,
            }
        }
    }

    fn lua_live(&self) -> bool {
        self.lua_path.is_some()
            || self.lua_waiting.is_some()
            || self.opening.iter().any(|p| p.slot == Slot::Lua)
    }

    /// Source Loop Music affects only the next natural EOF, not an existing
    /// authored gap or the separate six-second PlayMusic/StopMusic deadline.
    pub fn set_zone_music_no_delay(&mut self, enabled: bool) {
        self.zone_music_no_delay = enabled;
    }

    /// Diagnostic isolation: explicit Lua music remains usable while zone music
    /// is disabled. Re-enabling takes the normal cold-entry path.
    pub fn set_automatic_enabled(&mut self, engine: &mut AudioEngine, enabled: bool) {
        if self.automatic_enabled == enabled {
            return;
        }
        self.automatic_enabled = enabled;
        if !enabled {
            self.leave_glue(engine);
        }
        self.opening.retain(|p| p.slot != Slot::Zone);
        if let Some(old) = self.zone.take() {
            engine.stop_voice(old);
        }
        self.schedule = Schedule::default();
        self.area = None;
        self.interior = None;
    }

    pub fn lua_request(&mut self, engine: &mut AudioEngine, request: MusicRequest) {
        self.opening.retain(|p| p.slot != Slot::Lua);
        if let Some(old) = self.lua.take() {
            engine.stop_voice_fade(old, MUSIC_FADE);
        }
        self.lua_path = None;
        self.lua_waiting = None;
        self.schedule.lua_verb(self.now);
        if let MusicRequest::Play(path) = request {
            // A failed Lua open leaves existing zone music alone, as the source.
            self.lua_waiting = Some(path);
            self.try_lua_open();
        }
    }

    fn try_lua_open(&mut self) {
        let Some(path) = self.lua_waiting.clone() else {
            return;
        };
        if self.request(Slot::Lua, path.clone(), 1.0, 0, None) || self.failures.contains_key(&path)
        {
            self.lua_waiting = None;
        }
    }

    fn open_kit(&mut self, kit_id: u32, intro: Option<u32>) -> bool {
        let Some(kit) = self.kits.get(kit_id) else {
            return false;
        };
        if kit.files.is_empty() {
            return false;
        }
        let weights: Vec<_> = kit.files.iter().map(|(_, weight)| *weight).collect();
        let index = crate::sound::variation::choose_variation(
            self.pools.entry(kit_id).or_default(),
            &weights,
            &mut self.rng,
        );
        let path = kit.files[index].0.clone();
        let volume = kit.volume;
        self.request(Slot::Zone, path, volume, kit_id, intro)
    }

    fn request(
        &mut self,
        slot: Slot,
        path: String,
        volume: f32,
        kit: u32,
        intro: Option<u32>,
    ) -> bool {
        if self.failures.contains_key(&path) {
            return false;
        }
        if !self.supplemental.contains(&self.chain, &path) {
            self.failures.insert(
                path,
                "not present in original MPQ or audited immutable supplement".into(),
            );
            return false;
        }
        self.serial += 1;
        if self
            .worker
            .try_send(OpenRequest {
                serial: self.serial,
                path: path.clone(),
            })
            .is_err()
        {
            return false;
        }
        self.opening.push(Opening {
            serial: self.serial,
            slot,
            path,
            volume,
            kit,
            intro,
        });
        true
    }

    fn land(&mut self, engine: &mut AudioEngine) {
        while let Ok(result) = self.worker.try_recv() {
            let Some(index) = self.opening.iter().position(|p| p.serial == result.serial) else {
                self.stale_opens += 1;
                continue;
            };
            let opening = self.opening.remove(index);
            if opening.slot == Slot::Zone && (!self.in_world || self.lua_live()) {
                continue;
            }
            if opening.slot == Slot::Glue && (self.in_world || !self.automatic_enabled) {
                continue;
            }
            let stream = match result.stream {
                Ok(stream) => stream,
                Err(error) => {
                    if opening.slot == Slot::Glue {
                        // The index already confirmed this path. Transport or
                        // decode failure is bounded by this menu's retry budget.
                        self.retry_glue(error);
                    } else {
                        self.failures.insert(opening.path, error);
                    }
                    continue;
                }
            };
            let voice = match engine.play_stream(
                stream,
                Playback {
                    bus: Bus::Music,
                    volume: opening.volume,
                    looped: opening.slot == Slot::Lua,
                    ..Default::default()
                },
            ) {
                Ok(voice) => voice,
                // Capacity is transient; do not permanently blacklist this path.
                Err(error) => {
                    if opening.slot == Slot::Glue {
                        // A short-lived voice/stream budget limit must not
                        // silence this menu forever. Bound archive retries
                        // while old world-entry streams finish their fades.
                        self.retry_glue(error.to_string());
                    }
                    continue;
                }
            };
            *self.played.entry(opening.path.clone()).or_default() += 1;
            if opening.slot == Slot::Glue {
                self.glue = Some(voice);
                self.glue_recovery.failure = engine.voice_failure_watch(voice);
            } else if opening.slot == Slot::Lua {
                if let Some(old) = self.zone.take() {
                    engine.stop_voice_fade(old, MUSIC_FADE);
                }
                self.opening.retain(|p| p.slot != Slot::Zone);
                self.lua = Some(voice);
                self.lua_path = Some(opening.path);
            } else {
                if let Some(old) = self.zone.replace(voice) {
                    engine.stop_voice_fade(old, MUSIC_FADE);
                }
                if let Some(id) = opening.intro {
                    self.intro_last.insert(id, self.now);
                }
                self.current_path = opening.path;
                self.current_kit = opening.kit;
                self.schedule.next_at = None;
            }
        }
    }

    fn leave_world(&mut self, engine: &mut AudioEngine) {
        if let Some(voice) = self.zone.take() {
            engine.stop_voice_fade(voice, WORLD_FADE);
        }
        if let Some(voice) = self.lua.take() {
            engine.stop_voice_fade(voice, MUSIC_FADE);
        }
        self.lua_path = None;
        self.lua_waiting = None;
        self.opening.retain(|p| p.slot == Slot::Glue);
        self.schedule = Schedule::default();
        self.area = None;
        self.interior = None;
        self.current_path.clear();
        self.current_kit = 0;
        // Intro throttle is process-global in the source and survives a restart.
    }

    fn leave_glue(&mut self, engine: &mut AudioEngine) {
        if let Some(voice) = self.glue.take() {
            engine.stop_voice_fade(voice, GLUE_FADE);
        }
        self.opening.retain(|p| p.slot != Slot::Glue);
        self.glue_requested = false;
        self.glue_retry_at = 0.;
        self.glue_recovery = GlueRecovery::default();
    }

    fn retry_glue(&mut self, error: String) {
        self.glue_requested = true;
        if let Some(next) = self.glue_recovery.retry(self.now, error) {
            self.glue_requested = false;
            self.glue_retry_at = next;
        }
    }

    pub fn evidence(&self) -> Value {
        let row = self.areas.zone_music(self.schedule.row);
        json!({
            "source": "benilla 7a403d0506fc4958f9aedb1f358d8032e3720240 sound/zone.rs",
            "area": self.area, "minute_of_day": self.minute, "phase": phase(self.minute),
            "wmo_audio_row": self.interior.map(|i| i.row_id),
            "wmo_provider": self.interior.map(|i| i.sound_provider),
            "zone_music_row": self.schedule.row, "set_name": row.map(|r| &r.set_name),
            "sound_kits": row.map(|r| r.sounds),
            "silence_min_ms": row.map(|r| r.silence_min), "silence_max_ms": row.map(|r| r.silence_max),
            "now_seconds": self.now, "next_track_at": self.schedule.next_at,
            "zone_path": self.current_path, "zone_kit": self.current_kit, "lua_path": self.lua_path,
            "opening": self.opening.len(), "stale_opens_discarded": self.stale_opens,
            "automatic_enabled": self.automatic_enabled, "lua_waiting": self.lua_waiting,
            "glue_theme": GLUE_THEME, "glue_requested": self.glue_requested,
            "glue_retry_at": self.glue_retry_at,
            "glue_retries": self.glue_recovery.retries,
            "glue_last_error": self.glue_recovery.last_error,
            "glue_retry_exhausted": self.glue_recovery.retries == MAX_GLUE_RETRIES && self.glue_requested && self.glue.is_none() && !self.opening.iter().any(|opening| opening.slot == Slot::Glue),
            "glue_volume": GLUE_VOLUME, "glue_fade_out_ms": GLUE_FADE.as_millis(),
            "played": self.played, "failures": self.failures,
            "streaming": cfg!(not(target_arch = "wasm32")),
            "browser_worker_decode": cfg!(target_arch = "wasm32"),
            "browser_async_fetch": cfg!(target_arch = "wasm32"),
            "fade_out_ms": 4000, "fade_in_ms": 0,
        })
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    #[test]
    fn glue_recovery_is_bounded_and_does_not_treat_finished_handles_as_failure() {
        // A normal stream's watch stays clear after EOF or a requested stop.
        // is_playing=false alone must never re-arm the source's one-shot theme.
        let mut recovery = GlueRecovery {
            failure: Some(VoiceFailureWatch::default()),
            ..Default::default()
        };
        for _ in 0..600 {
            assert!(!recovery.take_failure());
        }
        assert_eq!(recovery.retries, 0);
        // Explicit transport failures are retryable within this same menu.
        // Every completed failure gets a later deadline, not a per-frame send.
        let mut now = 10.;
        let mut next_delay = 0.25;
        for _ in 0..MAX_GLUE_RETRIES {
            let next = recovery
                .retry(now, "temporary fetch failure".into())
                .unwrap();
            assert_eq!(next - now, next_delay);
            now = next;
            next_delay *= 2.;
        }
        for _ in 0..600 {
            assert!(recovery.retry(now, "still unavailable".into()).is_none());
        }
        assert_eq!(recovery.retries, MAX_GLUE_RETRIES);
        // A new menu entry gets a new bounded opportunity, not a path blacklist.
        recovery = GlueRecovery::default();
        assert!(recovery
            .retry(now, "first failure in next menu".into())
            .is_some());
    }
    /// Explicit installed-asset acceptance; never required by asset-free CI.
    #[test]
    #[ignore = "requires original local MPQ assets; set MYTH_WOW_DATA"]
    fn installed_elwynn_music_streams_real_pcm_without_static_decode_cache() {
        let data = std::env::var_os("MYTH_WOW_DATA")
            .expect("set MYTH_WOW_DATA to original Data directory");
        let mut music = MusicController::new(Path::new(&data)).unwrap();
        let mut engine = AudioEngine::silent(menilla_audio::AudioConfig {
            master_volume: 1.0,
            ..Default::default()
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while music.zone.is_none() && std::time::Instant::now() < deadline {
            music.update(&mut engine, 1, Some(12), None, 720, true, 0.01);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            music.zone.is_some(),
            "zone did not open: {}",
            music.evidence()
        );
        engine.pause_world(true);
        let mut energy = 0.0f64;
        let mut peak = 0.0f32;
        for _ in 0..563 {
            std::thread::sleep(Duration::from_millis(2));
            for f in engine.render_offline_frames(256).unwrap() {
                for sample in f {
                    energy += f64::from(sample).powi(2);
                    peak = peak.max(sample.abs());
                }
            }
        }
        assert!(
            energy > 0.01 && peak > 0.0001,
            "stream opened but no music PCM was produced"
        );
        assert_eq!(engine.stats().decoded_bytes, 0);
        assert_eq!(engine.stats().stream_decode_errors, 0);
        let report = json!({ "music": music.evidence(), "pcm_energy": energy, "peak": peak,
            "frames": 563 * 256, "sample_rate": 48000, "world_paused": true,
            "static_decoded_bytes": engine.stats().decoded_bytes,
            "stream_encoded_bytes": engine.stats().stream_encoded_bytes });
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/source-behavior-stage2");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("music-pcm.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        engine.stop_all();
        engine.render_offline_frames(4800).unwrap();
        assert_eq!(engine.stats().active_streams, 0);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct MusicAudit<'a> {
    pub zone: Option<VoiceId>,
    pub glue: Option<VoiceId>,
    pub glue_requested: bool,
    pub glue_retry_at: f64,
    pub now: f64,
    pub played: &'a BTreeMap<String, u64>,
}
#[cfg(any(test, feature = "test-support"))]
impl MusicController {
    pub fn audit(&self) -> MusicAudit<'_> {
        MusicAudit {
            zone: self.zone,
            glue: self.glue,
            glue_requested: self.glue_requested,
            glue_retry_at: self.glue_retry_at,
            now: self.now,
            played: &self.played,
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn replace_open_worker_for_test(
        &mut self,
        send: SyncSender<OpenRequest>,
        receive: Receiver<OpenResult>,
    ) {
        self.worker = OpenWorker { send, receive };
    }
}
