//! Resident collision publication from the same authored sources as the view.
use crate::WorldView;
use anyhow::{ensure, Context, Result};
use menilla_assets::source_wmo_portal::SourceGroundQuery;
use menilla_movement::{BodyGeometry, BodyShape};
use myth::prelude::*;
use std::sync::Arc;
#[path = "collision_cache.rs"]
mod cache;
pub(crate) use cache::ClientCollisionCache;
pub use cache::ClientCollisionStats;
use cache::{DynamicBodies, GoCollisionKey, GoCollisionRecord, StaticBody};
#[cfg(not(target_arch = "wasm32"))]
#[path = "collision_prepare.rs"]
mod prepare;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use prepare::{PreparedStaticCollision, StaticCollisionInputs};
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "collision_cache_tests.rs"]
mod tests;
impl WorldView {
    pub fn client_collision_revision(&self) -> u64 {
        self.collision_revision
    }
    pub fn client_ground_query(&self) -> Option<Arc<SourceGroundQuery>> {
        (self.collision_ready_revision == Some(self.collision_revision))
            .then(|| self.rooms.ground_query())
            .flatten()
    }
    /// Same physical down-query as the world's ground owner; Y is local Myth
    /// space. A missing authored floor remains absent.
    pub fn client_ground_height(&self, position_wow: [f32; 3]) -> Option<f32> {
        if !position_wow.iter().all(|value| value.is_finite()) {
            return None;
        }
        self.rooms
            .ground_height(menilla_assets::wow_to_myth(position_wow))
            .map(|height| height - self.origin.y)
    }
    /// Resident camera/LOS, walking and water masks stay disjoint. Only the GO
    /// overlay changes on object ingress; resident TriMesh BVHs stay shared.
    pub fn client_camera_collision(
        &self,
        engine: &Engine,
    ) -> Result<crate::runtime::camera::collision::CollisionWorld> {
        ensure!(
            self.collision_ready_revision == Some(self.collision_revision),
            "resident collision publication is stale"
        );
        let base = self.client_static_camera_collision(engine)?;
        let started = std::time::Instant::now();
        let cache = self.client_collision_parts.borrow();
        ensure!(
            cache.dynamic.revision == self.collision_revision,
            "GO collision overlay is stale"
        );
        let world = crate::runtime::camera::collision::CollisionWorld::with_prepared_dynamic(
            base,
            cache
                .dynamic
                .records
                .iter()
                .map(|record| record.camera.clone()),
        );
        drop(cache);
        self.client_collision_parts
            .borrow_mut()
            .stats
            .dynamic_camera_prepare = started.elapsed();
        Ok(world)
    }

    pub(super) fn client_static_camera_collision(
        &self,
        engine: &Engine,
    ) -> Result<Arc<crate::runtime::camera::collision::CollisionWorld>> {
        let mut cache = self.client_collision_parts.borrow_mut();
        cache.seat_epoch(self.client_static_collision_revision);
        if let Some(world) = &cache.camera {
            return Ok(world.clone());
        }
        let started = std::time::Instant::now();
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("camera collision scene removed")?;
        let mut camera = Vec::new();
        let mut body = Vec::new();
        for (&(wmo, _), placement) in &self.placements {
            let mut sources = Vec::new();
            if wmo {
                sources.push((
                    placement.root,
                    self.models[&placement.model_keys[0]].model.path.clone(),
                ));
            }
            sources.extend(placement.colliders.iter().cloned());
            for (node, path) in sources {
                let Some(world) = node_world(scene, node) else {
                    continue;
                };
                let key = path.to_ascii_lowercase();
                let (camera_mesh, body_mesh) = if key.ends_with(".wmo") {
                    let prepared = self
                        .wmo_sources
                        .get(&key)
                        .context("WMO camera faces not resident")?;
                    (&prepared.camera, &prepared.physical)
                } else {
                    let mesh = self
                        .collision_models
                        .get(&key)
                        .context("M2 physical hull not prepared")?;
                    (mesh, mesh)
                };
                append_triangles(camera_mesh, world, &mut camera);
                // Environment supplies WMO walking faces once; M2 support is a
                // separate audience and never enters mouse-world occlusion.
                if !key.ends_with(".wmo") {
                    append_triangles(body_mesh, world, &mut body);
                }
            }
        }
        let world = Arc::new(
            crate::runtime::camera::collision::CollisionWorld::from_environment(
                Some(self.rooms.source()),
                self.origin,
                &camera,
                &body,
            )?,
        );
        cache.stats.static_camera_builds += 1;
        cache.stats.static_camera_prepare = started.elapsed();
        cache.camera = Some(world.clone());
        Ok(world)
    }

    /// Current ADT/WMO walking faces and physical hulls, preserving source mesh
    /// order/IDs. GO changes rebuild only their overlay and cheap publication.
    pub fn client_collision_geometry(&mut self, engine: &Engine) -> Result<BodyGeometry> {
        if let Some((revision, geometry)) = self.client_collision_cache.take() {
            if revision == self.collision_revision {
                return Ok(geometry);
            }
        }
        let mut cache = self.client_collision_parts.take();
        cache.seat_epoch(self.client_static_collision_revision);
        if cache.body.is_none() {
            let started = std::time::Instant::now();
            let placed = self
                .placements
                .values()
                .flat_map(|p| p.colliders.iter().cloned())
                .collect::<Vec<_>>();
            let mut shapes = Vec::new();
            let mut ground = Vec::new();
            for (node, path) in placed {
                if let Some(shape) = self.client_physical_shape(engine, node, &path, &mut ground)? {
                    shapes.push(shape);
                }
            }
            let geometry = menilla_assets::scene::movement::prepare_geometry(
                self.rooms.source(),
                self.origin.to_array(),
                self.map_tiles.is_none(),
                shapes,
            )?;
            let world = Arc::new(menilla_movement::BodyWorld::new(&geometry)?);
            let resident_ground = self
                .rooms
                .ground_query()
                .context("resident ground query absent")?;
            let ground_query = SourceGroundQuery::with_body_overlay(
                Arc::new(resident_ground.without_body_hulls()),
                &ground,
            );
            cache.body = Some(StaticBody {
                geometry,
                ground: ground.into(),
                world,
                ground_query,
            });
            cache.stats.static_body_builds += 1;
            cache.stats.static_body_prepare = started.elapsed();
        }
        if cache.dynamic.revision != self.collision_revision {
            let started = std::time::Instant::now();
            let mut previous = std::mem::take(&mut cache.dynamic.records)
                .into_iter()
                .peekable();
            let mut dynamic = DynamicBodies {
                revision: self.collision_revision,
                ..Default::default()
            };
            let actors = self
                .client_actors
                .actors
                .iter()
                .filter(|(_, a)| a.kind == benilla_protocol::EntityKind::GameObject)
                .filter_map(|(&guid, actor)| {
                    Some((
                        guid,
                        actor.entity,
                        actor.root?,
                        actor.model_key.as_ref()?.clone(),
                        self.models
                            .get(actor.model_key.as_ref()?)?
                            .model
                            .path
                            .clone(),
                    ))
                })
                .collect::<Vec<_>>();
            let mut ground = Vec::new();
            // Both the canonical actor book and this record list are GUID ordered.
            // A root generation, model or exact placed affine change re-prepares
            // only that owner; departed records simply leave the publication.
            for (guid, entity, node, model, path) in actors {
                let scene = engine
                    .scene_manager
                    .get_scene(self.scene_handle)
                    .context("GO collision scene removed")?;
                let Some(world) = node_world(scene, node) else {
                    continue;
                };
                let key = GoCollisionKey {
                    guid,
                    entity,
                    root: node,
                    model,
                    world,
                };
                while previous.peek().is_some_and(|record| record.key.guid < guid) {
                    previous.next();
                }
                let old = if previous
                    .peek()
                    .is_some_and(|record| record.key.guid == guid)
                {
                    previous.next()
                } else {
                    None
                };
                let record = if let Some(record) = old.filter(|record| record.key == key) {
                    cache.stats.go_camera_piece_reuses += 1;
                    record
                } else {
                    let mut go_ground = Vec::new();
                    let shape = self.client_physical_shape(engine, node, &path, &mut go_ground)?;
                    let path_key = path.to_ascii_lowercase();
                    let mesh = if path_key.ends_with(".wmo") {
                        &self
                            .wmo_sources
                            .get(&path_key)
                            .context("GO WMO camera faces not resident")?
                            .camera
                    } else {
                        self.collision_models
                            .get(&path_key)
                            .context("GO physical hull not prepared")?
                    };
                    let mut camera = Vec::new();
                    append_triangles(mesh, world, &mut camera);
                    let body = go_ground
                        .iter()
                        .map(|triangle| triangle.map(|p| p - self.origin))
                        .collect();
                    cache.stats.go_camera_piece_builds += 1;
                    GoCollisionRecord {
                        key,
                        shape,
                        ground: Arc::new(go_ground),
                        body_pin: None,
                        camera: Arc::new(
                            crate::runtime::camera::collision::PreparedGoCameraPiece::new(
                                camera, body,
                            )?,
                        ),
                    }
                };
                ground.extend_from_slice(&record.ground);
                dynamic.records.push(record);
            }
            dynamic.ground = Arc::new(ground);
            cache.dynamic = dynamic;
            cache.stats.dynamic_builds += 1;
            cache.stats.dynamic_prepare = started.elapsed();
        }
        let base = cache.body.as_ref().unwrap();
        let started = std::time::Instant::now();
        let mut geometry = base.geometry.clone();
        for record in &cache.dynamic.records {
            if let Some(shape) = &record.shape {
                geometry.meshes.push(menilla_movement::BodyMesh {
                    source_id: geometry.meshes.len() as u64,
                    audience: menilla_movement::BodyAudience::M2,
                    shape: shape.clone(),
                });
            }
        }
        cache.stats.geometry_clone = started.elapsed();
        let started = std::time::Instant::now();
        let mut pins = Vec::new();
        let mut meshes = geometry.meshes[base.geometry.meshes.len()..].iter();
        for record in &mut cache.dynamic.records {
            if record.shape.is_some() {
                let mesh = meshes.next().expect("one source mesh per physical GO");
                let pin = menilla_movement::collision::PreparedBodyShape::for_mesh(
                    mesh,
                    record.body_pin.as_ref(),
                )?;
                record.body_pin = Some(pin.clone());
                pins.push(pin);
            }
        }
        cache.prepared = Some(menilla_movement::BodyWorld::with_prepared_appended(
            &base.world,
            &geometry.meshes[base.geometry.meshes.len()..],
            &pins,
        )?);
        cache.stats.prepared_overlay = started.elapsed();
        let started = std::time::Instant::now();
        let ground_query =
            SourceGroundQuery::with_body_overlay(base.ground_query.clone(), &cache.dynamic.ground);
        self.rooms.publish_prepared_body_overlay(
            base.ground.clone(),
            cache.dynamic.ground.clone(),
            ground_query,
        );
        cache.stats.ground_publication = started.elapsed();
        self.collision_ready_revision = Some(self.collision_revision);
        self.client_collision_parts.replace(cache);
        Ok(geometry)
    }

    fn client_physical_shape(
        &mut self,
        engine: &Engine,
        node: NodeHandle,
        path: &str,
        ground: &mut Vec<[Vec3; 3]>,
    ) -> Result<Option<BodyShape>> {
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("client collision scene removed")?;
        let Some(world) = node_world(scene, node) else {
            return Ok(None);
        };
        let key = path.to_ascii_lowercase();
        let wmo = key.ends_with(".wmo");
        if !self.collision_models.contains_key(&key) {
            let mesh = if wmo {
                self.prepared_wmo(path)?.physical.clone()
            } else {
                benilla_formats::load_m2_collision_hull(&mut self.chain, path)?
            };
            self.collision_models.insert(key.clone(), mesh);
        }
        let mesh = &self.collision_models[&key];
        if mesh.is_empty() {
            return Ok(None);
        }
        let points = mesh
            .positions
            .iter()
            .map(|p| {
                world
                    .transform_point3(menilla_assets::wow_to_myth(*p))
                    .to_array()
            })
            .collect::<Vec<_>>();
        ensure!(
            points.iter().flatten().all(|v| v.is_finite()),
            "nonfinite resident physical hull {path}"
        );
        let triangles = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|triangle| triangle.map(|i| points[i as usize]))
            .collect::<Vec<_>>();
        ground.extend(
            triangles
                .iter()
                .map(|triangle| triangle.map(|p| Vec3::from(p) + self.origin)),
        );
        Ok(Some(if wmo {
            BodyShape::Triangles(triangles.into())
        } else {
            BodyShape::ConvexHull(points.into())
        }))
    }

    pub fn client_static_collision_revision(&self) -> u64 {
        self.client_static_collision_revision
    }
    pub fn client_collision_stats(&self) -> ClientCollisionStats {
        self.client_collision_parts.borrow().stats
    }
    pub fn client_prepared_body_world(&self) -> Option<Arc<menilla_movement::BodyWorld>> {
        (self.collision_ready_revision == Some(self.collision_revision))
            .then(|| self.client_collision_parts.borrow().prepared.clone())
            .flatten()
    }
    pub fn client_collision_changes(&self) -> Vec<(u64, u64, &'static str)> {
        self.client_collision_parts
            .borrow()
            .changes
            .iter()
            .copied()
            .collect()
    }
    pub(super) fn note_go_collision_change(&mut self, guid: u64, cause: &'static str) {
        self.collision_revision = self.collision_revision.wrapping_add(1);
        self.client_collision_parts
            .borrow_mut()
            .note(self.collision_revision, guid, cause);
    }
}
fn node_world(scene: &Scene, node: NodeHandle) -> Option<Affine3A> {
    let mut chain = Vec::new();
    let mut current = Some(node);
    for _ in 0..128 {
        let Some(node) = current else {
            return Some(
                chain
                    .into_iter()
                    .rev()
                    .fold(Affine3A::IDENTITY, |world, local| world * local),
            );
        };
        let value = scene.node(node)?;
        chain.push(Affine3A::from_scale_rotation_translation(
            value.transform.scale,
            value.transform.rotation,
            value.transform.position,
        ));
        current = value.parent();
    }
    None
}

fn append_triangles(
    mesh: &benilla_formats::CollisionMesh,
    world: Affine3A,
    out: &mut Vec<[Vec3; 3]>,
) {
    out.extend(mesh.indices.as_chunks::<3>().0.iter().map(|triangle| {
        triangle.map(|i| {
            world.transform_point3(menilla_assets::wow_to_myth(mesh.positions[i as usize]))
        })
    }));
}
