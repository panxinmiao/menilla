//! Read-only native spell spatial facts from the actual actor pose and room owner.
use crate::{WorldView, effects::host::ParentFrame, runtime::actor_pose::MissileReleaseFrame};
use anyhow::{Context, Result};
use menilla_assets::source_attachments::{Endpoint, SourceEndpoints};
use myth::prelude::*;
use std::collections::BTreeMap;

pub struct SpellActorFrame {
    pub entity: NodeHandle,
    pub root: NodeHandle,
    pub world: Mat4,
    pub attachment: Mat4,
    /// Missing room publication is unknown; never fabricated opaque/visible.
    pub parent: Option<ParentFrame>,
    /// Non-consuming snapshot. The actual FX owner retains the event drain.
    pub release: MissileReleaseFrame,
    /// Actual Dodge/ShieldBlock spans for missile reaction lead-in.
    pub defense_spans: [Option<f32>; 2],
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(crate) endpoint_cold_read: std::time::Duration,
}
impl WorldView {
    /// Current body root of the actual entity, including its retiring lifetime.
    pub(crate) fn client_spell_entity_root(&self, entity: NodeHandle) -> Option<NodeHandle> {
        self.actor_entity(entity)?.root
    }
    /// Read after the one engine animation/transform settlement. Immutable M2
    /// endpoint tables may be shared across actors; no pose or rig is copied.
    pub fn client_spell_actor_frame(
        &self,
        engine: &Engine,
        guid: u64,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
        request: Endpoint,
        policies: &BTreeMap<NodeHandle, crate::effects::EffectPolicy>,
    ) -> Result<Option<SpellActorFrame>> {
        let Some(actor) = self.client_actors.actors.get(&guid) else {
            return Ok(None);
        };
        self.spell_entity_frame(engine, actor, endpoints, request, policies)
    }
    pub fn client_spell_entity_frame(
        &self,
        engine: &Engine,
        entity: NodeHandle,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
        request: Endpoint,
        policies: &BTreeMap<NodeHandle, crate::effects::EffectPolicy>,
    ) -> Result<Option<SpellActorFrame>> {
        let Some(actor) = self.actor_entity(entity) else {
            return Ok(None);
        };
        self.spell_entity_frame(engine, actor, endpoints, request, policies)
    }
    fn spell_entity_frame(
        &self,
        engine: &Engine,
        actor: &super::ActorState,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
        request: Endpoint,
        policies: &BTreeMap<NodeHandle, crate::effects::EffectPolicy>,
    ) -> Result<Option<SpellActorFrame>> {
        let (Some(root), Some(model)) = (actor.root, actor.decoded.as_ref()) else {
            return Ok(None);
        };
        let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) else {
            return Ok(None);
        };
        let Some(world) = scene.world_transform(root) else {
            return Ok(None);
        };
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let mut endpoint_cold_read = std::time::Duration::ZERO;
        let attachment = if request == Endpoint::Base {
            // Base is exactly the settled root world matrix. Do not require or
            // open a source file merely to read a transform already in Scene.
            menilla_assets::source_attachments::endpoint(scene, root, None, None, 0., request)
        } else {
            let Some(rig) = &model.source_rig else {
                return Ok(None);
            };
            // The generic M2 decoder used by GameObjects records the actual
            // archive path under source; character composition uses source_m2.
            let source = model.metadata["source_m2"]
                .as_str()
                .or_else(|| model.metadata["source"].as_str())
                .context("spell actor source path missing")?;
            let file =
                benilla_formats::m2_file_name(source).context("spell actor source is not M2")?;
            if !endpoints.contains_key(&file) {
                let prepared = SourceEndpoints::from_prepared_or_else(
                    model.source_info.as_deref(),
                    &rig.skeleton,
                    || {
                        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                        let started = web_time::Instant::now();
                        let result = SourceEndpoints::read(&self.chain.read(&file)?, &rig.skeleton);
                        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                        {
                            endpoint_cold_read = started.elapsed();
                        }
                        result
                    },
                )?;
                endpoints.insert(file.clone(), prepared);
            }
            endpoints[&file].sample(scene, root, request)
        };
        let Some(attachment) = attachment else {
            return Ok(None);
        };
        let parent = policies
            .get(&root)
            .and_then(|policy| ParentFrame::from_scene(scene, root, policy.alpha));
        let release = actor.pose.as_ref().map_or_else(
            || MissileReleaseFrame {
                owner: Some(root),
                ..Default::default()
            },
            |pose| pose.missile_release_frame(),
        );
        Ok(Some(SpellActorFrame {
            entity: actor.entity,
            root,
            world: Mat4::from(world),
            attachment: attachment.matrix,
            parent,
            release,
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            endpoint_cold_read,
            defense_spans: [30, 24].map(|id| {
                model.source_rig.as_ref().and_then(|r| {
                    r.animations
                        .iter()
                        .find(|a| a.anim_id == id)
                        .map(|a| a.duration)
                })
            }),
        }))
    }
}

impl WorldView {
    /// Dedicated missile marker reader, independent of combat/audio event drains.
    pub fn take_client_spell_release(
        &self,
        engine: &Engine,
        guid: u64,
    ) -> Option<MissileReleaseFrame> {
        let entity = self.client_actor_entity(guid)?;
        self.take_client_spell_entity_release(engine, entity)
    }
    pub fn take_client_spell_entity_release(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Option<MissileReleaseFrame> {
        let actor = self.actor_entity(entity)?;
        let root = actor.root?;
        let (mut frame, events) = actor.pose.as_ref()?.missile_release_sample();
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        frame.markers = events
            .iter()
            .filter(|e| [*b"$CSL", *b"$CSR", *b"$CST", *b"$BWR"].contains(&e.ident))
            .filter_map(|e| {
                menilla_assets::source_attachments::event_point(
                    scene,
                    root,
                    e.bone,
                    e.offset,
                    e.source_point,
                )
            })
            .collect();
        Some(frame)
    }
}

impl WorldView {
    /// Source TrailLatch reads each unit's real PlayAnimation serial even on
    /// idle frames; expensive prop samples are limited to pending/live blades.
    pub fn client_spell_trail_frames(
        &self,
        engine: &Engine,
        units: &[crate::effects::client::Unit],
        needed: &std::collections::BTreeSet<crate::effects::client::RenderOwner>,
        cache: &mut BTreeMap<NodeHandle, crate::runtime::source_equipment::EquipmentHandle>,
        lights: &BTreeMap<NodeHandle, menilla_assets::source_entity_light::EntityLightOutput>,
        scene_ambient: [f32; 3],
    ) -> Vec<crate::effects::weapon_trail::UnitFrame<crate::effects::client::RenderOwner>> {
        let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) else {
            return Vec::new();
        };
        cache.retain(|root, _| scene.node(*root).is_some());
        units
            .iter()
            .filter_map(|unit| {
                let entity = unit.owner.entity?;
                let actor = self.actor_entity(entity)?;
                let (root, driver) = (actor.root?, actor.driver.as_ref()?);
                let props = if needed.contains(&unit.owner) {
                    if !cache.contains_key(&root) {
                        if let Some(handle) = crate::runtime::source_equipment::binding(scene, root)
                        {
                            cache.insert(root, handle);
                        }
                    }
                    cache
                        .get(&root)
                        .map_or_else(Vec::new, |equipment| equipment.trail_points(scene))
                } else {
                    Vec::new()
                };
                Some(crate::effects::weapon_trail::UnitFrame {
                    owner: unit.owner,
                    animation_start_serial: driver.animation_start_serial(),
                    props,
                    visible: ParentFrame::from_scene(scene, root, 1.).is_some_and(|p| p.visible),
                    ambient: lights
                        .get(&root)
                        .and_then(|l| l.node_ambient)
                        .unwrap_or(scene_ambient),
                })
            })
            .collect()
    }
}

impl WorldView {
    pub fn client_spell_entity_name_height(&self, entity: NodeHandle) -> f32 {
        self.actor_entity(entity)
            .and_then(|a| a.decoded.as_ref())
            .and_then(|m| m.source_info.as_ref()?.bounds.as_ref())
            .map_or(0., |b| (b.bbox_max[2] - b.bbox_min[2]).max(0.))
    }
}

impl WorldView {
    /// The source aura base reads committed NetEntity display records; raw
    /// descriptor DISPLAYID may name a canceled or same-record update.
    pub fn client_spell_entity_base_alpha(&self, entity: NodeHandle) -> f32 {
        let Some(actor) = self.actor_entity(entity) else {
            return 1.;
        };
        if !matches!(
            actor.kind,
            benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
        ) {
            return 1.;
        }
        self.client_actors
            .catalogs
            .as_ref()
            .and_then(|c| {
                actor
                    .display
                    .and_then(|display| c.creatures.display_base_alpha(display))
            })
            .unwrap_or(1.)
    }
}
