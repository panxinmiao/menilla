//! Source m2_fade/EmitterFade worklist gate. No actor-room or distance guess.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use menilla_assets::source_wmo_portal::{
    visibility::ExteriorGate, CameraVerdict, Frustum, PlacementId,
};

#[derive(Clone)]
pub struct GateSource {
    center: Vec3,
    radius: f32,
    instance: Option<PlacementId>,
    groups: Vec<u16>,
}
#[derive(Clone, Copy, Debug)]
pub struct GateVerdict {
    pub drawn: bool,
    pub alpha: f32,
}
impl GateSource {
    pub fn from_metadata(
        placement: &Value,
        model: &Value,
        world: Affine3A,
        scale: f32,
    ) -> Result<Self> {
        ensure!(
            model["source_model_lighting_status"] == "ready",
            "source header bounds were not read"
        );
        let bounds: Option<benilla_formats::M2Bounds> =
            serde_json::from_value(model["source_model_bounds"].clone())?;
        // Source m2_fade explicitly uses infinity when a read model has no box.
        let (radius, center) = bounds.map_or((f32::INFINITY, Vec3::ZERO), |b| {
            let c = (Vec3::from(b.bbox_min) + Vec3::from(b.bbox_max)) * 0.5;
            (b.sphere_radius * scale, Vec3::new(-c.y, c.z, -c.x))
        });
        let instance = (placement["wmo_portal_instance"] == true)
            .then(|| placement["wmo_placement_id"].as_u64())
            .flatten()
            .map(PlacementId);
        let groups = if instance.is_some() {
            placement["wmo_groups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_u64().and_then(|g| u16::try_from(g).ok()))
                .collect()
        } else {
            vec![]
        };
        Ok(Self {
            radius,
            center: world.transform_point3(center),
            instance,
            groups,
        })
    }
    pub fn sample(
        &self,
        verdict: &CameraVerdict,
        clip_from_absolute: Mat4,
        origin: Vec3,
        camera_absolute: Vec3,
        camera_forward: Vec3,
        farclip: f32,
    ) -> GateVerdict {
        let center = self.center + origin;
        let (dx, dz) = (center.x - camera_absolute.x, center.z - camera_absolute.z);
        let alpha = doodad_fade_alpha(self.radius, (dx * dx + dz * dz).sqrt());
        let within = (center - camera_absolute).dot(camera_forward) - self.radius <= farclip;
        let frustum = Frustum::from_clip_from_world(&clip_from_absolute);
        // Verbatim Bevy 0.18.1 intersects_sphere(...,false), without the far plane.
        let lateral = !frustum.half_spaces[..=4]
            .iter()
            .any(|plane| plane.normal_d().dot(center.extend(1.)) + self.radius <= 0.);
        let exterior = self.instance.is_some()
            && self.instance == verdict.claim.map(|c| c.room.instance)
            || ExteriorGate::build(&verdict.windows, Some(clip_from_absolute))
                .admits_sphere(center, self.radius);
        let room = if self.groups.is_empty() {
            true
        } else {
            self.instance
                .and_then(|id| verdict.placements.iter().find(|p| p.id == id))
                .is_some_and(|p| {
                    self.groups
                        .iter()
                        .any(|&g| p.visible.get(g as usize).copied().unwrap_or(true))
                })
        };
        GateVerdict {
            drawn: alpha > 0. && within && lateral && exterior && room,
            alpha: if within { alpha } else { 0. },
        }
    }
}

fn fade_bucket(radius: f32) -> Option<(f32, f32)> {
    const NEVER_FADE_RADIUS: f32 = 7.;
    const BUCKETS: [(f32, f32, f32); 3] = [
        (0.5, 40., 10.),
        (2.5, 100., 25.),
        (NEVER_FADE_RADIUS, 150., 50.),
    ];
    if radius > NEVER_FADE_RADIUS {
        return None;
    }
    let (_, start, range) = BUCKETS
        .iter()
        .copied()
        .find(|(max_r, _, _)| radius <= *max_r)
        .unwrap_or((NEVER_FADE_RADIUS, 150., 50.));
    Some((start, range))
}

pub(crate) fn doodad_fade_band(radius: f32) -> Option<(f32, f32)> {
    fade_bucket(radius).map(|(start, range)| (start + radius, start + range + radius))
}

pub fn doodad_fade_alpha(radius: f32, horiz_dist: f32) -> f32 {
    fade_bucket(radius).map_or(1., |(start, range)| {
        (1. - ((horiz_dist - radius) - start) / range).clamp(0., 1.)
    })
}
