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

#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
use std::cell::Cell;

/// One actual frame's single body-query handoff, not a release-policy input.
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct RetiredQueryHandoffDiagnostic {
    pub disposition: menilla_world::loading::QueryRetirementDisposition,
    /// Number of immutable query records in this one frame's handoff batch.
    pub batch_count: usize,
    pub handoff_ns: u64,
}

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
    // Scratch for one source frame, never query authority or an unbounded backlog.
    retired_query_data: Vec<menilla_world::loading::RetiredBodyQueryData>,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    frame_timings: [Duration; 4],
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    handoff_diagnostic: Cell<Option<RetiredQueryHandoffDiagnostic>>,
}
impl RetiringMotions {
    /// Last actual frame; query replacement/advance are children of its total.
    /// The host's pump_retired_motion_frame also includes bridge/clear work.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(crate) fn take_frame_timings(&mut self) -> [(&'static str, Duration); 4] {
        let [frame, replace, advance, handoff] = std::mem::take(&mut self.frame_timings);
        [
            ("retired_motion_frame", frame),
            ("retired_queries_replace", replace),
            ("retired_motion_advance", advance),
            ("retired_query_handoff", handoff),
        ]
    }
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    fn reset_frame_diagnostics(&mut self) {
        self.frame_timings = [Duration::ZERO; 4];
        self.handoff_diagnostic.set(None);
    }
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(crate) fn record_query_handoff(
        &mut self,
        disposition: menilla_world::loading::QueryRetirementDisposition,
        batch_count: usize,
        elapsed: Duration,
    ) {
        self.frame_timings[3] = elapsed;
        self.handoff_diagnostic
            .set(Some(RetiredQueryHandoffDiagnostic {
                disposition,
                batch_count,
                handoff_ns: elapsed.as_nanos().min(u64::MAX as u128) as u64,
            }));
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn take_query_handoff_diagnostic(&self) -> Option<RetiredQueryHandoffDiagnostic> {
        self.handoff_diagnostic.take()
    }
    pub fn take_retired_query_data(&mut self) -> Vec<menilla_world::loading::RetiredBodyQueryData> {
        std::mem::take(&mut self.retired_query_data)
    }
    pub fn clear(&mut self) {
        for component in self.components.values_mut() {
            collect_retired_query(&mut self.retired_query_data, component.queries.take());
        }
        self.components.clear();
        self.frames.clear();
        self.hard_landings.clear();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.reset_frame_diagnostics();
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
        let previous = self.components.insert(
            entity,
            Component {
                motion: handoff.motion,
                queries: queries.map(|q| q.detached_queries(handoff.guid)),
            },
        );
        collect_retired_query(
            &mut self.retired_query_data,
            previous.and_then(|mut component| component.queries.take()),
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
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.reset_frame_diagnostics();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let frame_started = Instant::now();
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let mut query_replace = Duration::ZERO;
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let mut motion_advance = Duration::ZERO;
        self.frames.clear();
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        self.components.retain(|&entity, component| {
            let Some(frame) = world.client_actor_entity_world(engine, entity) else {
                collect_retired_query(&mut self.retired_query_data, component.queries.take());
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
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    let replace_started = Instant::now();
                    let previous = component.queries.replace(current.fresh_queries());
                    collect_retired_query(&mut self.retired_query_data, previous);
                    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                    {
                        query_replace += replace_started.elapsed();
                    }
                }
            } else {
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                let replace_started = Instant::now();
                collect_retired_query(&mut self.retired_query_data, component.queries.take());
                #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
                {
                    query_replace += replace_started.elapsed();
                }
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let advance_started = Instant::now();
            let sample = component.motion.advance(
                pose,
                now,
                delta,
                component.queries.as_ref().map(|q| q as &dyn MotionWorld),
                &|guid| objects.object(guid)?.pose().map(|p| p.position),
                &|rider| objects.retained_rider_world_pose(rider),
            );
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                motion_advance += advance_started.elapsed();
            }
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
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.frame_timings = [
                frame_started.elapsed(),
                query_replace,
                motion_advance,
                Duration::ZERO,
            ];
        }
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"actual_entity_components":self.components.len(),"source_frames":self.frames.len(),"unbound_motion_effects":self.unbound_motion_effects})
    }
}
// One handoff for this frame's actual component replacements/removals.
// The existing retirement channel supplies the backpressure and fallback.
fn collect_retired_query(
    batch: &mut Vec<menilla_world::loading::RetiredBodyQueryData>,
    queries: Option<BodyMotionWorld>,
) {
    if let Some(queries) = queries {
        batch.push(queries.into_retired_query_data());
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

#[cfg(all(test, feature = "test-support"))]
mod handoff_diagnostic_tests {
    use super::*;
    use menilla_world::loading::QueryRetirementDisposition;

    #[test]
    fn handoff_snapshot_is_taken_once_and_frame_or_clear_discards_old_observations() {
        let mut retiring = RetiringMotions::default();
        retiring.record_query_handoff(
            QueryRetirementDisposition::InlineFull,
            2,
            Duration::from_nanos(17),
        );
        let first = retiring.take_query_handoff_diagnostic().unwrap();
        assert_eq!(first.disposition, QueryRetirementDisposition::InlineFull);
        assert_eq!((first.batch_count, first.handoff_ns), (2, 17));
        assert!(retiring.take_query_handoff_diagnostic().is_none());
        let timings = retiring.take_frame_timings();
        assert_eq!(
            timings[3],
            ("retired_query_handoff", Duration::from_nanos(17))
        );
        assert!(
            retiring
                .take_frame_timings()
                .iter()
                .all(|(_, elapsed)| elapsed.is_zero())
        );
        retiring.record_query_handoff(
            QueryRetirementDisposition::Queued,
            1,
            Duration::from_nanos(9),
        );
        retiring.clear();
        assert!(retiring.take_query_handoff_diagnostic().is_none());
        assert!(
            retiring
                .take_frame_timings()
                .iter()
                .all(|(_, elapsed)| elapsed.is_zero())
        );
        retiring.record_query_handoff(
            QueryRetirementDisposition::Empty,
            0,
            Duration::from_nanos(3),
        );
        retiring.reset_frame_diagnostics();
        assert!(retiring.take_query_handoff_diagnostic().is_none());
        assert!(
            retiring
                .take_frame_timings()
                .iter()
                .all(|(_, elapsed)| elapsed.is_zero())
        );
    }
}
