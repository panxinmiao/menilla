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
use std::cell::RefCell;

#[path = "picking/static_hover.rs"]
mod static_hover;
use static_hover::StaticHoverIndex;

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
    static_hover: RefCell<StaticHoverIndex>,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    preparation_timings: std::cell::Cell<Option<[std::time::Duration; 3]>>,
}
impl ClientPicking {
    /// One call-local owner keeps a replaced immutable world alive until the
    /// host's query borrow has ended. No pending-retirement state is retained.
    pub fn retain_world_query_lease(&self) -> Option<std::sync::Arc<CollisionWorld>> {
        self.world.clone()
    }
    pub fn world_query_lease_is_current(&self, lease: &std::sync::Arc<CollisionWorld>) -> bool {
        self.world.as_ref().is_some_and(|current| std::sync::Arc::ptr_eq(current, lease))
    }
    /// Once-only timings for an actual resident-world replacement: acquire,
    /// old Arc disposal, and changed-scene pick-state reset. No cache hit row.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub fn take_world_preparation_timings(&self) -> Option<[std::time::Duration; 3]> {
        self.preparation_timings.take()
    }
    #[cfg(any(test, feature = "rdg-profile"))]
    pub fn envelope_diagnostics(&self) -> PickEnvelopeDiagnostics {
        self.state.envelope_diagnostics()
    }
    /// Last accepted resident publication; observing a stream never fabricates a new stamp.
    pub fn publication(&self) -> Option<(myth::assets::SceneHandle, u64)> {
        self.revision
    }
    pub fn reset(&mut self) {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        self.preparation_timings.set(None);
        self.state.reset();
        self.world = None;
        self.revision = None;
        *self.static_hover.get_mut() = StaticHoverIndex::default();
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
    pub fn present_ground_reticle(
        &mut self,
        engine: &Engine,
        picking: &ClientPicking,
        preview: Option<crate::environment::reticle::GroundReticle>,
    ) {
        let Some(preview) = preview else {
            if let Some(atmosphere) = &mut self.atmosphere {
                atmosphere.reticle.hide();
            }
            return;
        };
        let projection = self.client_camera_projection(engine, engine.size());
        let Some(atmosphere) = &mut self.atmosphere else {
            return;
        };
        let revision = self.client_static_collision_revision;
        if let (Some(world), Some(projection)) = (
            picking.world.as_ref().filter(|_| picking.revision == Some((self.scene_handle, revision))),
            projection,
        ) {
            atmosphere.reticle.update(&self.chain, preview, world, revision, projection.view_projection);
        } else {
            atmosphere.reticle.hide();
        }
    }

    /// A native input owner must defer world queries while a stream is between
    /// resident publications. This does not mark incomplete geometry as ready.
    pub fn client_pick_ready(&self) -> bool {
        self.client_mode && self.collision_ready_revision == Some(self.collision_revision)
    }
    /// Prepare the native hover index while the newly entered world is covered.
    pub fn prewarm_client_static_picks(&self, engine: &Engine, picking: &mut ClientPicking) {
        if self.client_pick_ready() && !self.rooms.has_native_cells() {
            if let Some(scene) = engine.scene_manager.get_scene(self.scene_handle) {
                let _ = picking.static_hover.get_mut().prepare(self, scene);
            }
        }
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

    /// Periodic hover needs occluded target facts, never a terrain world point.
    /// Press/cursor-payload queries must keep using the full `client_pick_ray`.
    pub fn client_pick_targets_ray(
        &self,
        engine: &Engine,
        picking: &mut ClientPicking,
        ray: PickRay,
        guids: impl IntoIterator<Item = u64>,
        facts: impl FnMut(u64) -> Option<ClientPickFacts>,
    ) -> Result<TargetPickOutcome> {
        self.client_pick_ray_impl(
            engine,
            picking,
            ray,
            guids,
            facts,
            std::iter::empty(),
            false,
        )
        .map(Into::into)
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
        facts: impl FnMut(u64) -> Option<ClientPickFacts>,
        additional: impl IntoIterator<Item = SourceCandidate<'a>>,
    ) -> Result<PickOutcome> {
        self.client_pick_ray_impl(engine, picking, ray, guids, facts, additional, true)
    }

    fn prepare_client_pick_world(
        &self,
        engine: &Engine,
        picking: &mut ClientPicking,
    ) -> Result<()> {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        picking.preparation_timings.set(None);
        let revision = (self.scene_handle, self.client_static_collision_revision);
        if picking.revision != Some(revision) {
            let changed_scene = picking
                .revision
                .is_some_and(|(scene, _)| scene != self.scene_handle);
            // This object's pick leg contains only authored ADT/WMO walking
            // faces. Camera-only WMO faces, water and physical M2/GO hulls do
            // not enter it. Doodads below use their actual render batches.
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let acquire_started = std::time::Instant::now();
            let current = self.client_static_camera_collision(engine)?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let acquire_elapsed = acquire_started.elapsed();
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let discard_started = std::time::Instant::now();
            drop(picking.world.replace(current));
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let discard_elapsed = discard_started.elapsed();
            picking.revision = Some(revision);
            // Source stream edges replace world occluders but do not clear the
            // last logical unit/GO halo winner. A new scene owns fresh handles.
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let reset_started = std::time::Instant::now();
            if changed_scene {
                picking.state.reset();
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            picking.preparation_timings.set(Some([
                acquire_elapsed, discard_elapsed, reset_started.elapsed(),
            ]));
        }
        Ok(())
    }

    fn client_pick_ray_impl<'a>(
        &'a self,
        engine: &Engine,
        picking: &mut ClientPicking,
        ray: PickRay,
        guids: impl IntoIterator<Item = u64>,
        mut facts: impl FnMut(u64) -> Option<ClientPickFacts>,
        additional: impl IntoIterator<Item = SourceCandidate<'a>>,
        need_world_distance: bool,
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
        // Even a target miss must seat the ready resident publication. Keep
        // world/error preparation ahead of candidates, as on the full path.
        self.prepare_client_pick_world(engine, picking)?;
        let mut candidates = Vec::new();
        for guid in guids {
            let Some(actor) = self.client_actors.actors.get(&guid) else {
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
            if let (Some(root), Some(model)) = (actor.root, actor.decoded.as_ref()) {
                candidates.push(SourceCandidate {
                    geometry: Candidate { key, kind: fact.kind, root, model },
                    mounted: fact.mounted || actor.mount.visual.is_some(),
                    selectable: fact.selectable,
                });
            }
            if let Some(mount) = &actor.mount.visual {
                candidates.push(SourceCandidate {
                    geometry: Candidate {
                        key,
                        kind: fact.kind,
                        root: mount.root,
                        model: &mount.source.decoded,
                    },
                    mounted: true,
                    selectable: fact.selectable,
                });
            }
        }
        candidates.extend(additional);
        if !need_world_distance {
            if picking.state.try_target_broad_miss(scene, ray, &candidates) {
                return Ok(PickOutcome::default());
            }
        }
        // model_keys[0] is a WMO root when present; each remaining key is
        // recorded alongside that WMO's real doodad root in colliders. MDDF
        // roots use the first key. The hull data itself is never consulted.
        let statics = || self.placements.iter().flat_map(|((wmo, _), placement)| {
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
        let prepared = |candidate: &Candidate<'a>| {
            let guid = match candidate.key {
                PickKey::Unit(guid) | PickKey::Object(guid) => guid,
            };
            let actor = self.client_actors.actors.get(&guid)?;
            if let Some(mount) = actor.mount.visual.as_ref().filter(|mount| mount.root == candidate.root) {
                return mount.source.picking.envelopes_for(candidate.model);
            }
            // Externally supplied parts retain their own fallback.
            if actor.root != Some(candidate.root) {
                return None;
            }
            actor.pick_model.as_ref()?.envelopes_for(candidate.model)
        };
        let owned = |candidate: &Candidate<'a>| {
            let guid=match candidate.key { PickKey::Unit(guid)|PickKey::Object(guid)=>guid };
            let actor=self.client_actors.actors.get(&guid)?;
            if let Some(mount) = actor.mount.visual.as_ref().filter(|mount| {
                mount.root == candidate.root && std::sync::Arc::ptr_eq(&mount.source.decoded, candidate.model)
            }) {
                return self.rooms.pick_parts_for_decoded(candidate.root, &mount.model, candidate.model);
            }
            if actor.root!=Some(candidate.root) || !std::sync::Arc::ptr_eq(actor.decoded.as_ref()?,candidate.model) {
                return None;
            }
            self.rooms.pick_parts_for_decoded(candidate.root,&self.models.get(actor.model_key.as_ref()?)?.model,candidate.model)
        };
        let lazy_statics=|| statics().collect();
        let registered=|root| self.rooms.is_model_root(root);
        let static_parts=|root,model:&menilla_assets::PublishedModel| self.rooms.logical_pick_parts(root,model);
        let static_hover = &picking.static_hover;
        let indexed_statics = || static_hover.borrow_mut().indexed(self, scene);
        let has_native_cells = self.rooms.has_native_cells();
        let native = NativePickSources {
            parts: &owned,
            published: &lazy_statics,
            published_parts: has_native_cells.then_some(&static_parts),
            indexed_published: (!has_native_cells).then_some(&indexed_statics),
            registered_root: &registered,
        };
        if need_world_distance {
            // Full press preserves eager world-distance order; native static
            // capabilities additionally describe non-rendering logical leaves.
            Ok(picking.state.pick_source_with_native(scene,ray,picking.world.as_ref().unwrap(),
                candidates,prepared,native))
        } else {
            let targets=picking.state.pick_targets_with_native(scene,ray,
                picking.world.as_ref().unwrap(),candidates,prepared,native);
            Ok(PickOutcome {unit:targets.unit,object:targets.object,
                nearest:targets.nearest,world_distance:None})
        }
    }
}

#[cfg(test)]
mod world_query_lease_tests {
    use super::*;
    use std::sync::Arc;

    fn camera_world() -> Arc<CollisionWorld> {
        Arc::new(CollisionWorld::new(vec![[
            Vec3::new(-4., 0., -4.), Vec3::new(4., 0., 4.), Vec3::new(4., 0., -4.),
        ]], vec![], vec![]).unwrap())
    }
    #[test]
    fn unchanged_world_query_lease_releases_only_the_extra_arc() {
        let mut picking = ClientPicking::default();
        picking.world = Some(camera_world());
        let weak = Arc::downgrade(picking.world.as_ref().unwrap());
        let lease = picking.retain_world_query_lease().unwrap();
        assert!(picking.world_query_lease_is_current(&lease));
        assert_eq!(weak.strong_count(), 2);
        drop(lease);
        assert_eq!(weak.strong_count(), 1, "unchanged query keeps its current owner, not a retired copy");
    }
    fn replacement_lifetime(query_fails: bool) {
        let mut picking = ClientPicking::default();
        picking.world = Some(camera_world());
        let weak = Arc::downgrade(picking.world.as_ref().unwrap());
        let lease = picking.retain_world_query_lease().unwrap();
        let result: Result<()> = (|| {
            picking.world = Some(camera_world());
            if query_fails { anyhow::bail!("controlled query error after world replacement"); }
            Ok(())
        })();
        assert_eq!(result.is_err(), query_fails);
        assert!(!picking.world_query_lease_is_current(&lease));
        assert_eq!(weak.strong_count(), 1, "old immutable world survives both query result paths");
        drop(lease);
        assert!(weak.upgrade().is_none());
        assert!(picking.world.is_some());
    }
    #[test]
    fn replaced_world_query_lease_survives_until_owner_handoff() {
        replacement_lifetime(false);
    }
    #[test]
    fn query_error_keeps_replaced_world_lease_alive_until_owner_handoff() {
        replacement_lifetime(true);
    }
}
