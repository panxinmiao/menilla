//! Actual packet/kit animation requests over the existing source actor driver.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use crate::{
    runtime::{actor_pose::CastAnimationEvent, source_creature_animation::CreatureFrame},
    WorldView,
};
use anyhow::{ensure, Context, Result};
use menilla_assets::source_creature_animation::{Request, Wielded};

#[derive(Clone, Debug, Default)]
pub struct ActorCombatFrame {
    /// Presence of the real source Engaged word, not the descriptor combat flag.
    pub engaged: bool,
    pub looting: bool,
    pub cast_hold: Option<u16>,
    pub requests: Vec<Request>,
    /// The pending received swing's identity, for actual M2 tag readback only.
    pub swing_id: Option<u64>,
    pub aura_pin: Option<u16>,
    pub aura_rate: Option<f32>,
    pub aura_recompute: Option<u16>,
    pub sheath: Option<menilla_assets::source_creature_animation::SheathInput>,
    pub ranged_hold: bool,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct ActorCombatReport {
    pub base_clip: Option<String>,
    pub upper_clip: Option<String>,
    pub accepted_one_shot: Option<String>,
    pub live_one_shot: Option<String>,
    pub animation_start_serial: u64,
    pub facing: Option<super::ActorFacingReport>,
}
impl WorldView {
    /// Read the same current actor root used by its authored bones and FX.
    pub fn client_actor_world_frame(&self, engine: &Engine, guid: u64) -> Option<Affine3A> {
        engine
            .scene_manager
            .get_scene(self.scene_handle)?
            .world_transform(self.client_actor_root(guid)?)
    }
    /// Before the one Engine update. Existing motion and source mixers supply
    /// all clocks; this method creates no cast span, swing timer or hit result.
    pub fn animate_client_actor_combat(
        &mut self,
        engine: &mut Engine,
        input: ActorInput<'_>,
        mut frame: ActorMotionFrame,
        combat: ActorCombatFrame,
    ) -> Result<Option<ActorCombatReport>> {
        let items = &self.client_actors.items;
        let Some(actor) = self.client_actors.actors.get_mut(&input.guid) else {
            return Ok(None);
        };
        if let Some(facts) = frame.facing {
            actor.lod.facts = Some(facts);
        }
        if actor.driver.is_none() || actor.pose.is_none() {
            return Ok(None);
        }
        ensure!(
            frame.dt.is_finite() && frame.dt >= 0.,
            "invalid actor presentation frame"
        );
        frame.movement.stand_state = input.fields.unit_stand_state();
        frame.movement.stealthed = input.fields.unit_is_stealthed();
        let facing = frame
            .facing
            .map(|facts| {
                let report = actor
                    .locomotion
                    .update(input, facts, frame.movement, frame.dt);
                frame.movement.flags = report.animation_flags;
                // Source driver FacingStep is a shuffle only without a movement,
                // combat or cast owner; it never changes the wire flags.
                if let Some(step) = report.facing_step.filter(|_| {
                    frame.movement.flags
                        & menilla_assets::source_creature_animation::move_flags::ANY_MOVE
                        == 0
                        && !combat.engaged
                        && combat.cast_hold.is_none()
                }) {
                    frame.movement.flags |= if step > 0. {
                        menilla_assets::source_creature_animation::move_flags::TURN_LEFT
                    } else {
                        menilla_assets::source_creature_animation::move_flags::TURN_RIGHT
                    };
                }
                if !facts.has_spline {
                    if actor.root.is_some() {
                        let root = actor.body_seat;
                        engine
                            .scene_manager
                            .get_scene_mut(self.scene_handle)
                            .context("client facing scene removed")?
                            .edit_node(root)
                            .set_rotation(
                                super::world::actor_rotation(input).conjugate()
                                    * super::locomotion::rotation(
                                        &report,
                                        frame.movement.flags,
                                        facts.pitch,
                                    ),
                            );
                    }
                }
                Ok::<_, anyhow::Error>(report)
            })
            .transpose()?;
        let driver = actor.driver.as_mut().unwrap();
        driver.set_mounted_rider(input.fields.unit_mount_display_id() != 0);
        if let Some(sheath) = combat.sheath.clone() {
            actor.sheath = Some(sheath);
        }
        driver.set_sheath(actor.sheath.clone());
        driver.set_source_time(self.seconds as f32);
        let pose = actor.pose.as_ref().unwrap();
        let requested = !combat.requests.is_empty();
        for request in combat.requests {
            if let Some(mount) = actor.mount.visual.as_mut() {
                mount.route_request(request);
            }
            driver.queue_request(request);
        }
        driver.set_aura_state(combat.aura_pin, combat.aura_rate, combat.aura_recompute);
        let item = |slot: u8| {
            if input.kind == EntityKind::Player {
                input
                    .fields
                    .player_visible_item_entry([15, 16, 17][usize::from(slot)])
                    .and_then(|entry| items.get(&entry))
                    .copied()
                    .unwrap_or_default()
            } else {
                super::source::virtual_item(input.fields, slot)
            }
        };
        let facts = super::lifecycle::DriverFacts {
            guid: input.guid,
            movement: frame.movement,
            walk_speed: frame.walk_speed,
            dead: input.fields.unit_is_dead(),
            engaged: combat.engaged,
            looting: combat.looting,
            wielded: Wielded {
                main: item(0).class.zip(item(0).subclass),
                off: item(1).class.zip(item(1).subclass),
                ranged: item(2).class.zip(item(2).subclass),
                disarmed: input.fields.unit_flags() & 0x200000 != 0,
                main_sheath: item(0).sheath.unwrap_or(0),
                off_sheath: item(1).sheath.unwrap_or(0),
                ranged_sheath: item(2).sheath.unwrap_or(0),
                ranged_inv: item(2).inventory_type.unwrap_or(0),
                materials: std::array::from_fn(|i| item(i as u8).material.unwrap_or(0)),
            },
            cast_hold: combat.cast_hold,
        };
        actor.last_frame = Some(facts);
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("client scene removed")?;
        if let Some(mount) = actor.mount.visual.as_mut() {
            mount.animate(
                scene,
                facts,
                actor.scale.sample(),
                self.seconds,
                frame.dt,
                &mut self.client_actors.rng,
            )?;
        }
        let update = driver.sync(
            scene,
            CreatureFrame {
                entity: input.guid,
                movement: frame.movement,
                model_scale: actor.scale.sample(),
                walk_speed: frame.walk_speed,
                dead: input.fields.unit_is_dead(),
                engaged: combat.engaged,
                looting: combat.looting,
                wielded: Wielded {
                    main: item(0).class.zip(item(0).subclass),
                    off: item(1).class.zip(item(1).subclass),
                    ranged: item(2).class.zip(item(2).subclass),
                    disarmed: input.fields.unit_flags() & 0x200000 != 0,
                    main_sheath: item(0).sheath.unwrap_or(0),
                    off_sheath: item(1).sheath.unwrap_or(0),
                    ranged_sheath: item(2).sheath.unwrap_or(0),
                    ranged_inv: item(2).inventory_type.unwrap_or(0),
                    materials: std::array::from_fn(|i| item(i as u8).material.unwrap_or(0)),
                },
                cast_hold: combat.cast_hold,
                melee_tick: None,
                melee_request: false,
                cast_request: None,
                dt: frame.dt,
            },
            &mut self.client_actors.rng,
        )?;
        pose.source_frame(
            &update,
            frame.dt,
            self.seconds,
            !input.fields.unit_is_dead(),
            requested,
            combat.swing_id,
        );
        if let Some(facing) = &facing {
            pose.set_source_body_twist(facing.yaw_gap, input.fields.unit_mount_display_id() != 0);
        }
        Ok(Some(ActorCombatReport {
            base_clip: update.base_clip,
            upper_clip: update.upper_clip,
            accepted_one_shot: update.accepted_one_shot.map(|a| a.clip),
            live_one_shot: update.live_one_shot,
            animation_start_serial: driver.animation_start_serial(),
            facing,
        }))
    }
    /// After Engine.update/AfterAnimation. These are the already-shared source
    /// base/overlay crossings; receive-time code must never substitute a timer.
    pub fn drain_client_actor_combat_events(&self, guid: u64) -> Vec<CastAnimationEvent> {
        self.client_actors
            .actors
            .get(&guid)
            .and_then(|a| a.pose.as_ref())
            .map_or_else(Vec::new, |pose| pose.drain_cast_events())
    }
    /// Independent all-model marker lane, sampled once by the same actual
    /// source scanner. Death markers are not gated by the audio-alive lane.
    pub fn drain_client_actor_entity_model_markers(
        &self,
        entity: NodeHandle,
    ) -> Vec<CastAnimationEvent> {
        self.actor_entity(entity)
            .and_then(|actor| actor.pose.as_ref())
            .map_or_else(Vec::new, |pose| pose.drain_model_markers())
    }
    pub fn drain_client_actor_entity_melee_markers(
        &self,
        entity: NodeHandle,
    ) -> Vec<CastAnimationEvent> {
        self.actor_entity(entity)
            .and_then(|actor| actor.pose.as_ref())
            .map_or_else(Vec::new, |pose| pose.drain_melee_markers())
    }
    /// Invoke once after all live/retiring driver passes, before display flush.
    pub fn scan_client_actor_entity_events(
        &self,
        engine: &Engine,
        entity: NodeHandle,
    ) -> Result<()> {
        let Some(actor) = self.actor_entity(entity) else {
            return Ok(());
        };
        let body = actor.root.zip(actor.pose.as_ref());
        let mount = actor
            .mount
            .visual
            .as_ref()
            .and_then(|mount| Some((mount.root, mount.pose.as_ref()?)));
        if body.is_none() && mount.is_none() {
            return Ok(());
        }
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("source event scene removed")?;
        if let Some((root, pose)) = body {
            pose.set_source_event_audible(actor.lod.facts.is_some_and(|facts| facts.more_audible));
            pose.scan_source_events(scene, root)?;
        }
        if let Some((root, pose)) = mount {
            pose.scan_mounted_audio_events(scene, root)?;
        }
        Ok(())
    }
    pub fn take_client_actor_entity_death_stamp(&mut self, entity: NodeHandle) -> Option<f32> {
        self.actor_entity_mut(entity)?
            .driver
            .as_mut()?
            .take_death_stamp()
    }
    /// Actual NetEntity display, independent of a raw later DISPLAYID word or
    /// whether the current replaceable M2 body has finished loading.
    pub fn client_actor_combat_entity_display(&self, entity: NodeHandle) -> Option<u32> {
        self.actor_entity(entity)?.display
    }
    pub fn client_actor_animation_diagnostics(&self, guid: u64) -> Option<serde_json::Value> {
        let actor = self.client_actors.actors.get(&guid)?;
        let mut report = actor.pose.as_ref()?.stats();
        report["display_facing"] = serde_json::to_value(&actor.locomotion.last).ok()?;
        report["parked"] = serde_json::json!(actor.lod.parked);
        Some(report)
    }
}
