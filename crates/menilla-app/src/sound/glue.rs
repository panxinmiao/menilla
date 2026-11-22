//! Pinned631 sound/glue.rs: stock GlueXML requests, remembered theme, credits
//! and load-cover handoff. Only archive/decoder admission is asynchronous.
use super::{
    music::{OpenRequest, OpenWorker},
    stream_source::StreamSource,
};
use anyhow::{Context, Result};
use benilla_formats::{Chain, LooseIndexCell, LooseOpen};
use benilla_ui::script::GlueRequest;
use menilla_audio::{AudioEngine, Bus, Playback, PreparedStream, VoiceId};
use menilla_assets::addon_files::AddonFiles;
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

const THEME_VOLUME: f32 = 0.8;
const SWITCH_MS: u64 = 3000;
const STOP_MS: u64 = 1000;
const CREDITS_TRACKS: [&str; 7] = [
    r"Sound\Music\CityMusic\Stormwind\Stormwind_intro-moment.mp3",
    r"Sound\Music\CityMusic\Orgrimmar\orgrimmar_intro-moment.mp3",
    r"Sound\Music\CityMusic\Darnassus\Darnassus Intro.mp3",
    r"Sound\Music\CityMusic\Undercity\undercityintro-moment.mp3",
    r"Sound\Music\CityMusic\Ironforge\IronForge Intro.mp3",
    r"Sound\Music\CityMusic\Thunderbluff\Thunderbluff Intro.mp3",
    r"Sound\Music\CityMusic\Ironforge\tinkertownintro_moment.mp3",
];

pub(super) struct GlueStreamSource {
    install: Arc<LooseIndexCell>,
    addons: AddonFiles,
}
impl GlueStreamSource {
    pub fn install() -> Arc<Self> {
        Arc::new(Self {
            install: benilla_formats::install_index(),
            addons: AddonFiles::default(),
        })
    }
    pub fn for_data(data: &Path) -> Arc<Self> {
        Self::for_data_with_addons(data, AddonFiles::default())
    }
    pub fn for_data_with_addons(data: &Path, addons: AddonFiles) -> Arc<Self> {
        let data = data.to_path_buf();
        Arc::new(Self {
            install: Arc::new(LooseIndexCell::new(move || {
                benilla_formats::LooseIndex::build(data.parent(), &data)
            })),
            addons,
        })
    }
}
impl StreamSource for GlueStreamSource {
    fn read(&self, chain: &Chain, name: &str) -> Result<Vec<u8>> {
        if AddonFiles::is_addon_path(name) {
            return self.addons.read(chain, name);
        }
        if let Some(file) = self.install.get().resolve(name, LooseOpen::Index) {
            // A loose entry's failed open does not fall through to an archive.
            return file
                .read()
                .with_context(|| format!("loose glue music {name}"));
        }
        chain.read(name)
    }
    fn contains(&self, chain: &Chain, name: &str) -> bool {
        if AddonFiles::is_addon_path(name) {
            return self.addons.contains(chain, name);
        }
        self.install.get().resolve(name, LooseOpen::Index).is_some() || chain.contains(name)
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Theme,
    Credits,
}
struct Opening {
    serial: u64,
    path: String,
    queued: bool,
}
struct Theme {
    voice: VoiceId,
    fading: bool,
}
#[derive(Default)]
struct State {
    remembered: String,
    theme: Option<Theme>,
    theme_open: Option<Opening>,
    credits: Option<VoiceId>,
    credits_open: Option<Opening>,
    credits_index: Option<usize>,
    serial: u64,
    covered: bool,
    starts: u64,
    stale: u64,
    handoffs: u64,
    theme_fade_ms: Option<u64>,
    decoded_seconds: BTreeMap<String, f64>,
    failures: BTreeMap<String, String>,
}
impl State {
    fn retained_fading_streams(&self, engine: &AudioEngine) -> usize {
        usize::from(
            self.theme
                .as_ref()
                .is_some_and(|theme| theme.fading && engine.voice_active(theme.voice)),
        )
    }
    fn opening(&mut self, slot: Slot) -> &mut Option<Opening> {
        match slot {
            Slot::Theme => &mut self.theme_open,
            Slot::Credits => &mut self.credits_open,
        }
    }
    fn begin(&mut self, slot: Slot, path: String) {
        self.serial = self.serial.wrapping_add(1);
        let opening = Opening {
            serial: self.serial,
            path,
            queued: false,
        };
        *self.opening(slot) = Some(opening);
    }
    fn fade_theme(&mut self, engine: &mut AudioEngine, millis: u64) {
        self.theme_open = None;
        if let Some(theme) = &mut self.theme {
            engine.stop_voice_fade(theme.voice, Duration::from_millis(millis));
            theme.fading = true;
            self.theme_fade_ms = Some(millis);
        }
    }
    fn stop_credits(&mut self, engine: &mut AudioEngine) {
        self.credits_index = None;
        self.credits_open = None;
        if let Some(voice) = self.credits.take() {
            engine.stop_voice_fade(voice, Duration::from_millis(STOP_MS));
        }
    }
    fn request(
        &mut self,
        engine: &mut AudioEngine,
        request: &GlueRequest,
        music_enabled: bool,
    ) -> bool {
        match request {
            GlueRequest::PlayGlueMusic(file) => {
                self.stop_credits(engine);
                let streaming = self.theme.as_ref().is_some_and(|theme| !theme.fading)
                    || self.theme_open.is_some();
                if file.is_empty() {
                    if !streaming && !self.remembered.is_empty() {
                        self.begin(Slot::Theme, self.remembered.clone());
                    }
                } else if !(streaming && *file == self.remembered) {
                    self.fade_theme(engine, SWITCH_MS);
                    self.remembered = file.clone();
                    self.begin(Slot::Theme, file.clone());
                }
            }
            GlueRequest::StopGlueMusic => self.fade_theme(engine, STOP_MS),
            GlueRequest::PlayCreditsMusic => {
                self.fade_theme(engine, SWITCH_MS);
                self.stop_credits(engine);
                if music_enabled {
                    self.credits_index = Some(0);
                    self.begin(Slot::Credits, CREDITS_TRACKS[0].into());
                }
            }
            _ => return false,
        }
        true
    }
    fn watch(&mut self, engine: &mut AudioEngine, in_world: bool, covered: bool) {
        let fell = std::mem::replace(&mut self.covered, covered) && !covered;
        if fell && in_world {
            self.handoffs += 1;
            self.fade_theme(engine, SWITCH_MS);
        }
        if let Some(theme) = &self.theme {
            if !engine.voice_active(theme.voice) {
                self.theme = None;
                self.theme_fade_ms = None;
            } else if !theme.fading {
                // User/category gain is applied by the existing Music bus.
                // A stopping voice must never have its fade reset by this feed.
                engine.set_voice_volume(theme.voice, THEME_VOLUME, Duration::from_millis(15));
            }
        }
        if let Some(voice) = self.credits {
            if engine.voice_active(voice) {
                engine.set_voice_volume(voice, 1., Duration::from_millis(15));
            } else {
                self.credits = None;
                if let Some(index) = self.credits_index {
                    let next = (index + 1) % CREDITS_TRACKS.len();
                    self.credits_index = Some(next);
                    self.begin(Slot::Credits, CREDITS_TRACKS[next].into());
                }
            }
        }
    }
    fn land(
        &mut self,
        engine: &mut AudioEngine,
        serial: u64,
        result: std::result::Result<PreparedStream, String>,
    ) {
        let slot = if self.theme_open.as_ref().is_some_and(|o| o.serial == serial) {
            Slot::Theme
        } else if self
            .credits_open
            .as_ref()
            .is_some_and(|o| o.serial == serial)
        {
            Slot::Credits
        } else {
            self.stale += 1;
            return;
        };
        let opened = self.opening(slot).take().unwrap();
        let result = result.and_then(|stream| {
            self.decoded_seconds
                .insert(opened.path.clone(), stream.duration_seconds());
            engine
                .play_stream(
                    stream,
                    Playback {
                        bus: Bus::Music,
                        volume: if matches!(slot, Slot::Theme) {
                            THEME_VOLUME
                        } else {
                            1.
                        },
                        looped: false,
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(voice) => {
                self.starts += 1;
                match slot {
                    Slot::Theme => {
                        self.theme = Some(Theme {
                            voice,
                            fading: false,
                        });
                        self.theme_fade_ms = None;
                    }
                    Slot::Credits => self.credits = Some(voice),
                }
            }
            Err(error) => {
                if matches!(slot, Slot::Credits) {
                    self.credits_index = None;
                }
                self.failures.insert(opened.path, error);
            }
        }
    }
    fn clear(&mut self) {
        // Preserve request identity across an application stop/restart so an
        // outstanding worker result cannot revive the old stream.
        *self = Self {
            serial: self.serial.wrapping_add(1),
            ..Default::default()
        };
    }
    fn evidence(&self, engine: &AudioEngine) -> Value {
        json!({"remembered":self.remembered,"theme_live":self.theme.as_ref().is_some_and(|t|engine.voice_active(t.voice)),
            "theme_fading":self.theme.as_ref().is_some_and(|t|t.fading),"theme_fade_ms":self.theme_fade_ms,
            "theme_pending":self.theme_open.as_ref().map(|o|o.path.as_str()),
            "credits_index":self.credits_index,"credits_live":self.credits.is_some_and(|v|engine.voice_active(v)),
            "credits_pending":self.credits_open.as_ref().map(|o|o.path.as_str()),
            "starts":self.starts,"stale_opens":self.stale,"handoffs":self.handoffs,
            "decoded_seconds":self.decoded_seconds,"failures":self.failures})
    }
}

pub(super) struct GlueMusic {
    worker: OpenWorker,
    state: State,
}
impl GlueMusic {
    pub fn retained_fading_streams(&self, engine: &AudioEngine) -> usize {
        self.state.retained_fading_streams(engine)
    }
    pub fn new(
        chain: Arc<Chain>,
        source: super::stream_source::SharedStreamSource,
    ) -> Result<Self> {
        Ok(Self {
            worker: OpenWorker::new(chain, source)?,
            state: State::default(),
        })
    }
    pub fn request(
        &mut self,
        engine: &mut AudioEngine,
        request: &GlueRequest,
        music_enabled: bool,
    ) -> bool {
        self.state.request(engine, request, music_enabled)
    }
    pub fn update(&mut self, engine: &mut AudioEngine, in_world: bool, covered: bool) {
        self.state.watch(engine, in_world, covered);
        while let Ok(result) = self.worker.try_recv() {
            self.state.land(engine, result.serial, result.stream);
        }
        for slot in [Slot::Theme, Slot::Credits] {
            if let Some(opening) = self.state.opening(slot).as_mut() {
                if !opening.queued {
                    opening.queued = self
                        .worker
                        .try_send(OpenRequest {
                            serial: opening.serial,
                            path: opening.path.clone(),
                        })
                        .is_ok();
                }
            }
        }
    }
    pub fn clear(&mut self) {
        self.state.clear();
    }
    pub fn evidence(&self, engine: &AudioEngine) -> Value {
        self.state.evidence(engine)
    }
}

#[cfg(test)]
#[path = "glue_tests.rs"]
mod tests;
