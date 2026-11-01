//! Same-frame Myth camera bindings for the pinned source environment pipeline.
//! Query state belongs to this world, while immutable geometry belongs to the
//! cached map package. Neither camera inspection nor menu previews inherit a
//! previous world's room, liquid or fog state.
use crate::interior::WorldRooms;
use benilla_formats::environment::RegionEnvironment;
use menilla_assets::DecodedModel;
use myth::prelude::*;
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, sync::Arc};
fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}
fn array3(value: &Value) -> Option<[f32; 3]> {
    let a = value.as_array().filter(|a| a.len() == 3)?;
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
    ])
}
mod lights;
#[cfg(test)]
pub use lights::PreparedPropProbe;
pub use lights::WorldLightSample;
use menilla_assets::{
    model_lighting::{self, LightingSampleInput, ResolvedModelLighting, WmoCrossfade},
    source_liquid::CameraProjection,
    source_wmo_portal::{CameraQuery, CameraVerdict, PreparedEnvironment},
};

/// Explicit host policy, matching pinned ViewDistance's default. It is the
/// detailed-world wall/fog distance, NOT the infinite reverse-Z projection far.
pub const SOURCE_VIEW_DISTANCE: f32 = 350.;

pub struct RenderSample<'a> {
    pub environment: &'a PreparedEnvironment,
    pub camera: &'a CameraVerdict,
    pub light: &'a ResolvedModelLighting,
    pub origin: Vec3,
    pub eye_absolute: Vec3,
}

/// The atmosphere uses the same room verdict and light election as models.
pub struct AtmosphereSample<'a> {
    pub render: RenderSample<'a>,
    pub map: u32,
    pub minute: f32,
    pub wmo_weight: f32,
    pub ground: Arc<menilla_assets::source_wmo_portal::SourceGroundQuery>,
}

pub struct SourceSceneState {
    rooms: Option<WorldRooms>,
    origin: Vec3,
    map: u32,
    clip_from_world: Mat4,
    lighting: Option<ResolvedModelLighting>,
    ramp: WmoCrossfade,
    unavailable: Option<String>,
    frames: u64,
    query_micros: u128,
    eye_wow: [f32; 3],
    minute: f32,
    sky_density: f32,
    view_distance: f32,
    world_lights: lights::WorldLights,
    decals: Option<Arc<menilla_assets::source_blob_shadow::SourceDecalReceivers>>,
}

impl SourceSceneState {
    /// One source view wall feeds lighting/fog and every host culling consumer.
    pub fn set_view_distance(&mut self, value: f32) {
        self.view_distance = value.clamp(177., 777.);
    }
    pub fn view_distance(&self) -> f32 {
        self.view_distance
    }
    pub fn new(
        raw: Option<Arc<RegionEnvironment>>,
        region: &Value,
        models: &BTreeMap<String, Arc<DecodedModel>>,
    ) -> Self {
        Self::new_with_body_geometry(raw, region, models, &[])
    }
    /// Cold resident M2 body geometry in local render coordinates. WMO camera
    /// faces are deliberately not accepted as body hulls.
    pub fn new_with_body_geometry(
        raw: Option<Arc<RegionEnvironment>>,
        region: &Value,
        models: &BTreeMap<String, Arc<DecodedModel>>,
        body_local: &[[Vec3; 3]],
    ) -> Self {
        let mut state = Self {
            rooms: None,
            origin: Vec3::ZERO,
            map: 0,
            clip_from_world: Mat4::IDENTITY,
            lighting: None,
            ramp: WmoCrossfade::default(),
            unavailable: None,
            frames: 0,
            query_micros: 0,
            eye_wow: [0.; 3],
            minute: 720.,
            sky_density: 0.,
            view_distance: SOURCE_VIEW_DISTANCE,
            world_lights: lights::WorldLights::prepare(raw.as_deref(), region, models),
            decals: None,
        };
        let result = (|| -> Result<_, Box<dyn Error>> {
            let raw = raw
                .as_ref()
                .ok_or_else(|| invalid("menu has no loaded world environment"))?;
            let center = array3(&region["center_wow"])
                .filter(|p| p.iter().all(|v| v.is_finite()))
                .ok_or_else(|| invalid("environment origin invalid"))?;
            let map = region["map_id"]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| invalid("environment map identity invalid"))?;
            let origin = Vec3::new(-center[1], center[2], -center[0]);
            let body = Arc::new(
                body_local
                    .iter()
                    .map(|tri| tri.map(|point| point + origin))
                    .collect(),
            );
            let prepared = WorldRooms::from_environment_with_body(raw.clone(), body)?;
            let decals = Arc::new(
                menilla_assets::source_blob_shadow::SourceDecalReceivers::from_environment(raw)?,
            );
            Ok((prepared, origin, map, decals))
        })();
        match result {
            Ok((prepared, origin, map, decals)) => {
                state.decals = Some(decals);
                state.rooms = Some(prepared);
                state.origin = origin;
                state.map = map;
            }
            Err(error) => state.unavailable = Some(error.to_string()),
        }
        state
    }

    pub fn sync(
        &mut self,
        camera: Option<&Camera>,
        transform: Option<&Transform>,
        dt: f32,
        inspection: bool,
        catalog: Option<&benilla_formats::LightCatalog>,
    ) {
        self.sync_environment(camera, transform, dt, inspection, catalog, 720., 0.);
    }

    /// Resolve lighting only after this frame's weather tick, as the source
    /// frame ladder does. The host owns its clock and weather packet source.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_environment(
        &mut self,
        camera: Option<&Camera>,
        transform: Option<&Transform>,
        dt: f32,
        inspection: bool,
        catalog: Option<&benilla_formats::LightCatalog>,
        minute: f32,
        sky_density: f32,
    ) {
        if !minute.is_finite() || !sky_density.is_finite() {
            self.clear("source atmosphere clock/weather input is invalid");
            return;
        }
        self.minute = minute.rem_euclid(1440.);
        self.sky_density = sky_density;
        // Preview has an intentional independent environment policy. Clearing
        // the ramp also prevents carrying a staged indoor fog back into play.
        if inspection {
            self.clear("actor inspection does not sample the world environment");
            return;
        }
        let Some(prepared) = self.rooms.as_mut() else {
            return;
        };
        let Some(camera) = camera else {
            self.clear("world camera unavailable");
            return;
        };
        let Some(transform) = transform else {
            self.clear("world camera transform unavailable");
            return;
        };
        let Some((query, eye_wow)) = camera_query(camera, self.origin, transform) else {
            self.clear("world camera pose is invalid");
            return;
        };
        let started = web_time::Instant::now();
        match prepared.sample(query) {
            Ok(verdict) => {
                self.clip_from_world = query.clip_from_world;
                self.query_micros = started.elapsed().as_micros();
                self.frames += 1;
                self.eye_wow = eye_wow;
                self.lighting = catalog.map(|catalog| {
                    model_lighting::sample_model_lighting(
                        catalog,
                        LightingSampleInput {
                            map: self.map,
                            camera_wow: eye_wow,
                            minute: self.minute as u32,
                            minute_f: self.minute,
                            submersion: verdict.liquid.submersion,
                            eye_z: verdict.liquid.eye_z,
                            ghost: false,
                            sky_density: self.sky_density,
                            farclip: self.view_distance,
                            wmo_fog_target: verdict.fog,
                            delta_seconds: dt,
                        },
                        &mut self.ramp,
                    )
                });
                self.world_lights.sample(&verdict);
                self.unavailable = None;
            }
            Err(error) => self.clear(&error.to_string()),
        }
    }

    fn clear(&mut self, reason: &str) {
        if let Some(rooms) = &mut self.rooms {
            rooms.clear_frame();
        }
        self.lighting = None;
        self.ramp = WmoCrossfade::default();
        self.unavailable = Some(reason.to_owned());
        self.world_lights.clear_frame();
    }

    pub fn enter_inspection(&mut self) {
        self.clear("actor inspection does not sample the world environment");
    }

    /// Bind exact MCNK bounds to this world's source exterior/portal flood.
    pub fn bind_terrain(
        &mut self,
        scene: &Scene,
        assets: &myth::assets::AssetServer,
        root: NodeHandle,
    ) {
        if let Some(rooms) = self.rooms.as_mut() {
            rooms.bind_terrain(scene, assets, root);
        }
    }

    pub fn publish_terrain(&mut self, scene: &mut Scene) {
        if let Some(rooms) = self.rooms.as_mut() {
            rooms.publish_terrain(scene, self.origin);
        }
    }

    /// Serial of this owner's source environment sample, including zero-delta updates.
    pub fn frame_serial(&self) -> u64 {
        self.frames
    }

    /// The matrices and verdict are sampled from the same actual camera pose.
    /// Absolute source geometry and local scene bounds meet only at this origin.
    pub fn visibility_sample(&self) -> Option<(&CameraVerdict, Mat4, Vec3)> {
        self.rooms
            .as_ref()
            .and_then(WorldRooms::verdict)
            .map(|verdict| (verdict, self.clip_from_world, self.origin))
    }

    pub fn body_sample(&self) -> Option<(&PreparedEnvironment, &CameraVerdict, Mat4, Vec3)> {
        self.rooms
            .as_ref()
            .and_then(WorldRooms::prepared)
            .zip(self.rooms.as_ref().and_then(WorldRooms::verdict))
            .map(|(environment, verdict)| (environment, verdict, self.clip_from_world, self.origin))
    }

    /// A followed body's room/liquid query precedes camera seating, so it must
    /// not depend on the previous camera verdict already being available.
    pub fn prepared_environment(&self) -> Option<(&PreparedEnvironment, Vec3)> {
        self.rooms
            .as_ref()
            .and_then(WorldRooms::prepared)
            .map(|environment| (environment, self.origin))
    }

    pub fn decal_receivers(
        &self,
    ) -> Option<Arc<menilla_assets::source_blob_shadow::SourceDecalReceivers>> {
        self.decals.clone()
    }
    pub fn decal_triangles_in_rect(&self, min: Vec2, max: Vec2) -> Vec<[[f32; 3]; 3]> {
        let Some(receivers) = &self.decals else {
            return Vec::new();
        };
        let offset = Vec2::new(self.origin.x, self.origin.z);
        receivers
            .triangles_in_rect(min + offset, max + offset)
            .into_iter()
            .map(|tri| tri.map(|p| (Vec3::from_array(p) - self.origin).to_array()))
            .collect()
    }
    /// Actual body ray: authored ADT/WMO walk faces and resident M2 physical
    /// hulls. Camera-only WMO faces and decal receiver policy stay independent.
    pub fn cast_ground_hit(
        &self,
        local_position: Vec3,
        max_drop: f32,
    ) -> Option<menilla_assets::source_wmo_portal::GroundHit> {
        let ground = self.rooms.as_ref()?.ground_query()?;
        let mut hit = ground.cast_hit(local_position + self.origin, max_drop)?;
        hit.height -= self.origin.y;
        Some(hit)
    }
    pub fn cast_ground_down(&self, local_position: Vec3, max_drop: f32) -> Option<f32> {
        self.cast_ground_hit(local_position, max_drop)
            .map(|hit| hit.height)
    }

    /// Prepared CPU inputs only. This does not publish lights or SH slots to GPU;
    /// the eventual sole buffer owner must bind actual render lifetimes.
    pub fn world_light_inputs(&self) -> Option<WorldLightSample<'_>> {
        self.world_lights.sample_inputs()
    }

    pub fn render_sample(&self) -> Option<RenderSample<'_>> {
        Some(RenderSample {
            environment: self.rooms.as_ref()?.prepared()?,
            camera: self.rooms.as_ref()?.verdict()?,
            light: self.lighting.as_ref()?,
            origin: self.origin,
            eye_absolute: Vec3::new(-self.eye_wow[1], self.eye_wow[2], -self.eye_wow[0]),
        })
    }

    pub fn liquid_surfaces(&self) -> Option<&[menilla_assets::source_liquid::WaterChunkInfo]> {
        Some(self.rooms.as_ref()?.prepared()?.liquid_surfaces())
    }

    pub fn atmosphere_sample(&self) -> Option<AtmosphereSample<'_>> {
        Some(AtmosphereSample {
            render: self.render_sample()?,
            map: self.map,
            minute: self.minute,
            wmo_weight: self.ramp.t(),
            ground: self.rooms.as_ref()?.ground_query()?,
        })
    }

    pub fn skybox(
        &self,
        catalog: Option<&benilla_formats::LightCatalog>,
    ) -> Option<crate::environment::sky::SkyboxSelection> {
        let sample = self.render_sample()?;
        Some(crate::environment::sky::resolve_skybox(
            sample.environment.source(),
            &sample.camera.placements,
            catalog,
            self.map,
            self.eye_wow,
            false,
            self.ramp.t(),
        ))
    }

    pub fn diagnostics(&self) -> Value {
        let Some(verdict) = self.rooms.as_ref().and_then(WorldRooms::verdict) else {
            return json!({"status":"unavailable","reason":self.unavailable,
                "used_by_renderer":false,"no_outdoor_or_dry_fallback":true,
                "world_light_inputs":self.world_lights.diagnostics()});
        };
        let light = self.lighting.as_ref().map(|l| json!({
            "ambient":l.ambient,"diffuse":l.diffuse,"spec":l.spec,"sun_dir":l.sun_dir.to_array(),
            "scene_fog":{"color":l.scene_fog.color,"start":l.scene_fog.start,"end":l.scene_fog.end},
            "wmo_fog":{"color":l.wmo_fog.color,"start":l.wmo_fog.start,"end":l.wmo_fog.end},
            "wmo_ramp":self.ramp.t(),"farclip":l.farclip,
            "view_policy":"pinned detailed-world default 350 yards; separate from camera projection far",
            "clock_policy":"host source minute and same-frame weather; non-ghost",
            "minute":self.minute,"sky_density":self.sky_density,"color_domain":"authored_gamma"
        }));
        json!({
            "status":"sampled","scope":"same_frame_camera_environment_and_lighting_inputs",
            "used_by_renderer":true,"render_consumers":["static_piece_visibility","unit_body_room_election"],
            "lighting_used_by_renderer":false,
            "renderer_remaining":"per-group material/fog, merged terrain, room-bound FX/lights and final gamma composition",
            "camera_wow":self.eye_wow,"map_id":self.map,"frames":self.frames,
            "last_query_micros":self.query_micros,"terrain_z":verdict.terrain_z,
            "placements":verdict.placements.len(),
            "claim":verdict.claim.as_ref().map(|c| json!({"placement":c.room.instance.0,
                "group":c.room.group,"exterior_visible":c.exterior_visible})),
            "fog_target":verdict.fog.map(|f|json!({"color":f.color,"end":f.end,"start_scalar":f.start_scalar})),
            "liquid":{"submersion":format!("{:?}",verdict.liquid.submersion),
                "depth":verdict.liquid.depth,"eye_z":verdict.liquid.eye_z,"probe_z":verdict.liquid.probe_z},
            "resolved_model_lighting":light,
            "world_light_inputs":self.world_lights.diagnostics(),
        })
    }
}

/// Build from the committed pose, never the not-yet-propagated node transform.
fn camera_query(
    camera: &Camera,
    origin: Vec3,
    transform: &Transform,
) -> Option<(CameraQuery, [f32; 3])> {
    if !origin.is_finite()
        || !transform.position.is_finite()
        || !transform.rotation.is_finite()
        || !transform.scale.is_finite()
    {
        return None;
    }
    // This world camera is an unparented root. Its just-written local TRS is
    // authoritative even before the transform system updates cached matrices.
    let rotation = transform.rotation;
    let pose = Affine3A::from_scale_rotation_translation(
        transform.scale,
        rotation,
        origin + transform.position,
    );
    let clip_from_world = camera.unjittered_view_projection_for_world(&pose)?;
    let eye_absolute = origin + transform.position;
    let eye_wow = [-eye_absolute.z, -eye_absolute.x, eye_absolute.y];
    let projection = if camera.projection_type() == ProjectionType::Perspective {
        CameraProjection::Perspective {
            fov_y: camera.fov(),
            aspect: camera.aspect(),
            near: camera.near(),
        }
    } else {
        CameraProjection::Other
    };
    Some((
        CameraQuery {
            eye_wow,
            rotation,
            clip_from_world,
            projection,
        },
        eye_wow,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn camera_binding_uses_current_pose_origin_and_projection_without_transform_flush() {
        let camera = Camera::new_perspective(55., 16. / 9., 0.05);
        let origin = Vec3::new(633., 68., 9396.);
        let eye = Vec3::new(4., 8., 14.);
        let target = Vec3::new(0., 2., 0.);
        let mut transform = Transform::new();
        transform.position = eye;
        transform.look_at(target, Vec3::Y);
        assert_eq!(transform.world_matrix, Affine3A::IDENTITY);
        let (query, wow) = camera_query(&camera, origin, &transform).unwrap();
        assert_eq!(wow, [-9410., -637., 76.]);
        let expected = Affine3A::from_scale_rotation_translation(
            transform.scale,
            transform.rotation,
            origin + eye,
        );
        assert_eq!(
            query.clip_from_world,
            camera
                .unjittered_view_projection_for_world(&expected)
                .unwrap()
        );
        assert_eq!(query.rotation, transform.rotation);
        transform.position += Vec3::X;
        assert_ne!(
            camera_query(&camera, origin, &transform).unwrap().0.eye_wow,
            query.eye_wow
        );
        transform.position = Vec3::NAN;
        assert!(camera_query(&camera, origin, &transform).is_none());
    }
}

/// Source-compatible spelling for hosts migrating their field names.
pub type EnvironmentState = SourceSceneState;
