//! Vocal UI error speech from pinned sound/vocal.rs (0x4580f0, 0x458250).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_channels::SourcePlay, Bus, ViewerAudio, VoiceId};
use benilla_formats::{SoundKitCatalog, VocalUiSoundCatalog, VOCAL_UI_LINES};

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

    fn speak(
        &mut self,
        sex: u8,
        line: u8,
        mut play: impl FnMut(u32, Option<usize>) -> Option<VoiceId>,
    ) -> Option<VoiceId> {
        let slot = *self.slots.get(usize::from(sex))?.get(usize::from(line))?;
        if self.last_line != Some(line) {
            self.armed = false;
            self.variation = 0;
        }
        self.last_line = Some(line);
        let mut voice = None;
        if self.armed {
            voice = slot
                .annoyed
                .filter(|&(_, count)| self.variation < count)
                .and_then(|(id, _)| play(id, Some(self.variation)));
            if voice.is_some() {
                self.variation += 1;
            } else {
                self.armed = false;
                self.variation = 0;
            }
        }
        // The source attempts the normal line even after an annoyed line
        // starts. The shared bus-1 cap refuses that second voice.
        if let Some(normal) = slot.normal.and_then(|id| play(id, None)) {
            self.variation += 1;
            self.armed = self.variation >= 4;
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
        let voice = speech.speak(sex, line, |kit, variant| {
            let result = self.source_play_kit(
                kit,
                None,
                Bus::Sfx,
                SourcePlay {
                    bus: 1,
                    variant,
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
