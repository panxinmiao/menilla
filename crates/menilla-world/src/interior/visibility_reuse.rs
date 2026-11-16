//! Source scene-still/part-still admission memo, without a second visibility owner.
//! benilla 63167449 model_render/visibility.rs and doodad_anim/mod.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_assets::{
    environment_data::PlacementId,
    source_liquid::CameraProjection,
    source_wmo_portal::{CameraQuery, CameraVerdict, ExteriorWindows, InteriorClaim, PlacementPvs},
};
use myth::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum ProjectionKey {
    Perspective { fov_y: f32, aspect: f32, near: f32 },
    Other,
}
impl From<CameraProjection> for ProjectionKey {
    fn from(value: CameraProjection) -> Self {
        match value {
            CameraProjection::Perspective {
                fov_y,
                aspect,
                near,
            } => Self::Perspective {
                fov_y,
                aspect,
                near,
            },
            CameraProjection::Other => Self::Other,
        }
    }
}

struct SceneInputs {
    eye: [f32; 3],
    rotation: Quat,
    clip: Mat4,
    projection: ProjectionKey,
    origin: Vec3,
    generation: u32,
    claim: Option<InteriorClaim>,
    windows: ExteriorWindows,
    placements: Vec<PlacementPvs>,
}
impl SceneInputs {
    fn matches(
        &self,
        query: CameraQuery,
        frame: &CameraVerdict,
        origin: Vec3,
        generation: u32,
    ) -> bool {
        // The Model lane's unrestricted exterior gate never reads the camera
        // matrix. Its portal/fog verdict still depends on the current claim
        // and placement bits below. Per-row fade, light and shade advance
        // before PartWriterMemo compares the complete common state.
        let camera_independent = matches!(self.windows, ExteriorWindows::Unrestricted)
            && matches!(frame.windows, ExteriorWindows::Unrestricted);
        (camera_independent
            || (self.eye == query.eye_wow
                && self.rotation == query.rotation
                && self.clip == query.clip_from_world
                && self.projection == query.projection.into()))
            && self.origin == origin
            && self.generation == generation
            && self.claim == frame.claim
            && self.windows == frame.windows
            && placements_match(&self.placements, &frame.placements)
    }
    fn new(query: CameraQuery, frame: &CameraVerdict, origin: Vec3, generation: u32) -> Self {
        Self {
            eye: query.eye_wow,
            rotation: query.rotation,
            clip: query.clip_from_world,
            projection: query.projection.into(),
            origin,
            generation,
            claim: frame.claim,
            windows: frame.windows.clone(),
            placements: frame.placements.clone(),
        }
    }
    fn update(&mut self, query: CameraQuery, frame: &CameraVerdict, origin: Vec3, generation: u32) {
        self.eye = query.eye_wow;
        self.rotation = query.rotation;
        self.clip = query.clip_from_world;
        self.projection = query.projection.into();
        self.origin = origin;
        self.generation = generation;
        self.claim = frame.claim;
        if self.windows != frame.windows {
            self.windows.clone_from(&frame.windows);
        }
        if !placements_match(&self.placements, &frame.placements) {
            // A moving camera need not allocate copies of still PVS bitsets.
            self.placements.truncate(frame.placements.len());
            for (index, source) in frame.placements.iter().enumerate() {
                if let Some(saved) = self.placements.get_mut(index) {
                    saved.id = source.id;
                    saved.visible.clone_from(&source.visible);
                    saved.interior_fog.clone_from(&source.interior_fog);
                } else {
                    self.placements.push(source.clone());
                }
            }
        }
    }
}
fn placements_match(a: &[PlacementPvs], b: &[PlacementPvs]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.id == b.id && a.visible == b.visible && a.interior_fog == b.interior_fog
        })
}

#[derive(Default)]
pub(super) struct SceneVisibilityMemo {
    inputs: Option<SceneInputs>,
    epoch: u64,
}
impl SceneVisibilityMemo {
    pub(super) fn invalidate(&mut self) {
        self.inputs = None;
    }
    pub(super) fn observe(
        &mut self,
        query: CameraQuery,
        frame: &CameraVerdict,
        origin: Vec3,
        generation: u32,
    ) -> (u64, bool) {
        let unchanged = self
            .inputs
            .as_ref()
            .is_some_and(|old| old.matches(query, frame, origin, generation));
        if !unchanged {
            self.epoch = self.epoch.wrapping_add(1);
            if let Some(inputs) = &mut self.inputs {
                inputs.update(query, frame, origin, generation);
            } else {
                self.inputs = Some(SceneInputs::new(query, frame, origin, generation));
            }
        }
        (self.epoch, unchanged)
    }
}

/// One completed source part-writer publication. Registration/redress and
/// inherited-group edits invalidate it; live shade/body/material inputs remain
/// in the common value and are compared after their owners have advanced.
#[derive(Default)]
pub(super) struct PartWriterMemo {
    common: Option<super::PartGate>,
    any: bool,
    visible_parts: u64,
}
impl PartWriterMemo {
    pub(super) fn can_reuse(
        &self,
        scene_still: bool,
        geometry_still: bool,
        common: super::PartGate,
    ) -> bool {
        scene_still && geometry_still && self.common == Some(common)
    }
    pub(super) fn remember(&mut self, common: super::PartGate, any: bool, visible_parts: u64) {
        self.common = Some(common);
        self.any = any;
        self.visible_parts = visible_parts;
    }
    pub(super) fn invalidate(&mut self) {
        self.common = None;
    }
    pub(super) fn any(&self) -> bool {
        self.any
    }
    pub(super) fn visible_parts(&self) -> u64 {
        self.visible_parts
    }
}

#[cfg(test)]
mod tests;
