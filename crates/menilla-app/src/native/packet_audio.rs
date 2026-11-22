//! Original server sound receipts capture actual entities at the packet place.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::sound::{
    source_channels::{SourceLatch, SourcePlay, SourceSoundOwner},
    ViewerAudio,
};
use benilla_protocol::SessionEvent;
use menilla_world::WorldView;
use myth::prelude::Engine;
#[derive(Default)]
pub(super) struct PacketAudio {
    pending: Vec<PacketSound>,
    creature: Vec<super::creature_audio::CreaturePacket>,
    played: u64,
    failures: u64,
}
enum PacketSound {
    Kit(u32, Option<SourceSoundOwner>),
    Music(u32),
}
impl PacketAudio {
    pub fn queue_creature(&mut self, event: super::creature_audio::CreaturePacket) {
        self.creature.push(event);
    }
    pub fn take_creature(&mut self) -> Vec<super::creature_audio::CreaturePacket> {
        std::mem::take(&mut self.creature)
    }
    pub fn capture(
        &mut self,
        world: &WorldView,
        event: &SessionEvent,
        exploration_kit: impl FnOnce() -> Option<u32>,
    ) {
        if let SessionEvent::PlayMusic { music_id } = event {
            self.pending.push(PacketSound::Music(*music_id));
            return;
        }
        let (id, owner) = match event {
            SessionEvent::PlaySound { sound_id } => (*sound_id, None),
            // The exploration receipt shares SMSG_PLAY_SOUND's flat SFX path.
            // Area name and awarded XP are only relevant to the separate UI path.
            SessionEvent::ExplorationXp(_) => {
                let Some(kit) = exploration_kit() else {
                    return;
                };
                (kit, None)
            }
            SessionEvent::PlayObjectSound { sound_id, guid } => (
                *sound_id,
                world
                    .client_actor_live_entity(*guid)
                    .map(|actor| SourceSoundOwner {
                        scene: world.client_actor_scene_handle(),
                        entity: actor.entity,
                    }),
            ),
            _ => return,
        };
        self.pending.push(PacketSound::Kit(id, owner));
    }
    pub fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        audio: &mut ViewerAudio,
    ) -> anyhow::Result<()> {
        for receipt in std::mem::take(&mut self.pending) {
            let (kit, owner) = match receipt {
                PacketSound::Kit(kit, owner) => (kit, owner),
                PacketSound::Music(id) => {
                    audio.source_zone_server(id);
                    continue;
                }
            };
            let position = owner
                .and_then(|o| world.client_actor_entity_world(engine, o.entity))
                .map(|t| t.translation.to_array());
            match audio.source_play_kit(
                kit,
                position,
                menilla_audio::Bus::Sfx,
                SourcePlay {
                    source: owner,
                    latch: if owner.is_some() {
                        SourceLatch::ObjectSound
                    } else {
                        SourceLatch::None
                    },
                    ..Default::default()
                },
            ) {
                Ok(Some(_)) => self.played += 1,
                Ok(None) => {}
                Err(error) => {
                    // zone::server_sounds warns and continues: one unavailable
                    // sample must not abort later receipts or the client frame.
                    self.failures += 1;
                    log::warn!("server sound {kit}: {error:#}");
                }
            }
        }
        Ok(())
    }
    pub fn clear(&mut self) {
        self.pending.clear();
        self.creature.clear();
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"pending":self.pending.len(),"pending_creature":self.creature.len(),"played":self.played,"failures":self.failures})
    }
}
