//! Resident collision publication from the same authored sources as the view.
use crate::WorldView;
use anyhow::{ensure, Context, Result};
use menilla_assets::source_wmo_portal::SourceGroundQuery;
use menilla_movement::{BodyAudience, BodyGeometry, BodyMesh, BodyShape};
use myth::prelude::*;
use std::sync::Arc;
#[path = "collision_cache.rs"]
mod cache;
pub(crate) use cache::ClientCollisionCache;
pub use cache::ClientCollisionStats;
use cache::{
    prepare_body_overlay, DynamicBodies, GoCollisionKey, GoCollisionPose, GoCollisionRecord,
    StaticBody,
};
#[cfg(not(target_arch = "wasm32"))]
#[path = "collision_prepare.rs"]
mod prepare;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use prepare::{PreparedStaticCollision, PreparedStaticOverlay, StaticCollisionInputs};
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "collision_cache_tests.rs"]
mod tests;

/// Benilla's drive_go_collision gates door and button hulls on READY; the
/// server can omit both a door's zero type and its open (ACTIVE) state.
pub(super) fn gameobject_solid(input: super::ActorInput<'_>) -> bool {
    input.kind == benilla_protocol::EntityKind::GameObject
        && (!matches!(input.fields.gameobject_type_id(), 0 | 1)
            || input.fields.gameobject_state() == Some(1))
}

impl WorldView {
    pub fn client_collision_revision(&self) -> u64 {
        self.collision_revision
    }
    pub fn client_ground_query(&self) -> Option<Arc<SourceGroundQuery>> {
        (self.collision_ready_revision == Some(self.collision_revision))
            .then(|| self.rooms.ground_query())
            .flatten()
    }

    /// Resolve the mover's support ID in the current prepared body publication.
    /// Only a GO armed by a sampled transport pose can become a ride owner.
    pub fn client_transport_for_support(&self, source_id: u64) -> Option<u64> {
        if self.collision_ready_revision != Some(self.collision_revision) {
            return None;
        }
        let cache = self.client_collision_parts.borrow();
        let static_meshes = cache.body.as_ref()?.geometry.meshes.len();
        let index = usize::try_from(source_id).ok()?.checked_sub(static_meshes)?;
        let guid = cache.dynamic.support_guid(index)?;
        self.client_actors.actors.get(&guid)?.transport_rotation?;
        Some(guid)
    }

    /// Does the loaded deck hold these absolute WoW-space feet? A ridden
    /// WMO uses its MCVP planes and an M2 lift uses its authored header box.
    pub fn client_transport_contains(
        &self,
        engine: &Engine,
        guid: u64,
        position_wow: [f32; 3],
    ) -> bool {
        let Some(actor) = self.client_actors.actors.get(&guid) else {
            return false;
        };
        let (Some(_), Some(root), Some(model_key)) =
            (actor.transport_rotation, actor.root, &actor.model_key)
        else {
            return false;
        };
        let Some((world, model)) = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .and_then(|scene| node_world(scene, root))
            .zip(self.models.get(model_key).map(|entry| &entry.model))
        else {
            return false;
        };
        let determinant = world.matrix3.determinant();
        if !determinant.is_finite()
            || determinant == 0.
            || !position_wow.iter().all(|p| p.is_finite())
        {
            return false;
        }
        let point = menilla_assets::wow_to_myth(position_wow) - self.origin;
        let local = menilla_assets::myth_to_wow(world.inverse().transform_point3(point));
        if !local.iter().all(|p| p.is_finite()) {
            return false;
        }
        let path = model.path.to_ascii_lowercase();
        if path.ends_with(".wmo") {
            return self.wmo_sources.get(&path).is_some_and(|wmo| {
                benilla_formats::point_in_convex_volume(wmo.root.convex_volume(), local)
            });
        }
        model.authored_bounds.is_some_and(|bounds| {
            // 0x670ae2–0x670cc8: the six authored box planes include their faces.
            let [px, py, pz] = local.map(f64::from);
            (0..6).all(|i| {
                let mut n = [0.0f64; 3];
                n[i / 2] = if i % 2 == 0 { 1.0 } else { -1.0 };
                let corner = if i % 2 == 0 {
                    bounds.bbox_max
                } else {
                    bounds.bbox_min
                };
                let [x, y, z] = corner.map(f64::from);
                let d = -(n[0] * x + n[1] * y + n[2] * z) as f32;
                let distance = ((n[0] * px + n[2] * pz) + n[1] * py) + f64::from(d);
                distance <= 0. || distance.is_nan()
            })
        })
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
        let world = crate::runtime::camera::collision::CollisionWorld::with_positioned_dynamic(
            base,
            cache.dynamic.records.iter().map(|record| {
                let (rotation, translation) =
                    record.pose.map_or((Quat::IDENTITY, Vec3::ZERO), |pose| {
                        (pose.rotation, pose.translation)
                    });
                (record.camera.clone(), rotation, translation)
            }),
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
        self.prepare_client_collision(engine)?;
        let cache = self.client_collision_parts.borrow();
        let mut geometry = (*cache.body.as_ref().unwrap().geometry).clone();
        for record in &cache.dynamic.records {
            let Some(shape) = &record.shape else { continue };
            let shape = if let Some(pose) = record.pose {
                let world = pose.absolute(Vec3::ZERO);
                let place =
                    |point: [f32; 3]| world.transform_point3(Vec3::from_array(point)).to_array();
                match shape {
                    BodyShape::Triangles(faces) => BodyShape::Triangles(
                        faces
                            .iter()
                            .map(|face| face.map(place))
                            .collect::<Vec<_>>()
                            .into(),
                    ),
                    BodyShape::ConvexHull(points) => BodyShape::ConvexHull(
                        points.iter().copied().map(place).collect::<Vec<_>>().into(),
                    ),
                }
            } else {
                shape.clone()
            };
            geometry.meshes.push(BodyMesh {
                source_id: geometry.meshes.len() as u64,
                audience: BodyAudience::M2,
                shape,
            });
        }
        Ok(geometry)
    }

    /// Publish complete body and ground queries, then share the static source
    /// data used for origin, residency and liquid lookups by the motion owner.
    pub fn client_motion_collision_source(&mut self, engine: &Engine) -> Result<Arc<BodyGeometry>> {
        self.prepare_client_collision(engine)?;
        Ok(self
            .client_collision_parts
            .borrow()
            .body
            .as_ref()
            .unwrap()
            .geometry
            .clone())
    }

    fn prepare_client_collision(&mut self, engine: &Engine) -> Result<()> {
        if self.collision_ready_revision == Some(self.collision_revision) {
            return Ok(());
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
                if let Some(shape) = self.client_physical_shape(engine, node, &path, false, &mut ground)? {
                    shapes.push(shape);
                }
            }
            let geometry = menilla_assets::scene::movement::prepare_geometry(
                self.rooms.source(),
                self.origin.to_array(),
                self.map_tiles.is_none(),
                shapes,
            )?;
            let world = Arc::new(menilla_movement::BodyWorld::new(&geometry)?
                .with_gather_readiness(self.gather_readiness.clone(), self.gather_readiness.generation()));
            let resident_ground = self
                .rooms
                .ground_query()
                .context("resident ground query absent")?;
            let ground_query = SourceGroundQuery::with_body_overlay(
                Arc::new(resident_ground.without_body_hulls()),
                &ground,
            );
            cache.body = Some(StaticBody {
                geometry: Arc::new(geometry),
                ground: ground.into(),
                world,
                ground_query,
            });
            cache.stats.static_body_builds += 1;
            cache.stats.static_body_prepare = started.elapsed();
        }
        if cache.dynamic.revision != self.collision_revision {
            let started = std::time::Instant::now();
            let scene = engine
                .scene_manager
                .get_scene(self.scene_handle)
                .context("GO collision scene removed")?;
            self.refresh_go_collision_records(scene, &mut cache)?;
            cache.dynamic.revision = self.collision_revision;
            cache.stats.dynamic_builds += 1;
            cache.stats.dynamic_prepare = started.elapsed();
        }
        let base = cache.body.as_ref().unwrap();
        let overlay = prepare_body_overlay(base, &mut cache.dynamic, self.origin)?;
        cache.stats.geometry_clone = overlay.geometry_clone;
        cache.stats.prepared_overlay = overlay.prepared_overlay;
        let started = std::time::Instant::now();
        self.rooms.publish_prepared_ground_overlay(
            base.ground.clone(),
            cache.dynamic.ground.clone(),
            cache.dynamic.positioned_ground.clone(),
            overlay.ground_query,
        );
        cache.stats.ground_publication = overlay.ground_prepare + started.elapsed();
        cache.prepared = Some(overlay.world);
        self.collision_ready_revision = Some(self.collision_revision);
        self.client_collision_parts.replace(cache);
        Ok(())
    }

    fn refresh_go_collision_records(
        &mut self,
        scene: &Scene,
        cache: &mut ClientCollisionCache,
    ) -> Result<()> {
        let sources = self.client_go_collision_sources(scene);
        if cache.dynamic.refresh_poses(&sources, &mut cache.stats) {
            return Ok(());
        }
        let mut previous = std::mem::take(&mut cache.dynamic.records)
            .into_iter()
            .peekable();
        let mut dynamic = DynamicBodies::default();
        let mut records = Vec::with_capacity(sources.len());
        let mut changed = Vec::new();
        // The body precedes its solid MODD occurrences in the same GO.
        // Generations, source model and actual affine still govern reuse.
        for (key, path, pose) in sources {
            while previous.peek().is_some_and(|record| record.key.order() < key.order()) {
                previous.next();
            }
            let old = if previous
                .peek()
                .is_some_and(|record| record.key.order() == key.order())
            {
                previous.next()
            } else {
                None
            };
            if let Some(mut record) = old.filter(|record| record.key == key) {
                cache.stats.go_collision_pose_updates += u64::from(record.pose != pose);
                record.pose = pose;
                cache.stats.go_camera_piece_reuses += 1;
                records.push(Some(record));
                continue;
            }
            // Asset reads and cache writes stay with the scene owner. Keep
            // the result in source order alongside pure geometry preparation.
            let path_key = path.to_ascii_lowercase();
            changed.push((key.into_owned(), path.to_owned(), path_key, pose));
            records.push(None);
        }
        for (_, path, path_key, _) in &changed {
            self.ensure_client_collision_mesh(path, path_key)?;
        }
        let inputs: Vec<_> = changed
            .into_iter()
            .map(|(key, path, path_key, pose)| {
                let physical = self
                    .collision_models
                    .get(&path_key)
                    .context("GO physical hull not prepared")?;
                let wmo = path_key.ends_with(".wmo");
                let camera = if wmo {
                    &self
                        .wmo_sources
                        .get(&path_key)
                        .context("GO WMO camera faces not resident")?
                        .camera
                } else {
                    physical
                };
                Ok(GoCollisionInput {
                    key,
                    path,
                    physical,
                    camera,
                    wmo,
                    pose,
                })
            })
            .collect();
        let (built, parallel_pieces) = prepare_go_collision_pieces(inputs, self.origin);
        cache.stats.go_collision_parallel_pieces += parallel_pieces as u64;
        let mut built = built.into_iter();
        for record in records {
            let record = match record {
                Some(record) => record,
                None => {
                    let record = built.next().expect("one result per changed GO piece")?;
                    cache.stats.go_camera_piece_builds += 1;
                    record
                }
            };
            dynamic.records.push(record);
        }
        cache.dynamic = dynamic;
        Ok(())
    }

    fn client_go_collision_sources<'a>(
        &'a self,
        scene: &Scene,
    ) -> Vec<(GoCollisionKey<'a>, &'a str, Option<GoCollisionPose>)> {
        let mut sources = Vec::new();
        for (&guid, actor) in &self.client_actors.actors {
            if !actor.gameobject_solid {
                continue;
            }
            let (Some(root), Some(model)) = (actor.root, actor.model_key.as_ref()) else {
                continue;
            };
            let Some(entry) = self.models.get(model) else {
                continue;
            };
            let anchor = actor.transport_rotation.and_then(|_| {
                let node = scene.node(actor.entity)?;
                let transform = &node.transform;
                (node.parent().is_none() && transform.rotation.is_normalized()).then_some((
                    GoCollisionPose {
                        rotation: transform.rotation,
                        translation: transform.position,
                    },
                    Affine3A::from_scale(transform.scale),
                ))
            });
            let source = |part, root, model: &'a str, path: &'a str| {
                let (shape_transform, pose) = match anchor.and_then(|(pose, scale)| {
                    node_transform(scene, root, Some(actor.entity))
                        .map(|relative| (scale * relative, Some(pose)))
                }) {
                    Some(positioned) => positioned,
                    None => (node_world(scene, root)?, None),
                };
                Some((
                    GoCollisionKey {
                        guid,
                        part,
                        entity: actor.entity,
                        root,
                        model: model.into(),
                        shape_transform,
                        positioned: pose.is_some(),
                    },
                    path,
                    pose,
                ))
            };
            sources.extend(source(0, root, model, &entry.model.path));
            if let Some(carrier) = self.client_actors.carriers.get(&root) {
                for (index, prop, key, path) in carrier.hulls() {
                    sources.extend(source(index + 1, prop, key, path));
                }
            }
        }
        sources
    }

    fn client_physical_shape(
        &mut self,
        engine: &Engine,
        node: NodeHandle,
        path: &str,
        carrier_prop: bool,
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
        self.ensure_client_collision_mesh(path, &key)?;
        physical_shape(
            &self.collision_models[&key],
            world,
            self.origin,
            key.ends_with(".wmo") || carrier_prop,
            path,
            ground,
        )
    }

    fn ensure_client_collision_mesh(&mut self, path: &str, key: &str) -> Result<()> {
        if !self.collision_models.contains_key(key) {
            let mesh = if key.ends_with(".wmo") {
                self.prepared_wmo(path)?.physical.clone()
            } else {
                benilla_formats::load_m2_collision_hull(&mut self.chain, path)?
            };
            self.collision_models.insert(key.to_owned(), mesh);
        }
        Ok(())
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
struct GoCollisionInput<'a> {
    key: GoCollisionKey<'static>,
    path: String,
    physical: &'a benilla_formats::CollisionMesh,
    camera: &'a benilla_formats::CollisionMesh,
    wmo: bool,
    pose: Option<GoCollisionPose>,
}

impl GoCollisionInput<'_> {
    fn prepare(self, origin: Vec3) -> Result<GoCollisionRecord> {
        // Keep the authored scale and children in the collider geometry. Only
        // the carrier's rigid transform travels with the published pose.
        let origin = if self.pose.is_some() {
            Vec3::ZERO
        } else {
            origin
        };
        let mut ground = Vec::new();
        let shape = physical_shape(
            self.physical,
            self.key.shape_transform,
            origin,
            self.wmo || self.key.part != 0,
            &self.path,
            &mut ground,
        )?;
        let mut camera = Vec::new();
        append_triangles(self.camera, self.key.shape_transform, &mut camera);
        let body = ground
            .iter()
            .map(|triangle| triangle.map(|p| p - origin))
            .collect();
        Ok(GoCollisionRecord {
            key: self.key,
            pose: self.pose,
            shape,
            ground_piece: None,
            ground: Arc::new(ground),
            body_pin: None,
            camera: Arc::new(
                crate::runtime::camera::collision::PreparedGoCameraPiece::new(camera, body)?,
            ),
        })
    }
}

fn prepare_go_collision_pieces(
    inputs: Vec<Result<GoCollisionInput<'_>>>,
    origin: Vec3,
) -> (Vec<Result<GoCollisionRecord>>, usize) {
    let prepare = |input: Result<GoCollisionInput<'_>>| input.and_then(|piece| piece.prepare(origin));
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rayon::prelude::*;
        static PARALLEL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if inputs.len() >= 16
            && *PARALLEL
                .get_or_init(|| std::env::var("WOW_PARALLEL_BODY_OVERLAY").as_deref() == Ok("1"))
        {
            let count = inputs.len();
            return (inputs.into_par_iter().map(prepare).collect(), count);
        }
    }
    (inputs.into_iter().map(prepare).collect(), 0)
}

// Keep the original placed float arithmetic and face order for both the
// synchronous static audience and the independently prepared GO pieces.
fn physical_shape(
    mesh: &benilla_formats::CollisionMesh,
    world: Affine3A,
    origin: Vec3,
    triangle_mesh: bool,
    path: &str,
    ground: &mut Vec<[Vec3; 3]>,
) -> Result<Option<BodyShape>> {
    if mesh.is_empty() {
        return Ok(None);
    }
    let points = mesh
        .positions
        .iter()
        .map(|p| world.transform_point3(menilla_assets::wow_to_myth(*p)).to_array())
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
            .map(|triangle| triangle.map(|p| Vec3::from(p) + origin)),
    );
    Ok(Some(if triangle_mesh {
        BodyShape::Triangles(triangles.into())
    } else {
        BodyShape::ConvexHull(points.into())
    }))
}

fn node_world(scene: &Scene, node: NodeHandle) -> Option<Affine3A> {
    node_transform(scene, node, None)
}

fn node_transform(scene: &Scene, node: NodeHandle, parent: Option<NodeHandle>) -> Option<Affine3A> {
    let mut chain = smallvec::SmallVec::<[Affine3A; 4]>::new();
    let mut current = Some(node);
    for _ in 0..128 {
        if current == parent {
            return Some(
                chain
                    .into_iter()
                    .rev()
                    .fold(Affine3A::IDENTITY, |world, local| world * local),
            );
        }
        let value = scene.node(current?)?;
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
