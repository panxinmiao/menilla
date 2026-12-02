//! Benilla sound/liquid_loop.rs: positional shore, lava and slime ambience.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_channels::SourcePlay, zone::ZoneFrame, ViewerAudio};
use benilla_formats::{Chain, WaterSoundCatalog};
use menilla_assets::wow_to_myth;
use menilla_audio::{Bus, VoiceId};
use menilla_world::WorldView;
use myth::math::Vec3;
use std::time::Duration;

const NEAR_CLAMP: f32 = 5.892_557;
const SLEW_PER_TICK: f32 = 0.166_67;
const FADE_SECONDS: f32 = 5.;

struct ClassLoop {
    kit: u32,
    position: Vec3,
    gain: f32,
    voice: Option<VoiceId>,
    retiring: Option<(VoiceId, f32)>,
}

impl ClassLoop {
    fn stop(self, audio: &mut ViewerAudio) {
        for voice in self
            .voice
            .into_iter()
            .chain(self.retiring.map(|(id, _)| id))
        {
            audio.source_stop_voice(voice, Duration::ZERO);
        }
    }

    fn play(&mut self, audio: &mut ViewerAudio) {
        if self.voice.is_none_or(|v| !audio.engine.is_playing(v)) {
            self.voice = audio
                .source_play_kit(
                    self.kit,
                    Some(self.position.to_array()),
                    Bus::Ambience,
                    SourcePlay {
                        force_loop: true,
                        ..Default::default()
                    },
                )
                .unwrap_or_else(|e| {
                    log::warn!("liquid loop kit {}: {e:#}", self.kit);
                    None
                });
        }
        if let Some(voice) = self.voice {
            audio.source_set_position(voice, self.position.to_array());
            audio.source_set_gain(voice, self.gain);
        }
    }
}

pub(crate) struct LiquidLoops {
    catalog: Option<WaterSoundCatalog>,
    classes: [Option<ClassLoop>; 4],
    was_underwater: bool,
}

impl LiquidLoops {
    pub(crate) fn new(chain: &mut Chain) -> Self {
        let catalog = benilla_formats::load_water_sound_catalog(chain)
            .map_err(|e| log::warn!("liquid sound catalog unavailable: {e:#}"))
            .ok();
        Self {
            catalog,
            classes: Default::default(),
            was_underwater: false,
        }
    }

    pub(crate) fn clear(&mut self, audio: &mut ViewerAudio) {
        self.stop_all(audio);
        self.was_underwater = false;
    }

    fn stop_all(&mut self, audio: &mut ViewerAudio) {
        for class in self.classes.iter_mut().filter_map(Option::take) {
            class.stop(audio);
        }
    }

    pub(crate) fn frame(
        &mut self,
        audio: &mut ViewerAudio,
        world: &WorldView,
        frame: ZoneFrame,
        dt: f32,
    ) {
        if frame.world_hold || !frame.in_world {
            self.clear(audio);
            return;
        }
        if !audio.source_config.liquid_sounds {
            self.stop_all(audio);
            return;
        }
        if frame.submerged {
            self.stop_all(audio);
            self.was_underwater = true;
            return;
        }
        let Some(body) = frame.body_wow else { return };
        let Some(catalog) = &self.catalog else { return };
        let origin = wow_to_myth(world.origin_wow());
        let player = wow_to_myth(body) - origin;
        let wanted = world.client_nearby_liquid_sounds(body).map(|hit| {
            let (nibble, point) = hit?;
            Some((catalog.kit_for_nibble(nibble)?, wow_to_myth(point) - origin))
        });
        self.apply(audio, player, wanted, dt);
    }

    fn apply(
        &mut self,
        audio: &mut ViewerAudio,
        player: Vec3,
        wanted: [Option<(u32, Vec3)>; 4],
        dt: f32,
    ) {
        let resurfaced = std::mem::take(&mut self.was_underwater);
        let step = dt / FADE_SECONDS;
        // Array order is River, Ocean, Magma, Slime. Only the first two matches arm.
        let mut budget = 2;
        for (slot, desired) in self.classes.iter_mut().zip(wanted) {
            if let Some((kit, nearest)) = desired.filter(|_| budget > 0) {
                budget -= 1;
                let target = near_clamped(nearest, player);
                if let Some(class) = slot {
                    if class.kit != kit {
                        if let Some((old, _)) = class.retiring.take() {
                            audio.source_stop_voice(old, Duration::ZERO);
                        }
                        class.retiring = class.voice.take().map(|voice| (voice, class.gain));
                        class.kit = kit;
                        class.gain = 0.;
                    }
                    class.position += (target - class.position).clamp_length_max(SLEW_PER_TICK);
                    class.gain = if resurfaced {
                        1.
                    } else {
                        (class.gain + step).min(1.)
                    };
                    class.play(audio);
                } else {
                    let mut class = ClassLoop {
                        kit,
                        position: target,
                        gain: if resurfaced { 1. } else { 0. },
                        voice: None,
                        retiring: None,
                    };
                    class.play(audio);
                    *slot = Some(class);
                }
            } else if let Some(class) = slot {
                class.gain -= step;
                if class.gain <= 0. {
                    slot.take().unwrap().stop(audio);
                    continue;
                }
                if let Some(voice) = class.voice {
                    audio.source_set_gain(voice, class.gain);
                }
            }
            if let Some(class) = slot {
                if let Some((old, gain)) = &mut class.retiring {
                    *gain -= step;
                    if *gain <= 0. {
                        audio.source_stop_voice(*old, Duration::ZERO);
                        class.retiring = None;
                    } else {
                        audio.source_set_position(*old, class.position.to_array());
                        audio.source_set_gain(*old, *gain);
                    }
                }
            }
        }
    }
}

fn near_clamped(point: Vec3, player: Vec3) -> Vec3 {
    let delta = point - player;
    let distance = delta.length();
    if distance >= NEAR_CLAMP {
        point
    } else if distance > 1e-4 {
        player + delta * (NEAR_CLAMP / distance)
    } else {
        player + Vec3::X * NEAR_CLAMP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires installed original MPQs and WOW_NOSOUND=1 for decoded PCM"]
    fn installed_liquid_loop_fades_on_departure_and_crossfades_river_speeds() {
        assert_eq!(std::env::var("WOW_NOSOUND").as_deref(), Ok("1"));
        let data = benilla_formats::wow_data().unwrap();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let mut loops = LiquidLoops::new(&mut chain);
        let mut audio = ViewerAudio::open(&data).unwrap();
        let river = |kit| [Some((kit, Vec3::ZERO)), None, None, None];
        loops.apply(&mut audio, Vec3::ZERO, river(1111), 1.);
        let voice = loops.classes[0].as_ref().unwrap().voice.unwrap();
        assert_eq!(audio.source_channels.channels[&voice].gain, 0.);
        loops.apply(&mut audio, Vec3::ZERO, river(1111), 5.);
        audio.source_pump(&Default::default());
        let channel = &audio.source_channels.channels[&voice];
        assert!(channel.looping && channel.category == Bus::Ambience);
        assert_eq!(channel.gain, 1.);
        let pcm = audio.capture_model_pcm(44100).unwrap();
        assert!(pcm.iter().flatten().any(|s| s.abs() > 0.0001));
        let all = [1113, 1114, 3072, 3880].map(|kit| Some((kit, Vec3::ZERO)));
        loops.apply(&mut audio, Vec3::ZERO, all, 1.);
        let fast = loops.classes[0].as_ref().unwrap().voice.unwrap();
        assert_eq!(audio.source_channels.channels[&fast].gain, 0.2);
        assert_eq!(audio.source_channels.channels[&voice].gain, 0.8);
        assert_eq!(audio.source_channels.channels.len(), 3); // fading river + fast river + ocean
        assert!(loops.classes[2..].iter().all(Option::is_none));
        loops.apply(&mut audio, Vec3::ZERO, river(1113), 4.);
        assert!(!audio.engine.is_playing(voice));
        loops.apply(&mut audio, Vec3::ZERO, [None; 4], 2.5);
        assert_eq!(audio.source_channels.channels[&fast].gain, 0.5);
        loops.apply(&mut audio, Vec3::ZERO, [None; 4], 2.5);
        assert!(audio.source_channels.channels.is_empty());
    }
}
