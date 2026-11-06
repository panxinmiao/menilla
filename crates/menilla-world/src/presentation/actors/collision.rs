//! Resident collision publication from the same authored sources as the view.
use crate::WorldView;
use anyhow::{ensure, Context, Result};
use menilla_assets::source_wmo_portal::SourceGroundQuery;
use menilla_movement::{BodyGeometry, BodyShape};
use myth::prelude::*;
use std::sync::Arc;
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
    /// Camera audience is authored camera/LOS WMO faces plus physical M2 hulls,
    /// separately from the walking audience and its NOCAM/DETAIL policy.
    pub fn client_camera_collision(
        &self,
        engine: &Engine,
    ) -> Result<crate::runtime::camera::collision::CollisionWorld> {
        ensure!(
            self.collision_ready_revision == Some(self.collision_revision),
            "resident collision publication is stale"
        );
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("camera collision scene removed")?;
        let mut camera = Vec::new();
        let mut body = Vec::new();
        let mut sources = Vec::new();
        for (&(wmo, _), placement) in &self.placements {
            if wmo {
                let path = &self.models[&placement.model_keys[0]].model.path;
                sources.push((placement.root, path.clone()));
            }
            sources.extend(placement.colliders.iter().cloned());
        }
        for actor in self
            .client_actors
            .actors
            .values()
            .filter(|a| a.kind == benilla_protocol::EntityKind::GameObject)
        {
            if let (Some(root), Some(key)) = (actor.root, actor.model_key.as_ref()) {
                if let Some(model) = self.models.get(key) {
                    sources.push((root, model.model.path.clone()));
                }
            }
        }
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
            let append = |mesh: &benilla_formats::CollisionMesh, triangles: &mut Vec<[Vec3; 3]>| {
                triangles.extend(mesh.indices.as_chunks::<3>().0.iter().map(|triangle| {
                    triangle.map(|i| {
                        world.transform_point3(menilla_assets::wow_to_myth(
                            mesh.positions[i as usize],
                        ))
                    })
                }));
            };
            append(camera_mesh, &mut camera);
            // RegionEnvironment already includes every static WMO walking face.
            if !key.ends_with(".wmo")
                || self
                    .client_actors
                    .actors
                    .values()
                    .any(|a| a.root == Some(node))
            {
                append(body_mesh, &mut body);
            }
        }
        crate::runtime::camera::collision::CollisionWorld::from_environment(
            Some(self.rooms.source()),
            self.origin,
            &camera,
            &body,
        )
    }
    /// Actual current ADT/WMO walking faces, physical M2 hulls and liquid grids.
    /// The source camera-only WMO audience is not substituted for walking.
    pub fn client_collision_geometry(&mut self, engine: &Engine) -> Result<BodyGeometry> {
        if let Some((revision, geometry)) = self.client_collision_cache.take() {
            if revision == self.collision_revision {
                return Ok(geometry);
            }
        }
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("client collision scene removed")?;
        let mut placed = self
            .placements
            .values()
            .flat_map(|p| p.colliders.iter().cloned())
            .collect::<Vec<_>>();
        for actor in self
            .client_actors
            .actors
            .values()
            .filter(|a| a.kind == benilla_protocol::EntityKind::GameObject)
        {
            if let (Some(root), Some(key)) = (actor.root, actor.model_key.as_ref()) {
                if let Some(model) = self.models.get(key) {
                    placed.push((root, model.model.path.clone()));
                }
            }
        }
        let mut shapes = Vec::new();
        let mut ground_faces = Vec::new();
        for (node, path) in placed {
            let Some(world) = node_world(scene, node) else {
                continue;
            };
            let wmo = path.to_ascii_lowercase().ends_with(".wmo");
            let key = path.to_ascii_lowercase();
            if !self.collision_models.contains_key(&key) {
                let mesh = if wmo {
                    self.prepared_wmo(&path)?.physical.clone()
                } else {
                    benilla_formats::load_m2_collision_hull(&mut self.chain, &path)?
                };
                self.collision_models.insert(key.clone(), mesh);
            }
            let mesh = &self.collision_models[&key];
            if mesh.is_empty() {
                continue;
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
            ground_faces.extend(
                triangles
                    .iter()
                    .map(|triangle| triangle.map(|p| Vec3::from(p) + self.origin)),
            );
            shapes.push(if wmo {
                BodyShape::Triangles(triangles)
            } else {
                BodyShape::ConvexHull(points)
            });
        }
        let geometry = menilla_assets::scene::movement::prepare_geometry(
            self.rooms.source(),
            self.origin.to_array(),
            self.map_tiles.is_none(),
            shapes,
        )?;
        self.rooms.publish_body_hulls(Arc::new(ground_faces));
        self.collision_ready_revision = Some(self.collision_revision);
        Ok(geometry)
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
