//! Move a retiring actual Entity's source motion components out of the logical
//! manager. No ObjectRecord/world clone or mutable position mirror is retained.
use super::*;
use std::sync::Arc;

pub struct MotionHandoff {
    pub guid: u64,
    pub allocation: u64,
    /// One ingress projection; the native owner writes this to its real node
    /// and then reads that node's transform for every subsequent source step.
    pub pose: ObjectPose,
    /// The old Entity's read-only ObjectStore, as source Kept takes a copy and
    /// a reactivated new Entity may immediately mutate its own store instead.
    pub fields: Arc<benilla_protocol::ObjectFields>,
    pub motion: DetachedMotion,
}
pub struct DetachedMotion {
    guid: u64,
    component: ObjectMotion,
    facts: component::GroundFacts,
    stand_state: u8,
    stealthed: bool,
    /// The existing manager's real movement epoch, never a newly started clock.
    origin: Instant,
}
pub struct DetachedFrame {
    pub pose: ObjectPose,
    pub animation: AnimationMotion,
    pub effects: Vec<MotionEffect>,
}
impl MotionHandoff {
    pub(in crate::world) fn take(
        guid: u64,
        record: &mut ObjectRecord,
        origin: Instant,
    ) -> Option<Self> {
        let pose = record.pose()?;
        let facts = component::GroundFacts::from_record(record)?;
        let component = std::mem::take(&mut record.motion);
        // Source Kept stores these persistent parameters, not the old Entity's
        // running relay queue/path. Move those components, do not clone them.
        record.motion = ObjectMotion {
            speeds: component.speeds,
            modes: component.modes,
            rider: component.rider,
            anchor: component.anchor,
            transport_awaiting_pose: component.transport_awaiting_pose,
            pitch: component.pitch,
            bank: component.bank,
            placement_rotation: component.placement_rotation,
            render_scale: component.render_scale,
            ..Default::default()
        };
        Some(Self {
            guid,
            allocation: record.allocation,
            pose,
            fields: Arc::new(record.fields.clone()),
            motion: DetachedMotion {
                guid,
                component,
                facts,
                stand_state: record.fields.unit_stand_state(),
                stealthed: record.fields.unit_is_stealthed(),
                origin,
            },
        })
    }
}
impl DetachedMotion {
    pub fn kind(&self) -> EntityKind {
        self.facts.kind
    }
    pub fn source_pose(&self, position: [f32; 3], orientation: f32) -> ObjectPose {
        ObjectPose {
            position,
            orientation,
            pitch: self.component.pitch,
            bank: self.component.bank,
        }
    }
    pub fn facing_inputs(&self) -> (bool, Option<f32>, f32, f32) {
        (
            self.component.spline.is_some(),
            self.component.facing_step,
            self.component.pitch,
            self.component
                .speeds
                .map_or(std::f32::consts::PI, |s| s.turn_rate),
        )
    }
    pub fn animation_motion(&self) -> AnimationMotion {
        self.component
            .animation_motion(self.stand_state, self.stealthed)
    }
    pub fn advance(
        &mut self,
        mut pose: ObjectPose,
        now: Instant,
        delta: Duration,
        world: Option<&dyn MotionWorld>,
        target: &dyn Fn(u64) -> Option<[f32; 3]>,
        deck: &dyn Fn(TransportRider) -> Option<ObjectPose>,
    ) -> DetachedFrame {
        let m = &mut self.component;
        if let Some((guid, at, ridden)) = component::sample_spline(m, &mut pose, now) {
            if let Some(facing) = resolve_facing(MonsterMoveFacing::Target(guid), at, target) {
                if ridden {
                    if let Some(rider) = &mut m.rider {
                        rider.local_orientation = facing;
                    }
                } else {
                    pose.orientation = facing;
                }
            }
        }
        let now_ms = now.saturating_duration_since(self.origin).as_secs_f64() * 1000.;
        let mut effects = Vec::new();
        if let Some(descent) = world.and_then(|w| {
            component::derive_ground(self.guid, self.facts, false, m, &mut pose, now_ms as u64, w)
        }) {
            effects.push(MotionEffect::HardLanding {
                guid: self.guid,
                descent,
            });
        }
        if m.spline.is_none() {
            effects.extend(component::fire_due(self.guid, m, &mut pose, now_ms));
            component::extrapolate(self.guid, m, &mut pose, now_ms, delta, world);
        }
        if let Some(world_pose) = m.rider.and_then(deck) {
            pose = world_pose;
            component::ground_deck_spline(m, &mut pose, world);
        }
        m.pitch = pose.pitch;
        m.bank = pose.bank;
        DetachedFrame {
            pose,
            animation: self.animation_motion(),
            effects,
        }
    }
}

#[cfg(test)]
mod tests;
