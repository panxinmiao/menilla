//! Same-frame room admission and water-side routing for standalone source effects.
//! Uses the model owner's body query and the pinned particle water-side test;
//! it never borrows the camera's room for an effect or elects a second camera.
use crate::{
    effects::{EffectPolicy, SourceEffectMaterial},
    runtime::scene_state::SourceSceneState,
};
use anyhow::Result;
use benilla_formats::{LiquidKind, M2Bounds, NO_GROUP_LIQUID};
use menilla_assets::{
    source_liquid::LiquidClaim,
    source_wmo_portal::{
        body::{BodyVisibilityFrame, UnitRoomClaim},
        Aabb, CameraVerdict, PreparedEnvironment,
    },
    wow_to_myth,
};
use myth::prelude::{Affine3A, Mat4, Vec3};

pub struct RoutingFrame<'a> {
    environment: &'a PreparedEnvironment,
    camera: &'a CameraVerdict,
    visibility: BodyVisibilityFrame<'a>,
    origin: Vec3,
}

impl<'a> RoutingFrame<'a> {
    pub fn new(source: &'a SourceSceneState) -> Option<Self> {
        let (environment, camera, clip, origin) = source.body_sample()?;
        Some(Self {
            environment,
            camera,
            visibility: BodyVisibilityFrame::new(environment, camera, Some(clip)),
            origin,
        })
    }

    pub fn from_parts(
        environment: &'a PreparedEnvironment,
        camera: &'a CameraVerdict,
        clip: myth::prelude::Mat4,
        origin: Vec3,
    ) -> Self {
        Self {
            environment,
            camera,
            visibility: BodyVisibilityFrame::new(environment, camera, Some(clip)),
            origin,
        }
    }
    /// `transform` is the host's local-render model transform. Bounds retain
    /// authored WoW model axes and are converted exactly once before the query.
    /// The host keeps the returned claim with its effect's lifecycle.
    pub fn policy(
        &self,
        transform: Mat4,
        bounds: Option<&M2Bounds>,
        previous: Option<&UnitRoomClaim>,
        generation: u32,
    ) -> Result<(EffectPolicy, UnitRoomClaim, Option<SourceEffectMaterial>)> {
        let mut absolute = Affine3A::from_mat4(transform);
        absolute.translation += myth::math::Vec3A::from(self.origin);
        let local_bound = bounds.map(|b| {
            let a = wow_to_myth(b.bbox_min);
            let z = wow_to_myth(b.bbox_max);
            Aabb::from_min_max(a.min(z), a.max(z))
        });
        let room = self.environment.sample_body_room(
            &absolute,
            local_bound.as_ref(),
            previous,
            generation,
        )?;
        let visible = self
            .visibility
            .body(room.room(), &absolute, local_bound.as_ref())
            .unwrap_or(true);
        let center = local_bound
            .as_ref()
            .map_or(Vec3::ZERO, |b| Vec3::from(b.center));
        let world_center = absolute.transform_point3(center);
        let radius = bounds.map_or(0., |b| b.sphere_radius) * absolute.matrix3.x_axis.length();

        // Same source lane as WorldRooms::publish: only the effect's sampled
        // body room may select a WMO liquid; no room means the outdoor ADT lane.
        let claim = room.room().map_or(LiquidClaim::Outdoors, |room| {
            let raw = self.environment.source();
            let flooded = raw
                .wmo_placements
                .iter()
                .find(|p| p.id == room.instance)
                .and_then(|p| raw.wmo_models.get(p.model as usize))
                .and_then(|m| m.groups.get(usize::from(room.group)))
                .and_then(Option::as_ref)
                .map(|g| g.nav.group_liquid)
                .filter(|kind| *kind != NO_GROUP_LIQUID)
                .and_then(|kind| LiquidKind::from_nibble((kind & 0xf) as u8));
            LiquidClaim::Inside { room, flooded }
        });
        let above = self
            .environment
            .signed_liquid_height(world_center, claim)
            .is_none_or(|d| d >= -radius);
        let far_side_of_water = if self.camera.liquid.submersion.any() {
            above
        } else {
            !above
        };
        Ok((
            EffectPolicy {
                visible,
                alpha: 1.,
                committed_light: None,
                far_side_of_water,
            },
            room,
            None,
        ))
    }
}
