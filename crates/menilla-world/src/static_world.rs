//! Buildings and outdoor map cells publish through one retained opaque pass.
//! The original leaves continue to own picking, shadows and transparent draws.
use crate::interior::{RetainedDrawPart, WorldRooms};
use menilla_assets::{
    source_light_gpu::SourceLightBindings,
    static_gx::{
        bake_region, FrameRegion, GxView, Region, StaticGxFrame, StaticGxPass, IDLE_FRAMES,
        MAX_DIRTY_FRAMES, REBAKE_FRAMES,
    },
};
use myth::{assets::AssetServer, prelude::*, renderer::OpaqueDrawReplacementCohort};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RegionOwner {
    Wmo(NodeHandle),
    Outdoor((i32, i32)),
}

struct Cached {
    key: u64,
    signature: Option<Arc<[RetainedDrawPart]>>,
    region: Option<Arc<Region>>,
    dirty: bool,
    changed_at: u32,
    dirty_since: u32,
    seen: u32,
}
/// Source verdicts and their matching ordinary draws move to one renderer together.
pub(crate) struct StaticWorldFrame {
    regions: StaticGxFrame,
    cohort: Option<OpaqueDrawReplacementCohort>,
}

pub(crate) struct StaticWorldView {
    view: GxView,
    frustum: myth::scene::camera::Frustum,
    origin: Vec3,
    pub(crate) supported: bool,
}

impl StaticWorldFrame {
    pub(crate) fn install(
        frame: Option<Self>,
        pass: &mut StaticGxPass,
    ) -> Option<OpaqueDrawReplacementCohort> {
        let Some(frame) = frame else {
            pass.clear_frame();
            return None;
        };
        pass.install_frame(frame.regions);
        frame.cohort
    }
}

pub(crate) struct StaticWorld {
    enabled: bool,
    roots: HashMap<RegionOwner, Cached>,
    frame: u32,
    next_region: u64,
    initial: bool,
    candidates: usize,
    claimed: usize,
    outdoor_claimed: usize,
    #[cfg(test)]
    outdoor_enabled: bool,
    last_error: Option<String>,
}
impl Default for StaticWorld {
    fn default() -> Self {
        Self {
            enabled: std::env::var("WOW_STATIC_GX").as_deref() != Ok("0"),
            roots: HashMap::new(),
            frame: 0,
            next_region: 0,
            initial: true,
            candidates: 0,
            claimed: 0,
            outdoor_claimed: 0,
            #[cfg(test)]
            outdoor_enabled: true,
            last_error: None,
        }
    }
}
impl StaticWorld {
    #[cfg(test)]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    #[cfg(test)]
    pub fn set_outdoor_enabled(&mut self, enabled: bool) {
        self.outdoor_enabled = enabled;
    }

    pub fn stats(&self, gpu: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"enabled":self.enabled,"scope":"rigid WMO groups and opaque outdoor M2 cells",
            "resident_regions":self.roots.len(),"candidate_parts":self.candidates,"claimed_parts":self.claimed,
            "outdoor_claimed_parts":self.outdoor_claimed,
            "last_error":self.last_error,"gpu":gpu})
    }

    pub(crate) fn extract(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        rooms: &WorldRooms,
        origin: Vec3,
        lights: &Arc<SourceLightBindings>,
        prewarming: bool,
    ) -> Option<StaticWorldFrame> {
        let view = self.begin_view(scene, origin)?;
        self.extract_view(view, scene, assets, rooms, lights, prewarming)
    }

    /// Sample the source camera before the world's post-processing policy configures it.
    pub(crate) fn begin_view(&mut self, scene: &Scene, origin: Vec3) -> Option<StaticWorldView> {
        self.frame = self.frame.wrapping_add(1);
        self.claimed = 0;
        self.outdoor_claimed = 0;
        self.candidates = 0;
        let camera_node = scene.active_camera?;
        let camera = scene.camera(camera_node)?;
        let world = scene.world_transform(camera_node)?;
        let mut absolute = world;
        absolute.translation += myth::math::Vec3A::from(origin);
        let view = GxView {
            clip_from_view: camera.unjittered_view_projection_for_world(&Affine3A::IDENTITY)?,
            view_from_world: Mat4::from(absolute.inverse()),
            eye_absolute: absolute.translation.into(),
            mip_bias: 0.,
        };
        let frustum = myth::scene::camera::Frustum::from_matrix(
            camera.unjittered_view_projection_for_world(&world)?,
        );
        // GX writes single-sample depth using an unjittered source projection.
        let supported = self.enabled && !camera.is_taa_enabled() && camera.msaa_samples() == 1;
        Some(StaticWorldView { view, frustum, origin, supported })
    }

    pub(crate) fn extract_view(
        &mut self,
        input: StaticWorldView,
        scene: &Scene,
        assets: &AssetServer,
        rooms: &WorldRooms,
        lights: &Arc<SourceLightBindings>,
        prewarming: bool,
    ) -> Option<StaticWorldFrame> {
        let StaticWorldView { view, frustum, origin, supported } = input;
        let buildings = supported
            .then(|| rooms.retained_wmos_in_view(scene, assets, origin, lights, &frustum));
        let outdoor_enabled = supported;
        #[cfg(test)]
        let outdoor_enabled = outdoor_enabled && self.outdoor_enabled;
        let cells = outdoor_enabled
            .then(|| rooms.retained_outdoor(scene, assets, origin, lights, &frustum));
        let buildings = buildings
            .into_iter()
            .flatten()
            .map(|s| (RegionOwner::Wmo(s.root), s.parts));
        let cells = cells
            .into_iter()
            .flatten()
            .map(|(cell, parts)| (RegionOwner::Outdoor(cell), parts));
        let mut regions = Vec::new();
        let mut identities = Vec::new();
        let mut first_cell = None;
        for (owner, parts) in buildings.chain(cells) {
            let outdoor = matches!(owner, RegionOwner::Outdoor(_));
            if outdoor {
                first_cell.get_or_insert(regions.len());
            }
            self.candidates += parts.len();
            let cached = self.roots.entry(owner).or_insert_with(|| {
                self.next_region += 1;
                Cached {
                    key: self.next_region,
                    signature: None,
                    region: None,
                    dirty: true,
                    changed_at: self.frame,
                    dirty_since: self.frame,
                    seen: self.frame,
                }
            });
            cached.seen = self.frame;
            let same = cached
                .signature
                .as_ref()
                .is_some_and(|saved| Arc::ptr_eq(saved, parts.shared()));
            if !same {
                cached.signature = Some(parts.shared().clone());
                if !cached.dirty {
                    cached.dirty_since = self.frame;
                }
                cached.dirty = true;
                cached.changed_at = self.frame;
            }
            let quiet = if cached.region.is_some() {
                REBAKE_FRAMES
            } else {
                IDLE_FRAMES
            };
            let due = self.initial
                // A covered request must warm the current source Arc, rather
                // than finish against a dirty region awaiting its quiet window.
                || prewarming
                || self.frame.wrapping_sub(cached.changed_at) >= quiet
                || self.frame.wrapping_sub(cached.dirty_since) >= MAX_DIRTY_FRAMES;
            // A streamed outdoor cell can stay far outside the view for its entire life.
            // Defer its first geometry allocation until it has a draw or a loading request.
            if cached.dirty && due && (!outdoor || prewarming || parts.has_drawn_parts()) {
                // Source IDs are region-local ordinals, scoped by this unique
                // actual-world region key. They never stand in for pick GUIDs.
                match bake_region(
                    &parts
                        .shared()
                        .iter()
                        .map(|p| p.item.clone())
                        .collect::<Vec<_>>(),
                ) {
                    Ok(region) => {
                        cached.region = Some(Arc::new(region));
                        cached.dirty = false;
                    }
                    Err(e) => {
                        self.last_error = Some(e.to_string());
                    }
                }
            }
            let Some(region) = cached.region.as_ref() else {
                continue;
            };
            // A changed source cannot claim its old geometry/material identity.
            // Its ordinary leaf keeps rendering until an exact replacement exists.
            let before = identities.len();
            let states = if cached.dirty || !parts.has_drawn_parts() {
                Vec::new()
            } else {
                region
                    .draws
                    .iter()
                    .map(|draw| {
                        let p = &parts.shared()[draw.id as usize];
                        let state = parts.state(draw.id as usize);
                        if state.drawn {
                            identities.push(p.draw);
                        }
                        state
                    })
                    .collect()
            };
            if outdoor {
                self.outdoor_claimed += identities.len() - before;
            }
            regions.push(FrameRegion {
                key: cached.key,
                region: region.clone(),
                states,
            });
        }
        self.roots.retain(|_, cached| cached.seen == self.frame);
        // Benilla draws buildings first, then outdoor cells front to back.
        if let Some(start) = first_cell {
            regions[start..].sort_unstable_by_key(|r| {
                (
                    view.eye_absolute
                        .distance_squared(r.region.origin)
                        .to_bits(),
                    r.key,
                )
            });
        }
        self.initial = false;
        self.claimed = identities.len();
        let regions = StaticGxFrame::new(view, regions, lights)
            .inspect_err(|error| self.last_error = Some(error.to_string()))
            .ok()?;
        let cohort = if identities.is_empty() {
            None
        } else {
            OpaqueDrawReplacementCohort::new(scene.id(), identities)
                .map(OpaqueDrawReplacementCohort::with_depth_only_ownership)
                .ok()
        };
        Some(StaticWorldFrame { regions, cohort })
    }
}
