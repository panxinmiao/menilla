//! Actual scene-Entity-owned motion components, not another object manager.
use crate::client::BodyMotionWorld;
use menilla_session::world::{
    ObjectWorld,
    motion::{DetachedMotion, MotionHandoff, MotionWorld},
};
use menilla_world::{
    WorldView,
    presentation::actors::{ActorFacingFrame, RetiredActorFrame},
};
use myth::prelude::*;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

struct Component {
    motion: DetachedMotion,
    queries: Option<BodyMotionWorld>,
}
#[derive(Default)]
pub(crate) struct RetiringMotions {
    components: BTreeMap<NodeHandle, Component>,
    frames: Vec<RetiredActorFrame>,
    unbound_motion_effects: u64,
    hard_landings: Vec<(menilla_world::effects::client::RenderOwner, f32)>,
}
impl RetiringMotions {
    pub fn clear(&mut self) {
        self.components.clear();
        self.frames.clear();
        self.hard_landings.clear();
    }
    pub fn frames(&self) -> &[RetiredActorFrame] {
        &self.frames
    }
    pub fn take_hard_landings(
        &mut self,
    ) -> Vec<(menilla_world::effects::client::RenderOwner, f32)> {
        std::mem::take(&mut self.hard_landings)
    }
    pub fn capture(
        &mut self,
        engine: &mut Engine,
        world: &mut WorldView,
        handoff: MotionHandoff,
        queries: Option<&BodyMotionWorld>,
        driver: Option<crate::client::RetiringDriverFacts>,
    ) -> anyhow::Result<()> {
        let Some(entity) =
            world.client_actor_entity_for_owner(menilla_world::effects::client::Owner {
                guid: handoff.guid,
                allocation: handoff.allocation,
            })
        else {
            return Ok(());
        };
        let moving = handoff.motion.animation_motion();
        world.bind_retiring_actor_store(
            engine,
            entity,
            handoff.fields,
            handoff.pose.position,
            handoff.pose.orientation,
            movement(moving),
            moving.walk_speed,
        )?;
        if let Some(facts) = driver {
            world.set_client_actor_entity_retiring_facts(entity, facts.engaged, facts.looting);
        }
        self.components.insert(
            entity,
            Component {
                motion: handoff.motion,
                queries: queries.map(|q| q.detached_queries(handoff.guid)),
            },
        );
        Ok(())
    }
    pub fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        objects: &ObjectWorld,
        now: Instant,
        delta: Duration,
        queries: Option<&BodyMotionWorld>,
    ) {
        self.frames.clear();
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        self.components.retain(|&entity, component| {
            let Some(frame) = world.client_actor_entity_world(engine, entity) else {
                return false;
            };
            let (_, rotation, translation) = frame.to_scale_rotation_translation();
            let (yaw, _, _) = rotation.to_euler(EulerRot::YXZ);
            let pose = component
                .motion
                .source_pose(menilla_assets::myth_to_wow(translation + origin), yaw);
            if let Some(current) = queries {
                if component
                    .queries
                    .as_ref()
                    .is_none_or(|old| old.revision() != current.revision())
                {
                    component.queries = Some(current.fresh_queries());
                }
            } else {
                component.queries = None;
            }
            let sample = component.motion.advance(
                pose,
                now,
                delta,
                component.queries.as_ref().map(|q| q as &dyn MotionWorld),
                &|guid| objects.object(guid)?.pose().map(|p| p.position),
                &|rider| objects.retained_rider_world_pose(rider),
            );
            for effect in sample.effects {
                if let menilla_session::world::motion::MotionEffect::HardLanding {
                    descent, ..
                } = effect
                {
                    if let Some(owner) = world
                        .client_actor_entities()
                        .into_iter()
                        .find(|a| a.entity == entity)
                        .and_then(|a| a.owner)
                    {
                        self.hard_landings.push((owner.at_entity(entity), descent));
                    }
                } else {
                    self.unbound_motion_effects += 1;
                }
            }
            let (has_spline, remote_facing_step, pitch, turn_rate) =
                component.motion.facing_inputs();
            let store = world.client_actor_retired_store(entity);
            let mut facing = world
                .client_actor_entity_facing(entity)
                .unwrap_or_else(ActorFacingFrame::default);
            facing.active_mover = false;
            facing.steering = false;
            facing.turn_rate = turn_rate;
            facing.pitch = pitch;
            facing.has_spline = has_spline;
            facing.remote_facing_step = remote_facing_step;
            facing.real_dt = delta.as_secs_f32();
            facing.target_position_wow = store
                .and_then(|s| s.unit_target())
                .and_then(|g| objects.object(g))
                .and_then(|r| r.pose())
                .map(|p| p.position);
            facing.self_position_wow = objects
                .active_player()
                .and_then(|g| objects.object(g))
                .and_then(|r| r.pose())
                .map(|p| p.position);
            self.frames.push(RetiredActorFrame {
                entity,
                position_wow: sample.pose.position,
                rotation: if matches!(
                    component.motion.kind(),
                    benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
                ) {
                    Quat::from_rotation_y(sample.pose.orientation)
                } else {
                    rotation
                },
                movement: movement(sample.animation),
                walk_speed: sample.animation.walk_speed,
                facing: Some(facing),
            });
            true
        });
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"actual_entity_components":self.components.len(),"source_frames":self.frames.len(),"unbound_motion_effects":self.unbound_motion_effects})
    }
}
fn movement(
    m: menilla_session::world::motion::AnimationMotion,
) -> menilla_assets::source_creature_animation::MovementState {
    menilla_assets::source_creature_animation::MovementState {
        speed: m.speed,
        vertical_speed: m.vertical_speed,
        flags: m.flags,
        stand_state: m.stand_state,
        stealthed: m.stealthed,
        flying: m.flying,
    }
}
