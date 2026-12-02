//! SheatheSoundLookups consumes real per-arm swaps; instant snaps stay silent.
use crate::{
    client::NativeSession,
    sound::{
        source_channels::{SourcePlay, SourceSoundOwner},
        ViewerAudio,
    },
};
use menilla_assets::source_creature_animation::SheathEvent;
use menilla_world::WorldView;
use myth::prelude::Engine;
pub(super) struct SheathAudio(Option<benilla_formats::SheatheSoundCatalog>);
impl SheathAudio {
    pub fn new(chain: &mut benilla_formats::Chain) -> Self {
        Self(
            benilla_formats::load_sheathe_sound_catalog(chain)
                .map_err(|error| log::warn!("sheathe sound: {error:#}"))
                .ok(),
        )
    }
    pub fn update(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &NativeSession,
        audio: &mut ViewerAudio,
        portraits: &mut super::portraits::Portraits,
    ) {
        for (guid, w, event) in session.take_sheath_events() {
            let SheathEvent::Swap { slot, drawing } = event else {
                continue;
            };
            portraits.sheath_swap(guid);
            let (Some(table), Some(world)) = (&self.0, world) else {
                continue;
            };
            let item = match slot {
                0 => w.main,
                1 => w.off,
                _ => w.ranged,
            };
            let Some((class, subclass)) = item else {
                continue;
            };
            let Some(pair) = table.get(
                u32::from(class),
                u32::from(subclass),
                u32::from(w.materials[usize::from(slot).min(2)]),
            ) else {
                continue;
            };
            let Some(entity) = world.client_actor_entity(guid) else {
                continue;
            };
            let Some(frame) = world.client_actor_world_frame(engine, guid) else {
                continue;
            };
            let kit = if drawing {
                pair.unsheathe
            } else {
                pair.sheathe
            };
            if let Err(error) = audio.source_play_kit(
                kit,
                Some(frame.translation.to_array()),
                menilla_audio::Bus::Sfx,
                SourcePlay {
                    source: Some(SourceSoundOwner {
                        scene: world.client_actor_scene_handle(),
                        entity,
                    }),
                    ..Default::default()
                },
            ) {
                log::warn!("sheathe kit {kit}: {error:#}");
            }
        }
    }
}
