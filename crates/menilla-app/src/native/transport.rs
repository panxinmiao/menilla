//! Transport paths and their source clock, adapted from `benilla-app/src/transport.rs`
//! at upstream `63167449d89a65dfc4f62400cacb1bbf54d9f1ff`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Samples stay in WoW coordinates. The native host owns publishing poses,
//! deck collision, passenger movement, animation playback and worldport handling.

use benilla_formats::{
    elevator_period_ms, elevator_sample, load_elevator_paths, load_taxi_path_nodes, Chain,
    ElevatorKeyframe, ElevatorPaths, ShipAnim, TaxiPathNodes, TransportSample, TransportTimetable,
};
use menilla_session::world::motion::{ObjectPose, TransportAnchor};
use std::{collections::HashMap, sync::Arc, time::Instant};

#[derive(Default)]
pub(super) struct TransportCatalog {
    taxi_nodes: Option<TaxiPathNodes>,
    // The source shares successful and failed builds by taxi path ID.
    timetables: HashMap<u32, Option<Arc<TransportTimetable>>>,
    elevator_paths: Option<ElevatorPaths>,
    lift_frames: HashMap<u32, Arc<Vec<ElevatorKeyframe>>>,
}

impl TransportCatalog {
    pub(super) fn load(chain: &mut Chain) -> Self {
        let taxi_nodes = match load_taxi_path_nodes(chain) {
            Ok(nodes) => Some(nodes),
            Err(error) => {
                log::warn!("taxi path nodes unavailable, transports stay put: {error:#}");
                None
            }
        };
        let elevator_paths = match load_elevator_paths(chain) {
            Ok(paths) => Some(paths),
            Err(error) => {
                log::warn!("TransportAnimation unavailable, lifts stay put: {error:#}");
                None
            }
        };
        Self {
            taxi_nodes,
            elevator_paths,
            ..Self::default()
        }
    }

    pub(super) fn ship(
        &mut self,
        taxi_path_id: u32,
        move_speed: u32,
        accel_rate: u32,
    ) -> Option<TransportDrive> {
        let nodes = self.taxi_nodes.as_ref()?;
        let timetable = self
            .timetables
            .entry(taxi_path_id)
            .or_insert_with(|| {
                let timetable = nodes
                    .path(taxi_path_id)
                    .and_then(|path| TransportTimetable::build(path, move_speed, accel_rate));
                if timetable.is_none() {
                    log::warn!("transport: taxi path {taxi_path_id} timetable build failed");
                }
                timetable.map(Arc::new)
            })
            .clone()?;
        Some(TransportDrive(Drive::Taxi(timetable, taxi_path_id)))
    }

    /// Rebase the destination scene near the authored route without requesting terrain.
    pub(super) fn ship_scene_origin(&self, drive: &TransportDrive, map: u32) -> Option<[f32; 3]> {
        let Drive::Taxi(_, path) = drive.0 else {
            return None;
        };
        self.taxi_nodes
            .as_ref()?
            .path(path)?
            .iter()
            .find(|node| node.map_id == map)
            .map(|node| node.pos)
    }

    /// Seed from the original create pose and wire rotation for this lift.
    pub(super) fn lift(
        &mut self,
        entry: u32,
        spawn: ObjectPose,
        rotation: Option<[f32; 4]>,
    ) -> Option<TransportDrive> {
        let path = self.elevator_paths.as_ref()?.entry(entry)?;
        let frames = self
            .lift_frames
            .entry(entry)
            .or_insert_with(|| Arc::new(path.to_vec()))
            .clone();
        Some(TransportDrive(Drive::Lift(Lift::new(
            frames, spawn, rotation,
        ))))
    }
}

pub(super) struct TransportDrive(Drive);

enum Drive {
    Taxi(Arc<TransportTimetable>, u32),
    Lift(Lift),
}

struct Lift {
    frames: Arc<Vec<ElevatorKeyframe>>,
    period_ms: u32,
    base_pos: [f32; 3],
    rotation: [f32; 4],
    yaw: f32,
}

impl Lift {
    fn new(
        frames: Arc<Vec<ElevatorKeyframe>>,
        spawn: ObjectPose,
        rotation: Option<[f32; 4]>,
    ) -> Self {
        Self {
            period_ms: elevator_period_ms(&frames),
            frames,
            base_pos: spawn.position,
            rotation: rotation.unwrap_or_else(|| yaw_rotation(spawn.orientation)),
            yaw: spawn.orientation,
        }
    }
}

impl TransportDrive {
    pub(super) fn taxi_path_id(&self) -> Option<u32> {
        match self.0 {
            Drive::Taxi(_, path) => Some(path),
            Drive::Lift(_) => None,
        }
    }

    pub(super) fn period_ms(&self) -> u32 {
        match &self.0 {
            Drive::Taxi(timetable, _) => timetable.period_ms,
            Drive::Lift(lift) => lift.period_ms,
        }
    }

    /// Only ships can retain an existing deck across a worldport. The server
    /// re-sends the destination's lifts, and a lift always samples on the viewer's map.
    pub(super) fn touches_map(&self, map_id: u32) -> bool {
        match &self.0 {
            Drive::Taxi(timetable, _) => timetable.touches_map(map_id),
            Drive::Lift(_) => false,
        }
    }

    pub(super) fn sample_at(
        &self,
        anchor: TransportAnchor,
        now: Instant,
        current_map: u32,
    ) -> TransportSample {
        let cycle_ms = (anchor.progress(now) % u64::from(self.period_ms().max(1))) as u32;
        match &self.0 {
            Drive::Taxi(timetable, _) => timetable.sample(cycle_ms),
            Drive::Lift(lift) => {
                let (pos, moving) =
                    elevator_sample(&lift.frames, lift.base_pos, lift.rotation, cycle_ms);
                TransportSample {
                    leg: 0,
                    map: current_map,
                    pos,
                    heading: lift.yaw,
                    anim: if moving {
                        ShipAnim::Cruise
                    } else {
                        ShipAnim::Stand
                    },
                }
            }
        }
    }
}

fn yaw_rotation(yaw: f32) -> [f32; 4] {
    let (sine, cosine) = (yaw * 0.5).sin_cos();
    [0.0, 0.0, sine, cosine]
}

/// A ship's off-map sample still identifies its leg. The source leaves the
/// last published pose alone until the timetable returns to the viewer's map.
pub(super) fn pose_on_map(sample: TransportSample, current_map: u32) -> Option<ObjectPose> {
    (sample.map == current_map).then_some(ObjectPose {
        position: sample.pos,
        orientation: sample.heading,
        pitch: 0.0,
        bank: 0.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::TaxiPathNode;
    use std::{f32::consts::FRAC_PI_2, time::Duration};

    #[test]
    fn ship_samples_the_route_and_skips_off_map_pose_publication() {
        // Like the source's two-leg fixture, each straight leg has five nodes.
        let nodes = (0..10).map(|i: u32| {
            let map_id = i / 5;
            TaxiPathNode {
                id: i,
                path_id: 1,
                node_index: i,
                map_id,
                pos: [(map_id * 1000 + (i % 5) * 100) as f32, 0.0, 0.0],
                flags: u32::from(i == 4),
                delay: 0,
            }
        });
        let mut catalog = TransportCatalog {
            taxi_nodes: Some(TaxiPathNodes::from_rows(nodes)),
            ..TransportCatalog::default()
        };
        let ship = catalog.ship(1, 30, 1).expect("two legs build");
        let now = Instant::now();
        let anchor = TransportAnchor {
            progress_ms: 0,
            at: now,
        };
        let initial = ship.sample_at(anchor, now, 0);
        assert_eq!((initial.leg, initial.map), (0, 0));
        assert_eq!(pose_on_map(initial, 0).unwrap().position, initial.pos);
        let end = ship.sample_at(
            anchor,
            now + Duration::from_millis(u64::from(ship.period_ms() - 1)),
            0,
        );
        assert_eq!((end.leg, end.map), (1, 1));
        assert!(end.pos[0] > 1000.0);
        assert_eq!(pose_on_map(end, 0), None);
        assert_eq!(pose_on_map(end, 1).unwrap().orientation, end.heading);
        assert_eq!(
            ship.sample_at(
                anchor,
                now + Duration::from_millis(u64::from(ship.period_ms())),
                0,
            ),
            initial
        );
        assert!(ship.touches_map(0) && ship.touches_map(1) && !ship.touches_map(2));
        let shared = catalog.ship(1, 50, 1).unwrap();
        assert_eq!(shared.period_ms(), ship.period_ms());
        assert!(catalog.ship(2, 30, 1).is_none());
    }

    #[test]
    fn lift_uses_spawn_rotation_and_the_server_clock() {
        let frames = Arc::new(vec![
            ElevatorKeyframe {
                time_ms: 0,
                pos: [0.0, 0.0, 0.0],
            },
            ElevatorKeyframe {
                time_ms: 1000,
                pos: [0.0, 0.0, 0.0],
            },
            ElevatorKeyframe {
                time_ms: 2000,
                pos: [4.0, 0.0, 0.0],
            },
            ElevatorKeyframe {
                time_ms: 3000,
                pos: [0.0, 0.0, 0.0],
            },
        ]);
        let spawn = ObjectPose {
            position: [100.0, 200.0, 10.0],
            orientation: FRAC_PI_2,
            pitch: 0.0,
            bank: 0.0,
        };
        let lift = TransportDrive(Drive::Lift(Lift::new(frames.clone(), spawn, None)));
        let now = Instant::now();
        let anchor = TransportAnchor {
            progress_ms: 1300,
            at: now,
        };
        let moved_at = now + Duration::from_millis(200);
        let moving = lift.sample_at(anchor, moved_at, 3);
        assert_eq!((moving.leg, moving.map), (0, 3));
        assert!((moving.pos[0] - 100.0).abs() < 0.0001);
        assert!((moving.pos[1] - 202.0).abs() < 0.0001);
        assert_eq!(moving.pos[2], 10.0);
        assert_eq!(moving.heading, spawn.orientation);
        assert_eq!(moving.anim, ShipAnim::Cruise);
        let stopped = lift.sample_at(anchor, now + Duration::from_millis(2200), 7);
        assert_eq!(stopped.pos, spawn.position);
        assert_eq!(stopped.map, 7);
        assert_eq!(stopped.anim, ShipAnim::Stand);
        assert!(!lift.touches_map(7));

        let authored = [0.0, 0.0, 0.0, 1.0];
        let authored_lift = TransportDrive(Drive::Lift(Lift::new(frames, spawn, Some(authored))));
        let moving = authored_lift.sample_at(anchor, moved_at, 3);
        assert_eq!(moving.pos, [102.0, 200.0, 10.0]);
        assert_eq!(moving.heading, spawn.orientation);
        assert!(TransportCatalog::default().lift(1, spawn, None).is_none());
    }
}
