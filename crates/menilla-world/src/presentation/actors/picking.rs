//! Read-only source picking over the exact resident actors and map draw roots.
//! Canonical admission/selection facts belong to the caller, never this view.
use crate::{
    runtime::{
        camera::collision::CollisionWorld, source_picking::*, source_visibility::live_world,
    },
    WorldView,
};
use anyhow::{ensure, Context, Result};
use myth::prelude::*;

#[derive(Clone, Copy)]
pub struct ClientPickFacts {
    pub kind: PickKind,
    pub admitted: bool,
    pub selectable: bool,
    pub mounted: bool,
}

#[derive(Default)]
pub struct ClientPicking {
    state: PickState,
    world: Option<std::sync::Arc<CollisionWorld>>,
    revision: Option<(myth::assets::SceneHandle, u64)>,
}
impl ClientPicking {
    /// Last accepted resident publication; observing a stream never fabricates a new stamp.
    pub fn publication(&self) -> Option<(myth::assets::SceneHandle, u64)> {
        self.revision
    }
    pub fn reset(&mut self) {
        self.state.reset();
        self.world = None;
        self.revision = None;
    }
}

/// Local Myth ray/projection space and its absolute Myth world origin.
#[derive(Clone, Copy)]
pub struct ClientProjection {
    pub eye: Vec3,
    pub view_projection: Mat4,
    pub origin: Vec3,
    pub size: (u32, u32),
}
impl ClientProjection {
    pub fn ray(self, pixel: [f32; 2]) -> Option<PickRay> {
        screen_ray(self.eye, self.view_projection, pixel, self.size)
    }
    pub fn screen_wow(self, position: [f32; 3]) -> Option<[f32; 2]> {
        let p = menilla_assets::wow_to_myth(position) - self.origin;
        let clip = self.view_projection * p.extend(1.);
        if !clip.is_finite() || clip.w <= 0. {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        let pixel = [
            (ndc.x + 1.) * self.size.0 as f32 * 0.5,
            (1. - ndc.y) * self.size.1 as f32 * 0.5,
        ];
        (pixel[0] >= 0.
            && pixel[1] >= 0.
            && pixel[0] <= self.size.0 as f32
            && pixel[1] <= self.size.1 as f32)
            .then_some(pixel)
    }
    pub fn world_hit_wow(self, ray: PickRay, distance: f32) -> Option<[f32; 3]> {
        (distance.is_finite() && distance >= 0.).then(|| {
            menilla_assets::myth_to_wow(self.origin + ray.origin + ray.direction * distance)
        })
    }
}

impl WorldView {
    /// A native input owner must defer world queries while a stream is between
    /// resident publications. This does not mark incomplete geometry as ready.
    pub fn client_pick_ready(&self) -> bool {
        self.client_mode && self.collision_ready_revision == Some(self.collision_revision)
    }
    /// Use the view's actual camera at the press, including an unpropagated local
    /// edit. DPI-to-physical-pixel conversion remains the native input owner's.
    pub fn client_camera_projection(
        &self,
        engine: &Engine,
        size: (u32, u32),
    ) -> Option<ClientProjection> {
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let world = live_world(scene, self.camera.node)?;
        let view_projection = scene
            .camera(self.camera.node)?
            .unjittered_view_projection_for_world(&world)?;
        Some(ClientProjection {
            eye: world.translation.into(),
            view_projection,
            origin: self.origin,
            size,
        })
    }

    pub fn client_pick_screen(
        &self,
        engine: &Engine,
        picking: &mut ClientPicking,
        pixel: [f32; 2],
        size: (u32, u32),
        guids: impl IntoIterator<Item = u64>,
        facts: impl FnMut(u64) -> Option<ClientPickFacts>,
    ) -> Result<PickOutcome> {
        let projection = self
            .client_camera_projection(engine, size)
            .context("client pick camera removed")?;
        let ray = projection
            .ray(pixel)
            .context("client pick cursor outside the physical viewport")?;
        self.client_pick_ray(engine, picking, ray, guids, facts)
    }

    pub fn client_pick_ray(
        &self,
        engine: &Engine,
        picking: &mut ClientPicking,
        ray: PickRay,
        guids: impl IntoIterator<Item = u64>,
        facts: impl FnMut(u64) -> Option<ClientPickFacts>,
    ) -> Result<PickOutcome> {
        self.client_pick_ray_with_parts(engine, picking, ray, guids, facts, std::iter::empty())
    }

    /// Each separately published worn/mount model resolves under its owner's
    /// PickKey, and every model of a mounted owner bypasses its body sphere.
    /// This accepts actual additional render roots; it never invents a mount.
    /// Current source character preparation already merges all worn meshes into
    /// the body's decoded model. Pending redress keeps picking that drawn model.
    pub fn client_pick_ray_with_parts<'a>(
        &'a self,
        engine: &Engine,
        picking: &mut ClientPicking,
        ray: PickRay,
        guids: impl IntoIterator<Item = u64>,
        mut facts: impl FnMut(u64) -> Option<ClientPickFacts>,
        additional: impl IntoIterator<Item = SourceCandidate<'a>>,
    ) -> Result<PickOutcome> {
        ensure!(
            self.client_mode,
            "network picking requires a client world view"
        );
        ensure!(
            self.client_pick_ready(),
            "resident pick publication is stale"
        );
        let scene = engine
            .scene_manager
            .get_scene(self.scene_handle)
            .context("client pick scene removed")?;
        let revision = (self.scene_handle, self.client_static_collision_revision);
        if picking.revision != Some(revision) {
            let changed_scene = picking
                .revision
                .is_some_and(|(scene, _)| scene != self.scene_handle);
            // This object's pick leg contains only authored ADT/WMO walking
            // faces. Camera-only WMO faces, water and physical M2/GO hulls do
            // not enter it. Doodads below use their actual render batches.
            picking.world = Some(self.client_static_camera_collision(engine)?);
            picking.revision = Some(revision);
            // Source stream edges replace world occluders but do not clear the
            // last logical unit/GO halo winner. A new scene owns fresh handles.
            if changed_scene {
                picking.state.reset();
            }
        }
        let mut candidates = Vec::new();
        for guid in guids {
            let Some(actor) = self.client_actors.actors.get(&guid) else {
                continue;
            };
            let (Some(root), Some(model)) = (actor.root, actor.decoded.as_ref()) else {
                continue;
            };
            let Some(fact) = facts(guid).filter(|f| f.admitted) else {
                continue;
            };
            let key = if matches!(fact.kind, PickKind::Object { .. }) {
                PickKey::Object(guid)
            } else {
                PickKey::Unit(guid)
            };
            candidates.push(SourceCandidate {
                geometry: Candidate {
                    key,
                    kind: fact.kind,
                    root,
                    model,
                },
                mounted: fact.mounted,
                selectable: fact.selectable,
            });
        }
        candidates.extend(additional);
        // model_keys[0] is a WMO root when present; each remaining key is
        // recorded alongside that WMO's real doodad root in colliders. MDDF
        // roots use the first key. The hull data itself is never consulted.
        let statics = self.placements.iter().flat_map(|((wmo, _), placement)| {
            placement
                .colliders
                .iter()
                .zip(placement.model_keys.iter().skip(usize::from(*wmo)))
                .filter_map(|((root, _), key)| {
                    self.models.get(key).map(|m| PublishedStaticModel {
                        root: *root,
                        model: &m.model,
                    })
                })
        });
        Ok(picking.state.pick_source(
            scene,
            ray,
            picking.world.as_ref().unwrap(),
            candidates,
            std::iter::empty(),
            statics,
        ))
    }
}
