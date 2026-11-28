//! Pinned source model/exterior visibility predicates, without ECS or scene writes.
//! Sources: benilla-world/src/model_render/visibility.rs and exterior_cull.rs,
//! revision 7a403d0506fc4958f9aedb1f358d8032e3720240.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The host composes these terms with its other visibility owners; this module
//! never substitutes an avatar room or turns missing environment data outdoors.
use super::{
    frustum::{Aabb, Frustum},
    window_frustum, CameraVerdict, ExteriorWindows, PlacementId, PlacementPvs, Rect,
};
use glam::{Affine3A, Mat4, Vec3};
use std::collections::BTreeMap;
const MIN_WINDOW_NDC: f32 = 0.02;

pub fn scene_window_frustum(rect: Rect, clip_from_world: &Mat4) -> Option<Frustum> {
    let [x0, y0, x1, y1] = rect;
    if x1 - x0 < MIN_WINDOW_NDC || y1 - y0 < MIN_WINDOW_NDC {
        return None;
    }
    Some(window_frustum(rect, clip_from_world))
}

/// This frame's exterior gate: the window worklist as clip volumes, built once and asked per
/// object by [`apply_exterior_cull`] and by the owners that fold it into their own verdict
/// (`model_render::visibility`, the particle and static-geometry culls).
pub enum ExteriorGate {
    /// Outdoors, the outside leg (`0x6811ca`): the ordinary frustum is the window, so the gate
    /// admits everything and leaves each object to its other owners.
    Open,
    /// Indoors: an object draws only where a sub-frustum admits it. Empty admits nothing, the
    /// sealed room (`0x681199`'s skip), and must never fail open.
    Windows(Vec<Frustum>),
}

impl ExteriorGate {
    /// From the worklist and the world camera. No camera yet is [`Self::Open`]: nothing is on
    /// screen, and a verdict without a view matrix would be arbitrary.
    pub fn build(windows: &ExteriorWindows, clip_from_world: Option<Mat4>) -> Self {
        let ExteriorWindows::Windows(rects) = windows else {
            return Self::Open;
        };
        let Some(clip_from_world) = clip_from_world else {
            return Self::Open;
        };
        Self::Windows(
            rects
                .iter()
                .filter_map(|r| scene_window_frustum(*r, &clip_from_world))
                .collect(),
        )
    }

    /// Whole AABB, per object, as the reference's `0x682f40`: a doodad straddling the doorway edge
    /// draws whole. No `Aabb` (a mesh still loading, or nothing drawn) is admitted: a missing bound
    /// is a timing gap, and blanking on it would flicker the world as tiles stream in.
    pub fn admits(&self, world_from_local: &Affine3A, aabb: Option<&Aabb>) -> bool {
        match (self, aabb) {
            (Self::Open, _) | (_, None) => true,
            (Self::Windows(frusta), Some(aabb)) => frusta
                .iter()
                .any(|f| f.intersects_obb(aabb, world_from_local, true, true)),
        }
    }

    /// The same test for a world-space bounding sphere, the particle lane's form (`EmitterFade`'s
    /// `[rec+0x68]` fade sphere, the owner doodad's bound), through its box, which is looser and so
    /// never hides what the sphere would admit.
    pub fn admits_sphere(&self, center: Vec3, radius: f32) -> bool {
        let aabb = Aabb::from_min_max(center - Vec3::splat(radius), center + Vec3::splat(radius));
        self.admits(&Affine3A::IDENTITY, Some(&aabb))
    }

    pub fn frusta(&self) -> usize {
        match self {
            Self::Open => 0,
            Self::Windows(f) => f.len(),
        }
    }
}

/// The source has separate model and group-only MLIQ lanes. The latter uses an
/// ever-visited latch, while its interior fog still follows the current flood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PieceLane {
    Model,
    WmoLiquid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PieceVerdict {
    pub portal_visible: bool,
    pub exterior_visible: bool,
    /// None leaves the classifier's bit alone for content outside a WMO.
    pub interior_fog: Option<bool>,
}
impl PieceVerdict {
    pub fn visible(self) -> bool {
        self.portal_visible && self.exterior_visible
    }
}

/// Borrow the one camera verdict, constructing its window frusta once. No
/// independently advanced PVS, camera-room state or residency latch is stored.
pub struct VisibilityFrame<'a> {
    instances: BTreeMap<PlacementId, &'a PlacementPvs>,
    own_instance: Option<PlacementId>,
    gate: ExteriorGate,
}
impl<'a> VisibilityFrame<'a> {
    pub fn new(verdict: &'a CameraVerdict, clip_from_world: Mat4) -> Self {
        Self::with_projection(verdict, Some(clip_from_world))
    }

    pub(crate) fn with_projection(verdict: &'a CameraVerdict, clip: Option<Mat4>) -> Self {
        Self {
            instances: verdict.placements.iter().map(|p| (p.id, p)).collect(),
            own_instance: verdict.claim.map(|claim| claim.room.instance),
            gate: ExteriorGate::build(&verdict.windows, clip),
        }
    }
    pub(crate) fn placement(&self, id: PlacementId) -> Option<&PlacementPvs> {
        self.instances.get(&id).copied()
    }
    pub fn exterior(&self) -> &ExteriorGate {
        &self.gate
    }
    pub fn frusta(&self) -> usize {
        self.gate.frusta()
    }
    /// Engine-free extraction of the portal/exterior/fog terms in
    /// apply_model_visibility. No group means the piece has no WmoGroupVis.
    pub fn piece(
        &self,
        group: Option<(PlacementId, &[u16])>,
        lane: PieceLane,
        exterior: bool,
        world_from_local: &Affine3A,
        aabb: Option<&Aabb>,
    ) -> PieceVerdict {
        let instance = group.and_then(|(id, _)| self.placement(id));
        let portal_visible = group.is_none_or(|(_, groups)| {
            instance.is_none_or(|inst| {
                let visible = match lane {
                    PieceLane::Model => &inst.visible,
                    PieceLane::WmoLiquid => &inst.liquid_visited,
                };
                groups
                    .iter()
                    .any(|&g| visible.get(g as usize).copied().unwrap_or(true))
            })
        });
        let interior_fog = group.map(|(_, groups)| {
            instance.is_some_and(|inst| {
                groups
                    .iter()
                    .any(|&g| inst.interior_fog.get(g as usize).copied().unwrap_or(false))
            })
        });
        let own_building = group.is_some_and(|(id, _)| Some(id) == self.own_instance);
        let exterior_visible =
            !exterior || own_building || self.gate.admits(world_from_local, aabb);
        PieceVerdict {
            portal_visible,
            exterior_visible,
            interior_fog,
        }
    }
}
