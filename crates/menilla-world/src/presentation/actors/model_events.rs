//! Read-only actual-Entity model event facts; no GUID rebinding or event clock.
use super::*;
use crate::{
    runtime::{actor_pose::CastAnimationEvent, source_surface_feedback::FootPlant},
    WorldView,
};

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
pub struct MountModelFrame {
    pub model: ActorModelFrame,
    pub display_scale: f32,
}
#[derive(Default)]
pub struct ActorModelAudioEvents {
    pub sounds: Vec<CastAnimationEvent>,
    pub vocals: Vec<CastAnimationEvent>,
    pub footsteps: Vec<CastAnimationEvent>,
    pub footplants: Vec<CastAnimationEvent>,
    pub shakes: Vec<CastAnimationEvent>,
}
impl ActorModelAudioEvents {
    fn drain(pose: &crate::runtime::actor_pose::ActorPoseHandle) -> Self {
        Self {
            sounds: pose.drain_sound_events(),
            vocals: pose.drain_vocal_events(),
            footsteps: pose.drain_footstep_events(),
            footplants: pose.drain_footplant_events(),
            shakes: pose.drain_model_shake_events(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.sounds.is_empty()
            && self.vocals.is_empty()
            && self.footsteps.is_empty()
            && self.footplants.is_empty()
            && self.shakes.is_empty()
    }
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
                        doodad_uids: vec![],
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
    /// Current resident MCNK areaId, with the same tile lifetime as underfoot sounds.
    pub fn client_area_id_at(&self, absolute_render: Vec3) -> Option<u32> {
        let wow = menilla_assets::myth_to_wow(absolute_render);
        let tile = benilla_formats::world_to_tile(wow[0], wow[1]);
        let (_, chunks) = self.client_actors.sound_terrain.0.get(&tile)?;
        benilla_formats::area_id_at(chunks, wow).filter(|id| *id != 0)
    }
    pub fn client_map_id(&self) -> u32 {
        self.map_id
    }
    /// WDT one-object maps take their area from Map.dbc rather than a group or ADT.
    pub fn is_one_object_map(&self) -> bool {
        self.map_tiles.is_none()
    }
    pub fn client_nearby_liquid_sounds(&self, wow: [f32; 3]) -> [Option<(u8, [f32; 3])>; 4] {
        self.rooms.prepared().map_or([None; 4], |env| env.nearby_liquid_sounds(wow))
    }

    /// Same camera verdict consumed by the environment, never the body's water depth.
    pub fn camera_submerged(&self) -> bool {
        self.rooms
            .verdict()
            .is_some_and(|frame| frame.liquid.submersion.is_water())
    }
    /// Source Player.pos queries do not depend on a display/item model being ready.
    /// Only the two interior keys are read; unit surface/liquid ownership stays separate.
    pub fn client_zone_audio_environment(
        &self,
        absolute_feet: Vec3,
    ) -> Option<menilla_assets::source_wmo_portal::AudioEnvironmentFrame> {
        self.rooms
            .prepared()?
            .sample_audio_environment(absolute_feet, None)
            .ok()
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
    /// Each model feedback lane drains independently of combat, death and missile events.
    pub fn drain_client_actor_model_audio_events(
        &self,
        entity: NodeHandle,
    ) -> ActorModelAudioEvents {
        self.actor_entity(entity)
            .and_then(|a| a.pose.as_ref())
            .map_or_else(ActorModelAudioEvents::default, ActorModelAudioEvents::drain)
    }

    pub fn drain_client_mount_model_audio_events(
        &self,
        rider: NodeHandle,
    ) -> Option<(NodeHandle, ActorModelAudioEvents)> {
        let mount = self.actor_entity(rider)?.mount.visual.as_ref()?;
        Some((
            mount.root,
            ActorModelAudioEvents::drain(mount.pose.as_ref()?),
        ))
    }

    pub fn client_mount_model_frame(
        &self,
        engine: &Engine,
        rider: NodeHandle,
    ) -> Option<MountModelFrame> {
        let actor = self.actor_entity(rider)?;
        let mount = actor.mount.visual.as_ref()?;
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let origin = crate::runtime::source_visibility::live_world(scene, mount.root)?
            .translation
            .into();
        Some(MountModelFrame {
            model: ActorModelFrame {
                entity: mount.root,
                root: Some(mount.root),
                kind: EntityKind::Unit,
                owner: actor.owner,
                display: Some(actor.mount.display),
                origin,
                movement_flags: actor.last_frame.map_or(0, |f| f.movement.flags),
                source_driven: mount.pose.is_some(),
            },
            display_scale: mount.scale,
        })
    }

    pub fn client_footprint_yaw(&self, engine: &Engine, model: NodeHandle) -> Option<f32> {
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let rotation = crate::runtime::source_visibility::live_world(scene, model)?
            .to_scale_rotation_translation().1;
        Some(rotation.to_euler(EulerRot::YXZ).0)
    }

    pub fn present_client_footprints(
        &mut self,
        engine: &Engine,
        plants: Vec<FootPlant>,
        now: f32,
    ) -> anyhow::Result<()> {
        let Some(atmosphere) = &self.atmosphere else {
            return Ok(());
        };
        if plants.is_empty() && atmosphere.footprints.is_empty() {
            return Ok(());
        }
        let collision = if !plants.is_empty() && self.client_pick_ready() {
            Some(self.client_static_camera_collision(engine)?)
        } else {
            None
        };
        let view = self.client_camera_projection(engine, engine.size()).map(|view| {
            (view.eye, self.camera_pose().1 * Vec3::NEG_Z, view.view_projection)
        });
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.footprints.update(&mut self.chain, collision.as_deref(), plants, view, now);
        }
        Ok(())
    }

    pub fn client_mount_source_attachment_point(
        &self,
        engine: &Engine,
        rider: NodeHandle,
        root: NodeHandle,
        tag: u16,
    ) -> Option<Vec3> {
        let mount = self.actor_entity(rider)?.mount.visual.as_ref()?;
        if mount.root != root {
            return None;
        }
        let &(bone, offset) = mount.endpoints.as_ref()?.attachments.get(&tag)?;
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        menilla_assets::source_attachments::bone_point(scene, root, bone, offset)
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
    /// Resolve the current pose of an actor or its mounted audio source.
    pub fn client_audio_source_position(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Option<[f32; 3]> {
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        if self.actor_entity(entity).is_none() {
            // The mount lifecycle attaches the mount root directly to its actor.
            let rider = scene.node(entity)?.parent()?;
            if self.actor_entity(rider)?.mount.visual.as_ref()?.root != entity {
                return None;
            }
        }
        Some(
            crate::runtime::source_visibility::live_world(scene, entity)?
                .translation
                .to_array(),
        )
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

    /// Use the same body claim as audio/lighting and the supplied live frame pose.
    pub fn client_actor_water_depth(&self, frame: &ActorModelFrame) -> Option<f32> {
        self.rooms.unit_water_depth(frame.root, frame.origin + self.origin)
    }

    pub fn client_mount_audio_environment(
        &self,
        engine: &Engine,
        root: NodeHandle,
    ) -> Option<menilla_assets::source_wmo_portal::AudioEnvironmentFrame> {
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let world = crate::runtime::source_visibility::live_world(scene, root)?;
        let origin = Vec3::from(world.translation) + self.origin;
        self.rooms.unit_audio_environment(root, origin)
    }
}
