//! Source scene-still/part-still admission memo, without a second visibility owner.
//! benilla 63167449 model_render/visibility.rs and doodad_anim/mod.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_assets::{
    environment_data::PlacementId,
    source_liquid::CameraProjection,
    source_wmo_portal::{CameraQuery, CameraVerdict, ExteriorWindows, InteriorClaim, PlacementPvs},
};
use myth::prelude::*;
use rustc_hash::FxHashMap;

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
    fn update(
        &mut self,
        query: CameraQuery,
        frame: &CameraVerdict,
        origin: Vec3,
        generation: u32,
        placements_changed: bool,
    ) {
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
        if placements_changed {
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
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| placement_matches(a, b))
}

fn placement_matches(a: &PlacementPvs, b: &PlacementPvs) -> bool {
    a.id == b.id && a.visible == b.visible && a.interior_fog == b.interior_fog
}

#[derive(Default)]
pub(super) struct SceneVisibilityMemo {
    inputs: Option<SceneInputs>,
    epoch: u64,
    // Index into the last SceneInputs and the last change to that placement.
    placements: FxHashMap<PlacementId, (usize, u64)>,
}
impl SceneVisibilityMemo {
    pub(super) fn invalidate(&mut self) {
        self.inputs = None;
        self.placements.clear();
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
            let placements_changed = self
                .inputs
                .as_ref()
                .is_none_or(|old| !placements_match(&old.placements, &frame.placements));
            if placements_changed {
                self.update_placement_epochs(&frame.placements);
            }
            if let Some(inputs) = &mut self.inputs {
                inputs.update(query, frame, origin, generation, placements_changed);
            } else {
                self.inputs = Some(SceneInputs::new(query, frame, origin, generation));
            }
        }
        (self.epoch, unchanged)
    }

    fn update_placement_epochs(&mut self, current: &[PlacementPvs]) {
        let previous = self
            .inputs
            .as_ref()
            .map(|inputs| inputs.placements.as_slice())
            .unwrap_or_default();
        self.placements = current
            .iter()
            .enumerate()
            .map(|(index, placement)| {
                let epoch = self
                    .placements
                    .get(&placement.id)
                    .filter(|&&(old, _)| placement_matches(&previous[old], placement))
                    .map_or(self.epoch, |&(_, epoch)| epoch);
                (placement.id, (index, epoch))
            })
            .collect();
    }

    /// Outdoors, a model's only portal inputs are its own placement's PVS
    /// and fog bits. Distance fade and other live inputs still use PartGate.
    pub(super) fn part_key(
        &self,
        generation: u32,
        placement: Option<PlacementId>,
        windows: &ExteriorWindows,
    ) -> PartVisibilityKey {
        if matches!(windows, ExteriorWindows::Unrestricted) {
            let placement_epoch = placement
                .and_then(|id| self.placements.get(&id))
                .map_or(0, |&(_, epoch)| epoch);
            PartVisibilityKey::Open {
                generation,
                placement,
                placement_epoch,
            }
        } else {
            PartVisibilityKey::Scene(self.epoch)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum PartVisibilityKey {
    Open {
        generation: u32,
        placement: Option<PlacementId>,
        placement_epoch: u64,
    },
    Scene(u64),
}

impl PartVisibilityKey {
    /// Open exterior gates use only the placement's portal and fog bits.
    /// A window tests each leaf's transformed bounds against its clip volume.
    pub(super) fn can_remember(self, scene_still: bool, geometry_still: bool) -> bool {
        matches!(self, Self::Open { .. }) || (scene_still && geometry_still)
    }
}

/// One completed source part-writer publication. Registration/redress and
/// inherited-group edits invalidate it; live shade/body/material inputs remain
/// in the common value and are compared after their owners have advanced.
#[derive(Default)]
pub(super) struct PartWriterMemo {
    published: Option<(PartVisibilityKey, super::PartGate)>,
    scene_epoch: u64,
    any: bool,
    visible_parts: u64,
}
impl PartWriterMemo {
    pub(super) fn can_reuse(
        &self,
        scene_epoch: u64,
        geometry_still: bool,
        common: super::PartGate,
        key: impl FnOnce() -> PartVisibilityKey,
    ) -> bool {
        self.published.is_some_and(|(published_key, previous)| {
            previous == common
                && published_key.can_remember(self.scene_epoch == scene_epoch, geometry_still)
                && (self.scene_epoch == scene_epoch || published_key == key())
        })
    }

    pub(super) fn accept_scene(&mut self, scene_epoch: u64) {
        self.scene_epoch = scene_epoch;
    }

    pub(super) fn remember(
        &mut self,
        scene_epoch: u64,
        key: PartVisibilityKey,
        common: super::PartGate,
        any: bool,
        visible_parts: u64,
    ) {
        self.scene_epoch = scene_epoch;
        self.published = Some((key, common));
        self.any = any;
        self.visible_parts = visible_parts;
    }
    pub(super) fn invalidate(&mut self) {
        self.published = None;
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
