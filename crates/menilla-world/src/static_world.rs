//! World-owned retained WMO regions. Original leaves remain authoritative for
//! source visibility, picking, light/probe ownership and every non-color pass.
use crate::interior::{RetainedWmoPart, RetainedWmoSource, WorldRooms};
use menilla_assets::{
    source_light_gpu::SourceLightBindings,
    static_gx::{
        bake_region, FrameRegion, GxView, Region, StaticGxPass, IDLE_FRAMES, MAX_DIRTY_FRAMES,
        REBAKE_FRAMES,
    },
};
use myth::{assets::AssetServer, prelude::*, renderer::OpaqueDrawReplacementCohort};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

struct Cached {
    key: u64,
    signature: Option<Arc<[RetainedWmoPart]>>,
    region: Option<Arc<Region>>,
    dirty: bool,
    changed_at: u32,
    dirty_since: u32,
}
pub(crate) struct StaticWorld {
    pub pass: StaticGxPass,
    enabled: bool,
    roots: HashMap<NodeHandle, Cached>,
    frame: u32,
    next_region: u64,
    initial: bool,
    candidates: usize,
    claimed: usize,
    last_error: Option<String>,
    prewarm_scene: Option<u32>,
}
impl Default for StaticWorld {
    fn default() -> Self {
        Self {
            pass: StaticGxPass::default(),
            enabled: std::env::var("WOW_STATIC_GX").as_deref() != Ok("0"),
            roots: HashMap::new(),
            frame: 0,
            next_region: 0,
            initial: true,
            candidates: 0,
            claimed: 0,
            last_error: None,
            prewarm_scene: None,
        }
    }
}
impl StaticWorld {
    pub fn request_resident_prewarm(&mut self, region_budget: usize) {
        if !self.pass.resident_prewarm_status().requested {
            self.prewarm_scene = None;
        }
        self.pass.request_resident_prewarm(region_budget);
    }
    pub fn cancel_resident_prewarm(&mut self) {
        self.pass.cancel_resident_prewarm();
        self.prewarm_scene = None;
    }
    pub fn resident_prewarm_status(&self) -> menilla_assets::static_gx::ResidentPrewarmStatus {
        self.pass.resident_prewarm_status()
    }
    #[cfg(test)]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"enabled":self.enabled,"scope":"rigid eligible WMO groups; M2/props/faders retain ordinary path",
            "resident_regions":self.roots.len(),"candidate_parts":self.candidates,"claimed_parts":self.claimed,
            "last_error":self.last_error,"gpu":self.pass.stats()})
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn capture_owned(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        rooms: &WorldRooms,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> (Option<menilla_assets::static_gx::StaticGxFrame>, Option<OpaqueDrawReplacementCohort>) {
        let cohort = self.prepare(scene, assets, rooms, origin, lights);
        (self.pass.take_frame(), cohort)
    }

    pub fn prepare(
        &mut self,
        scene: &Scene,
        assets: &AssetServer,
        rooms: &WorldRooms,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> Option<OpaqueDrawReplacementCohort> {
        // Requests belong to one actual scene, independently of its camera/PVS.
        // An old covered world cannot continue warming a replacement scene.
        if self
            .prewarm_scene
            .is_some_and(|previous| previous != scene.id())
        {
            self.cancel_resident_prewarm();
        } else if self.pass.resident_prewarm_status().requested {
            self.prewarm_scene = Some(scene.id());
        }
        let prewarming = self.pass.resident_prewarm_status().requested;
        self.frame = self.frame.wrapping_add(1);
        self.claimed = 0;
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
        let sources = if self.enabled {
            rooms.retained_wmos(scene, assets, origin, &lights)
        } else {
            vec![]
        };
        let live: HashSet<_> = sources.iter().map(|s| s.root).collect();
        self.roots.retain(|root, _| live.contains(root));
        let mut regions = Vec::new();
        let mut identities = Vec::new();
        for RetainedWmoSource { root, parts } in sources {
            self.candidates += parts.len();
            let cached = self.roots.entry(root).or_insert_with(|| {
                self.next_region += 1;
                Cached {
                    key: self.next_region,
                    signature: None,
                    region: None,
                    dirty: true,
                    changed_at: self.frame,
                    dirty_since: self.frame,
                }
            });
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
            if cached.dirty && due {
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
            let states = if cached.dirty {
                vec![Default::default(); region.draws.len()]
            } else {
                region
                    .draws
                    .iter()
                    .map(|draw| {
                        let p = &parts.shared()[draw.id as usize];
                        let mut state = parts.state(draw.id as usize);
                        state.drawn &= !cached.dirty;
                        if state.drawn {
                            identities.push(p.draw);
                        }
                        state
                    })
                    .collect()
            };
            regions.push(FrameRegion {
                key: cached.key,
                region: region.clone(),
                states,
            });
        }
        self.initial = false;
        self.claimed = identities.len();
        if let Err(error) = self.pass.set_frame(view, regions, lights) {
            self.last_error = Some(error.to_string());
            return None;
        }
        if identities.is_empty() {
            return None;
        }
        OpaqueDrawReplacementCohort::new(scene.id(), identities)
            .map(OpaqueDrawReplacementCohort::with_depth_only_ownership)
            .ok()
    }
}
