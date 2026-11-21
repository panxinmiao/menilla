//! Native mount ownership from pinned entities/mount.rs and creature_anim.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{lod::RigLod, prepare, source, ActorInput, ActorState};
use crate::{
    runtime::{
        actor_pose::{ActorPoseHandle, ActorPoseSource, CameraFrame},
        source_conform::TerrainConform,
        source_creature_animation::{CreatureFrame, SourceCreatureAnimation},
        source_visibility::live_world,
    },
    ModelEntry, WorldView,
};
use anyhow::{Context, Result};
use menilla_assets::{
    material_animation::ModelAnimationKind,
    source_attachments::SourceEndpoints,
    source_creature_animation::{select, AnimRng, MovementState, Request, Wielded},
    source_wmo_portal::SourceGroundQuery,
    PublishedModel,
};
use myth::prelude::*;
use std::sync::Arc;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Default)]
pub(super) struct MountState {
    pub display: u32,
    pub revision: u64,
    pub preparing: Option<prepare::Demand>,
    pub failed: bool,
    pub visual: Option<MountVisual>,
}

pub(super) struct MountVisual {
    pub root: NodeHandle,
    pub key: String,
    pub source: Arc<source::PreparedModel>,
    pub model: PublishedModel,
    pub scale: f32,
    seated: bool,
    driver: Option<SourceCreatureAnimation>,
    pub pose: Option<ActorPoseHandle>,
    pub lod: RigLod,
    pub endpoints: Option<SourceEndpoints>,
    conform: Option<TerrainConform>,
}

impl MountState {
    pub fn ready_to_attach(&self) -> bool {
        self.preparing
            .as_ref()
            .is_some_and(prepare::Demand::has_publication)
    }
}

impl ActorState {
    pub(crate) fn mount_model_key(&self) -> Option<&str> {
        self.mount.visual.as_ref().map(|mount| mount.key.as_str())
    }

    /// Benilla's mount child and attachment-0 seat inherit the unit's display
    /// heading. Keep the aim on the canonical entity and offset the visual
    /// parent so a single correction turns both mount and rider.
    pub(super) fn set_display_rotation(&self, scene: &mut Scene, rotation: Quat) {
        if let Some(mount) = &self.mount.visual {
            scene.edit_node(mount.root).set_rotation(rotation);
            if mount.seated {
                return;
            }
        }
        scene.edit_node(self.body_seat).set_rotation(rotation);
    }

    pub(super) fn fade_root(&self) -> Option<NodeHandle> {
        if self.mount.visual.is_some() {
            Some(self.entity)
        } else {
            self.root
        }
    }
}

impl WorldView {
    /// Mounted voice rows are available only while the synthetic child lives.
    pub fn client_actor_mount_display(&self, entity: NodeHandle) -> Option<u32> {
        let actor = self.actor_entity(entity)?;
        actor.mount.visual.as_ref().map(|_| actor.mount.display)
    }

    pub fn client_actor_entity_has_mount(&self, entity: NodeHandle) -> bool {
        self.actor_entity(entity)
            .is_some_and(|actor| actor.mount.visual.is_some())
    }

    pub fn client_actor_has_mount(&self, guid: u64) -> bool {
        self.client_actors
            .actors
            .get(&guid)
            .is_some_and(|actor| actor.mount.visual.is_some())
    }

    /// Packet and local jump paths address the allocation's existing visual.
    /// A flourish which arrives before its mount attaches has no consumer.
    pub fn queue_client_mount_flourish(&mut self, guid: u64) {
        if let Some(driver) = self
            .client_actors
            .actors
            .get_mut(&guid)
            .and_then(|actor| actor.mount.visual.as_mut()?.driver.as_mut())
        {
            driver.queue_request(Request::Emote {
                anim_id: select::MOUNT_SPECIAL,
                via_player: false,
            });
        }
    }

    pub(super) fn observe_client_mount(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        actor: &mut ActorState,
    ) {
        if let Err(error) = self.sync_client_mount(engine, input, actor) {
            actor.mount.preparing = None;
            actor.mount.failed = true;
            log::warn!(
                "mount display {} for {}: {error:#}",
                actor.mount.display,
                input.guid
            );
        }
    }

    fn sync_client_mount(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        actor: &mut ActorState,
    ) -> Result<()> {
        let display = input.fields.unit_mount_display_id();
        if display != actor.mount.display {
            if let Some(mount) = actor.mount.visual.take() {
                let scene = engine
                    .scene_manager
                    .get_scene_mut(self.scene_handle)
                    .context("mount scene removed")?;
                // Carry the current heading back to the rider's own frame.
                if mount.seated {
                    let rotation = scene
                        .node(mount.root)
                        .map_or(Quat::IDENTITY, |node| node.transform.rotation);
                    scene.attach(actor.body_seat, actor.entity);
                    scene.edit_node(actor.body_seat).set_rotation(rotation);
                }
                scene.remove_node(mount.root);
            }
            actor.mount.preparing = None;
            actor.mount.failed = false;
            actor.mount.display = display;
            actor.mount.revision = actor.mount.revision.wrapping_add(1);
        }
        if display == 0 || actor.mount.visual.is_some() || actor.mount.failed {
            return Ok(());
        }
        let (request, scale) = source::mount_request(
            self.client_actors
                .catalogs
                .as_ref()
                .context("mount catalogs missing")?,
            display,
        )
        .with_context(|| format!("missing creature mount display {display}"))?;
        let key = request.key.clone();
        let lights = self.lights.bindings();
        let handoff_ready = actor.mount.preparing.as_ref().is_some_and(|pending| {
            pending.publication_ready(self.scene_handle, actor, &key, &engine.assets, &lights)
        });
        let cached = self.client_actors.decoded_cache.get(&key).cloned();
        let (prepared, published) = if handoff_ready {
            let mut pending = actor.mount.preparing.take().unwrap();
            (
                pending
                    .prepared_source()
                    .context("mount source handoff missing")?,
                pending.take_publication().transpose()?,
            )
        } else if self.client_actors.preparation.is_some()
            && !(cached.is_some() && self.models.contains_key(&key))
        {
            self.client_actors.request_mount(
                self.scene_handle,
                input.guid,
                actor,
                key,
                request,
                cached,
                prepare::PublicationContext::new(&engine.assets, lights),
            )?;
            return Ok(());
        } else {
            let model = match cached {
                Some(prepared) => prepared,
                None => {
                    let prepared = source::prepare(&mut self.chain, &request, false)?;
                    source::cache(
                        &mut self.client_actors.decoded_cache,
                        key.clone(),
                        prepared.clone(),
                    );
                    prepared
                }
            };
            actor.mount.preparing = None;
            (model, None)
        };
        let mount = self.install_mount_visual(engine, actor, key, prepared, published, scale)?;
        actor.mount.visual = Some(mount);
        Ok(())
    }

    fn install_mount_visual(
        &mut self,
        engine: &mut Engine,
        actor: &ActorState,
        key: String,
        source: Arc<source::PreparedModel>,
        published: Option<PublishedModel>,
        scale: f32,
    ) -> Result<MountVisual> {
        if !self.models.contains_key(&key) {
            let model = match published {
                Some(model) => model,
                None => menilla_assets::publish_decoded_appearance_source(
                    &engine.assets,
                    &key,
                    &source.decoded,
                    self.lights.bindings(),
                )?,
            };
            model.set_source_origin(&engine.assets, self.origin);
            if let Some(ancillary) = &source.ancillary {
                self.effects
                    .register_prepared_model(&model, &ancillary.effects)?;
                if let Some(lights) = &ancillary.lights {
                    self.rooms.register_prepared_m2(&model.path, lights.clone());
                }
            } else {
                self.effects.register_model(&self.chain, &model)?;
                self.rooms.register_m2(&self.chain, &model)?;
            }
            self.models.insert(key.clone(), ModelEntry { model });
        }
        let model = self.models[&key].model.clone();
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("mount scene removed")?;
        let (root, parts) = model.instantiate_for_runtime(scene, &engine.assets)?;
        let rotation = scene
            .node(actor.body_seat)
            .map_or(Quat::IDENTITY, |node| node.transform.rotation);
        scene.attach(root, actor.entity);
        scene.edit_node(root).set_scale(scale).set_rotation(rotation);
        let mut driver = None;
        let mut pose = None;
        let mut endpoints = None;
        let mut conform = None;
        let installed = (|| -> Result<Option<NodeHandle>> {
            let exact = parts.is_some();
            self.attach_runtime_with_parts(
                scene,
                &engine.assets,
                root,
                &key,
                ModelAnimationKind::Unit,
                parts,
            )?;
            self.rooms.set_entity(root);
            if exact {
                self.rooms
                    .publish_pick_source(root, &model, &source.decoded)?;
            }
            let Some(rig) = source
                .decoded
                .source_rig
                .as_ref()
                .filter(|rig| !rig.skeleton.bones.is_empty())
            else {
                return Ok(None);
            };
            let mut animation = SourceCreatureAnimation::attach(scene, root, &source.decoded)?;
            animation.set_mount_body();
            driver = Some(animation);
            let handle = ActorPoseSource::from_prepared_rig(
                &model.path,
                &source.decoded.metadata,
                None,
                rig,
            )?
            .install_with_camera(
                scene,
                root,
                Some(CameraFrame::Node(self.camera.node)),
            )?;
            handle.enable_source_driver(&source.decoded)?;
            self.rooms.claim_source_pose(root);
            scene.remove_behavior(&format!("menilla-global-sequences-{root:?}"));
            menilla_assets::billboard::claim_source_pose_palette_with_admission(
                scene,
                root,
                self.rooms.actor_pose_admission(root),
            )?;
            handle.seed_source_driver_clock(self.seconds, true);
            let mode = source
                .decoded
                .source_info
                .as_ref()
                .map_or(0, |info| info.terrain_tilt);
            if mode != 0 {
                let tilt = TerrainConform::attach(scene, root, mode)?;
                handle.set_conform_carrier(Some(tilt.carrier()));
                conform = Some(tilt);
            }
            pose = Some(handle);
            self.effects.order_after_pose(scene, root)?;
            let points = SourceEndpoints::from_prepared_or_else(
                source.decoded.source_info.as_deref(),
                &rig.skeleton,
                || {
                    let file = benilla_formats::m2_file_name(&model.path)
                        .context("mount source is not M2")?;
                    SourceEndpoints::read(&self.chain.read(&file)?, &rig.skeleton)
                },
            )?;
            let attachment = points.attachments.get(&0).copied();
            endpoints = Some(points);
            let Some((bone, offset)) = attachment else {
                return Ok(None);
            };
            let bone_name = format!("m2_bone_{bone}");
            let Some(joint) = scene.animation_mixers.get(root).and_then(|mixer| {
                mixer
                    .rig()
                    .bones
                    .iter()
                    .copied()
                    .find(|&node| scene.name(node) == Some(bone_name.as_str()))
            }) else {
                return Ok(None);
            };
            let seat = scene.create_node_with_name("source-mount-seat-0");
            scene.attach(seat, joint);
            scene
                .edit_node(seat)
                .set_position_vec(Vec3::from_array(offset))
                .set_scale(scale.recip());
            if let Some(rider) = actor.root {
                let _ = scene.move_behavior_to_end(&format!("wow-actor-pose-{rider:?}"));
                let _ = scene.move_behavior_to_end(&format!("source-equipment-{rider:?}"));
                self.effects.order_after_pose(scene, rider)?;
            }
            Ok(Some(seat))
        })();
        let seated = match installed {
            Ok(Some(seat)) => {
                scene.attach(actor.body_seat, seat);
                scene
                    .edit_node(actor.body_seat)
                    .set_rotation(Quat::IDENTITY);
                true
            }
            Ok(None) => false,
            Err(error) => {
                scene.remove_node(root);
                return Err(error);
            }
        };
        Ok(MountVisual {
            root,
            key,
            source,
            model,
            scale,
            seated,
            driver,
            pose,
            lod: RigLod::default(),
            endpoints,
            conform,
        })
    }
}

impl MountVisual {
    /// Conform the mount's bones and everything riding its authored seat.
    /// The rider unit and the mount's model root retain their world yaw.
    pub(super) fn conform_to_ground(
        &mut self,
        scene: &mut Scene,
        host: NodeHandle,
        ground: &SourceGroundQuery,
        origin: Vec3,
        dt: f32,
        parked: bool,
    ) -> Result<()> {
        let Some(conform) = &mut self.conform else {
            return Ok(());
        };
        let normal = if parked {
            None
        } else {
            let feet = live_world(scene, host).context("mount conform rider transform missing")?;
            let probe = Vec3::from(feet.translation) + origin + 2. * Vec3::Y;
            ground.cast_decal_hit(probe, 6.).map(|hit| hit.normal)
        };
        conform.sync(scene, self.root, normal, dt, parked)
    }

    pub(super) fn route_request(&mut self, request: Request) {
        if let (Some(driver), Request::Emote { anim_id, .. }) = (&mut self.driver, request) {
            if select::route_mounted(anim_id).mount {
                driver.queue_request(Request::Emote {
                    anim_id,
                    via_player: false,
                });
            }
        }
    }

    pub(super) fn animate(
        &mut self,
        scene: &mut Scene,
        facts: super::lifecycle::DriverFacts,
        rider_scale: f32,
        seconds: f64,
        dt: f32,
        rng: &mut AnimRng,
    ) -> Result<()> {
        let (Some(driver), Some(pose)) = (&mut self.driver, &self.pose) else {
            return Ok(());
        };
        let mut movement: MovementState = facts.movement;
        movement.stand_state = 0;
        movement.stealthed = false;
        driver.set_source_time(seconds as f32);
        let update = driver.sync(
            scene,
            CreatureFrame {
                entity: facts.guid,
                movement,
                model_scale: rider_scale * self.scale,
                walk_speed: facts.walk_speed,
                dead: false,
                engaged: false,
                looting: false,
                wielded: Wielded::default(),
                cast_hold: None,
                melee_tick: None,
                melee_request: false,
                cast_request: None,
                dt,
            },
            rng,
        )?;
        pose.source_frame(&update, dt, seconds, true, false, None);
        Ok(())
    }
}
