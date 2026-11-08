// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! One source flight frame and sound lifecycle per missile identity.
//! The host supplies committed Core paths or a source GO flight, never damage authority.
use myth::prelude::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SoundEvent {
    Start {
        id: u64,
        kit: u32,
        position: [f32; 3],
    },
    Move {
        id: u64,
        position: [f32; 3],
    },
    Stop {
        id: u64,
    },
    Impact {
        kit: u32,
        position: [f32; 3],
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Flight {
    pub launch: Vec3,
    pub origin: [f32; 2],
    pub initial_remaining: f32,
    pub target_actor: Option<u64>,
    pub target_tag: Option<u16>,
    pub last_target: Vec3,
}
impl Flight {
    /// Keep the committed horizontal path and interpolate only source endpoint offsets.
    pub fn place(
        &self,
        position: [f32; 2],
        target: [f32; 2],
        remaining: f32,
        endpoint: Vec3,
    ) -> Mat4 {
        let progress = (1. - remaining / self.initial_remaining.max(0.001)).clamp(0., 1.);
        let launch_offset = self.launch - Vec3::new(self.origin[0], 0., self.origin[1]);
        let target_offset = endpoint - Vec3::new(target[0], 0., target[1]);
        let position =
            Vec3::new(position[0], 0., position[1]) + launch_offset.lerp(target_offset, progress);
        let delta = endpoint - position;
        let rotation = if delta.length_squared() > 1e-8 {
            let yaw = (-delta.x).atan2(-delta.z);
            let pitch = delta.y.atan2(Vec3::new(delta.x, 0., delta.z).length());
            Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch)
        } else {
            Quat::IDENTITY
        };
        Mat4::from_rotation_translation(rotation, position)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct CoreFrame {
    pub position: [f32; 2],
    pub target_position: [f32; 2],
    pub remaining: f32,
}
#[derive(Clone, Copy, Debug)]
enum Clock {
    Core,
    Visual { hold_first_frame: bool },
}
pub struct Frame<P> {
    pub source: Flight,
    pub position: [f32; 2],
    pub target_position: [f32; 2],
    pub remaining: f32,
    pub transform: Mat4,
    clock: Clock,
    arrival: Option<P>,
    impact: Option<u32>,
    finished: bool,
}
impl<P> Frame<P> {
    pub fn remaining_for_parts(&self) -> f32 {
        match self.clock {
            Clock::Core => self.remaining.max(0.001),
            Clock::Visual { .. } => self.remaining,
        }
    }
}
pub struct Arrival<P> {
    pub id: u64,
    pub payload: P,
    pub target_actor: Option<u64>,
    pub position: Vec3,
}
pub struct Runtime<P> {
    flights: BTreeMap<u64, Frame<P>>,
    sounds: Vec<SoundEvent>,
}
impl<P> Default for Runtime<P> {
    fn default() -> Self {
        Self {
            flights: BTreeMap::new(),
            sounds: Vec::new(),
        }
    }
}
impl<P> Runtime<P> {
    /// Actual source reflection reuses the missile identity/model after its
    /// arrival hand-off. Removing the old flight does not elect another impact.
    pub fn remove(&mut self, id: &u64) {
        self.flights.remove(id);
    }
    pub fn get(&self, id: &u64) -> Option<&Frame<P>> {
        self.flights.get(id)
    }
    /// A source visual losing its real endpoint permanently lands at last aim.
    pub fn detach_target(&mut self, id: &u64) -> Option<(Vec3, &mut P)> {
        let frame = self.flights.get_mut(id)?;
        frame.source.target_actor = None;
        frame.source.target_tag = None;
        Some((frame.source.last_target, frame.arrival.as_mut()?))
    }
    pub fn is_empty(&self) -> bool {
        self.flights.is_empty()
    }
    pub fn take_sounds(&mut self) -> Vec<SoundEvent> {
        std::mem::take(&mut self.sounds)
    }
    pub fn clear(&mut self) {
        // Pending starts belong to the retired run, not the next output session.
        self.sounds.clear();
        self.sounds.extend(
            self.flights
                .iter()
                .filter(|(_, frame)| !frame.finished)
                .map(|(&id, _)| SoundEvent::Stop { id }),
        );
        self.flights.clear();
    }
    fn insert(&mut self, id: u64, frame: Frame<P>, sound: Option<u32>) {
        if self.flights.contains_key(&id) {
            return;
        }
        if let Some(kit) = sound {
            self.sounds.push(SoundEvent::Start {
                id,
                kit,
                position: frame.transform.w_axis.truncate().to_array(),
            });
        }
        self.flights.insert(id, frame);
    }
    pub fn start_core(&mut self, id: u64, source: Flight, sample: CoreFrame, sound: Option<u32>) {
        self.insert(
            id,
            Frame {
                transform: source.place(
                    sample.position,
                    sample.target_position,
                    sample.remaining,
                    source.last_target,
                ),
                source,
                position: sample.position,
                target_position: sample.target_position,
                remaining: sample.remaining,
                clock: Clock::Core,
                arrival: None,
                impact: None,
                finished: false,
            },
            sound,
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub fn start_visual(
        &mut self,
        id: u64,
        source: Flight,
        target_position: [f32; 2],
        duration: f32,
        hold_first_frame: bool,
        sound: Option<u32>,
        arrival: Option<P>,
        impact: Option<u32>,
    ) {
        self.insert(
            id,
            Frame {
                transform: source.place(
                    source.origin,
                    target_position,
                    duration,
                    source.last_target,
                ),
                position: source.origin,
                target_position,
                remaining: duration,
                source,
                clock: Clock::Visual { hold_first_frame },
                arrival,
                impact,
                finished: false,
            },
            sound,
        );
    }
    /// Advance once per ID, independently of how many (or whether any) model parts exist.
    pub fn advance(
        &mut self,
        dt: f32,
        core: &dyn Fn(u64) -> Option<CoreFrame>,
        actor_position: &dyn Fn(u64) -> Option<[f32; 2]>,
        endpoint: &dyn Fn(u64, Option<u16>) -> Option<Vec3>,
    ) -> Vec<Arrival<P>> {
        self.advance_bound(
            dt,
            core,
            &|_, actor| actor_position(actor),
            &|_, actor, tag| endpoint(actor, tag),
        )
    }
    /// The presentation owner can be an actual render entity rather than a
    /// logical actor number. The flight ID resolves its latched owner without
    /// aliasing another incarnation that shares the legacy target number.
    pub fn advance_bound(
        &mut self,
        dt: f32,
        core: &dyn Fn(u64) -> Option<CoreFrame>,
        actor_position: &dyn Fn(u64, u64) -> Option<[f32; 2]>,
        endpoint: &dyn Fn(u64, u64, Option<u16>) -> Option<Vec3>,
    ) -> Vec<Arrival<P>> {
        let dt = if dt.is_finite() { dt.max(0.) } else { 0. };
        let mut remove = Vec::new();
        let mut arrivals = Vec::new();
        for (&id, frame) in &mut self.flights {
            if frame.finished {
                remove.push(id);
                continue;
            }
            let arrived = match &mut frame.clock {
                Clock::Core => {
                    let Some(sample) = core(id) else {
                        self.sounds.push(SoundEvent::Stop { id });
                        remove.push(id);
                        continue;
                    };
                    frame.position = sample.position;
                    frame.target_position = sample.target_position;
                    frame.remaining = sample.remaining;
                    false // a render clock never elects Core arrival
                }
                Clock::Visual { hold_first_frame } => {
                    if let Some(position) = frame
                        .source
                        .target_actor
                        .and_then(|actor| actor_position(id, actor))
                    {
                        frame.target_position = position;
                    }
                    let flight_dt = if std::mem::take(hold_first_frame) {
                        0.
                    } else {
                        dt
                    };
                    let step = (flight_dt / frame.remaining.max(0.001)).clamp(0., 1.);
                    frame.position[0] += (frame.target_position[0] - frame.position[0]) * step;
                    frame.position[1] += (frame.target_position[1] - frame.position[1]) * step;
                    frame.remaining = (frame.remaining - flight_dt).max(0.);
                    frame.remaining == 0.
                }
            };
            if let Some(point) = frame
                .source
                .target_actor
                .and_then(|actor| endpoint(id, actor, frame.source.target_tag))
            {
                frame.source.last_target = point;
            }
            frame.transform = frame.source.place(
                frame.position,
                frame.target_position,
                frame.remaining,
                frame.source.last_target,
            );
            self.sounds.push(SoundEvent::Move {
                id,
                position: frame.transform.w_axis.truncate().to_array(),
            });
            if arrived {
                frame.finished = true;
                self.sounds.push(SoundEvent::Stop { id });
                if let Some(kit) = frame.impact {
                    self.sounds.push(SoundEvent::Impact {
                        kit,
                        position: frame.source.last_target.to_array(),
                    });
                }
                if let Some(payload) = frame.arrival.take() {
                    arrivals.push(Arrival {
                        id,
                        payload,
                        target_actor: frame.source.target_actor,
                        position: frame.source.last_target,
                    });
                }
            }
        }
        for id in remove {
            self.flights.remove(&id);
        }
        arrivals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> Flight {
        Flight {
            launch: Vec3::new(1., 2., 0.),
            origin: [0., 0.],
            initial_remaining: 1.,
            target_actor: Some(7),
            target_tag: None,
            last_target: Vec3::new(3., 1., -9.),
        }
    }
    #[test]
    fn core_frame_keeps_deadline_even_when_render_time_runs_ahead() {
        let mut runtime = Runtime::<()>::default();
        let sample = CoreFrame {
            position: [3., -4.],
            target_position: [3., -8.],
            remaining: 0.5,
        };
        runtime.start_core(1, source(), sample, Some(42));
        for _ in 0..4 {
            assert!(
                runtime
                    .advance(1., &|_| Some(sample), &|_| None, &|_, _| None)
                    .is_empty()
            );
        }
        let frame = runtime.get(&1).unwrap();
        assert_eq!(frame.remaining, 0.5);
        assert_eq!(frame.transform.w_axis.truncate(), Vec3::new(3.5, 1.5, -4.5));
        let events = runtime.take_sounds();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SoundEvent::Start { .. }))
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SoundEvent::Stop { .. } | SoundEvent::Impact { .. }))
        );
        runtime.advance(0., &|_| None, &|_| None, &|_, _| None);
        assert_eq!(runtime.take_sounds(), [SoundEvent::Stop { id: 1 }]);
    }
    #[test]
    fn invisible_visual_flight_holds_release_frame_and_arrives_once_without_model_parts() {
        let mut runtime = Runtime::default();
        runtime.start_visual(
            2,
            source(),
            [3., -8.],
            1.,
            true,
            Some(43),
            Some(9),
            Some(44),
        );
        assert!(
            runtime
                .advance(0.5, &|_| None, &|_| None, &|_, _| None)
                .is_empty()
        );
        assert_eq!(runtime.get(&2).unwrap().remaining, 1.);
        assert!(
            runtime
                .advance(0.5, &|_| None, &|_| Some([4., -8.]), &|_, _| None)
                .is_empty()
        );
        let arrivals = runtime.advance(0.5, &|_| None, &|_| Some([4., -8.]), &|_, _| {
            Some(Vec3::new(4., 3., -8.))
        });
        assert_eq!(arrivals.len(), 1);
        assert_eq!(arrivals[0].payload, 9);
        assert_eq!(arrivals[0].position, Vec3::new(4., 3., -8.));
        assert_eq!(
            runtime.get(&2).unwrap().transform.w_axis.truncate(),
            Vec3::new(4., 3., -8.)
        );
        assert!(
            runtime
                .advance(0.5, &|_| None, &|_| None, &|_, _| None)
                .is_empty()
        );
        let events = runtime.take_sounds();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SoundEvent::Start { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SoundEvent::Stop { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SoundEvent::Impact { .. }))
                .count(),
            1
        );
    }
}
