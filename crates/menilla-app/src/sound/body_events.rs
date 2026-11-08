//! Actual model cues use the original SFX category and source bus admission.
use super::*;
use menilla_world::sound::body_events::BodyCue;
impl ViewerAudio {
    pub(crate) fn body_cue(&mut self, cue: BodyCue) -> Result<Option<VoiceId>> {
        self.play_kit_source_lane(
            cue.kit,
            Bus::Sfx,
            Some(cue.position),
            false,
            false,
            Some(if cue.footstep_lane { 9 } else { 0 }),
        )
    }
    #[cfg(test)]
    pub(crate) fn capture_model_pcm(&mut self, frames: usize) -> Result<Vec<[f32; 2]>> {
        Ok(self.engine.render_offline_frames(frames)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires installed MPQs and WOW_NOSOUND=1; original PCM in offline mixer, no speakers"]
    fn installed_original_death_thud_reaches_pcm_and_source_same_kit_gate_releases_at_real_end() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let data = benilla_formats::wow_data().expect("installed data");
        let mut audio = ViewerAudio::open(&data).unwrap();
        let cue = BodyCue {
            kit: 928,
            position: [0.; 3],
            footstep_lane: false,
        };
        let first = audio.body_cue(cue).unwrap().expect("real thud kit");
        let before = audio.engine.stats().played;
        for _ in 0..8 {
            let _ = audio.body_cue(cue).unwrap();
        }
        assert!(
            audio.engine.stats().played <= before + 1,
            "source SAME_KIT_MAX=2 / NO_DUPLICATES gate"
        );
        let pcm = audio.capture_model_pcm(48000).unwrap();
        let energy: f64 = pcm
            .iter()
            .map(|p| f64::from(p[0] * p[0] + p[1] * p[1]))
            .sum();
        assert!(
            energy > 0.001,
            "original decoded death thud contributes actual PCM"
        );
        for _ in 0..5 {
            let _ = audio.capture_model_pcm(48000).unwrap();
        }
        audio.update(0.);
        assert!(!audio.engine.voice_active(first));
        assert!(
            audio.body_cue(cue).unwrap().is_some(),
            "completed real channel frees source kit admission"
        );
        assert!(!audio.status().device_active);
    }
    #[test]
    #[ignore = "requires installed MPQs and WOW_NOSOUND=1; actual source footstep bus ownership, no speakers"]
    fn installed_six_actual_footstep_channels_cap_only_source_bus_nine() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let data = benilla_formats::wow_data().expect("installed data");
        let mut chain = Chain::open(&data).unwrap();
        let steps = benilla_formats::load_footstep_catalog(&mut chain).unwrap();
        let ids: std::collections::BTreeSet<_> = (1..32)
            .flat_map(|class| steps.kits_for_class(class))
            .flat_map(|(a, b)| [a, b])
            .filter(|&id| id != 0)
            .collect();
        let mut audio = ViewerAudio::open(&data).unwrap();
        let mut accepted = 0;
        for id in ids {
            if audio
                .body_cue(BodyCue {
                    kit: id,
                    position: [0.; 3],
                    footstep_lane: true,
                })
                .unwrap()
                .is_some()
            {
                accepted += 1;
            }
            assert!(accepted <= 6, "source bus9 never allocates channel seven");
        }
        assert_eq!(
            accepted, 6,
            "real original kits occupy all six source footstep slots"
        );
        assert!(
            audio
                .body_cue(BodyCue {
                    kit: 928,
                    position: [0.; 3],
                    footstep_lane: false
                })
                .unwrap()
                .is_some(),
            "uncapped death/foley bus0 remains independent"
        );
        assert_eq!(
            audio
                .source_lanes
                .values()
                .filter(|&&lane| lane == 9)
                .count(),
            6
        );
        assert!(!audio.status().device_active);
    }
}
