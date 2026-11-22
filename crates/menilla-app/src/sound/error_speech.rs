//! Vocal UI error speech from pinned sound/vocal.rs (0x4580f0, 0x458250).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_channels::SourcePlay, Bus, ViewerAudio, VoiceId};
use benilla_formats::{Chain, SoundKitCatalog, VocalUiSoundCatalog, VOCAL_UI_LINES};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
struct Slot {
    normal: Option<u32>,
    annoyed: Option<(u32, usize)>,
}

pub(super) struct ErrorSpeech {
    catalog: VocalUiSoundCatalog,
    owner: Option<(u64, u64, u8)>,
    slots: [[Slot; VOCAL_UI_LINES]; 2],
    last_line: Option<u8>,
    armed: bool,
    variation: usize,
    #[cfg(not(target_arch = "wasm32"))]
    eligible: HashMap<u32, Option<Vec<usize>>>,
}

impl ErrorSpeech {
    pub(super) fn new(catalog: VocalUiSoundCatalog) -> Self {
        Self {
            catalog,
            owner: None,
            slots: [[Slot::default(); VOCAL_UI_LINES]; 2],
            last_line: None,
            armed: false,
            variation: 0,
            #[cfg(not(target_arch = "wasm32"))]
            eligible: HashMap::new(),
        }
    }

    fn seat(&mut self, owner: (u64, u64, u8), kits: &SoundKitCatalog) {
        if self.owner == Some(owner) {
            return;
        }
        self.owner = Some(owner);
        self.slots = [[Slot::default(); VOCAL_UI_LINES]; 2];
        self.last_line = None;
        self.armed = false;
        self.variation = 0;
        for row in self
            .catalog
            .rows()
            .iter()
            .rev()
            .filter(|row| row.race == u32::from(owner.2))
        {
            for sex in 0..2 {
                self.slots[sex as usize][row.line as usize] = Slot {
                    normal: row.normal_kit(sex).filter(|&id| kits.get(id).is_some()),
                    annoyed: row
                        .pissed_kit(sex)
                        .and_then(|id| Some((id, kits.get(id)?.files.len()))),
                };
            }
        }
    }

    fn eligible_variations(
        &mut self,
        chain: &Chain,
        kits: &SoundKitCatalog,
        kit_id: u32,
    ) -> Option<&[usize]> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.eligible
                .entry(kit_id)
                .or_insert_with(|| {
                    let base = chain.foreign_base_speech()?;
                    let files = &kits.get(kit_id)?.files;
                    let eligible: Vec<_> = files
                        .iter()
                        .enumerate()
                        .filter_map(|(index, (path, _))| {
                            let untranslated = chain
                                .read(path)
                                .ok()
                                .zip(base.read_file(path).ok())
                                .is_some_and(|(actual, original)| {
                                    menilla_audio::same_pcm_recording(&actual, &original)
                                });
                            (!untranslated).then_some(index)
                        })
                        .collect();
                    (eligible.len() != files.len()).then_some(eligible)
                })
                .as_deref()
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (chain, kits, kit_id);
            None
        }
    }

    fn speak(
        &mut self,
        sex: u8,
        line: u8,
        mut play: impl FnMut(&mut Self, u32, Option<usize>) -> Option<VoiceId>,
    ) -> Option<VoiceId> {
        let slot = *self.slots.get(usize::from(sex))?.get(usize::from(line))?;
        if self.last_line != Some(line) {
            self.armed = false;
            self.variation = 0;
        }
        self.last_line = Some(line);
        let mut voice = None;
        if self.armed {
            let next = self.variation;
            voice = slot
                .annoyed
                .filter(|&(_, count)| next < count)
                .and_then(|(id, _)| play(self, id, Some(next)));
            if voice.is_some() {
                self.variation += 1;
            } else {
                self.armed = false;
                self.variation = 0;
            }
        }
        // The source attempts the normal line even after an annoyed line
        // starts. The shared bus-1 cap refuses that second voice.
        if let Some(normal) = slot.normal.and_then(|id| play(self, id, None)) {
            self.variation += 1;
            if self.variation >= 4 {
                self.armed = true;
                self.variation = 0;
            }
            voice = Some(normal);
        }
        voice
    }
}

impl ViewerAudio {
    pub(crate) fn source_error_speech(
        &mut self,
        owner: (u64, u64, u8),
        sex: u8,
        line: u8,
        enabled: bool,
    ) -> Option<VoiceId> {
        if !enabled || !self.source_config.enabled {
            return None;
        }
        let mut speech = self.error_speech.take()?;
        speech.seat(owner, &self.catalog);
        let voice = speech.speak(sex, line, |speech, kit, variant| {
            if self.source_channels.world_hold {
                return None;
            }
            let eligible = speech.eligible_variations(&self.chain, &self.catalog, kit);
            let result = self.source_play_kit(
                kit,
                None,
                Bus::Sfx,
                SourcePlay {
                    bus: 1,
                    variant,
                    eligible,
                    ..Default::default()
                },
            );
            if let Err(error) = &result {
                log::warn!("vocal UI kit {kit}: {error:#}");
            }
            result.ok().flatten()
        });
        self.error_speech = Some(speech);
        voice
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires installed read-only MPQs; silent mixer's actual kit handles"]
fn installed_taxi_refusal_speaks_the_player_line_on_the_source_voice_bus() {
    std::env::set_var("WOW_NOSOUND", "1");
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut audio = ViewerAudio::open(&data).unwrap();
    let row = benilla_ui::messages::by_key("ERR_TAXINOTENOUGHMONEY").unwrap();
    assert_eq!(row.type_tag, 0x36);
    let owner = (0x42, 1, 1); // Human male with his actual DBC kits.
    assert!(audio
        .source_error_speech(owner, 0, row.type_tag, false)
        .is_none());
    let voice = audio
        .source_error_speech(owner, 0, row.type_tag, true)
        .unwrap();
    assert_eq!(audio.source_lanes[&voice], 1);
    assert!(audio
        .source_error_speech(owner, 0, row.type_tag, true)
        .is_none());
    assert_eq!(audio.source_channels.channels.len(), 1);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires installed MPQs and WOW_NOSOUND=1; adds an authored annoyed kit fixture"]
fn installed_error_speech_escalation_restarts_at_authored_first_variant() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut audio = ViewerAudio::open(&data).unwrap();
    let clip = audio.engine.load_pcm(&[[0.5; 2]; 32], 22050).unwrap();
    let voice = audio.engine.play(clip, Default::default()).unwrap();
    let mut speech = audio.error_speech.take().unwrap();
    speech.slots[0][0] = Slot {
        normal: Some(10),
        annoyed: Some((20, 2)),
    };

    let attempt = |speech: &mut ErrorSpeech| {
        let mut calls = Vec::new();
        assert_eq!(
            speech.speak(0, 0, |_, kit, variant| {
                calls.push((kit, variant));
                (calls.len() == 1).then_some(voice)
            }),
            Some(voice)
        );
        calls
    };
    for _ in 0..4 {
        assert_eq!(attempt(&mut speech), [(10, None)]);
    }
    assert_eq!(attempt(&mut speech), [(20, Some(0)), (10, None)]);
    assert_eq!(attempt(&mut speech), [(20, Some(1)), (10, None)]);
    assert_eq!(attempt(&mut speech), [(10, None)]);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires the mixed English-base/zhCN-overlay test install and WOW_NOSOUND=1"]
fn installed_zhcn_error_voices_skip_recordings_reused_from_the_english_base() {
    assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
    let data = benilla_formats::wow_data().expect("installed WoW Data");
    let mut audio = ViewerAudio::open(&data).unwrap();
    assert_eq!(audio.chain.locale().name(), "zhCN");
    assert!(audio.chain.foreign_base_speech().is_some());
    let frames = 3 * audio.status().sample_rate as usize;

    let mut verify = |race, key: &str, expected: &[&str]| {
        let owner = (0x42, 1, race);
        let line = benilla_ui::messages::by_key(key).unwrap().type_tag;
        let mut heard = std::collections::BTreeSet::new();
        for _ in 0..6 {
            let voice = audio.source_error_speech(owner, 0, line, true);
            if expected.is_empty() {
                assert!(voice.is_none(), "{key} has only an English fallback");
                continue;
            }
            let voice = voice.expect("a localized variation");
            let path = &audio
                .active
                .iter()
                .find(|(id, _, _)| *id == voice)
                .unwrap()
                .1;
            heard.insert(path.rsplit('\\').next().unwrap().to_ascii_lowercase());
            let pcm = audio.engine.render_offline_frames(frames).unwrap();
            assert!(pcm.iter().flatten().any(|p| p.abs() > 0.001));
            audio.reap();
        }
        assert_eq!(
            heard.iter().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
    };
    verify(
        1,
        "ERR_SPELL_COOLDOWN",
        &[
            "humanmale_err_spellcooldown01.wav",
            "humanmale_err_spellcooldown03.wav",
        ],
    );
    verify(
        3,
        "ERR_SPELL_OUT_OF_RANGE",
        &[
            "dwarfmale_err_outofrange02.wav",
            "dwarfmale_err_outofrange04.wav",
        ],
    );
    verify(2, "ERR_ABILITY_COOLDOWN", &[]);
}
