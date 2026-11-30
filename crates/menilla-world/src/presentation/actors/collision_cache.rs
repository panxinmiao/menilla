//! Resident static colliders and the separately invalidated canonical GO overlay.
use crate::{
    interior::PositionedGroundPiece,
    runtime::camera::collision::{CollisionWorld, PreparedGoCameraPiece},
};
use menilla_assets::source_wmo_portal::{PreparedGroundPiece, SourceGroundQuery};
use menilla_movement::{
    collision::{BodyPose, PreparedBodyShape},
    BodyGeometry, BodyMesh, BodyShape, BodyWorld,
};
use myth::prelude::{Affine3A, NodeHandle, Quat, Vec3};
use std::{borrow::Cow, collections::VecDeque, sync::Arc, time::Duration};

#[derive(Clone, Copy, Debug, Default)]
pub struct ClientCollisionStats {
    pub static_body_builds: u64,
    pub dynamic_builds: u64,
    pub go_camera_piece_builds: u64,
    pub go_camera_piece_reuses: u64,
    pub go_collision_pose_updates: u64,
    pub go_collision_parallel_pieces: u64,
    pub static_camera_builds: u64,
    pub go_creates: u64,
    pub go_moves: u64,
    pub go_scales: u64,
    pub go_removes: u64,
    pub static_body_prepare: Duration,
    pub dynamic_prepare: Duration,
    pub static_camera_prepare: Duration,
    pub dynamic_camera_prepare: Duration,
    pub geometry_clone: Duration,
    pub prepared_overlay: Duration,
    pub ground_publication: Duration,
}
pub(super) struct StaticBody {
    pub geometry: Arc<BodyGeometry>,
    pub ground: Arc<Vec<[Vec3; 3]>>,
    pub world: Arc<BodyWorld>,
    pub ground_query: Arc<menilla_assets::source_wmo_portal::SourceGroundQuery>,
}
#[derive(Clone, Default)]
pub(super) struct DynamicBodies {
    pub revision: u64,
    pub ground: Arc<Vec<[Vec3; 3]>>,
    pub positioned_ground: Arc<[PositionedGroundPiece]>,
    pub records: Vec<GoCollisionRecord>,
    shapes: Option<Arc<OverlayShapes>>,
}

/// The ordered hulls and support owners stay installed while the carriers move.
struct OverlayShapes {
    first_mesh: usize,
    meshes: Vec<BodyMesh>,
    pins: Vec<PreparedBodyShape>,
    support_guids: Vec<u64>,
}

impl DynamicBodies {
    pub(super) fn support_guid(&self, mesh: usize) -> Option<u64> {
        self.shapes.as_ref()?.support_guids.get(mesh).copied()
    }

    pub(super) fn refresh_poses(
        &mut self,
        sources: &[(GoCollisionKey<'_>, &str, Option<GoCollisionPose>)],
        stats: &mut ClientCollisionStats,
    ) -> bool {
        if self.records.len() != sources.len()
            || !self.records.iter().zip(sources).all(|(record, (key, _, _))| record.key == *key)
        {
            return false;
        }
        for (record, (_, _, pose)) in self.records.iter_mut().zip(sources) {
            stats.go_collision_pose_updates += u64::from(record.pose != *pose);
            record.pose = *pose;
        }
        stats.go_camera_piece_reuses += sources.len() as u64;
        true
    }

    fn prepare_shapes(&mut self, first_mesh: usize) -> anyhow::Result<()> {
        if self.shapes.as_ref().is_some_and(|s| s.first_mesh == first_mesh) {
            return Ok(());
        }
        let mut meshes = Vec::new();
        let mut support_guids = Vec::new();
        for record in &self.records {
            if let Some(shape) = &record.shape {
                meshes.push(BodyMesh {
                    source_id: (first_mesh + meshes.len()) as u64,
                    audience: menilla_movement::BodyAudience::M2,
                    shape: shape.clone(),
                });
                support_guids.push(record.key.guid);
            }
        }
        let owners = self.records.iter().filter(|record| record.shape.is_some());
        let pins = PreparedBodyShape::for_meshes(
            meshes.iter().zip(owners.map(|record| record.body_pin.as_ref())),
        )?;
        for (owner, pin) in self.records.iter_mut().filter(|record| record.shape.is_some()).zip(&pins) {
            owner.body_pin = Some(pin.clone());
        }
        self.shapes = Some(Arc::new(OverlayShapes {
            first_mesh,
            meshes,
            pins,
            support_guids,
        }));
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn shares_shapes(&self, other: &Self) -> bool {
        self.shapes.as_ref().zip(other.shapes.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }
}
#[derive(Clone, PartialEq)]
pub(super) struct GoCollisionKey<'a> {
    pub guid: u64,
    /// Zero is the GameObject's body. Its authored MODD indices follow it.
    pub part: usize,
    pub entity: NodeHandle,
    pub root: NodeHandle,
    pub model: Cow<'a, str>,
    pub shape_transform: Affine3A,
    pub positioned: bool,
}
impl GoCollisionKey<'_> {
    pub fn order(&self) -> (u64, usize) {
        (self.guid, self.part)
    }

    pub fn into_owned(self) -> GoCollisionKey<'static> {
        GoCollisionKey { model: Cow::Owned(self.model.into_owned()), ..self }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct GoCollisionPose {
    pub rotation: Quat,
    pub translation: Vec3,
}
impl GoCollisionPose {
    fn body(self) -> BodyPose {
        BodyPose {
            translation: self.translation.to_array(),
            rotation: self.rotation.to_array(),
        }
    }

    pub(super) fn absolute(self, origin: Vec3) -> Affine3A {
        Affine3A::from_rotation_translation(self.rotation, self.translation + origin)
    }
}
#[derive(Clone)]
pub(super) struct GoCollisionRecord {
    pub key: GoCollisionKey<'static>,
    pub pose: Option<GoCollisionPose>,
    pub shape: Option<BodyShape>,
    pub ground: Arc<Vec<[Vec3; 3]>>,
    pub ground_piece: Option<Arc<PreparedGroundPiece>>,
    pub camera: Arc<PreparedGoCameraPiece>,
    pub body_pin: Option<PreparedBodyShape>,
}
#[derive(Default)]
pub(crate) struct ClientCollisionCache {
    pub(super) epoch: u64,
    pub(super) body: Option<StaticBody>,
    pub(super) camera: Option<Arc<CollisionWorld>>,
    pub(super) dynamic: DynamicBodies,
    pub(super) prepared: Option<Arc<BodyWorld>>,
    pub(super) stats: ClientCollisionStats,
    pub(super) changes: VecDeque<(u64, u64, &'static str)>,
}
impl ClientCollisionCache {
    pub(super) fn seat_epoch(&mut self, epoch: u64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.body = None;
            self.camera = None;
            // Static replacement invalidates the assembled overlay, not the
            // unchanged GO owners. The next revision still checks every
            // canonical key before reusing its prepared shape and body pin.
            self.dynamic = DynamicBodies {
                records: std::mem::take(&mut self.dynamic.records),
                ..Default::default()
            };
            self.prepared = None;
        }
    }
    pub(super) fn note(&mut self, revision: u64, guid: u64, cause: &'static str) {
        match cause {
            "create" => self.stats.go_creates += 1,
            "move" => self.stats.go_moves += 1,
            "scale" => self.stats.go_scales += 1,
            "remove" => self.stats.go_removes += 1,
            _ => {}
        }
        if self.changes.len() == 32 {
            self.changes.pop_front();
        }
        self.changes.push_back((revision, guid, cause));
    }
}

/// The same ordered assembly is used by the synchronous fallback and the
/// residency worker. Shape pins, body IDs and the Binned tree input stay equal.
pub(super) struct PreparedBodyOverlay {
    pub world: Arc<BodyWorld>,
    pub ground_query: Arc<menilla_assets::source_wmo_portal::SourceGroundQuery>,
    pub geometry_clone: Duration,
    pub prepared_overlay: Duration,
    pub ground_prepare: Duration,
}
pub(super) fn prepare_body_overlay(
    base: &StaticBody,
    dynamic: &mut DynamicBodies,
    origin: Vec3,
) -> anyhow::Result<PreparedBodyOverlay> {
    let started = std::time::Instant::now();
    dynamic.prepare_shapes(base.geometry.meshes.len())?;
    let shapes = dynamic.shapes.as_ref().expect("prepared overlay shapes");
    let poses: Vec<_> = dynamic.records.iter()
        .filter(|record| record.shape.is_some())
        .map(|record| record.pose.map(GoCollisionPose::body))
        .collect();
    let geometry_clone = started.elapsed();
    let started = std::time::Instant::now();
    let world = BodyWorld::with_positioned_appended(&base.world, &shapes.meshes, &shapes.pins, &poses)?;
    let prepared_overlay = started.elapsed();
    let started = std::time::Instant::now();
    let ground_query = if dynamic.records.iter().any(|record| record.pose.is_some()) {
        dynamic.ground = Arc::default();
        dynamic.positioned_ground = dynamic
            .records
            .iter_mut()
            .map(|record| {
                let transform = record
                    .pose
                    .map_or(Affine3A::IDENTITY, |pose| pose.absolute(origin));
                let piece = record
                    .ground_piece
                    .get_or_insert_with(|| Arc::new(PreparedGroundPiece::new(&record.ground)));
                (piece.clone(), transform)
            })
            .collect();
        SourceGroundQuery::with_positioned_body_overlay(
            base.ground_query.clone(),
            dynamic.positioned_ground.iter().cloned(),
        )
    } else {
        dynamic.positioned_ground = Arc::default();
        dynamic.ground = Arc::new(
            dynamic
                .records
                .iter()
                .flat_map(|record| record.ground.iter().copied())
                .collect(),
        );
        SourceGroundQuery::with_body_overlay(base.ground_query.clone(), &dynamic.ground)
    };
    Ok(PreparedBodyOverlay {
        world,
        ground_query,
        geometry_clone,
        prepared_overlay,
        ground_prepare: started.elapsed(),
    })
}
