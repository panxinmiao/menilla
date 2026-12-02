//! Pinned631 sound/zone.rs: actual zone, server, Lua and ambience stream owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{music::OpenRequest, music::OpenWorker, ViewerAudio};
use anyhow::Result;
use benilla_formats::{AreaSoundCatalog, Chain};
use benilla_ui::script::MusicRequest;
use menilla_audio::{AudioEngine, Bus, Playback, PreparedStream, VoiceId};
use menilla_world::sound::{
    music_schedule::{music_delay_ms, phase},
    rooms::{AudioLocation, InteriorAudio},
    stream_source::ChainStreamSource,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

const MUSIC_FADE_MS: u64 = 4000;
const SERVER_FADE_MS: u64 = 3000;
const AMBIENCE_FADE_MS: u64 = 5000;
const WORLD_FADE_MS: u64 = 250;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ZoneFrame {
    pub now: f64,
    pub minute: u16,
    pub location: AudioLocation,
    pub ghost: bool,
    pub submerged: bool,
    pub body_wow: Option<[f32; 3]>,
    pub weather_bed: u32,
    pub area_indoors: bool,
    pub world_hold: bool,
    pub music_suppressed: bool,
    pub in_world: bool,
}

struct Track {
    voice: VoiceId,
    path: String,
    volume: f32,
}
#[derive(Clone, Copy)]
struct FadeIn {
    start: f64,
    seconds: f64,
}
impl FadeIn {
    fn gain(self, now: f64) -> f32 {
        if self.seconds <= 0. {
            1.
        } else {
            (((now - self.start) / self.seconds) as f32).clamp(0., 1.)
        }
    }
}
struct OpeningBed {
    serial: u64,
    path: String,
    volume: f32,
    fade_ms: u64,
    queued: bool,
}

pub(super) struct ZoneAudio {
    areas: Option<AreaSoundCatalog>,
    worker: OpenWorker,
    now: f64,
    zone_music: u32,
    music: Option<Track>,
    music_intro: bool,
    server: Option<Track>,
    server_kit: u32,
    lua: Option<Track>,
    lua_path: Option<String>,
    next_track_at: Option<f64>,
    suppressed: bool,
    ambience_kit: u32,
    ambience: Option<Track>,
    ambience_fade: Option<FadeIn>,
    opening: Option<OpeningBed>,
    serial: u64,
    intro_last: BTreeMap<u32, f64>,
    area: Option<u32>,
    interior: Option<InteriorAudio>,
    was_underwater: bool,
    failures: BTreeMap<String, String>,
    starts: BTreeMap<String, u64>,
    stale: u64,
}
impl ZoneAudio {
    pub(super) fn new(areas: Option<AreaSoundCatalog>, chain: Arc<Chain>) -> Result<Self> {
        Ok(Self {
            areas,
            // Source open_bed uses its MPQ archive, never the loose-file lane.
            worker: OpenWorker::new(chain, Arc::new(ChainStreamSource))?,
            now: 0.,
            zone_music: 0,
            music: None,
            music_intro: false,
            server: None,
            server_kit: 0,
            lua: None,
            lua_path: None,
            next_track_at: None,
            suppressed: false,
            ambience_kit: 0,
            ambience: None,
            ambience_fade: None,
            opening: None,
            serial: 0,
            intro_last: BTreeMap::new(),
            area: None,
            interior: None,
            was_underwater: false,
            failures: BTreeMap::new(),
            starts: BTreeMap::new(),
            stale: 0,
        })
    }
    fn fail(&mut self, path: &str, error: impl ToString) {
        let error = error.to_string();
        if !self.failures.contains_key(path) {
            log::warn!("music: {path} — {error}");
            self.failures.insert(path.into(), error);
        }
        // Source warns once but retries future weighted picks, including this path.
    }
    fn opened(&mut self, track: &Track) {
        *self.starts.entry(track.path.clone()).or_default() += 1;
    }
    fn stop(track: &mut Option<Track>, engine: &mut AudioEngine, millis: u64) {
        if let Some(track) = track.take() {
            engine.stop_voice_fade(track.voice, Duration::from_millis(millis));
        }
    }
    fn apply_suppression(&mut self, audio: &mut ViewerAudio, suppressed: bool, now: f64) {
        if suppressed == self.suppressed {
            return;
        }
        self.suppressed = suppressed;
        if suppressed {
            Self::stop(&mut self.server, &mut audio.engine, 0);
            self.server_kit = 0;
        }
        // The live Lua path owns the slot across an explicit EOF reopen.
        if self.lua_path.is_some() {
            if let Some(track) = &self.lua {
                audio.engine.set_voice_paused(track.voice, suppressed);
            }
            return;
        }
        if suppressed {
            Self::stop(&mut self.music, &mut audio.engine, 0);
            self.next_track_at = None;
        } else {
            self.next_track_at = Some(now + 3.);
        }
    }
    fn stop_world(&mut self, audio: &mut ViewerAudio) {
        Self::stop(&mut self.music, &mut audio.engine, WORLD_FADE_MS);
        Self::stop(&mut self.server, &mut audio.engine, WORLD_FADE_MS);
        Self::stop(&mut self.ambience, &mut audio.engine, WORLD_FADE_MS);
        self.server_kit = 0;
        self.music_intro = false;
        self.zone_music = 0;
        self.next_track_at = None;
        self.ambience_kit = 0;
        self.ambience_fade = None;
        self.opening = None;
        self.area = None;
        self.interior = None;
        self.was_underwater = false;
        self.suppressed = false;
        // intro_last is process-global source state and survives all world exits.
    }
    fn leave(&mut self, audio: &mut ViewerAudio) {
        self.stop_world(audio);
        Self::stop(&mut self.lua, &mut audio.engine, WORLD_FADE_MS);
        self.lua_path = None;
    }
    fn music_file(&mut self, audio: &mut ViewerAudio, path: String, volume: f32) -> Option<Track> {
        let result = audio
            .stream_source
            .read(&audio.chain, &path)
            .and_then(|bytes| PreparedStream::from_bytes(bytes.into()).map_err(Into::into))
            .and_then(|stream| {
                Ok(audio.engine.play_stream(
                    stream,
                    Playback {
                        bus: Bus::Music,
                        volume,
                        ..Default::default()
                    },
                )?)
            });
        match result {
            Ok(voice) => {
                let track = Track {
                    voice,
                    path,
                    volume,
                };
                self.opened(&track);
                Some(track)
            }
            Err(error) => {
                self.fail(&path, error);
                None
            }
        }
    }
    fn start_music(&mut self, audio: &mut ViewerAudio, kit: u32) -> bool {
        if self.suppressed || self.lua_path.is_some() {
            return false;
        }
        let Some((path, volume)) = audio.source_pick_stream(kit) else {
            return false;
        };
        let Some(track) = self.music_file(audio, path, volume) else {
            return false;
        };
        Self::stop(&mut self.music, &mut audio.engine, MUSIC_FADE_MS);
        self.music = Some(track);
        self.music_intro = false;
        true
    }
    fn open_lua(&mut self, audio: &mut ViewerAudio, path: &str) -> bool {
        // No implicit extension, file blacklist, weighted selection or source SFX gate.
        let result = audio
            .stream_source
            .read(&audio.chain, path)
            .and_then(|bytes| PreparedStream::from_bytes(bytes.into()).map_err(Into::into))
            .and_then(|stream| {
                Ok(audio.engine.play_stream(
                    stream,
                    Playback {
                        bus: Bus::Music,
                        ..Default::default()
                    },
                )?)
            });
        let voice = match result {
            Ok(voice) => voice,
            Err(error) => {
                log::debug!("Lua music: {path} — {error:#}");
                return false;
            }
        };
        if self.suppressed {
            audio
                .engine
                .set_voice_paused_with_duration(voice, true, Duration::ZERO);
        }
        Self::stop(&mut self.lua, &mut audio.engine, 15);
        let track = Track {
            voice,
            path: path.into(),
            volume: 1.,
        };
        self.opened(&track);
        self.lua = Some(track);
        self.lua_path = Some(path.into());
        true
    }
    fn lua_request(&mut self, audio: &mut ViewerAudio, request: MusicRequest, now: f64) {
        self.now = now;
        // Covered PlayMusic is dropped before the shared verb head; Stop always lands.
        if matches!(&request, MusicRequest::Play(_)) && audio.source_channels.world_hold {
            return;
        }
        Self::stop(&mut self.server, &mut audio.engine, SERVER_FADE_MS);
        self.server_kit = 0;
        Self::stop(&mut self.lua, &mut audio.engine, MUSIC_FADE_MS);
        self.lua_path = None;
        self.next_track_at = Some(now + 6.);
        if let MusicRequest::Play(path) = request {
            // An unresolved name leaves the existing zone track untouched.
            if self.open_lua(audio, &path) {
                Self::stop(&mut self.music, &mut audio.engine, MUSIC_FADE_MS);
            }
        }
    }
    fn lua_tick(&mut self, audio: &mut ViewerAudio, now: f64) {
        self.now = now;
        if self
            .lua
            .as_ref()
            .is_some_and(|t| !audio.engine.voice_active(t.voice))
        {
            self.lua = None;
            if let Some(path) = self.lua_path.clone() {
                self.open_lua(audio, &path);
            }
        }
        Self::volume(&self.lua, &mut audio.engine, 1.);
    }
    fn server_push(&mut self, audio: &mut ViewerAudio, kit: u32) {
        if audio.source_channels.world_hold
            || self.music_intro
            || self.lua_path.is_some()
            || self.suppressed
            || !audio.source_config.music_enabled
        {
            return;
        }
        let Some((path, volume)) = audio.source_pick_stream(kit) else {
            return;
        };
        let flags = audio.catalog.get(kit).map_or(0, |k| k.flags);
        if flags & benilla_formats::sound_kit_flags::NO_DUPLICATES != 0
            && [&self.server, &self.music].into_iter().any(|slot| {
                slot.as_ref().is_some_and(|track| {
                    track.path.eq_ignore_ascii_case(&path) && audio.engine.is_playing(track.voice)
                })
            })
        {
            return;
        }
        let Some(track) = self.music_file(audio, path, volume) else {
            return;
        };
        Self::stop(&mut self.server, &mut audio.engine, SERVER_FADE_MS);
        self.server = Some(track);
        self.server_kit = kit;
        Self::stop(&mut self.music, &mut audio.engine, SERVER_FADE_MS);
    }
    fn volume(track: &Option<Track>, engine: &mut AudioEngine, gain: f32) {
        if let Some(track) = track {
            engine.set_voice_volume(track.voice, track.volume * gain, Duration::from_millis(15));
        }
    }
    fn begin_bed(&mut self, audio: &mut ViewerAudio, kit: u32, fade_ms: u64) {
        self.ambience_kit = kit;
        self.opening = None;
        self.serial = self.serial.wrapping_add(1);
        let pick = (kit != 0).then(|| audio.source_pick_stream(kit)).flatten();
        if let Some((path, volume)) = pick {
            self.opening = Some(OpeningBed {
                serial: self.serial,
                path,
                volume,
                fade_ms,
                queued: false,
            });
            self.queue_bed();
        } else {
            Self::stop(&mut self.ambience, &mut audio.engine, fade_ms);
            self.ambience_fade = None;
        }
    }
    fn queue_bed(&mut self) {
        if let Some(opened) = self.opening.as_mut().filter(|o| !o.queued) {
            opened.queued = self
                .worker
                .try_send(OpenRequest {
                    serial: opened.serial,
                    path: opened.path.clone(),
                })
                .is_ok();
        }
    }
    fn land_bed(&mut self, audio: &mut ViewerAudio, now: f64) {
        while let Ok(result) = self.worker.try_recv() {
            if !self
                .opening
                .as_ref()
                .is_some_and(|o| o.serial == result.serial)
            {
                self.stale += 1;
                continue;
            }
            let opened = self.opening.take().unwrap();
            // Both crossfade legs begin on completion, even if the new open failed.
            Self::stop(&mut self.ambience, &mut audio.engine, opened.fade_ms);
            self.ambience_fade = None;
            let result = result.stream.and_then(|stream| {
                audio
                    .engine
                    .play_stream(
                        stream,
                        Playback {
                            bus: Bus::Ambience,
                            looped: true,
                            volume: if opened.fade_ms > 0 {
                                0.
                            } else {
                                opened.volume
                            },
                            ..Default::default()
                        },
                    )
                    .map_err(|e| e.to_string())
            });
            match result {
                Ok(voice) => {
                    let track = Track {
                        voice,
                        path: opened.path,
                        volume: opened.volume,
                    };
                    self.opened(&track);
                    self.ambience = Some(track);
                    if opened.fade_ms > 0 {
                        self.ambience_fade = Some(FadeIn {
                            start: now,
                            seconds: opened.fade_ms as f64 / 1000.,
                        });
                    }
                }
                Err(error) => self.fail(&opened.path, error),
            }
        }
        self.queue_bed();
    }
    fn frame(&mut self, audio: &mut ViewerAudio, frame: ZoneFrame) {
        self.now = frame.now;
        if !frame.in_world {
            // world_audio_live skips this pump; real OnExit owns teardown.
            return;
        }
        // Source zone_audio does nothing without its AreaSounds resource.
        if self.areas.is_none() {
            return;
        }
        self.apply_suppression(audio, frame.music_suppressed, frame.now);
        if frame.world_hold {
            self.stop_world(audio);
            return;
        }
        let phase = phase(frame.minute);
        if frame.location.area != self.area || frame.location.interior != self.interior {
            self.area = frame.location.area;
            self.interior = frame.location.interior;
            let resolved = menilla_world::sound::rooms::resolve(
                self.areas.as_ref().unwrap(),
                frame.location,
                phase,
            );
            if resolved.music != self.zone_music {
                self.zone_music = resolved.music;
                if self.lua_path.is_none() && self.server_kit == 0 {
                    Self::stop(&mut self.music, &mut audio.engine, MUSIC_FADE_MS);
                    self.music_intro = false;
                    self.next_track_at = None;
                    let intro_played = resolved.intro.is_some_and(|(id, kit, delay)| {
                        if self
                            .intro_last
                            .get(&id)
                            .is_none_or(|t| frame.now >= t + f64::from(delay) * 60.)
                            && kit != 0
                            && self.start_music(audio, kit)
                        {
                            self.intro_last.insert(id, frame.now);
                            self.music_intro = true;
                            true
                        } else {
                            false
                        }
                    });
                    if !intro_played {
                        let kit = self
                            .areas
                            .as_ref()
                            .unwrap()
                            .zone_music(self.zone_music)
                            .map(|r| r.sounds[phase]);
                        if let Some(kit) = kit {
                            if kit == 0 || !self.start_music(audio, kit) {
                                self.next_track_at = Some(frame.now);
                            }
                        }
                    }
                }
            }
        }
        if self
            .ambience
            .as_ref()
            .is_some_and(|t| !audio.engine.voice_active(t.voice))
        {
            self.ambience = None;
            self.ambience_fade = None;
            if self.opening.is_none() {
                self.ambience_kit = 0;
            }
        }
        let desired = if frame.ghost {
            audio.catalog.ghost_bed().unwrap_or(0)
        } else if frame.submerged {
            audio.catalog.underwater_bed().unwrap_or(0)
        } else if frame.weather_bed != 0 && !frame.area_indoors {
            frame.weather_bed
        } else {
            menilla_world::sound::rooms::resolve(
                self.areas.as_ref().unwrap(),
                frame.location,
                phase,
            )
            .ambience
        };
        if desired != self.ambience_kit {
            let fade_ms = if frame.submerged != self.was_underwater {
                0
            } else {
                AMBIENCE_FADE_MS
            };
            self.begin_bed(audio, desired, fade_ms);
        }
        self.was_underwater = frame.submerged;
        self.land_bed(audio, frame.now);
        let server_live = self
            .server
            .as_ref()
            .map(|t| audio.engine.voice_active(t.voice));
        let server_holds = match server_live {
            Some(false) => {
                self.server = None;
                self.server_kit = 0;
                self.next_track_at =
                    Some(frame.now + f64::from(music_delay_ms(30_000, 60_000)) / 1000.);
                true
            }
            Some(true) => true,
            None => false,
        };
        if !server_holds
            && self
                .music
                .as_ref()
                .is_some_and(|t| !audio.engine.voice_active(t.voice))
        {
            self.music = None;
            self.music_intro = false;
            self.next_track_at = if self.zone_music == 0 {
                None
            } else {
                Some(
                    frame.now
                        + if audio.source_config.zone_music_no_delay {
                            0.
                        } else {
                            self.areas
                                .as_ref()
                                .unwrap()
                                .zone_music(self.zone_music)
                                .map_or(6., |r| {
                                    f64::from(music_delay_ms(
                                        r.silence_min[phase],
                                        r.silence_max[phase],
                                    )) / 1000.
                                })
                        },
                )
            };
        }
        if !server_holds
            && self.next_track_at.is_some_and(|t| frame.now >= t)
            && self.music.is_none()
        {
            let kit = self
                .areas
                .as_ref()
                .unwrap()
                .zone_music(self.zone_music)
                .map(|r| r.sounds[phase]);
            match kit {
                None => self.next_track_at = None,
                Some(0) => {}
                Some(kit) => {
                    if self.start_music(audio, kit) {
                        self.next_track_at = None;
                    }
                }
            }
        }
        Self::volume(&self.music, &mut audio.engine, 1.);
        Self::volume(&self.server, &mut audio.engine, 1.);
        let gain = self.ambience_fade.map_or(1., |f| f.gain(frame.now));
        if gain >= 1. {
            self.ambience_fade = None;
        }
        Self::volume(&self.ambience, &mut audio.engine, gain);
    }
    fn diagnostics(&self, audio: &ViewerAudio) -> Value {
        let track =
            |t: &Option<Track>| {
                t.as_ref().map(|t| json!({
            "path": t.path, "live": audio.engine.voice_active(t.voice), "volume": t.volume,
        }))
            };
        json!({"source":"63167449d89a65dfc4f62400cacb1bbf54d9f1ff sound/zone.rs",
            "areas_loaded":self.areas.is_some(),"now":self.now,"zone_music_row":self.zone_music,
            "zone":track(&self.music),"music_intro":self.music_intro,"server":track(&self.server),
            "server_kit":self.server_kit,"lua":track(&self.lua),"lua_path":self.lua_path,
            "next_track_at":self.next_track_at,"music_suppressed":self.suppressed,
            "ambience_kit":self.ambience_kit,"ambience":track(&self.ambience),
            "ambience_opening":self.opening.as_ref().map(|o| &o.path),
            "ambience_stale_opens":self.stale,"intro_last":self.intro_last,
            "area":self.area,"interior_row":self.interior.map(|i|i.row_id),
            "starts":self.starts,"failures":self.failures})
    }
}

impl ViewerAudio {
    /// Stream picks share the source kit pool and RNG without per-shot pitch/volume draws.
    fn source_pick_stream(&mut self, kit: u32) -> Option<(String, f32)> {
        let row = self.catalog.get(kit)?;
        if row.files.is_empty() {
            return None;
        }
        let weights: Vec<_> = row.files.iter().map(|(_, w)| *w).collect();
        let picked = menilla_world::sound::variation::choose_variation(
            self.remaining.entry(kit).or_default(),
            &weights,
            &mut self.rng,
        );
        Some((row.files[picked].0.clone(), row.volume))
    }

    pub(crate) fn start_cinematic_narration(&mut self, kit: u32) -> Result<Option<VoiceId>> {
        let Some((path, volume)) = self.source_pick_stream(kit) else { return Ok(None); };
        let bytes = self.stream_source.read(&self.chain, &path)?;
        let stream = PreparedStream::from_bytes(bytes.into())?;
        Ok(Some(self.engine.play_stream(stream, Playback {
            bus: Bus::Uncategorized,
            volume,
            ..Default::default()
        })?))
    }

    pub(crate) fn stop_cinematic_narration(&mut self, voice: VoiceId) {
        self.engine.stop_voice_fade(voice, Duration::ZERO);
    }
    pub(crate) fn source_zone_lua(&mut self, request: MusicRequest, now: f64) {
        if let Some(mut zone) = self.zone.take() {
            zone.lua_request(self, request, now);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_lua_tick(&mut self, now: f64) {
        if let Some(mut zone) = self.zone.take() {
            zone.lua_tick(self, now);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_server(&mut self, id: u32) {
        if let Some(mut zone) = self.zone.take() {
            zone.server_push(self, id);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_frame(&mut self, frame: ZoneFrame) {
        if let Some(mut zone) = self.zone.take() {
            zone.frame(self, frame);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_leave(&mut self) {
        if let Some(mut zone) = self.zone.take() {
            zone.leave(self);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_hold(&mut self) {
        if let Some(mut zone) = self.zone.take() {
            zone.stop_world(self);
            self.zone = Some(zone);
        }
    }
    pub(crate) fn source_zone_diagnostics(&self) -> Value {
        self.zone
            .as_ref()
            .map_or(Value::Null, |zone| zone.diagnostics(self))
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "zone/tests.rs"]
mod tests;
