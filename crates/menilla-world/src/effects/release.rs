//! Pending missile GO queues, fixed benilla entities/missile.rs::spawn_missiles.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The payload and due clock belong to the caller. This host owns only source
//! marker/one-shot release ordering; audio has an independent event drain.
use crate::runtime::actor_pose::MissileReleaseFrame;
use myth::prelude::{NodeHandle, Vec3};
const RELEASE_WAIT_MAX: f32 = 0.25;
struct Pending<T> {
    payload: T,
    origin: Vec3,
    queued_at: f32,
    saw_oneshot: bool,
}
pub struct ReleaseQueue<T> {
    pub frame: MissileReleaseFrame,
    owner: Option<NodeHandle>,
    context: Option<u32>,
    pending: Vec<Pending<T>>,
    immediate: Vec<(T, Vec3)>,
}
impl<T> Default for ReleaseQueue<T> {
    fn default() -> Self {
        Self {
            frame: Default::default(),
            owner: None,
            context: None,
            pending: vec![],
            immediate: vec![],
        }
    }
}
impl<T> ReleaseQueue<T> {
    pub fn clear(&mut self) {
        self.pending.clear();
        self.immediate.clear();
        self.owner = None;
        self.context = None;
    }
    /// A missing/replaced owner destroys the pending queue. Applications may
    /// additionally clear on their own ability/equipment lifecycle changes.
    pub fn prepare(&mut self, context: Option<u32>, alive: bool) {
        if !alive || self.owner != self.frame.owner || self.context != context {
            self.clear();
        }
        self.owner = self.frame.owner;
        self.context = context;
    }
    pub fn push(&mut self, payload: T, origin: Vec3, queued_at: f32) {
        if self.frame.owner.is_some() && self.frame.has_animation {
            self.pending.push(Pending {
                payload,
                origin,
                queued_at,
                saw_oneshot: self.frame.live,
            });
        } else {
            self.immediate.push((payload, origin));
        }
    }
    pub(super) fn payloads(&self) -> impl Iterator<Item = &T> {
        self.pending
            .iter()
            .map(|go| &go.payload)
            .chain(self.immediate.iter().map(|(payload, _)| payload))
    }

    /// Immediate GO first, then the release event, then one-shot-end/timeout.
    /// Any expired entry flushes this caster's entire queue, in GO order. The
    /// source timeout is strictly greater than .25, not greater-or-equal.
    pub fn release(&mut self, now: f32, advancing: bool) -> Vec<(T, Vec3)> {
        if !advancing {
            return vec![];
        }
        let mut out = std::mem::take(&mut self.immediate);
        let marker = self.frame.markers.first().copied();
        // Consume only this visual readback, as the upstream MessageReader does.
        // A later authored marker in the same animation instance is a new event.
        self.frame.markers.clear();
        let mut flush = marker.is_some();
        for go in &mut self.pending {
            go.saw_oneshot |= self.frame.live;
            flush |= !self.frame.live && (go.saw_oneshot || self.frame.ended)
                || (!go.saw_oneshot && now - go.queued_at > RELEASE_WAIT_MAX);
        }
        if flush {
            out.extend(self.pending.drain(..).map(|go| {
                let origin = marker.or(self.frame.fallback).unwrap_or(go.origin);
                (go.payload, origin)
            }));
        }
        out
    }
}
/// Pinned missile DUE_SPEED catch-up bound. The caller retains its damage clock.
pub fn catchup_duration(distance: f32, remaining: f32) -> f32 {
    remaining.max(distance / 100.)
}
#[cfg(test)]
mod tests {
    use super::*;
    use myth::prelude::{Node, Scene};
    #[test]
    fn source_timeout_is_strict_and_flushes_the_whole_caster_queue() {
        let mut scene = Scene::new();
        let owner = scene.add_node(Node::new());
        let mut q = ReleaseQueue::default();
        q.frame.owner = Some(owner);
        q.frame.has_animation = true;
        q.prepare(None, true);
        q.push(1, Vec3::X, 0.);
        q.push(2, Vec3::Y, 0.2);
        assert!(q.release(0.25, true).is_empty());
        assert_eq!(q.release(0.251, true), vec![(1, Vec3::X), (2, Vec3::Y)]);
        q.frame.live = true;
        q.push(3, Vec3::ZERO, 1.);
        q.frame.markers.push(Vec3::Z);
        assert!(q.release(1., false).is_empty());
        assert_eq!(q.release(1., true), vec![(3, Vec3::Z)]);
        q.push(4, Vec3::ZERO, 1.1);
        assert!(q.release(1.1, true).is_empty());
        q.frame.markers.push(Vec3::Y); // distinct authored event, same instance
        assert_eq!(q.release(1.2, true), vec![(4, Vec3::Y)]);
    }
}
