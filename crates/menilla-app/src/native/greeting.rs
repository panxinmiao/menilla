//! NPC select, hello and goodbye lines (0x60c270, 0x60c3b0).
use crate::{
    client::{NativeSession, NpcVocal},
    sound::{
        ViewerAudio,
        source_channels::{SourceLatch, SourcePlay, SourceSoundOwner},
    },
};
use benilla_formats::{Chain, NpcGreeting, NpcGreetingCatalog};
use benilla_protocol::EntityKind;
use menilla_audio::Bus;
use menilla_world::{
    WorldView, effects::client::RenderOwner, presentation::actors::ActorModelFrame,
};
use myth::prelude::Engine;

#[derive(Default)]
pub(super) struct Greetings {
    catalog: Option<NpcGreetingCatalog>,
    tracked: Option<SourceSoundOwner>,
    sequence: usize,
    selects: Vec<RenderOwner>,
    windows: Vec<NpcVocal>,
}

impl Greetings {
    pub(super) fn new(chain: &mut Chain) -> Self {
        Self {
            catalog: benilla_formats::load_npc_greeting_catalog(chain)
                .map_err(|error| log::warn!("NPC greeting catalog: {error:#}"))
                .ok(),
            ..Self::default()
        }
    }

    pub(super) fn select(&mut self, owner: RenderOwner) {
        self.selects.push(owner);
    }

    pub(super) fn window(&mut self, line: NpcVocal) {
        self.windows.push(line);
    }

    pub(super) fn clear(&mut self) {
        self.tracked = None;
        self.selects.clear();
        self.windows.clear();
    }

    pub(super) fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        audio: &mut ViewerAudio,
    ) {
        let Some(catalog) = &self.catalog else {
            self.selects.clear();
            self.windows.clear();
            return;
        };
        if self.selects.is_empty() && self.windows.is_empty() {
            return;
        }
        let camera = world.camera_pose().0.to_array();
        // Selects run before window lines, even when the click and packet share a frame.
        for target in self.selects.drain(..) {
            let Some(entity) = target
                .entity
                .or_else(|| world.client_actor_entity_for_owner(target.logical()))
            else {
                continue;
            };
            let Some(actor) = world
                .client_actor_model_frame(engine, entity)
                .filter(|a| a.kind == EntityKind::Unit && a.owner == Some(target.logical()))
            else {
                continue;
            };
            let owner = SourceSoundOwner {
                scene: world.client_actor_scene_handle(),
                entity,
            };
            if audio.source_greeting_playing(owner)
                || !session.may_hear_greeting(world, target.logical().at_entity(entity), true)
            {
                continue;
            }
            // A selectable unit with no NPCSounds row still resets the sequence (0x60c326).
            if self.tracked != Some(owner) {
                self.tracked = Some(owner);
                self.sequence = 0;
            }
            let Some(row) = actor.display.and_then(|d| catalog.for_display(d)) else {
                continue;
            };
            let (kit, variant, next) =
                select_line(row, self.sequence, audio.kit_variations(row.pissed));
            if play(audio, owner, &actor, camera, kit, variant) {
                self.sequence = next;
            }
        }
        for line in self.windows.drain(..) {
            // Window messages name a GUID, so only its currently indexed entity can speak.
            let (guid, hello) = match line {
                NpcVocal::Hello(guid) => (guid, true),
                NpcVocal::Goodbye(guid) => (guid, false),
            };
            let Some(target) = world
                .client_actor_live_entity(guid)
                .filter(|a| a.kind == EntityKind::Unit)
            else {
                continue;
            };
            let Some(logical) = target.owner.filter(|o| {
                session
                    .objects()
                    .object(guid)
                    .is_some_and(|r| r.allocation == o.allocation)
            }) else {
                continue;
            };
            self.tracked = None; // 0x60c3d1: before the player's and unit's gates.
            let owner = SourceSoundOwner {
                scene: world.client_actor_scene_handle(),
                entity: target.entity,
            };
            if !session.may_hear_greeting(world, logical.at_entity(target.entity), false)
                || audio.source_greeting_playing(owner)
            {
                continue;
            }
            let Some(actor) = world.client_actor_model_frame(engine, target.entity) else {
                continue;
            };
            if let Some(row) = actor.display.and_then(|d| catalog.for_display(d)) {
                play(
                    audio,
                    owner,
                    &actor,
                    camera,
                    if hello { row.hello } else { row.goodbye },
                    None,
                );
            }
        }
    }
}

/// Five free-picked hellos, each annoyed take in order, then a hello that resets the counter.
fn select_line(
    row: &NpcGreeting,
    sequence: usize,
    annoyed_takes: usize,
) -> (u32, Option<usize>, usize) {
    if sequence < 5 {
        (row.hello, None, sequence + 1)
    } else if sequence - 5 < annoyed_takes {
        (row.pissed, Some(sequence - 5), sequence + 1)
    } else {
        (row.hello, None, 0)
    }
}

fn play(
    audio: &mut ViewerAudio,
    owner: SourceSoundOwner,
    actor: &ActorModelFrame,
    camera: [f32; 3],
    kit: u32,
    variant: Option<usize>,
) -> bool {
    if kit == 0 {
        return false;
    }
    match audio.source_play_kit(
        kit,
        Some(actor.origin.to_array()),
        Bus::Sfx,
        SourcePlay {
            source: Some(owner),
            opening_listener: Some(camera),
            latch: SourceLatch::Greeting,
            variant,
            ..Default::default()
        },
    ) {
        Ok(voice) => voice.is_some(),
        Err(error) => {
            log::warn!("NPC greeting kit {kit}: {error:#}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_cycles_through_the_annoyed_takes_then_restarts() {
        let row = NpcGreeting {
            hello: 1,
            goodbye: 2,
            pissed: 3,
        };
        let mut sequence = 0;
        let plays: Vec<_> = (0..10)
            .map(|_| {
                let (kit, variation, next) = select_line(&row, sequence, 2);
                sequence = next;
                (kit, variation)
            })
            .collect();
        assert_eq!(
            plays,
            [
                (1, None),
                (1, None),
                (1, None),
                (1, None),
                (1, None),
                (3, Some(0)),
                (3, Some(1)),
                (1, None),
                (1, None),
                (1, None),
            ]
        );
        assert_eq!(select_line(&row, 5, 0), (1, None, 0));
    }
}
