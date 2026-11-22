//! Pinned benilla unit blob shadows, independent of ECS and render handles.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The source's second-stage texture combine remains untraced: its vertical
//! vertex-alpha ramp is preserved, not described as a fully recovered WoW pass.
mod decal;
mod receivers;
pub use decal::DecalFrame;
use glam::{Quat, Vec3};
pub use receivers::SourceDecalReceivers;

pub const SHADOW_TEXTURE: &str = "textures/shadowblob.blp";
pub const BLOB_SHADOW_SHADER: &str = include_str!("shaders/source_blob_shadow_backend.wgsl");
pub const SHADOW_SORT: f32 = -5.2e4;
pub const DECAL_RASTER: i32 = 32768;
const BOX_CLAMP: f32 = 5.;
const DEGENERATE_EPS: f32 = 2.384e-7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlobBounds {
    /// Unclamped authored Stand clip corners in source-render model-local axes.
    pub min: Vec3,
    pub max: Vec3,
}
#[derive(Clone, Copy, Debug)]
pub struct MountedBounds {
    pub bounds: BlobBounds,
    pub scale: f32,
}
#[derive(Clone, Copy, Debug)]
pub struct BlobPose {
    /// Absolute source-render world position, before host origin subtraction.
    pub feet: Vec3,
    pub rotation: Quat,
    pub scale_x: f32,
    /// Same-frame UnitRenderAlpha equivalent, not M2 tint/texture track alpha.
    pub alpha: f32,
    /// Same-frame inherited/source body election result (including host gate).
    pub drawn: bool,
    /// None until the mount's actual model lands; then use its Stand box.
    pub mount: Option<MountedBounds>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}
#[derive(Clone, Copy, Debug, Default)]
struct ShadowKey {
    feet: Vec3,
    rotation: Quat,
    box_min: Vec3,
    box_max: Vec3,
    alpha: f32,
    receiver_revision: u64,
    shown: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobState {
    Undrawn,
    NoStandClip,
    Degenerate,
    Transparent,
    NoGround,
    Shown,
}

pub struct SourceBlobShadow {
    bounds: Option<BlobBounds>,
    key: ShadowKey,
    vertices: Vec<DecalVertex>,
    state: BlobState,
    rebuilds: u64,
}
impl SourceBlobShadow {
    pub fn new(bounds: Option<BlobBounds>) -> Self {
        Self {
            bounds,
            key: ShadowKey::default(),
            vertices: Vec::new(),
            state: BlobState::NoStandClip,
            rebuilds: 0,
        }
    }
    pub fn set_bounds(&mut self, bounds: Option<BlobBounds>) {
        if self.bounds != bounds {
            self.bounds = bounds;
            self.hide(BlobState::NoStandClip);
        }
    }
    pub fn sync(&mut self, pose: BlobPose, receivers: &SourceDecalReceivers) {
        self.sync_projected(
            pose,
            receivers.receiver_count() as u64,
            |vertices, frame, alpha| {
                receivers.project(
                    vertices,
                    frame,
                    |p| projected_alpha(frame, alpha, p.y),
                    |x, z| frame.rect_uv(x, z),
                )
            },
        );
    }

    /// Query the host's resident solid receivers in the same scene space as the pose.
    pub fn sync_with_receivers(
        &mut self,
        pose: BlobPose,
        receiver_revision: u64,
        visit: impl FnOnce(Vec3, Vec3, &mut dyn FnMut([Vec3; 3])),
    ) {
        self.sync_projected(pose, receiver_revision, |vertices, frame, alpha| {
            // The blob's rotated box was already axis-aligned by projection_frame.
            let min = frame.center + Vec3::new(frame.min_x, frame.min_y, frame.min_z);
            let max = frame.center + Vec3::new(frame.max_x, frame.max_y, frame.max_z);
            visit(min, max, &mut |tri| {
                frame.append_triangle(
                    vertices,
                    tri,
                    |p| projected_alpha(frame, alpha, p.y),
                    |x, z| frame.rect_uv(x, z),
                );
            });
            !vertices.is_empty()
        });
    }

    fn sync_projected(
        &mut self,
        pose: BlobPose,
        receiver_revision: u64,
        project: impl FnOnce(&mut Vec<DecalVertex>, &DecalFrame, f32) -> bool,
    ) {
        if !pose.drawn {
            return self.hide(BlobState::Undrawn);
        }
        let (bounds, extra_scale) = match pose.mount {
            Some(mount) => (Some(mount.bounds), mount.scale),
            None => (self.bounds, 1.),
        };
        let Some(bounds) = bounds else {
            return self.hide(BlobState::NoStandClip);
        };
        let s = (pose.scale_x * extra_scale).max(0.);
        let bmin = bounds
            .min
            .clamp(Vec3::splat(-BOX_CLAMP), Vec3::splat(BOX_CLAMP))
            * s;
        let bmax = bounds
            .max
            .clamp(Vec3::splat(-BOX_CLAMP), Vec3::splat(BOX_CLAMP))
            * s;
        if bmax.x - bmin.x <= DEGENERATE_EPS || bmax.z - bmin.z <= DEGENERATE_EPS {
            return self.hide(BlobState::Degenerate);
        }
        let alpha = pose.alpha;
        if alpha <= 0. {
            return self.hide(BlobState::Transparent);
        }
        let next = ShadowKey {
            feet: pose.feet,
            rotation: pose.rotation,
            box_min: bmin,
            box_max: bmax,
            alpha,
            receiver_revision,
            shown: true,
        };
        if self.key.shown && !key_changed(&self.key, &next) {
            self.state = BlobState::Shown;
            return;
        }
        let frame = projection_frame(pose.feet, pose.rotation, bmin, bmax);
        let span_v = frame.max_y - frame.min_y;
        self.vertices.clear();
        let projected = span_v > 0. && project(&mut self.vertices, &frame, alpha);
        self.key = next;
        self.key.shown = projected;
        self.rebuilds += 1;
        self.state = if projected {
            BlobState::Shown
        } else {
            self.vertices.clear();
            BlobState::NoGround
        };
    }
    fn hide(&mut self, state: BlobState) {
        self.key.shown = false;
        self.vertices.clear();
        self.state = state;
    }
    pub fn vertices(&self) -> &[DecalVertex] {
        &self.vertices
    }
    pub fn anchor(&self) -> Vec3 {
        self.key.feet
    }
    pub fn state(&self) -> BlobState {
        self.state
    }
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }
}

fn projection_frame(feet: Vec3, rotation: Quat, bmin: Vec3, bmax: Vec3) -> DecalFrame {
    let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
    let (mut min_z, mut max_z) = (f32::MAX, f32::MIN);
    for (x, z) in [
        (bmin.x, bmin.z),
        (bmin.x, bmax.z),
        (bmax.x, bmin.z),
        (bmax.x, bmax.z),
    ] {
        let w = rotation * Vec3::new(x, 0., z);
        (min_x, max_x) = (min_x.min(w.x), max_x.max(w.x));
        (min_z, max_z) = (min_z.min(w.z), max_z.max(w.z));
    }
    let half_v = (bmax.y - bmin.y) * 0.5;
    DecalFrame {
        center: feet,
        sin: 0.,
        cos: 1.,
        min_x,
        max_x,
        min_z,
        max_z,
        min_y: -half_v * (5. / 3.),
        max_y: half_v,
    }
}
fn key_changed(a: &ShadowKey, b: &ShadowKey) -> bool {
    const POS_EPS: f32 = 1e-3;
    a.feet.distance_squared(b.feet) > POS_EPS * POS_EPS
        || a.rotation.angle_between(b.rotation) > 1e-3
        || (a.box_min - b.box_min).abs().max_element() > POS_EPS
        || (a.box_max - b.box_max).abs().max_element() > POS_EPS
        || (a.alpha - b.alpha).abs() > 1. / 255.
        || a.receiver_revision != b.receiver_revision
}
fn projected_alpha(frame: &DecalFrame, alpha: f32, y: f32) -> f32 {
    alpha * shadow_ramp((y - frame.min_y) / (frame.max_y - frame.min_y))
}

fn shadow_ramp(u: f32) -> f32 {
    let x = 12. * u.clamp(0., 1.);
    if x < 2. {
        0.5 * x
    } else if x < 10. {
        1.
    } else {
        (0.5 * (12. - x)).max(0.)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod reference_fixtures;
