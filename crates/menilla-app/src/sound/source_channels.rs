//! Pinned631 kit admission, actual channel ownership and source gain pump.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use myth::{assets::SceneHandle, prelude::NodeHandle};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct SourceSoundOwner {
    pub scene: SceneHandle,
    pub entity: NodeHandle,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SourceLatch {
    #[default]
    None,
    Greeting,
    Voice(u8),
    ObjectSound,
    EmoteVoice,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct SourcePlay<'a> {
    pub source: Option<SourceSoundOwner>,
    /// Some source call sites open against the world camera; the channel pump uses the audio listener.
    pub opening_listener: Option<[f32; 3]>,
    pub latch: SourceLatch,
    pub bus: u8,
    pub force_loop: bool,
    pub dedupe_exempt: bool,
    pub volume_mult: f32,
    pub variant: Option<usize>,
    pub eligible: Option<&'a [usize]>,
}
impl Default for SourcePlay<'_> {
    fn default() -> Self {
        Self {
            source: None,
            opening_listener: None,
            latch: SourceLatch::None,
            bus: 0,
            force_loop: false,
            dedupe_exempt: false,
            volume_mult: 1.,
            variant: None,
            eligible: None,
        }
    }
}
pub(super) struct Channel {
    pub source: Option<SourceSoundOwner>,
    pub latch: SourceLatch,
    pub bus: u8,
    pub category: Bus,
    pub position: Option<[f32; 3]>,
    pub min_distance: f32,
    pub cutoff: f32,
    pub volume: f32,
    pub gain: f32,
    pub amp: f32,
    pub looping: bool,
    pub kit: u32,
}
#[derive(Default)]
pub(super) struct SourceChannels {
    pub channels: BTreeMap<VoiceId, Channel>,
    pub world_hold: bool,
    pub stolen: u64,
    pub denied: u64,
    pub copies_dropped: u64,
}
const CAPS: [usize; 13] = [usize::MAX, 1, 2, 2, 1, 1, 2, 2, 1, 6, 4, 1, 2];
const SOFTWARE_CHANNELS: usize = 12;
#[cfg(test)]
mod tests;

fn atten(listener: [f32; 3], position: Option<[f32; 3]>, min: f32, cutoff: f32) -> f32 {
    let Some(position) = position else { return 1. };
    let d = position
        .into_iter()
        .zip(listener)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f32>()
        .sqrt();
    let rolloff = if min <= 0. || d <= min {
        1.
    } else {
        min / (min + 4. * (d - min))
    };
    let near = if cutoff > 0. {
        1. - ((d - cutoff * 0.9).clamp(0., cutoff * 0.1) / (cutoff * 0.1))
    } else {
        1.
    };
    rolloff * near
}
impl ViewerAudio {
    fn source_stream_count(&self) -> usize {
        // Source zone drops its fading handles; Glue retains its current theme
        // through the fade and still reports that slot until backend Stopped.
        self.engine.allocated_streams() + self.glue.retained_fading_streams(&self.engine)
    }
    pub(crate) fn source_roll(&mut self) -> u32 {
        menilla_world::sound::variation::random_word(&mut self.rng)
    }
    pub(crate) fn source_dismount_kit(&self) -> Option<u32> {
        self.catalog.dismount_kit()
    }
    pub(crate) fn source_world_hold(&mut self, held: bool) {
        self.source_channels.world_hold = held;
    }
    pub(crate) fn source_listener(
        &mut self,
        character: Option<menilla_world::sound::host::CharacterListener>,
        camera: menilla_world::sound::host::ListenerPose,
        cinematic: bool,
    ) {
        let pose = self.source_config.listener(character, camera, cinematic);
        self.set_listener(pose.position.to_array(), pose.rotation.to_array());
    }
    fn source_category(&self, bus: Bus) -> f32 {
        if !self.source_config.enabled {
            return 0.;
        }
        match bus {
            Bus::Sfx | Bus::Ui => self.source_config.sfx,
            Bus::Music if self.source_config.music_enabled => self.source_config.music,
            Bus::Ambience if self.source_config.ambience_enabled => self.source_config.ambience,
            _ => 0.,
        }
    }
    /// Every native/world kit shares the original 13 bus budgets and one RNG.
    pub(crate) fn source_play_kit(
        &mut self,
        id: u32,
        position: Option<[f32; 3]>,
        category: Bus,
        extras: SourcePlay<'_>,
    ) -> Result<Option<VoiceId>> {
        if self.source_channels.world_hold {
            return Ok(None);
        }
        let Some(kit) = self.catalog.get(id) else {
            return Ok(None);
        };
        let (min_distance, cutoff) = (kit.min_distance, kit.distance_cutoff);
        let listener = extras.opening_listener.unwrap_or(self.listener.to_array());
        let Some(selected) = menilla_world::sound::kit::select_file_variation(
            kit,
            self.remaining.entry(id).or_default(),
            &mut self.rng,
            menilla_world::sound::kit::PlayRequest {
                position,
                listener,
                force_loop: extras.force_loop,
                dedupe_exempt: extras.dedupe_exempt,
                volume_mult: extras.volume_mult,
            },
            extras.variant,
            extras.eligible,
        ) else {
            return Ok(None);
        };
        let Some(&cap) = CAPS.get(usize::from(extras.bus)) else {
            return Ok(None);
        };
        if cap != usize::MAX
            && self
                .source_channels
                .channels
                .values()
                .filter(|c| c.bus == extras.bus)
                .count()
                >= cap
        {
            return Ok(None);
        }
        if selected.duplicate_blocked(self.active.iter().map(|(_, file, _)| file.as_str())) {
            return Ok(None);
        }
        if !extras.dedupe_exempt && self.active.iter().filter(|(_, _, kit)| *kit == id).count() >= 2
        {
            self.source_channels.copies_dropped += 1;
            return Ok(None);
        }
        let clip = self.clip(&selected.path)?;
        let parameters = selected.playback(
            self.engine
                .clip_info(clip)
                .context("decoded kit sample rate")?
                .sample_rate,
            &mut self.rng,
        );
        let attenuation = atten(listener, position, min_distance, cutoff);
        let amp = self.source_category(category) * parameters.volume * attenuation;
        if !self.source_claim_voice(amp) {
            return Ok(None);
        }
        let voice = self.engine.play(
            clip,
            Playback {
                bus: category,
                volume: parameters.volume * attenuation,
                position,
                min_distance: parameters.min_distance,
                max_distance: parameters.max_distance,
                playback_rate: parameters.playback_rate,
                looped: parameters.looped,
                spatial_attenuation: false,
                ..Default::default()
            },
        )?;
        self.volumes.insert(voice, parameters.volume);
        self.active.push((voice, selected.path, id));
        self.source_lanes.insert(voice, extras.bus);
        self.source_channels.channels.insert(
            voice,
            Channel {
                source: extras.source,
                latch: extras.latch,
                bus: extras.bus,
                category,
                position,
                min_distance,
                cutoff,
                volume: parameters.volume,
                gain: 1.,
                amp,
                looping: parameters.looped,
                kit: id,
            },
        );
        // The source opens the new emote voice before replacing the old one.
        if extras.latch == SourceLatch::EmoteVoice {
            if let Some(source) = extras.source {
                let old: Vec<_> = self
                    .source_channels
                    .channels
                    .iter()
                    .filter_map(|(&id, c)| {
                        (id != voice
                            && c.source == Some(source)
                            && c.latch == SourceLatch::EmoteVoice)
                            .then_some(id)
                    })
                    .collect();
                for id in old {
                    self.source_stop_channel(id, Duration::from_millis(15));
                }
            }
        }
        Ok(Some(voice))
    }
    fn source_claim_voice(&mut self, amp: f32) -> bool {
        if self.source_channels.channels.len() + self.source_stream_count() >= SOFTWARE_CHANNELS {
            self.reap();
        }
        let live = self.source_channels.channels.len() + self.source_stream_count();
        if live < SOFTWARE_CHANNELS {
            return true;
        }
        let candidate = self
            .active
            .iter()
            .enumerate()
            .filter_map(|(index, (id, _, _))| {
                let c = self.source_channels.channels.get(id)?;
                (!c.looping && matches!(c.latch, SourceLatch::None | SourceLatch::EmoteVoice))
                    .then_some((index, *id, c.amp))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2));
        if let Some((index, id, _)) = candidate.filter(|(_, _, old)| *old < amp) {
            self.active.swap_remove(index);
            self.source_stop_channel(id, Duration::from_millis(15));
            self.source_channels.stolen += 1;
            true
        } else {
            self.source_channels.denied += 1;
            false
        }
    }
    fn source_stop_channel(&mut self, voice: VoiceId, fade: Duration) {
        self.engine.stop_voice_fade(voice, fade);
        self.source_channels.channels.remove(&voice);
        self.active.retain(|(v, _, _)| *v != voice);
        self.source_lanes.remove(&voice);
        self.volumes.remove(&voice);
    }
    fn source_stop_where(&mut self, mut predicate: impl FnMut(&Channel) -> bool) {
        let ids: Vec<_> = self
            .source_channels
            .channels
            .iter()
            .filter_map(|(&id, c)| predicate(c).then_some(id))
            .collect();
        for id in ids {
            self.source_stop_channel(id, Duration::from_millis(15));
        }
    }
    pub(crate) fn source_unit_voice_state(&self, unit: SourceSoundOwner) -> Option<u8> {
        self.source_channels
            .channels
            .values()
            .find_map(|c| match c.latch {
                SourceLatch::Voice(v) if c.source == Some(unit) => Some(v),
                _ => None,
            })
    }
    pub(crate) fn source_object_sound_playing(&self, unit: SourceSoundOwner) -> bool {
        self.source_channels
            .channels
            .values()
            .any(|c| c.source == Some(unit) && c.latch == SourceLatch::ObjectSound)
    }
    pub(crate) fn source_greeting_playing(&self, unit: SourceSoundOwner) -> bool {
        self.source_channels
            .channels
            .values()
            .any(|c| c.source == Some(unit) && c.latch == SourceLatch::Greeting)
    }
    pub(crate) fn kit_variations(&self, kit: u32) -> usize {
        self.catalog.get(kit).map_or(0, |row| row.files.len())
    }
    pub(crate) fn source_kit_playing(&self, unit: SourceSoundOwner, kit: u32) -> bool {
        self.source_channels
            .channels
            .values()
            .any(|c| c.source == Some(unit) && c.kit == kit)
    }
    pub(crate) fn source_stop_kit(&mut self, unit: SourceSoundOwner, kit: u32) {
        self.source_stop_where(|c| c.source == Some(unit) && c.kit == kit);
    }
    pub(crate) fn source_stop_bark(&mut self, unit: SourceSoundOwner) {
        self.source_stop_where(|c| {
            c.source == Some(unit) && matches!(c.latch, SourceLatch::Voice(_))
        });
    }
    #[cfg(test)]
    fn source_stop_emote(&mut self, unit: SourceSoundOwner) {
        self.source_stop_where(|c| c.source == Some(unit) && c.latch == SourceLatch::EmoteVoice);
    }
    #[cfg(test)]
    fn source_stop_unit(&mut self, unit: SourceSoundOwner) {
        self.source_stop_where(|c| c.source == Some(unit));
    }
    pub(crate) fn source_clear_units(&mut self) {
        self.source_stop_where(|c| c.source.is_some());
    }
    pub(crate) fn source_set_position(&mut self, voice: VoiceId, position: [f32; 3]) {
        if let Some(c) = self.source_channels.channels.get_mut(&voice) {
            c.position = Some(position);
        }
        self.engine.set_position_immediate(voice, position);
    }
    pub(crate) fn source_set_gain(&mut self, voice: VoiceId, gain: f32) {
        if let Some(c) = self.source_channels.channels.get_mut(&voice) {
            c.gain = gain.clamp(0., 1.);
        }
    }
    pub(crate) fn source_stop_voice(&mut self, voice: VoiceId, fade: Duration) {
        self.source_stop_channel(voice, fade);
    }
    pub(crate) fn source_pump(
        &mut self,
        position_for: impl Fn(SourceSoundOwner) -> Option<[f32; 3]>,
    ) {
        self.reap();
        let mut gone = Vec::new();
        let mut changes = Vec::new();
        for (&id, c) in &mut self.source_channels.channels {
            if let Some(source) = c.source {
                let Some(position) = position_for(source) else {
                    gone.push(id);
                    continue;
                };
                if c.looping && c.position != Some(position) {
                    c.position = Some(position);
                    self.engine.set_position_immediate(id, position);
                }
            }
            if c.position.is_some_and(|p| {
                c.cutoff > 0.
                    && p.into_iter()
                        .zip(self.listener.to_array())
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f32>()
                        >= c.cutoff * c.cutoff
            }) {
                gone.push(id);
                continue;
            }
            let gain = atten(
                self.listener.to_array(),
                c.position,
                c.min_distance,
                c.cutoff,
            ) * c.volume
                * c.gain;
            changes.push((id, gain));
        }
        for id in gone {
            self.source_stop_channel(id, Duration::from_millis(15));
        }
        for (id, gain) in changes {
            let category = self
                .source_channels
                .channels
                .get(&id)
                .map(|c| self.source_category(c.category))
                .unwrap_or(0.);
            if let Some(c) = self.source_channels.channels.get_mut(&id) {
                let amp = category * gain;
                if c.amp != amp {
                    c.amp = amp;
                    self.engine
                        .set_voice_volume(id, gain, Duration::from_millis(15));
                }
            }
        }
    }
    pub(crate) fn source_channels_diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"channels":self.source_channels.channels.len(),"stolen":self.source_channels.stolen,
            "denied":self.source_channels.denied,"copies_dropped":self.source_channels.copies_dropped,"world_hold":self.source_channels.world_hold})
    }
    #[cfg(test)]
    pub(crate) fn source_observed_channels(
        &self,
    ) -> Vec<(
        u32,
        u8,
        Option<[f32; 3]>,
        SourceLatch,
        Option<SourceSoundOwner>,
    )> {
        self.source_channels
            .channels
            .values()
            .map(|c| (c.kit, c.bus, c.position, c.latch, c.source))
            .collect()
    }
    pub(super) fn source_play_file(&mut self, path: &str) -> Result<Option<VoiceId>> {
        if self.source_channels.world_hold
            || self
                .source_channels
                .channels
                .values()
                .filter(|c| c.bus == 3)
                .count()
                >= CAPS[3]
        {
            return Ok(None);
        }
        let clip = self.clip(path)?;
        let amp = self.source_category(Bus::Ui);
        if !self.source_claim_voice(amp) {
            return Ok(None);
        }
        let voice = self.engine.play(
            clip,
            Playback {
                bus: Bus::Ui,
                ..Default::default()
            },
        )?;
        self.active.push((voice, path.into(), 0));
        self.source_lanes.insert(voice, 3);
        self.source_channels.channels.insert(
            voice,
            Channel {
                source: None,
                latch: SourceLatch::None,
                bus: 3,
                category: Bus::Ui,
                position: None,
                min_distance: 0.,
                cutoff: 0.,
                volume: 1.,
                gain: 1.,
                amp,
                looping: false,
                kit: 0,
            },
        );
        Ok(Some(voice))
    }
}
