//! Read-only actual-Entity model event facts; no GUID rebinding or event clock.
use super::*;
use crate::{runtime::actor_pose::CastAnimationEvent, WorldView};

#[derive(Clone, Debug)]
pub struct ActorModelFrame {
    pub entity: NodeHandle,
    pub root: Option<NodeHandle>,
    pub kind: EntityKind,
    pub owner: Option<crate::effects::client::Owner>,
    pub display: Option<u32>,
    pub origin: Vec3,
    pub movement_flags: u32,
    pub source_driven: bool,
}
#[derive(Default)]
pub struct ActorModelAudioEvents {
    pub sounds: Vec<CastAnimationEvent>,
    pub vocals: Vec<CastAnimationEvent>,
    pub footsteps: Vec<CastAnimationEvent>,
    pub shakes: Vec<CastAnimationEvent>,
}
/// Only the source underfoot fields survive the decoded tile's publication.
/// No render meshes, terrain copies, MPQ reopens or independent surface rule.
#[derive(Default)]
pub(super) struct SoundTerrain(BTreeMap<(u32, u32), (String, Vec<benilla_formats::ChunkMesh>)>);
impl WorldView {
    pub fn seed_client_sound_terrain(
        &mut self,
        source: &str,
        chunks: &[benilla_formats::ChunkMesh],
    ) {
        let mut suffix = source.trim_end_matches(".adt").rsplit('_');
        let Some(y) = suffix.next().and_then(|v| v.parse::<u32>().ok()) else {
            return;
        };
        let Some(x) = suffix.next().and_then(|v| v.parse::<u32>().ok()) else {
            return;
        };
        self.client_actors.sound_terrain.0.insert(
            (x, y),
            (
                source.into(),
                chunks
                    .iter()
                    .map(|c| benilla_formats::ChunkMesh {
                        positions: c.positions.first().copied().into_iter().collect(),
                        layer_effect_ids: c.layer_effect_ids.clone(),
                        pred_tex: c.pred_tex,
                        area_id: c.area_id,
                        index_x: c.index_x,
                        index_y: c.index_y,
                        normals: vec![],
                        uvs: vec![],
                        indices: vec![],
                        holes: c.holes,
                        base_texture: None,
                        layer_textures: vec![],
                        alpha_map: None,
                        shadow: None,
                        no_effect_doodad: [false; 64],
                        impassable: false,
                        liquids: vec![],
                    })
                    .collect(),
            ),
        );
    }
    pub fn forget_client_sound_terrain(&mut self, source: &str) {
        self.client_actors
            .sound_terrain
            .0
            .retain(|_, (name, _)| name != source);
    }
    pub fn client_ground_effect_at(&self, absolute_render: Vec3) -> Option<u32> {
        let wow = menilla_assets::myth_to_wow(absolute_render);
        let tile = benilla_formats::world_to_tile(wow[0], wow[1]);
        let (_, chunks) = self.client_actors.sound_terrain.0.get(&tile)?;
        benilla_formats::ground_effect_at(chunks, wow)
    }
    pub fn client_actor_model_frame(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Option<ActorModelFrame> {
        let actor = self.actor_entity(entity)?;
        Some(ActorModelFrame {
            entity,
            root: actor.root,
            kind: actor.kind,
            owner: actor.owner,
            display: actor.display,
            origin: Vec3::from(self.client_actor_entity_world(engine, entity)?.translation),
            movement_flags: actor.last_frame.map_or(0, |f| f.movement.flags),
            source_driven: actor.pose.is_some(),
        })
    }
    /// These independent readers never consume combat/death/footprint/missile lanes.
    pub fn drain_client_actor_model_audio_events(
        &self,
        entity: NodeHandle,
    ) -> ActorModelAudioEvents {
        let Some(pose) = self.actor_entity(entity).and_then(|a| a.pose.as_ref()) else {
            return Default::default();
        };
        ActorModelAudioEvents {
            sounds: pose.drain_sound_events(),
            vocals: pose.drain_vocal_events(),
            footsteps: pose.drain_footstep_events(),
            shakes: pose.drain_model_shake_events(),
        }
    }
    pub fn client_actor_model_event_point(
        &self,
        engine: &Engine,
        entity: NodeHandle,
        event: &CastAnimationEvent,
    ) -> Option<Vec3> {
        if let Some(point) = event.world_point {
            return Some(point.into());
        }
        let actor = self.actor_entity(entity)?;
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        actor
            .root
            .and_then(|root| {
                menilla_assets::source_attachments::event_point(
                    scene,
                    root,
                    event.bone,
                    event.offset,
                    event.source_point,
                )
            })
            .or_else(|| {
                self.client_actor_entity_world(engine, entity)
                    .map(|w| Vec3::from(w.translation))
            })
    }
    pub fn client_actor_audio_environment(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Option<menilla_assets::source_wmo_portal::AudioEnvironmentFrame> {
        let actor = self.actor_entity(entity)?;
        let origin =
            Vec3::from(self.client_actor_entity_world(engine, entity)?.translation) + self.origin;
        self.rooms.unit_audio_environment(actor.root?, origin)
    }
}
