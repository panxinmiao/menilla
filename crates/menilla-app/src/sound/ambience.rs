//! Pinned sound/zone.rs ambience bed lifetime and amplitude envelope.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Archive/decode work reuses the existing bounded Native/Web stream worker.
use super::music::{OpenRequest, OpenWorker};
use anyhow::Result;
use benilla_formats::{Chain, SoundKitCatalog};
use menilla_audio::{AudioEngine, Bus, Playback, PreparedStream, VoiceId};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};

const FADE_MS: u64 = 5000;
#[derive(Clone, Copy)]
struct FadeIn {
    start: f64,
    dur: f64,
}
impl FadeIn {
    fn new(start: f64, dur_ms: u64) -> Self {
        Self {
            start,
            dur: dur_ms as f64 / 1000.0,
        }
    }
    fn gain(self, now: f64) -> f32 {
        if self.dur <= 0.0 {
            return 1.0;
        }
        (((now - self.start) / self.dur) as f32).clamp(0.0, 1.0)
    }
}
struct Opening {
    serial: u64,
    path: String,
    volume: f32,
    fade_ms: u64,
    queued: bool,
}
struct Bed {
    voice: VoiceId,
    volume: f32,
    fade: Option<FadeIn>,
}
#[derive(Default)]
struct State {
    desired: u32,
    serial: u64,
    opening: Option<Opening>,
    bed: Option<Bed>,
    stale: u64,
    landed: u64,
    failures: BTreeMap<String, String>,
}
impl State {
    fn fade_out(&mut self, engine: &mut AudioEngine, millis: u64) {
        if let Some(bed) = self.bed.take() {
            engine.stop_voice_fade(bed.voice, Duration::from_millis(millis));
        }
    }
    fn begin(
        &mut self,
        engine: &mut AudioEngine,
        kit: u32,
        pick: Option<(String, f32)>,
        fade_ms: u64,
    ) {
        self.desired = kit;
        self.serial = self.serial.wrapping_add(1);
        self.opening = pick.map(|(path, volume)| Opening {
            serial: self.serial,
            path,
            volume,
            fade_ms,
            queued: false,
        });
        if self.opening.is_none() {
            self.fade_out(engine, fade_ms);
        }
    }
    fn land(
        &mut self,
        engine: &mut AudioEngine,
        serial: u64,
        stream: std::result::Result<PreparedStream, String>,
        now: f64,
    ) {
        if !self.opening.as_ref().is_some_and(|o| o.serial == serial) {
            self.stale += 1;
            return;
        }
        let opened = self.opening.take().unwrap();
        // Both legs start on this actual completion frame, including open failure.
        self.fade_out(engine, opened.fade_ms);
        let played = stream.and_then(|stream| {
            engine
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
        match played {
            Ok(voice) => {
                self.landed += 1;
                self.bed = Some(Bed {
                    voice,
                    volume: opened.volume,
                    fade: (opened.fade_ms > 0).then(|| FadeIn::new(now, opened.fade_ms)),
                });
            }
            Err(error) => {
                self.failures.insert(opened.path, error);
            }
        }
    }
    fn volume(&mut self, engine: &mut AudioEngine, now: f64) {
        if let Some(bed) = self.bed.as_mut() {
            let gain = bed.fade.map_or(1., |f| f.gain(now));
            if gain >= 1. {
                bed.fade = None;
            }
            engine.set_voice_volume(bed.voice, bed.volume * gain, Duration::from_millis(15));
        }
    }
    fn clear(&mut self, engine: &mut AudioEngine) {
        self.opening = None;
        self.desired = 0;
        self.serial = self.serial.wrapping_add(1);
        // Source stop_world_soundscape: world teardown uses 250 ms; the 15 ms
        // de-click belongs to the per-frame gain glide, not the bed lifetime.
        self.fade_out(engine, 250);
    }
}

pub struct Ambience {
    worker: OpenWorker,
    state: State,
    now: f64,
    pools: HashMap<u32, Vec<u32>>,
    rng: u32,
}
impl Ambience {
    pub fn new(
        chain: Arc<Chain>,
        supplemental: super::stream_source::SharedStreamSource,
    ) -> Result<Self> {
        Ok(Self {
            worker: OpenWorker::new(chain, supplemental)?,
            state: State::default(),
            now: 0.,
            pools: HashMap::new(),
            rng: 0x656e_6365,
        })
    }
    pub fn clear(&mut self, engine: &mut AudioEngine) {
        self.state.clear(engine);
    }
    pub fn update(
        &mut self,
        engine: &mut AudioEngine,
        kits: &SoundKitCatalog,
        desired: u32,
        in_world: bool,
        dt: f32,
    ) {
        if dt.is_finite() && dt > 0. {
            self.now += f64::from(dt);
        }
        if !in_world {
            self.state.clear(engine);
        } else {
            if self
                .state
                .bed
                .as_ref()
                .is_some_and(|b| !engine.is_playing(b.voice))
            {
                self.state.bed = None;
                if self.state.opening.is_none() {
                    self.state.desired = 0;
                }
            }
            if desired != self.state.desired {
                let pick = kits
                    .get(desired)
                    .filter(|kit| !kit.files.is_empty())
                    .map(|kit| {
                        let weights = kit.files.iter().map(|(_, w)| *w).collect::<Vec<_>>();
                        let index = menilla_world::sound::variation::choose_variation(
                            self.pools.entry(desired).or_default(),
                            &weights,
                            &mut self.rng,
                        );
                        (kit.files[index].0.clone(), kit.volume)
                    });
                self.state.begin(engine, desired, pick, FADE_MS);
            }
        }
        if let Some(open) = self.state.opening.as_mut().filter(|o| !o.queued) {
            open.queued = self
                .worker
                .try_send(OpenRequest {
                    serial: open.serial,
                    path: open.path.clone(),
                })
                .is_ok();
        }
        while let Ok(result) = self.worker.try_recv() {
            self.state
                .land(engine, result.serial, result.stream, self.now);
        }
        self.state.volume(engine, self.now);
    }
    pub fn evidence(&self) -> Value {
        json!({"source":"benilla sound/zone.rs swap_ambience/start_bed/FadeIn", "desired":self.state.desired,
            "active":self.state.bed.is_some(),"opening":self.state.opening.as_ref().map(|o|&o.path),
            "fade_in_gain":self.state.bed.as_ref().map(|b|b.fade.map_or(1.,|f|f.gain(self.now))),
            "transition_ms":FADE_MS,"landed":self.state.landed,"stale":self.state.stale,"failures":self.state.failures,
            "adapter":"source area/interior fixed-day beds; bounded asynchronous open; source linear amplitude and 15ms glide; Native stream/Web worker PCM"})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_pinned_amplitude_envelope_matches_every_bit() {
        let f: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/footstep_audio/source-selector.json"
        )))
        .unwrap();
        for c in f["gain"].as_array().unwrap() {
            let fade = FadeIn {
                start: 10.,
                dur: c[0].as_f64().unwrap(),
            };
            assert_eq!(
                fade.gain(c[1].as_f64().unwrap() + 10.).to_bits(),
                c[2].as_u64().unwrap() as u32,
                "{c}"
            );
        }
    }
    fn silent() -> AudioEngine {
        AudioEngine::silent(Default::default())
    }
    fn tone() -> PreparedStream {
        let frames = 4800u32;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + frames * 2).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&48000u32.to_le_bytes());
        wav.extend_from_slice(&96000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(frames * 2).to_le_bytes());
        for n in 0..frames {
            wav.extend_from_slice(
                &((n as f32 * 0.06).sin().mul_add(8000., 0.) as i16).to_le_bytes(),
            );
        }
        PreparedStream::from_bytes(Arc::from(wav)).unwrap()
    }
    #[test]
    fn delayed_open_latest_wins_failed_open_fades_old_and_menu_cannot_land() {
        let mut engine = silent();
        let mut state = State::default();
        state.begin(&mut engine, 1, Some(("a".into(), 0.5)), 5000);
        let a = state.serial;
        state.land(&mut engine, a, Ok(tone()), 0.);
        let old = state.bed.as_ref().unwrap().voice;
        state.begin(&mut engine, 2, Some(("b".into(), 1.)), 5000);
        let b = state.serial;
        assert!(engine.is_playing(old), "old bed remains during cold open");
        state.begin(&mut engine, 3, Some(("c".into(), 1.)), 5000);
        let c = state.serial;
        state.land(&mut engine, b, Ok(tone()), 1.);
        assert_eq!(state.stale, 1);
        assert_eq!(state.bed.as_ref().unwrap().voice, old);
        state.land(&mut engine, c, Err("corrupt source".into()), 2.);
        assert!(state.bed.is_none());
        assert!(!engine.is_playing(old));
        assert!(state.failures.contains_key("c"));
        state.begin(&mut engine, 4, Some(("d".into(), 1.)), 5000);
        let d = state.serial;
        state.clear(&mut engine);
        state.land(&mut engine, d, Ok(tone()), 3.);
        assert!(state.bed.is_none());
        assert_eq!(state.stale, 2);
    }
    #[test]
    fn incoming_gain_is_amplitude_linear_and_old_new_streams_overlap() {
        let mut engine = silent();
        let mut state = State::default();
        state.begin(&mut engine, 1, Some(("a".into(), 1.)), 5000);
        state.land(&mut engine, state.serial, Ok(tone()), 10.);
        let f = state.bed.as_ref().unwrap().fade.unwrap();
        assert_eq!(
            [
                f.gain(9.),
                f.gain(10.),
                f.gain(12.5),
                f.gain(15.),
                f.gain(20.)
            ],
            [0., 0., 0.5, 1., 1.]
        );
        state.begin(&mut engine, 2, Some(("b".into(), 1.)), 5000);
        state.land(&mut engine, state.serial, Ok(tone()), 12.5);
        assert_eq!(engine.stats().active_streams, 2);
        state.volume(&mut engine, 13.75);
        assert_eq!(state.bed.as_ref().unwrap().fade.unwrap().gain(13.75), 0.25);
        state.volume(&mut engine, 17.5);
        assert!(state.bed.as_ref().unwrap().fade.is_none());
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct BedAudit {
    pub voice: VoiceId,
    pub fade: Option<()>,
}
#[cfg(any(test, feature = "test-support"))]
pub struct AmbienceAudit<'a> {
    pub bed: Option<BedAudit>,
    pub opening: Option<()>,
    pub landed: u64,
    pub failures: &'a BTreeMap<String, String>,
}
#[cfg(any(test, feature = "test-support"))]
impl Ambience {
    pub fn audit(&self) -> AmbienceAudit<'_> {
        AmbienceAudit {
            bed: self.state.bed.as_ref().map(|b| BedAudit {
                voice: b.voice,
                fade: b.fade.map(|_| ()),
            }),
            opening: self.state.opening.as_ref().map(|_| ()),
            landed: self.state.landed,
            failures: &self.state.failures,
        }
    }
}
