//! One world/view owner for the source sky draw group. No clock or lighting query.
use super::{
    celestial::{CelestialFrame, SourceCelestial},
    clouds::SourceClouds,
    dome_visible,
    skyboxes::SourceSkyboxes,
    SkyboxSelection, SourceDome,
};
use benilla_formats::Submersion;
use menilla_assets::{
    environment::sky_assets::SkyAssets, model_lighting::ResolvedModelLighting,
    source_light_gpu::SourceLightBindings,
};
use myth::{assets::AssetServer, prelude::*};
use std::sync::Arc;

pub struct SourceSkyScene {
    pub dome: SourceDome,
    pub wdl: super::wdl::SourceWdl,
    pub clouds: SourceClouds,
    pub skyboxes: SourceSkyboxes,
    pub celestial: SourceCelestial,
    pub missing_skybox: Option<String>,
}
/// The same-frame camera and resolved atmosphere. `eye` and the height callback
/// use actual render-scene axes (with the same region origin convention).
pub struct SkyFrame<'a> {
    pub eye: Vec3,
    pub origin_world: Vec3,
    pub exterior: Option<&'a menilla_assets::source_wmo_portal::visibility::ExteriorGate>,
    pub fog_enabled: bool,
    pub forward: Vec3,
    pub projection_far: f32,
    pub light: Option<&'a ResolvedModelLighting>,
    pub skybox: &'a SkyboxSelection,
    pub submersion: Submersion,
    pub submerged_depth: f32,
    pub camera_interior: bool,
    pub minute_f: f32,
    /// Calendar day + fraction, not animation elapsed seconds.
    pub day_continuous: f64,
    pub source_seconds: f32,
    pub delta_seconds: f32,
    pub disabled: bool,
    pub view_projection: [[f32; 4]; 4],
}
impl SourceSkyScene {
    pub fn hide(&mut self, scene: &mut Scene) {
        scene.edit_node(self.dome.node).set_visible(false);
        scene.edit_node(self.clouds.node).set_visible(false);
        self.skyboxes
            .sync(scene, Vec3::ZERO, 0., &SkyboxSelection::default(), false);
        self.wdl.hide(scene);
        self.celestial.set_visible(scene, false);
    }

    /// Destroy scene instances before their view-owned resource leases drop.
    pub fn despawn(self, scene: &mut Scene) {
        scene.remove_node(self.dome.node);
        scene.remove_node(self.clouds.node);
        self.skyboxes.despawn(scene);
        self.wdl.despawn(scene);
        self.celestial.despawn(scene);
    }

    pub fn spawn(
        assets: &AssetServer,
        scene: &mut Scene,
        data: &SkyAssets,
        lights: Arc<SourceLightBindings>,
        frozen: bool,
    ) -> Self {
        Self {
            dome: SourceDome::spawn(assets, scene),
            wdl: super::wdl::SourceWdl::spawn(assets, data.wdl.clone()),
            clouds: SourceClouds::spawn(assets, scene, frozen),
            skyboxes: SourceSkyboxes::spawn(assets, scene, data, lights, frozen),
            celestial: SourceCelestial::spawn(assets, scene, data),
            missing_skybox: None,
        }
    }
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        f: SkyFrame<'_>,
        height_under: impl Fn(Vec3) -> Option<f32>,
    ) {
        let ready = f.light.is_some()
            && f.eye.is_finite()
            && f.forward.is_finite()
            && f.projection_far.is_finite()
            && f.projection_far > 0.;
        let visible = ready && dome_visible(f.disabled, f.skybox, f.submersion);
        self.dome.sync(
            scene,
            f.eye,
            f.projection_far,
            f.light.map(|l| &l.sky),
            visible,
        );
        self.clouds.sync(
            scene,
            f.eye,
            f.projection_far,
            f.light.map(|l| &l.clouds),
            f.delta_seconds,
            f.submersion.any(),
            visible,
        );
        // The upstream skybox visibility resolver has no underwater or debug
        // gate. The host readiness gate below only prevents unclassified input.
        self.skyboxes
            .sync(scene, f.eye, f.source_seconds, f.skybox, ready);
        self.missing_skybox = f
            .skybox
            .path
            .as_ref()
            .filter(|p| f.skybox.draws() && !self.skyboxes.has(p))
            .cloned();
        self.wdl.sync(
            scene,
            f.eye,
            f.origin_world,
            f.light.filter(|_| ready),
            f.fog_enabled,
            f.exterior,
        );
        let height_under = |p| {
            height_under(p).or_else(|| {
                self.wdl
                    .height_under(p + f.origin_world)
                    .map(|h| h - f.origin_world.y)
            })
        };
        if let Some(light) = f.light.filter(|_| ready) {
            self.celestial.sync(
                scene,
                CelestialFrame {
                    eye: f.eye,
                    forward: f.forward,
                    projection_far: f.projection_far,
                    minute_f: f.minute_f,
                    day_continuous: f.day_continuous,
                    delta_seconds: f.delta_seconds,
                    light,
                    cloud: &self.clouds.coverage,
                    sky_suppressed: f.skybox.replaces_celestial() || f.submersion.any(),
                    disabled: f.disabled,
                    camera_interior: f.camera_interior,
                    submerged_depth: f.submerged_depth,
                    view_projection: f.view_projection,
                },
                height_under,
            );
        } else {
            self.celestial.set_visible(scene, false);
        }
    }
}
