//! Immutable resident collision preparation for the existing tile demand worker.
use super::{append_triangles, node_world, DynamicBodies, StaticBody};
use super::cache::{PreparedBodyOverlay, prepare_body_overlay};
use crate::{runtime::camera::collision::CollisionWorld, WorldView};
use anyhow::{ensure, Context, Result};
use benilla_formats::{Chain, CollisionMesh};
use menilla_assets::{
    environment_data::RegionEnvironment, scene::PreparedWmo, source_wmo_portal::SourceGroundQuery,
};
use menilla_movement::BodyShape;
use myth::prelude::*;
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

struct Source {
    path: String,
    world: Affine3A,
    wmo: Option<Arc<PreparedWmo>>,
    walking: bool,
}

/// Scene transforms are read by their owner; archive hull reads and all query
/// construction use this owned snapshot on the existing residency worker.
pub(crate) struct StaticCollisionInputs {
    scene: myth::assets::SceneHandle,
    epoch: u64,
    origin: Vec3,
    one_object: bool,
    readiness: menilla_movement::GatherReadiness,
    generation: u64,
    sources: Vec<Source>,
    dynamic: Option<DynamicBodies>,
}

pub(crate) struct PreparedStaticCollision {
    scene: myth::assets::SceneHandle,
    epoch: u64,
    source: Arc<RegionEnvironment>,
    body: StaticBody,
    camera: Arc<CollisionWorld>,
    body_prepare: Duration,
    camera_prepare: Duration,
    overlay: Option<PreparedStaticOverlay>,
}
/// The original canonical GO owners plus the same ordered Binned assembly.
/// Kept whole so a stale result can use the existing query-retirement lane.
pub(crate) struct PreparedStaticOverlay {
    dynamic: DynamicBodies,
    prepared: PreparedBodyOverlay,
}

impl StaticCollisionInputs {
    pub(crate) fn prepare(
        self,
        chain: &mut Chain,
        source: Arc<RegionEnvironment>,
    ) -> Result<PreparedStaticCollision> {
        let started = Instant::now();
        let mut meshes = BTreeMap::<String, CollisionMesh>::new();
        let mut shapes = Vec::new();
        let mut ground = Vec::new();
        let mut camera_faces = Vec::new();
        let mut body_faces = Vec::new();
        for placement in self.sources {
            let key = placement.path.to_ascii_lowercase();
            let (camera, physical) = if let Some(wmo) = placement.wmo.as_ref() {
                (&wmo.camera, &wmo.physical)
            } else {
                if !meshes.contains_key(&key) {
                    meshes.insert(
                        key.clone(),
                        benilla_formats::load_m2_collision_hull(chain, &placement.path)?,
                    );
                }
                let mesh = &meshes[&key];
                (mesh, mesh)
            };
            append_triangles(camera, placement.world, &mut camera_faces);
            if placement.wmo.is_none() {
                append_triangles(physical, placement.world, &mut body_faces);
            }
            if !placement.walking || physical.is_empty() {
                continue;
            }
            let points = physical
                .positions
                .iter()
                .map(|point| {
                    placement
                        .world
                        .transform_point3(menilla_assets::wow_to_myth(*point))
                        .to_array()
                })
                .collect::<Vec<_>>();
            ensure!(
                points.iter().flatten().all(|value| value.is_finite()),
                "nonfinite resident physical hull {}",
                placement.path
            );
            let triangles = physical
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|triangle| triangle.map(|index| points[index as usize]))
                .collect::<Vec<_>>();
            ground.extend(
                triangles
                    .iter()
                    .map(|triangle| triangle.map(|point| Vec3::from(point) + self.origin)),
            );
            shapes.push(if placement.wmo.is_some() {
                BodyShape::Triangles(triangles.into())
            } else {
                BodyShape::ConvexHull(points.into())
            });
        }
        let geometry = menilla_assets::scene::movement::prepare_geometry(
            &source,
            self.origin.to_array(),
            self.one_object,
            shapes,
        )?;
        let world = Arc::new(menilla_movement::BodyWorld::new(&geometry)?
            .with_gather_readiness(self.readiness, self.generation));
        let resident_ground = Arc::new(SourceGroundQuery::with_body_hulls(source.clone(), &[]));
        let ground_query = SourceGroundQuery::with_body_overlay(resident_ground, &ground);
        let body = StaticBody {
            geometry: Arc::new(geometry),
            ground: ground.into(),
            world,
            ground_query,
        };
        let body_prepare = started.elapsed();
        let started = Instant::now();
        let camera = Arc::new(CollisionWorld::from_environment(
            Some(&source),
            self.origin,
            &camera_faces,
            &body_faces,
        )?);
        let camera_prepare = started.elapsed();
        let overlay = self
            .dynamic
            .map(|mut dynamic| {
                let prepared = prepare_body_overlay(&body, &mut dynamic, self.origin)?;
                Ok::<_, anyhow::Error>(PreparedStaticOverlay { dynamic, prepared })
            })
            .transpose()?;
        Ok(PreparedStaticCollision {
            scene: self.scene,
            epoch: self.epoch,
            source,
            body,
            camera,
            body_prepare,
            camera_prepare,
            overlay,
        })
    }
}

impl WorldView {
    /// Reuse only already prepared GO owners whose complete canonical keys
    /// still match this scene. Static changes also advance collision_revision,
    /// so the old aggregate revision alone cannot qualify this snapshot.
    fn current_go_collision_snapshot(&self, engine: &Engine) -> Option<DynamicBodies> {
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let cache = self.client_collision_parts.borrow();
        let mut records = cache.dynamic.records.iter();
        for (key, _, pose) in self.client_go_collision_sources(scene) {
            let record = records.next()?;
            if record.key != key || record.pose != pose {
                return None;
            }
        }
        if records.next().is_some() { return None; }
        let mut dynamic = cache.dynamic.clone();
        dynamic.revision = self.collision_revision;
        Some(dynamic)
    }

    pub(crate) fn client_static_collision_inputs(
        &self,
        engine: &Engine,
    ) -> Result<crate::presentation::actors::StaticCollisionInputs> {
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("resident collision scene removed")?;
        let mut sources = Vec::new();
        for (&(wmo, _), placement) in &self.placements {
            let mut placed = Vec::new();
            if wmo {
                placed.push((
                    placement.root,
                    self.models[&placement.model_keys[0]].model.path.clone(),
                    false,
                ));
            }
            placed.extend(
                placement
                    .colliders
                    .iter()
                    .map(|(node, path)| (*node, path.clone(), true)),
            );
            for (node, path, walking) in placed {
                let Some(world) = node_world(scene, node) else {
                    continue;
                };
                let key = path.to_ascii_lowercase();
                let wmo = if key.ends_with(".wmo") {
                    Some(
                        self.wmo_sources
                            .get(&key)
                            .context("resident WMO physical source missing")?
                            .clone(),
                    )
                } else {
                    None
                };
                sources.push(Source {
                    path,
                    world,
                    wmo,
                    walking,
                });
            }
        }
        Ok(StaticCollisionInputs {
            scene: self.scene_handle,
            epoch: self.client_static_collision_revision,
            origin: self.origin,
            one_object: self.map_tiles.is_none(),
            readiness: self.gather_readiness.clone(),
            generation: self.gather_readiness.generation(),
            sources,
            dynamic: self.current_go_collision_snapshot(engine),
        })
    }

    fn accepts_static_collision(&self, prepared: &PreparedStaticCollision) -> bool {
        prepared.scene == self.scene_handle
            && prepared.epoch == self.client_static_collision_revision
            && self.rooms.shared_source_snapshot()
                .is_some_and(|source| Arc::ptr_eq(&source, &prepared.source))
    }

    /// The source, rooms and static collision are one streamed publication.
    pub(crate) fn publish_stream_rooms_and_collision(
        &mut self,
        rooms: crate::interior::PreparedRoomRebuild,
        mut collision: PreparedStaticCollision,
    ) -> bool {
        if !self.rooms.accepts_rebuild(&rooms) || !self.accepts_static_collision(&collision) {
            if let Some(overlay) = collision.overlay.take() {
                self.retire_prepared_collision_overlay(overlay);
            }
            return false;
        }
        assert!(self.rooms.publish_rebuild(rooms));
        assert!(self.publish_client_static_collision(collision));
        true
    }

    /// The new room source and physical queries become authoritative together.
    /// GO changes remain a separate overlay over this prepared static base.
    pub(crate) fn publish_client_static_collision(
        &mut self,
        mut prepared: PreparedStaticCollision,
    ) -> bool {
        let overlay = prepared.overlay.take();
        if !self.accepts_static_collision(&prepared) {
            if let Some(overlay) = overlay {
                self.retire_prepared_collision_overlay(overlay);
            }
            return false;
        }
        let (overlay, retired) = match overlay {
            Some(overlay) if overlay.dynamic.revision == self.collision_revision => (Some(overlay), None),
            Some(stale) => (None, Some(stale)),
            None => (None, None),
        };
        let mut cache = self.client_collision_parts.borrow_mut();
        let (ground, positioned) = if overlay.is_none() && cache.dynamic.revision == self.collision_revision {
            (cache.dynamic.ground.clone(), cache.dynamic.positioned_ground.clone())
        } else {
            (Arc::default(), Arc::default())
        };
        self.collision_revision = self.collision_revision.wrapping_add(1);
        self.client_static_collision_revision =
            self.client_static_collision_revision.wrapping_add(1);
        cache.seat_epoch(self.client_static_collision_revision);
        cache.body = Some(prepared.body);
        cache.camera = Some(prepared.camera);
        cache.stats.static_body_builds += 1;
        cache.stats.static_camera_builds += 1;
        cache.stats.static_body_prepare = prepared.body_prepare;
        cache.stats.static_camera_prepare = prepared.camera_prepare;
        if let Some(mut overlay) = overlay {
            overlay.dynamic.revision = self.collision_revision;
            cache.stats.go_camera_piece_reuses += overlay.dynamic.records.len() as u64;
            cache.stats.geometry_clone = overlay.prepared.geometry_clone;
            cache.stats.prepared_overlay = overlay.prepared.prepared_overlay;
            let started = Instant::now();
            self.rooms.publish_prepared_ground_overlay(
                cache.body.as_ref().unwrap().ground.clone(),
                overlay.dynamic.ground.clone(),
                overlay.dynamic.positioned_ground.clone(),
                overlay.prepared.ground_query,
            );
            cache.stats.ground_publication = overlay.prepared.ground_prepare + started.elapsed();
            cache.dynamic = overlay.dynamic;
            cache.prepared = Some(overlay.prepared.world);
            self.collision_ready_revision = Some(self.collision_revision);
        } else {
            // A moving GO may invalidate the worker's dynamic snapshot while
            // the static work is still valid. Seat the latest ground overlay
            // over the new terrain; the next body refresh rebuilds support IDs.
            let base = cache.body.as_ref().unwrap();
            let query = SourceGroundQuery::with_body_overlay(base.ground_query.clone(), &ground);
            let query = SourceGroundQuery::with_positioned_body_overlay(
                query,
                positioned.iter().cloned(),
            );
            self.rooms.publish_prepared_ground_overlay(base.ground.clone(), ground, positioned, query);
        }
        drop(cache);
        if let Some(retired) = retired {
            self.retire_prepared_collision_overlay(retired);
        }
        true
    }
}
