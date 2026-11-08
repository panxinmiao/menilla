//! Source model-marker routing and ambient-emitter ownership, independent of a game or mixer.
//!
//! The producer supplies actual animation crossings and their sampled bone world point. This
//! module owns no animation timer. `$FSD`, combat, spell and emote dispatch remain the caller's
//! separate source lanes. Pool state/order follows pinned benilla `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`
//! `benilla-app/src/sound/{anim_events,emitter_pool}.rs`.
pub mod bark;
pub mod body_events;
#[cfg(all(feature = "audio", target_arch = "wasm32"))]
pub mod browser;
pub mod combat;
pub mod contact;
pub mod emitter_pool;
pub mod footsteps;
pub mod gameobject;
#[cfg(any(feature = "ui", feature = "audio"))]
pub mod host;
pub mod kit;
#[cfg(feature = "audio")]
pub mod music;
pub mod music_schedule;
pub mod rooms;
pub mod space;
pub mod spell;
#[cfg(feature = "audio")]
pub mod stream_source;
pub mod variation;

use anyhow::Result;
pub use emitter_pool::{AmbientEmitterPool, Output};
use myth::prelude::Vec3;
use std::collections::{BTreeMap, HashMap};

/// One marker crossing emitted by a live source model host. `owner` is a stable, namespaced
/// identity including instance generation and body/item/placed-model lane where applicable.
#[derive(Clone, Debug)]
pub struct SourceSoundEvent {
    pub owner: String,
    pub ident: [u8; 4],
    pub kit: u32,
    pub position: [f32; 3],
}

/// Source emitter lifecycle shared by the viewer and game consumers. Output owns only actual
/// voices/devices; model hosts own event sampling and the complete live-owner set.
#[derive(Default)]
pub struct ModelSoundRuntime {
    pool: AmbientEmitterPool,
    owners: HashMap<String, u64>,
    next: u64,
    markers: u64,
    one_shots: u64,
    loop_starts: u64,
    loop_ends: u64,
    gameobject_markers: u64,
    gameobject_loops: u64,
    by_ident: BTreeMap<String, u64>,
    by_kit: BTreeMap<u32, u64>,
}

impl ModelSoundRuntime {
    /// Run after the engine sampled the pose, even when no marker crossed. `dt` is the free
    /// frame clock: source orphan fades keep advancing while model animation is paused.
    /// Dead-owner release precedes marker routing, backend cutoff and the ascending pool pump.
    pub fn sync(
        &mut self,
        events: impl IntoIterator<Item = SourceSoundEvent>,
        live: &[String],
        dt: f32,
        listener: Vec3,
        output: &mut impl Output,
    ) -> Result<()> {
        self.owners.retain(|owner, id| {
            if live.contains(owner) {
                true
            } else {
                self.pool.release(*id);
                false
            }
        });
        let mut failure = None;
        for marker in events {
            if gameobject::event_slot(&marker.ident).is_none()
                && !matches!(&marker.ident, b"$DSL" | b"$DSE" | b"$SND" | b"$DSO")
            {
                continue;
            }
            self.markers += 1;
            *self
                .by_ident
                .entry(String::from_utf8_lossy(&marker.ident).into_owned())
                .or_default() += 1;
            *self.by_kit.entry(marker.kit).or_default() += 1;
            let owner = *self.owners.entry(marker.owner).or_insert_with(|| {
                self.next += 1;
                self.next
            });
            match &marker.ident {
                ident if gameobject::event_slot(ident).is_some() && marker.kit != 0 => {
                    self.gameobject_markers += 1;
                    if output.kit_looping(marker.kit) {
                        self.gameobject_loops += 1;
                        self.pool
                            .register(owner, marker.kit, marker.position.into(), listener);
                    } else {
                        self.one_shots += 1;
                        if let Err(error) = output.one_shot(marker.kit, marker.position.into()) {
                            failure = Some(error);
                        }
                    }
                }
                b"$DSL" if marker.kit != 0 => {
                    self.loop_starts += 1;
                    self.pool
                        .register(owner, marker.kit, marker.position.into(), listener);
                }
                b"$DSE" => {
                    self.loop_ends += 1;
                    self.pool.release(owner);
                }
                b"$SND" | b"$DSO" if marker.kit != 0 => {
                    self.one_shots += 1;
                    if let Err(error) = output.one_shot(marker.kit, marker.position.into()) {
                        failure = Some(error);
                    }
                }
                _ => {}
            }
        }
        output.cull(listener);
        self.pool.pump(dt, listener, output);
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Map replacement releases registrations; the original three-second detached fades
    /// remain alive and are serviced by subsequent `sync` calls with an empty live set.
    pub fn release_all(&mut self) {
        self.pool.release_all();
        self.owners.clear();
    }

    pub fn reset(&mut self) {
        self.release_all();
    }

    pub fn stats(&self) -> serde_json::Value {
        let mut stats = self.pool.stats();
        stats["tracked_model_owners"] = self.owners.len().into();
        stats["source_markers"] = self.markers.into();
        stats["one_shots_dispatched"] = self.one_shots.into();
        stats["dsl_markers"] = self.loop_starts.into();
        stats["dse_markers"] = self.loop_ends.into();
        stats["gameobject_sound_markers"] = self.gameobject_markers.into();
        stats["gameobject_loop_markers"] = self.gameobject_loops.into();
        stats["markers_by_ident"] = serde_json::json!(self.by_ident);
        stats["markers_by_kit"] = serde_json::json!(self.by_kit);
        stats
    }
}
