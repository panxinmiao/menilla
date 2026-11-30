//! Pinned631 creature/anim-event voices on actual source Entities.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::model_events::ActorAudioFrame;
use crate::{
    client::{model_events::ModelEventFacts, NativeSession},
    sound::{
        source_channels::{SourceLatch, SourcePlay, SourceSoundOwner},
        ViewerAudio,
    },
};
use benilla_formats::{CreatureVoice, CreatureVoiceCatalog};
use benilla_protocol::EntityKind;
use menilla_assets::source_attachments::SourceEndpoints;
use menilla_audio::Bus;
use menilla_world::{
    effects::client::RenderOwner, presentation::actors::ActorModelFrame,
    runtime::actor_pose::CastAnimationEvent, sound::bark::BarkSounds, WorldView,
};
use myth::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

fn packet_owner(
    frames: &BTreeMap<NodeHandle, ActorAudioFrame>,
    owner: RenderOwner,
) -> Option<&ActorAudioFrame> {
    frames.get(&owner.entity?).filter(|sample| {
        sample.model.owner == Some(owner.logical()) && sample.body_alive.is_some()
    })
}

#[derive(Clone, Copy, Debug)]
pub(super) enum CreaturePacket {
    Bark {
        owner: RenderOwner,
        state: u8,
    },
    Alert {
        owner: RenderOwner,
    },
    Dismiss {
        model_id: u32,
        position: [f32; 3],
    },
    /// Missing Social owner is unknown, never an assumed not-ignored performer.
    TextEmote {
        owner: RenderOwner,
        text_id: u32,
        ignored: Option<bool>,
    },
    Dismount {
        owner: RenderOwner,
    },
}
#[derive(Default)]
pub(super) struct CreatureAudio {
    pending: Vec<CreaturePacket>,
    loops: BTreeMap<SourceSoundOwner, u32>,
    retained_holds: BTreeMap<RenderOwner, Option<u32>>,
    attachments: BTreeMap<String, SourceEndpoints>,
    stand_window: Option<f64>,
    markers: u64,
    played: u64,
    unbound_social: u64,
    failures: Vec<String>,
}
fn chance(threshold: u32, roll: u32) -> bool {
    ((101u64 * u64::from(roll)) >> 32) as u32 <= threshold
}
/// Class5 stamps an admitted attempt before a zero column or inaudible play.
fn stand_admitted(window: &mut Option<f64>, now: f64, is_self: bool, roll: u32) -> bool {
    if is_self || !chance(40, roll) || window.is_some_and(|last| now < last + 10.) {
        return false;
    }
    *window = Some(now);
    true
}
fn anim_kit(voice: &CreatureVoice, ident: [u8; 4]) -> u32 {
    match &ident {
        b"$FD1" => voice.fidget[0],
        b"$FD2" => voice.fidget[1],
        b"$FD3" => voice.fidget[2],
        b"$FD4" => voice.fidget[3],
        b"$FDX" => voice.stand,
        b"$WNG" => voice.wing_flap,
        b"$WGG" => voice.wing_glide,
        _ => 0,
    }
}
fn source(world: &WorldView, frame: &ActorModelFrame) -> SourceSoundOwner {
    SourceSoundOwner {
        scene: world.client_actor_scene_handle(),
        entity: frame.entity,
    }
}
impl CreatureAudio {
    pub fn retain_hold(&mut self, owner: RenderOwner, spell: Option<u32>) {
        self.retained_holds.insert(owner, spell);
    }
    pub fn retained_strike(&self, session: &NativeSession, owner: RenderOwner) -> Option<u32> {
        session.model_held_strike_sound(self.retained_holds.get(&owner).copied().flatten()?)
    }
    pub fn queue(&mut self, event: CreaturePacket) {
        self.pending.push(event);
    }
    fn played(&mut self, result: anyhow::Result<Option<menilla_audio::VoiceId>>) {
        match result {
            Ok(Some(_)) => self.played += 1,
            Ok(None) => {}
            Err(error) => {
                let failure = format!("creature audio: {error:#}");
                if !self.failures.contains(&failure) {
                    self.failures.push(failure);
                }
            }
        }
    }
    fn one_shot(&mut self, audio: &mut ViewerAudio, kit: u32, position: Vec3) {
        if kit != 0 {
            self.played(audio.source_play_kit(
                kit,
                Some(position.to_array()),
                Bus::Sfx,
                SourcePlay::default(),
            ));
        }
    }
    fn emote(
        &mut self,
        audio: &mut ViewerAudio,
        owner: SourceSoundOwner,
        kit: u32,
        position: Vec3,
    ) {
        if kit == 0 {
            return;
        }
        // 0x623c10: only a successful new channel stops the old emote slot.
        // The common player owns atomic replacement after a successful open.
        self.played(audio.source_play_kit(
            kit,
            Some(position.to_array()),
            Bus::Sfx,
            SourcePlay {
                source: Some(owner),
                latch: SourceLatch::EmoteVoice,
                ..Default::default()
            },
        ));
    }
    fn bark(
        &mut self,
        audio: &mut ViewerAudio,
        owner: SourceSoundOwner,
        voice: Option<&CreatureVoice>,
        state: u8,
        position: Vec3,
    ) {
        let Some(voice) = voice else {
            return;
        };
        if audio.source_object_sound_playing(owner)
            || audio
                .source_unit_voice_state(owner)
                .is_some_and(|held| state <= held)
        {
            return;
        }
        // 0x623a8d: stop before resolving a possibly zero replacement column.
        audio.source_stop_bark(owner);
        let kit = BarkSounds::from_voice(voice).kit(state);
        if kit != 0 {
            self.played(audio.source_play_kit(
                kit,
                Some(position.to_array()),
                Bus::Sfx,
                SourcePlay {
                    source: Some(owner),
                    latch: SourceLatch::Voice(state),
                    ..Default::default()
                },
            ));
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub fn model_events(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        frame: &ActorModelFrame,
        mount_rider: Option<NodeHandle>,
        facts: ModelEventFacts,
        voices: Option<&CreatureVoiceCatalog>,
        events: &[CastAnimationEvent],
        now: f64,
    ) {
        if !matches!(frame.kind, EntityKind::Unit | EntityKind::Player) {
            return;
        }
        for event in events {
            self.markers += 1;
            match &event.ident {
                b"$CSD" => {
                    let point = if let Some(rider) = mount_rider {
                        Ok(world.client_mount_source_attachment_point(
                            engine,
                            rider,
                            frame.entity,
                            17,
                        ))
                    } else {
                        world.client_actor_source_attachment_point(
                            engine,
                            frame.entity,
                            17,
                            &mut self.attachments,
                        )
                    };
                    match point {
                        Ok(Some(at)) => self.emote(audio, source(world, frame), event.data, at),
                        Ok(None) => self.emote(
                            audio,
                            source(world, frame),
                            event.data,
                            frame.origin + Vec3::Y * 2.,
                        ),
                        Err(e) => self.played(Err(e)),
                    }
                }
                b"$ESD" => {
                    let kit = session
                        .catalogs
                        .emote_sounds
                        .as_ref()
                        .filter(|c| {
                            facts.emote_state != 0 && c.spec_proc(facts.emote_state) == Some(2)
                        })
                        .and_then(|c| c.event_sound(facts.emote_state))
                        .unwrap_or(0);
                    let at = world
                        .client_actor_model_event_point(engine, frame.entity, event)
                        .unwrap_or(frame.origin);
                    self.one_shot(audio, kit, at);
                }
                b"$TRD" => self.one_shot(
                    audio,
                    facts.strike_sound.unwrap_or(0),
                    frame.origin + Vec3::Y,
                ),
                _ => {
                    let Some(voice) = frame.display.and_then(|id| voices?.for_display(id)) else {
                        continue;
                    };
                    if event.ident == *b"$FDX" {
                        // Local self is rejected before taking the shared RNG draw.
                        if facts.is_self {
                            continue;
                        }
                        if !stand_admitted(&mut self.stand_window, now, false, audio.source_roll())
                        {
                            continue;
                        }
                    }
                    // Pinned source's documented fidget/FDX deviation is origin.
                    self.one_shot(audio, anim_kit(voice, event.ident), frame.origin);
                }
            }
        }
    }
    pub fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        voices: Option<&CreatureVoiceCatalog>,
        frames: &BTreeMap<NodeHandle, ActorAudioFrame>,
    ) {
        for event in std::mem::take(&mut self.pending) {
            if let CreaturePacket::Dismiss { model_id, position } = event {
                let kit = voices
                    .and_then(|v| v.for_model(model_id))
                    .map_or(0, |v| v.pet_dismiss);
                self.one_shot(
                    audio,
                    kit,
                    menilla_assets::wow_to_myth(position)
                        - menilla_assets::wow_to_myth(world.origin_wow()),
                );
                continue;
            }
            let owner = match event {
                CreaturePacket::Bark { owner, .. }
                | CreaturePacket::Alert { owner }
                | CreaturePacket::TextEmote { owner, .. }
                | CreaturePacket::Dismount { owner } => owner,
                CreaturePacket::Dismiss { .. } => unreachable!(),
            };
            let Some(sample) = packet_owner(frames, owner) else {
                continue;
            };
            let frame = &sample.model;
            if !matches!(frame.kind, EntityKind::Unit | EntityKind::Player) {
                continue;
            }
            let voice = frame.display.and_then(|id| voices?.for_display(id));
            match event {
                CreaturePacket::Bark { state, .. } => {
                    self.bark(audio, source(world, frame), voice, state, frame.origin)
                }
                CreaturePacket::Alert { .. } => {
                    if frame.kind != EntityKind::Player
                        && audio.source_object_sound_playing(source(world, frame))
                    {
                        continue;
                    }
                    let alert = world
                        .client_actor_mount_display(frame.entity)
                        .or(frame.display)
                        .and_then(|id| voices?.for_display(id));
                    self.one_shot(audio, alert.map_or(0, |v| v.alert), frame.origin);
                }
                CreaturePacket::TextEmote {
                    text_id, ignored, ..
                } => {
                    if ignored.is_none() {
                        self.unbound_social += 1;
                    }
                    if ignored != Some(false) {
                        continue;
                    }
                    let kit = session
                        .model_text_emote_kit(world, sample.actor, text_id)
                        .unwrap_or(0);
                    match world.client_actor_source_attachment_point(
                        engine,
                        frame.entity,
                        17,
                        &mut self.attachments,
                    ) {
                        Ok(Some(at)) => self.emote(audio, source(world, frame), kit, at),
                        Ok(None) => self.emote(
                            audio,
                            source(world, frame),
                            kit,
                            frame.origin + Vec3::Y * 2.,
                        ),
                        Err(e) => self.played(Err(e)),
                    }
                }
                CreaturePacket::Dismount { .. } => {
                    let kit = audio.source_dismount_kit().unwrap_or(0);
                    self.one_shot(audio, kit, frame.origin);
                }
                CreaturePacket::Dismiss { .. } => unreachable!(),
            }
        }
        let mut live = BTreeSet::new();
        for sample in frames.values() {
            let Some(alive) = sample.body_alive else {
                continue;
            };
            let frame = &sample.model;
            if !matches!(frame.kind, EntityKind::Unit | EntityKind::Player) {
                continue;
            }
            let owner = source(world, frame);
            live.insert(owner);
            // 0x623800: missing raw health is zero. Retained living Entities keep
            // their real loop until actual deletion, not GUID unindexing.
            let desired = if alive {
                world
                    .client_actor_mount_display(frame.entity)
                    .or(frame.display)
                    .and_then(|id| voices?.for_display(id))
                    .map_or(0, |v| v.loop_sound)
            } else {
                0
            };
            if let Some(&old) = self.loops.get(&owner) {
                if old != desired {
                    audio.source_stop_kit(owner, old);
                }
            }
            if desired == 0 {
                self.loops.remove(&owner);
                continue;
            }
            self.loops.insert(owner, desired);
            if !audio.source_kit_playing(owner, desired) {
                self.played(audio.source_play_kit(
                    desired,
                    Some(frame.origin.to_array()),
                    Bus::Sfx,
                    SourcePlay {
                        source: Some(owner),
                        force_loop: true,
                        ..Default::default()
                    },
                ));
            }
        }
        self.retained_holds.retain(|owner, _| packet_owner(frames, *owner).is_some());
        self.loops.retain(|owner, kit| {
            if live.contains(owner) {
                true
            } else {
                audio.source_stop_kit(*owner, *kit);
                false
            }
        });
    }
    pub fn discard_held_events(&mut self) {
        self.pending.clear();
    }
    pub fn clear(&mut self) {
        self.pending.clear();
        self.loops.clear();
        self.retained_holds.clear();
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"pending":self.pending.len(),"body_loops":self.loops.len(),"retained_holds":self.retained_holds.len(),
            "model_markers":self.markers,"played":self.played,"unbound_social_ignore":self.unbound_social,
            "stand_window":self.stand_window,"failures":self.failures})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packets_and_held_strikes_follow_the_physical_actor_across_reuse() {
        use menilla_world::{effects::client::Owner, presentation::actors::ActorEntity};
        let mut scene = Scene::new();
        let old = Owner {
            guid: 11,
            allocation: 4,
        };
        let new = Owner {
            guid: old.guid,
            allocation: 5,
        };
        let mut frames = BTreeMap::new();
        let mut insert = |owner: Owner, retiring, body_alive| {
            let entity = scene.add_node(Node::new());
            let actor = ActorEntity {
                entity,
                kind: EntityKind::Unit,
                owner: Some(owner),
                body: None,
                retiring,
            };
            let model = ActorModelFrame {
                entity,
                root: None,
                kind: actor.kind,
                owner: actor.owner,
                display: None,
                origin: Vec3::ZERO,
                movement_flags: 0,
                source_driven: false,
            };
            frames.insert(
                entity,
                ActorAudioFrame {
                    actor,
                    model,
                    body_alive,
                },
            );
            entity
        };
        let dead_rider = insert(old, true, Some(false));
        let reactivated = insert(old, false, Some(true));
        let replaced = insert(new, false, Some(true));
        let missing_store = insert(old, true, None);
        assert!(
            packet_owner(&frames, old.at_entity(dead_rider))
                .unwrap()
                .actor
                .retiring
        );
        assert_eq!(
            packet_owner(&frames, old.at_entity(reactivated))
                .unwrap()
                .actor
                .entity,
            reactivated
        );
        assert!(packet_owner(&frames, new.at_entity(replaced)).is_some());
        assert!(packet_owner(&frames, old.at_entity(replaced)).is_none());
        assert!(packet_owner(&frames, old.at_entity(missing_store)).is_none());
        frames.remove(&dead_rider);
        assert!(packet_owner(&frames, old.at_entity(dead_rider)).is_none());
    }
    #[test]
    fn stand_window_is_global_and_silent_attempts_stamp_after_roll_before_kit() {
        let mut window = None;
        assert!(!stand_admitted(&mut window, 1., true, 0));
        assert!(!stand_admitted(&mut window, 1., false, u32::MAX));
        assert_eq!(window, None);
        assert!(stand_admitted(&mut window, 1., false, 0));
        assert!(!stand_admitted(&mut window, 10.999, false, 0));
        assert!(stand_admitted(&mut window, 11., false, 0));
        assert_eq!(window, Some(11.));
        assert!(chance(100, u32::MAX));
        let last_pass = ((41u64 << 32) - 1) / 101;
        assert!(chance(40, last_pass as u32));
        assert!(!chance(40, last_pass as u32 + 1));
    }
}
