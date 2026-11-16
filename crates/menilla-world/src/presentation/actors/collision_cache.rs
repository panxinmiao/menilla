//! Resident static colliders and the separately invalidated canonical GO overlay.
use crate::runtime::camera::collision::{CollisionWorld, PreparedGoCameraPiece};
use menilla_movement::{BodyGeometry, BodyShape, BodyWorld, collision::PreparedBodyShape};
use myth::prelude::{Affine3A, NodeHandle, Vec3};
use std::{collections::VecDeque, sync::Arc, time::Duration};

#[derive(Clone, Copy, Debug, Default)]
pub struct ClientCollisionStats {
    pub static_body_builds: u64,
    pub dynamic_builds: u64,
    pub go_camera_piece_builds: u64,
    pub go_camera_piece_reuses: u64,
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
    pub geometry: BodyGeometry,
    pub ground: Arc<Vec<[Vec3; 3]>>,
    pub world: Arc<BodyWorld>,
    pub ground_query: Arc<menilla_assets::source_wmo_portal::SourceGroundQuery>,
}
#[derive(Default)]
pub(super) struct DynamicBodies {
    pub revision: u64,
    pub ground: Arc<Vec<[Vec3; 3]>>,
    pub records: Vec<GoCollisionRecord>,
}
#[derive(PartialEq)]
pub(super) struct GoCollisionKey {
    pub guid: u64,
    pub entity: NodeHandle,
    pub root: NodeHandle,
    pub model: String,
    pub world: Affine3A,
}
pub(super) struct GoCollisionRecord {
    pub key: GoCollisionKey,
    pub shape: Option<BodyShape>,
    pub ground: Arc<Vec<[Vec3; 3]>>,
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
