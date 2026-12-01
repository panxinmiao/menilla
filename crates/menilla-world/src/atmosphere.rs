//! One camera/environment publication and one retained world render graph.
use super::{
    effects::EffectsRuntime,
    environment::{
        blob_shadow::{BlobDraw, SHADOW_RUNG},
        drift::{DriftFrame, UnderwaterDrift},
        ffx::{
            self, FfxFrame, FfxGlow, FfxInput, FfxSwitches, GlueFfx,
            graph::{SceneDomain, SceneStage, SourceFfxGraph, SourceGammaScene},
        },
        reticle::{ReticleDraw, RETICLE_RUNG},
        water_foam::{FOAM_RUNG, WaterFoamDraw},
        sky::{SkyFrame, SourceSkyScene, resolve_skybox, skyboxes::SourceSkyboxes},
        weather::{Precipitation, PrecipitationInput, WeatherFrame, WeatherState, WeatherTimeline},
    },
};
use crate::{
    presentation::actors::selection_ring::TargetRingDraw,
    runtime::{
        source_surface_feedback::footprints::{FootprintDraw, FOOTPRINT_RUNG},
        source_target_ring::RING_RUNG,
    },
};
use crate::runtime::source_world_time::WorldTime;
use anyhow::{Context, Result};
use benilla_formats::{Chain, LightCatalog};
use menilla_assets::{
    effects::{FxPaint, WowEffectPass},
    environment::{
        atmosphere_assets::{EnvironmentAssets, load_environment_assets},
        liquid_assets::load_liquid_assets,
        liquid_gpu::{PreparedLiquidWorld, PublishedLiquidWorld, SourceLiquidMaterial, publish_world},
        sky_assets::load_skybox_assets,
    },
    environment_data::RegionEnvironment,
    model_lighting::{ModelLightHeader, ResolvedModelLighting},
    source_light_gpu::SourceLightBindings,
    source_wmo_portal::{
        CameraVerdict, PreparedEnvironment, SourceGroundQuery, visibility::ExteriorGate,
    },
};
use myth::{
    assets::AssetServer,
    prelude::*,
    renderer::{
        Renderer,
        graph::{
            FrameComposer,
            core::{GraphBlackboard, RenderGraph, TemplateFullscreenPass, TextureNodeId},
        },
    },
};
use std::{cell::Cell, collections::BTreeSet, rc::Rc, sync::Arc};

#[path = "atmosphere_graph.rs"]
mod graph;
use graph::{EffectDraw, WorldEffects, build_decode, wire_complete_world, wire_static_gx, wire_world};

const DECODE: &str = r#"
struct VertexOutput{@builtin(position) position:vec4<f32>};
@group(0) @binding(0) var gamma_scene:texture_2d<f32>;
@vertex fn vs_main(@builtin(vertex_index) i:u32)->VertexOutput{
let p=array<vec2<f32>,3>(vec2<f32>(-1.,-1.),vec2<f32>(3.,-1.),vec2<f32>(-1.,3.));var out:VertexOutput;out.position=vec4<f32>(p[i],0.,1.);return out;}
@fragment fn fs_main(in:VertexOutput)->@location(0) vec4<f32>{let c=textureLoad(gamma_scene,vec2<i32>(in.position.xy),0);let hi=pow((c.rgb+vec3<f32>(0.055))/1.055,vec3<f32>(2.4));return vec4<f32>(select(hi,c.rgb/12.92,c.rgb<=vec3<f32>(0.04045)),c.a);}
"#;

fn resident_sky_paths(env: &RegionEnvironment) -> BTreeSet<String> {
    env.wmo_placements
        .iter()
        .filter_map(|p| env.wmo_models.get(p.model as usize))
        .filter_map(|m| m.skybox.clone())
        .filter(|p| !p.is_empty())
        .collect()
}

pub(crate) struct ResidencyAssets {
    frames: Option<menilla_assets::environment::liquid_assets::LiquidAssets>,
    prepared_liquid: Option<(PreparedLiquidWorld, Vec<String>)>,
    liquid_definition: Arc<Vec<u8>>,
    paths: BTreeSet<String>,
    sky: Option<menilla_assets::environment::sky_assets::SkyAssets>,
}
impl ResidencyAssets {
    pub(crate) fn read(
        chain: &mut Chain,
        env: &RegionEnvironment,
        previous_paths: &BTreeSet<String>,
        previous_liquid: Option<&[u8]>,
    ) -> Result<Self> {
        let liquid_definition = liquid_definition(env)?;
        let frames = if previous_liquid == Some(liquid_definition.as_slice()) {
            None
        } else {
            let frames = load_liquid_assets(chain, env);
            frames.validate_transport()?;
            Some(frames)
        };
        let paths = resident_sky_paths(env);
        let sky = if &paths != previous_paths {
            let data = load_skybox_assets(chain, &paths.iter().cloned().collect::<Vec<_>>());
            data.validate_transport()?;
            Some(data)
        } else {
            None
        };
        Ok(Self {
            frames,
            prepared_liquid: None,
            liquid_definition,
            paths,
            sky,
        })
    }
    /// The existing residency worker owns the CPU resource publication. Its
    /// scene/source/generation fence still guards the later node attachment.
    pub(crate) fn prepare_liquids(
        &mut self, assets: &AssetServer, env: &RegionEnvironment, origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> Result<()> {
        if let Some(frames) = self.frames.take() {
            let prepared = menilla_assets::environment::liquid_gpu::prepare_world(
                assets, env, &frames, origin, lights)?;
            self.prepared_liquid = Some((prepared, frames.missing));
        }
        Ok(())
    }
}

/// Exact authored publish_world inputs, in its source enumeration order.
/// The source worker compares the data itself, never a guessed tile/path key.
pub(crate) fn liquid_definition(env: &RegionEnvironment) -> Result<Arc<Vec<u8>>> {
    let mut definitions = Vec::new();
    for liquid in &env.adt_liquids {
        if !liquid.mesh.indices.is_empty() {
            definitions.push(serde_json::json!({"source":liquid.source_path,"mesh":liquid.mesh}));
        }
    }
    for placement in &env.wmo_placements {
        let model = &env.wmo_models[placement.model as usize];
        let room =
            model.wmo_id != 0 || (!model.portal_refs.is_empty() && !model.portal_infos.is_empty());
        for (index, group) in model.groups.iter().enumerate() {
            let Some(group) = group else {
                continue;
            };
            let Some(liquid) = &group.liquid else {
                continue;
            };
            if liquid.indices.is_empty() {
                continue;
            }
            let interior = group.bounds.as_ref().is_some_and(|bounds| bounds.interior);
            let body = if interior && !liquid.kind.is_fullbright() {
                liquid
                    .material_id
                    .and_then(|id| model.material_diff_colors.get(id as usize).copied())
            } else {
                None
            };
            definitions.push(serde_json::json!({
                "source":model.source_path,"placement":placement.id,"transform":placement.transform,
                "room":room.then_some((placement.id,index as u16)),
                "path":if interior {2} else {1},"body":body,"mesh":liquid
            }));
        }
    }
    Ok(Arc::new(serde_json::to_vec(&definitions)?))
}

pub type GammaGround = Rc<Cell<Option<TextureNodeId>>>;

/// Scene edits and the camera pose are ready for the next publication.
pub(crate) struct PreparedAtmosphereFrame<'a> {
    atmosphere: &'a mut Atmosphere,
    engine: &'a mut Engine,
    camera_world: Affine3A,
}

impl<'a> PreparedAtmosphereFrame<'a> {
    pub(crate) fn compose(
        self,
        effects: &'a mut EffectsRuntime,
        retained: Option<&'a mut menilla_assets::static_gx::StaticGxPass>,
        cohort: Option<myth::renderer::OpaqueDrawReplacementCohort>,
        world_labels: [Option<menilla_assets::world_text::WorldTextDraw<'a>>; 2],
    ) -> Option<(FrameComposer<'a>, GammaGround)> {
        self.atmosphere.compose_prepared(
            effects,
            self.engine,
            self.camera_world,
            retained,
            cohort,
            world_labels,
        )
    }
}

struct SourceWorldGraph<'a> {
    source_order: &'a mut crate::runtime::source_order::SourceOrder,
    effects: WorldEffects<Option<&'a mut WowEffectPass>>,
    ffx: &'a mut SourceFfxGraph,
    frame: FfxFrame,
    decode: Option<&'a TemplateFullscreenPass>,
}

fn live_effect(pass: Option<&mut WowEffectPass>) -> Option<EffectDraw<'_>> {
    pass.map(|pass| EffectDraw { pass, paint: None })
}

/// World effects and the exact FFX frame from the producer. Each pass retains
/// immutable packed geometry and its source texture catalogue.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct AtmosphereEffectsFrame {
    effects: WorldEffects<Option<FxPaint>>,
    frame: FfxFrame,
}

/// The detached world keeps its own persistent GPU resources per source stream.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct AtmosphereRenderCache {
    effects: WorldEffects<WowEffectPass>,
    ffx: SourceFfxGraph,
    decode: Option<TemplateFullscreenPass>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for AtmosphereRenderCache {
    fn default() -> Self {
        Self {
            effects: WorldEffects {
                transparent: std::array::from_fn(|_| WowEffectPass::new(Vec::new())),
                post: std::array::from_fn(|_| WowEffectPass::new(Vec::new())),
            },
            ffx: SourceFfxGraph::gamma_ui_ground(),
            decode: None,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl AtmosphereRenderCache {
    pub(crate) fn prepare(&mut self, renderer: &mut Renderer) {
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        if self.decode.is_none() {
            self.decode = Some(build_decode(renderer));
        }
    }

    pub(crate) fn wire<'a>(
        &'a mut self,
        composer: myth::renderer::ExtractedView<'a>,
        published: AtmosphereEffectsFrame,
        world_labels: [Option<menilla_assets::world_text::WorldTextDraw<'a>>; 2],
    ) -> (myth::renderer::ExtractedView<'a>, GammaGround) {
        let mut transparent = published.effects.transparent.into_iter();
        let mut post = published.effects.post.into_iter();
        let effects = WorldEffects {
            transparent: self.effects.transparent.each_mut().map(|pass| {
                transparent.next().unwrap().map(|paint| EffectDraw {
                    pass,
                    paint: Some(paint),
                })
            }),
            post: self.effects.post.each_mut().map(|pass| {
                post.next().unwrap().map(|paint| EffectDraw {
                    pass,
                    paint: Some(paint),
                })
            }),
        };
        wire_world(
            composer,
            effects,
            &mut self.ffx,
            published.frame,
            self.decode.as_ref().expect("prepared atmosphere decode"),
            world_labels,
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn wire_extracted_gx<'a>(
    composer: myth::renderer::ExtractedView<'a>,
    retained: &'a mut menilla_assets::static_gx::StaticGxPass,
    cohort: Option<myth::renderer::OpaqueDrawReplacementCohort>,
) -> myth::renderer::ExtractedView<'a> {
    wire_static_gx(composer, retained, cohort, None)
}

/// The host's actual avatar/ride inputs to the source wind state.
#[derive(Clone, Copy)]
pub struct AtmosphereWind {
    pub position: Vec3,
    pub facing: Vec3,
    pub planar_speed: f32,
}

pub struct Atmosphere {
    source_order: crate::runtime::source_order::SourceOrder,
    config: crate::runtime::source_environment_config::SourceEnvironmentConfig,
    sky: SourceSkyScene,
    sky_paths: BTreeSet<String>,
    liquid: PublishedLiquidWorld,
    liquid_definition: Option<Arc<Vec<u8>>>,
    pub weather: WeatherTimeline,
    precipitation: Precipitation,
    pub(crate) blob_shadows: BlobDraw,
    pub(crate) footprints: FootprintDraw,
    drift: UnderwaterDrift,
    pub(crate) target_ring: TargetRingDraw,
    pub(crate) reticle: ReticleDraw,
    pub(crate) water_foam: WaterFoamDraw,
    ffx: SourceFfxGraph,
    decode: Option<TemplateFullscreenPass>,
    frame: FfxFrame,
    sky_missing: Vec<String>,
    liquid_missing: Vec<String>,
    wind: Option<AtmosphereWind>,
    updates: u64,
    source_seconds: f64,
    animation_seconds: f64,
    minute: f32,
    day: f64,
    published: bool,
}

#[derive(Clone, Copy)]
enum ResidencyEnvironment<'a> {
    Raw(&'a RegionEnvironment),
    Prepared(&'a PreparedEnvironment),
}
impl ResidencyEnvironment<'_> {
    fn publish(self, assets: &AssetServer, scene: &mut Scene,
        frames: &menilla_assets::environment::liquid_assets::LiquidAssets,
        origin: Vec3, lights: Arc<SourceLightBindings>) -> Result<PublishedLiquidWorld> {
        match self {
            Self::Raw(source) => publish_world(assets, scene, source, frames, origin, lights),
            Self::Prepared(owner) => menilla_assets::environment::liquid_gpu::publish_prepared_world(
                assets, scene, owner, frames, origin, lights),
        }
    }
    #[cfg(feature = "scene-profile")]
    fn publish_profiled(self, assets: &AssetServer, scene: &mut Scene,
        frames: &menilla_assets::environment::liquid_assets::LiquidAssets,
        origin: Vec3, lights: Arc<SourceLightBindings>)
        -> Result<(PublishedLiquidWorld, [std::time::Duration; 3])> {
        match self {
            Self::Raw(source) => menilla_assets::environment::liquid_gpu::publish_world_profiled(
                assets, scene, source, frames, origin, lights),
            Self::Prepared(owner) => menilla_assets::environment::liquid_gpu::publish_prepared_world_profiled(
                assets, scene, owner, frames, origin, lights),
        }
    }
}

impl Atmosphere {
    /// The DBC ghost sky is independent of resident WMO skyboxes. Load it at first selection.
    pub(crate) fn prepare_ghost_sky(
        &mut self,
        engine: &mut Engine,
        chain: &mut Chain,
        path: &str,
        lights: Arc<SourceLightBindings>,
    ) -> Result<()> {
        let skyboxes = &mut self.sky.skyboxes;
        if skyboxes.ghost_request.as_deref() == Some(path) {
            return Ok(());
        }
        if !skyboxes.has(path) {
            let data = load_skybox_assets(chain, &[path.to_owned()]);
            data.validate_transport()?;
            let scene = engine
                .scene_manager
                .active_scene_mut()
                .context("missing world sky scene")?;
            skyboxes.append(scene, &data, lights);
            self.sky_missing.extend(
                data.missing
                    .iter()
                    .map(|m| format!("{}: {}", m.path, m.reason)),
            );
            self.sky_missing.sort();
            self.sky_missing.dedup();
        }
        skyboxes.ghost_request = Some(path.to_owned());
        Ok(())
    }

    pub fn set_source_config(
        &mut self,
        config: crate::runtime::source_environment_config::SourceEnvironmentConfig,
    ) {
        self.config = config;
        self.weather.state.weather_density = config.weather_density;
    }
    pub fn load(
        engine: &mut Engine,
        chain: &mut Chain,
        map: &str,
        env: &RegionEnvironment,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> Result<Self> {
        ffx::configure_source_view(engine);
        let data = load_environment_assets(chain, env, map)?;
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("source atmosphere has no scene")?;
        let mut atmosphere = Self::from_assets(&engine.assets, scene, &data, env, origin, lights)?;
        atmosphere.liquid_definition = Some(liquid_definition(env)?);
        Ok(atmosphere)
    }

    /// GPU publication from the map worker's canonical decoded source assets.
    pub fn from_assets(
        assets: &AssetServer,
        scene: &mut Scene,
        data: &EnvironmentAssets,
        env: &RegionEnvironment,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> Result<Self> {
        data.validate_transport()?;
        env.validate_transport()?;
        anyhow::ensure!(origin.is_finite(), "non-finite source atmosphere origin");
        ffx::configure_source_scene(scene);
        let sky = SourceSkyScene::spawn(assets, scene, &data.sky, lights.clone(), false);
        let liquid = publish_world(assets, scene, env, &data.liquid, origin, lights)?;
        Ok(Self {
            source_order: Default::default(),
            config: Default::default(),
            sky,
            sky_paths: resident_sky_paths(env),
            liquid,
            liquid_definition: None,
            weather: WeatherTimeline::default(),
            precipitation: Precipitation::from_assets(&data.weather),
            blob_shadows: BlobDraw::default(),
            footprints: FootprintDraw::default(),
            drift: UnderwaterDrift::from_assets(&data.drift),
            target_ring: TargetRingDraw::default(),
            reticle: ReticleDraw::default(),
            water_foam: WaterFoamDraw::default(),
            ffx: SourceFfxGraph::gamma_ui_ground(),
            decode: None,
            frame: ffx::frame(Self::ffx_input(None, None, 0.)),
            sky_missing: data
                .sky
                .missing
                .iter()
                .map(|m| format!("{}: {}", m.path, m.reason))
                .collect(),
            liquid_missing: data.liquid.missing.clone(),
            wind: None,
            updates: 0,
            source_seconds: 0.,
            animation_seconds: 0.,
            minute: 720.,
            day: 0.5,
            published: false,
        })
    }

    pub fn set_weather_script(&mut self, script: &str) {
        self.weather = WeatherTimeline::from_script(script);
    }

    pub fn set_weather(&mut self, kind: u32, grade: f32, instant: bool, now: f64) {
        self.weather.state.apply(
            crate::environment::weather::WeatherKind::from_wire(kind),
            grade,
            instant,
            now,
        );
    }

    pub fn set_wind(&mut self, wind: AtmosphereWind) {
        self.wind = Some(wind);
    }

    pub fn rebuild_liquid(
        &mut self,
        engine: &mut Engine,
        chain: &mut Chain,
        env: &RegionEnvironment,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
    ) -> Result<()> {
        let data = ResidencyAssets::read(
            chain,
            env,
            &self.sky_paths,
            self.liquid_definition.as_deref().map(Vec::as_slice),
        )?;
        self.publish_residency(engine, env, origin, lights, data,
            #[cfg(feature = "scene-profile")] None,
        )
    }
    pub(crate) fn residency_sky_paths(&self) -> BTreeSet<String> {
        self.sky_paths.clone()
    }
    pub(crate) fn residency_liquid_definition(&self) -> Option<Arc<Vec<u8>>> {
        self.liquid_definition.clone()
    }
    #[cfg(test)]
    pub(crate) fn pending_horizon_tiles(&self, eye: Vec3, origin: Vec3) -> usize {
        self.sky.wdl.pending_tiles(eye, origin)
    }
    #[cfg(test)]
    pub(crate) fn horizon_nodes(&self) -> Vec<((u32, u32), NodeHandle)> {
        self.sky.wdl.loaded_nodes()
    }
    #[cfg(test)]
    pub(crate) fn source_draw_roots(&self) -> Vec<(String, NodeHandle)> {
        let mut roots = vec![
            ("sky/dome".into(), self.sky.dome.node),
            ("sky/clouds".into(), self.sky.clouds.node),
            ("liquid".into(), self.liquid.root),
        ];
        roots.extend(
            self.horizon_nodes()
                .into_iter()
                .map(|((x, y), node)| (format!("wdl/{x}/{y}"), node)),
        );
        roots.extend(self.sky.celestial.source_nodes());
        roots.extend(self.sky.skyboxes.source_nodes());
        roots
    }
    #[cfg(test)]
    pub(crate) fn residency_draw_nodes(
        &self,
    ) -> (
        NodeHandle,
        Vec<(NodeHandle, myth::assets::MaterialHandle)>,
        Vec<(NodeHandle, bool)>,
    ) {
        (
            self.liquid.root,
            self.liquid
                .surfaces
                .iter()
                .map(|surface| (surface.node, surface.material))
                .collect(),
            self.source_order.last_order().to_vec(),
        )
    }
    pub(crate) fn set_liquid_definition(&mut self, definition: Arc<Vec<u8>>) {
        self.liquid_definition = Some(definition);
    }
    pub(crate) fn publish_residency(
        &mut self,
        engine: &mut Engine,
        env: &RegionEnvironment,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
        data: ResidencyAssets,
        #[cfg(feature = "scene-profile")] profile: Option<&mut [Option<std::time::Duration>; 4]>,
    ) -> Result<()> {
        self.publish_residency_impl(engine, ResidencyEnvironment::Raw(env), origin, lights, data,
            #[cfg(feature = "scene-profile")] profile,
        )
    }
    pub(crate) fn publish_prepared_residency(
        &mut self,
        engine: &mut Engine,
        env: &PreparedEnvironment,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
        data: ResidencyAssets,
        #[cfg(feature = "scene-profile")] profile: Option<&mut [Option<std::time::Duration>; 4]>,
    ) -> Result<()> {
        self.publish_residency_impl(engine, ResidencyEnvironment::Prepared(env), origin, lights, data,
            #[cfg(feature = "scene-profile")] profile,
        )
    }
    fn publish_residency_impl(
        &mut self,
        engine: &mut Engine,
        env: ResidencyEnvironment<'_>,
        origin: Vec3,
        lights: Arc<SourceLightBindings>,
        data: ResidencyAssets,
        #[cfg(feature = "scene-profile")] mut profile: Option<&mut [Option<std::time::Duration>; 4]>,
    ) -> Result<()> {
        let ResidencyAssets {
            frames,
            prepared_liquid,
            liquid_definition,
            paths,
            sky: sky_data,
        } = data;
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("source liquid has no scene")?;
        if let Some((prepared, missing)) = prepared_liquid {
            #[cfg(feature = "scene-profile")]
            let started = profile.as_ref().map(|_| web_time::Instant::now());
            let replacement = prepared.publish(scene);
            #[cfg(feature = "scene-profile")]
            if let (Some(slots), Some(started)) = (profile.as_deref_mut(), started) {
                slots[2] = Some(started.elapsed());
            }
            let old = std::mem::replace(&mut self.liquid, replacement);
            #[cfg(feature = "scene-profile")]
            let retired_started = profile.as_ref().map(|_| web_time::Instant::now());
            old.despawn(scene);
            #[cfg(feature = "scene-profile")]
            if let (Some(slots), Some(started)) = (profile.as_deref_mut(), retired_started) {
                slots[3] = Some(started.elapsed());
            }
            self.liquid_missing = missing;
        } else if let Some(frames) = frames {
            #[cfg(feature = "scene-profile")]
            let replacement = if let Some(slots) = profile.as_deref_mut() {
                let (world, spans) = env.publish_profiled(
                    &engine.assets, scene, &frames, origin, lights.clone(),
                )?;
                for (slot, elapsed) in slots[..3].iter_mut().zip(spans) {
                    *slot = Some(elapsed);
                }
                world
            } else {
                env.publish(&engine.assets, scene, &frames, origin, lights.clone())?
            };
            #[cfg(not(feature = "scene-profile"))]
            let replacement =
                env.publish(&engine.assets, scene, &frames, origin, lights.clone())?;
            let old = std::mem::replace(&mut self.liquid, replacement);
            #[cfg(feature = "scene-profile")]
            let retired_started = profile.as_ref().map(|_| web_time::Instant::now());
            old.despawn(scene);
            #[cfg(feature = "scene-profile")]
            if let (Some(slots), Some(started)) = (profile.as_deref_mut(), retired_started) {
                slots[3] = Some(started.elapsed());
            }
            self.liquid_missing = frames.missing;
        }
        self.liquid_definition = Some(liquid_definition);
        if let Some(data) = sky_data {
            let next = SourceSkyboxes::spawn(&engine.assets, scene, &data, lights, false);
            std::mem::replace(&mut self.sky.skyboxes, next).despawn(scene);
            self.sky_paths = paths;
            self.sky_missing.extend(
                data.missing
                    .iter()
                    .map(|m| format!("{}: {}", m.path, m.reason)),
            );
            self.sky_missing.sort();
            self.sky_missing.dedup();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        &mut self,
        engine: &mut Engine,
        env: &PreparedEnvironment,
        verdict: &CameraVerdict,
        catalog: &LightCatalog,
        map: u32,
        minute: f32,
        now: f64,
        dt: f32,
        origin: Vec3,
        light: &ResolvedModelLighting,
        wmo_weight: f32,
        ground: &SourceGroundQuery,
    ) -> Result<()> {
        self.sync_world_time(
            engine,
            env,
            verdict,
            catalog,
            map,
            WorldTime {
                minute: minute as u32,
                minute_f: minute,
                day: f64::from(minute) / 1440.,
                live: false,
            },
            now,
            now,
            dt,
            origin,
            light,
            wmo_weight,
            ground,
        )
    }

    fn precipitation_input(
        &self,
        origin: Vec3,
        eye: Vec3,
        verdict: &CameraVerdict,
        now: f64,
        delta_seconds: f32,
    ) -> PrecipitationInput {
        let wind = self.wind.unwrap_or(AtmosphereWind {
            position: origin,
            facing: Vec3::NEG_Z,
            planar_speed: 0.,
        });
        PrecipitationInput {
            now,
            delta_seconds,
            eye,
            wind_position: wind.position,
            wind_facing: wind.facing,
            wind_planar_speed: wind.planar_speed,
            indoors: verdict.claim.is_some_and(|c| !c.exterior_visible),
        }
    }

    /// Publish the same session time sample used by model lighting. `now` is
    /// weather's real clock; skybox, liquid and FFX use `animation_seconds`,
    /// the native source Time<Virtual> elapsed sample, without advancing it.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_world_time(
        &mut self,
        engine: &mut Engine,
        env: &PreparedEnvironment,
        verdict: &CameraVerdict,
        catalog: &LightCatalog,
        map: u32,
        time: WorldTime,
        now: f64,
        animation_seconds: f64,
        dt: f32,
        origin: Vec3,
        light: &ResolvedModelLighting,
        wmo_weight: f32,
        ground: &SourceGroundQuery,
    ) -> Result<()> {
        self.sync_world_time_using(
            engine, env, verdict, catalog, map, time, now, animation_seconds, dt, origin,
            light, wmo_weight, ground, Precipitation::sync,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_world_time_using(
        &mut self,
        engine: &mut Engine,
        env: &PreparedEnvironment,
        verdict: &CameraVerdict,
        catalog: &LightCatalog,
        map: u32,
        time: WorldTime,
        now: f64,
        animation_seconds: f64,
        dt: f32,
        origin: Vec3,
        light: &ResolvedModelLighting,
        wmo_weight: f32,
        ground: &SourceGroundQuery,
        publish_weather: impl FnOnce(&mut Precipitation, &WeatherState, WeatherFrame<'_>),
    ) -> Result<()> {
        ffx::configure_source_view(engine);
        let scene = engine
            .scene_manager
            .active_scene_mut()
            .context("source atmosphere has no scene")?;
        self.sync_scene_world_time(
            scene,
            env,
            verdict,
            catalog,
            map,
            time,
            now,
            animation_seconds,
            dt,
            origin,
            light,
            wmo_weight,
            ground,
            publish_weather,
        )
    }

    pub fn sync_sample(
        &mut self,
        scene: &mut Scene,
        sample: &crate::runtime::scene_state::AtmosphereSample<'_>,
        catalog: &LightCatalog,
        now: f64,
        dt: f32,
    ) -> Result<()> {
        self.sync_scene(
            scene,
            sample.render.environment,
            sample.render.camera,
            catalog,
            sample.map,
            sample.minute,
            now,
            dt,
            sample.render.origin,
            sample.render.light,
            sample.wmo_weight,
            &sample.ground,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_scene(
        &mut self,
        scene: &mut Scene,
        env: &PreparedEnvironment,
        verdict: &CameraVerdict,
        catalog: &LightCatalog,
        map: u32,
        minute: f32,
        now: f64,
        dt: f32,
        origin: Vec3,
        light: &ResolvedModelLighting,
        wmo_weight: f32,
        ground: &SourceGroundQuery,
    ) -> Result<()> {
        self.sync_scene_world_time(
            scene,
            env,
            verdict,
            catalog,
            map,
            WorldTime {
                minute: minute as u32,
                minute_f: minute,
                day: f64::from(minute) / 1440.,
                live: false,
            },
            now,
            now,
            dt,
            origin,
            light,
            wmo_weight,
            ground,
            Precipitation::sync,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_scene_world_time(
        &mut self,
        scene: &mut Scene,
        env: &PreparedEnvironment,
        verdict: &CameraVerdict,
        catalog: &LightCatalog,
        map: u32,
        time: WorldTime,
        now: f64,
        animation_seconds: f64,
        dt: f32,
        origin: Vec3,
        light: &ResolvedModelLighting,
        wmo_weight: f32,
        ground: &SourceGroundQuery,
        publish_weather: impl FnOnce(&mut Precipitation, &WeatherState, WeatherFrame<'_>),
    ) -> Result<()> {
        ffx::configure_source_scene(scene);
        let (transform, camera) = scene
            .main_camera_bundle()
            .context("source camera missing")?;
        let eye = transform.position;
        let rotation = transform.rotation;
        let fov_y = camera.fov();
        let aspect = camera.aspect();
        let vp = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                rotation, eye,
            ))
            .context("invalid source camera")?;
        let abs_vp = vp * Mat4::from_translation(-origin);
        let relative_vp = camera
            .unjittered_view_projection_for_world(&Affine3A::from_rotation_translation(
                rotation,
                Vec3::ZERO,
            ))
            .context("invalid relative camera")?;
        let forward = rotation * Vec3::NEG_Z;
        let right = rotation * Vec3::X;
        let up = rotation * Vec3::Y;
        let header = ModelLightHeader::pack(light, true);
        let exterior = ExteriorGate::build(&verdict.windows, Some(abs_vp));
        let skybox = resolve_skybox(
            env.source(),
            &verdict.placements,
            Some(catalog),
            map,
            menilla_assets::myth_to_wow(eye + origin),
            light.ghost,
            wmo_weight,
        );
        self.sky.sync(
            scene,
            SkyFrame {
                eye,
                origin_world: origin,
                exterior: Some(&exterior),
                fog_enabled: true,
                forward,
                projection_far: light.farclip,
                light: Some(light),
                skybox: &skybox,
                submersion: verdict.liquid.submersion,
                submerged_depth: verdict.liquid.depth,
                camera_interior: verdict.claim.is_some(),
                minute_f: time.minute_f,
                day_continuous: time.day,
                source_seconds: animation_seconds as f32,
                delta_seconds: dt,
                disabled: false,
                view_projection: vp.to_cols_array_2d(),
            },
            |p| {
                env.terrain_height_under(menilla_assets::myth_to_wow(p + origin))
                    .map(|z| z - origin.y)
            },
        );
        self.liquid
            .sync(scene, animation_seconds as f32, Some((verdict, abs_vp)));
        let input = self.precipitation_input(origin, eye + origin, verdict, now, dt);
        let ground_ray = |p: Vec3, max_drop: f32| ground.cast_down(p, max_drop);
        let frame = WeatherFrame {
            now: input.now,
            delta_seconds: input.delta_seconds,
            eye: input.eye,
            forward,
            right,
            up,
            fov_y,
            wind_position: input.wind_position,
            wind_facing: input.wind_facing,
            wind_planar_speed: input.wind_planar_speed,
            indoors: input.indoors,
            fog_color: Vec3::from_array(light.scene_fog.color),
            light: &header,
            view_projection: abs_vp.to_cols_array_2d(),
            relative_view_projection: relative_vp.to_cols_array_2d(),
            ground: &ground_ray,
        };
        publish_weather(&mut self.precipitation, &self.weather.state, frame);
        self.drift.sync(DriftFrame {
            submersion: verdict.liquid.submersion,
            particulates: self.config.particulates,
            eye: eye + origin,
            forward,
            right,
            up,
            fov_y,
            aspect,
            delta_seconds: dt,
            light: &header,
            relative_view_projection: relative_vp.to_cols_array_2d(),
        });
        let mut ffx_input = Self::ffx_input(Some(light), Some(verdict), animation_seconds);
        ffx_input.switches = self.config.ffx;
        self.frame = ffx::frame(ffx_input);
        self.updates += 1;
        self.source_seconds = now;
        self.animation_seconds = animation_seconds;
        self.minute = time.minute_f;
        self.day = time.day;
        self.published = true;
        Ok(())
    }

    fn ffx_input(
        light: Option<&ResolvedModelLighting>,
        verdict: Option<&CameraVerdict>,
        now: f64,
    ) -> FfxInput {
        FfxInput {
            view: FfxGlow::WORLD,
            world_live: light.is_some(),
            zone_glow: light.map(|l| l.zone_glow),
            glue: GlueFfx::default(),
            ghost: light.is_some_and(|sample| sample.ghost),
            drunk_fraction: 0.,
            eye_liquid: verdict.map(|v| v.liquid.submersion),
            elapsed_ms: (now * 1000.) as u64,
            switches: FfxSwitches::default(),
            dither: false,
        }
    }

    pub fn prepare(&mut self, engine: &mut Engine) {
        ffx::configure_source_view(engine);
        self.prepare_renderer(&mut engine.renderer);
        if let Some(scene) = engine.scene_manager.active_scene_mut() {
            Self::configure_scene(scene);
        }
    }

    pub fn prepare_renderer(&mut self, renderer: &mut Renderer) {
        renderer.set_render_path(myth::renderer::RenderPath::HighFidelity);
        if self.decode.is_none() {
            self.decode = Some(build_decode(renderer));
        }
    }

    pub fn configure_scene(scene: &mut Scene) {
        scene
            .tone_mapping
            .set_mode(myth::resources::ToneMappingMode::Linear);
        scene.tone_mapping.set_exposure(1.);
        scene.tone_mapping.set_gamma(1.);
        scene.tone_mapping.set_contrast(1.);
        scene.tone_mapping.set_saturation(1.);
        scene.tone_mapping.set_film_grain(0.);
        scene.tone_mapping.set_chromatic_aberration(0.);
        scene.tone_mapping.set_vignette_intensity(0.);
        scene.tone_mapping.set_lut_texture(None);
        scene.bloom.set_enabled(false);
        scene.ssao.set_enabled(false);
        scene.ssgi.set_enabled(false);
        scene.ssr.set_enabled(false);
        scene.ssss.set_enabled(false);
    }

    pub fn hide(&mut self, scene: &mut Scene) {
        self.sky.hide(scene);
        self.liquid.sync(scene, 0., None);
        self.precipitation.hide();
        self.blob_shadows.hide();
        self.footprints.hide();
        self.drift.hide();
        self.target_ring.hide();
        self.reticle.hide();
        self.water_foam.hide();
        self.frame = ffx::frame(Self::ffx_input(None, None, 0.));
        self.published = false;
    }

    pub fn despawn(self, scene: &mut Scene) {
        self.sky.despawn(scene);
        self.liquid.despawn(scene);
    }

    /// Complete the source atmosphere before the final gamma decode. Model FX
    /// admission remains a separate host lane; the viewer supplies its near FX.
    pub fn wire<'a>(
        &'a mut self,
        graph: &mut RenderGraph<'a>,
        bb: GraphBlackboard,
    ) -> GraphBlackboard {
        let graph_inputs = self.graph_inputs(None);
        wire_complete_world(
            graph,
            bb,
            graph_inputs.effects.post.map(live_effect),
            graph_inputs.ffx,
            graph_inputs.frame,
            graph_inputs.decode.expect("prepare source atmosphere graph"),
            None,
            [None, None],
        )
    }

    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(crate) fn source_order_collect_diagnostics(
        &self,
    ) -> crate::runtime::source_order::SourceOrderCollectDiagnostics {
        self.source_order.collect_diagnostics()
    }

    pub(crate) fn source_order_timings(&self) -> Option<[(&'static str, std::time::Duration); 5]> {
        self.source_order.timings()
    }

    pub fn compose<'a>(
        &'a mut self,
        effects: &'a mut EffectsRuntime,
        engine: &'a mut Engine,
    ) -> Option<(FrameComposer<'a>, GammaGround)> {
        self.prepare_composition(engine)?
            .compose(effects, None, None, [None, None])
    }

    pub(crate) fn prepare_composition<'a>(
        &'a mut self,
        engine: &'a mut Engine,
    ) -> Option<PreparedAtmosphereFrame<'a>> {
        ffx::configure_source_view(engine);
        self.prepare(engine);
        let scene = engine.scene_manager.active_scene_mut()?;
        let camera_world = self.prepare_order(scene, &engine.assets)?;
        Some(PreparedAtmosphereFrame {
            atmosphere: self,
            engine,
            camera_world,
        })
    }

    fn compose_prepared<'a>(
        &'a mut self,
        effects: &'a mut EffectsRuntime,
        engine: &'a mut Engine,
        camera_world: Affine3A,
        retained: Option<&'a mut menilla_assets::static_gx::StaticGxPass>,
        cohort: Option<myth::renderer::OpaqueDrawReplacementCohort>,
        world_labels: [Option<menilla_assets::world_text::WorldTextDraw<'a>>; 2],
    ) -> Option<(FrameComposer<'a>, GammaGround)> {
        let SourceWorldGraph {
            source_order,
            effects,
            ffx,
            frame,
            decode,
        } = self.graph_inputs(Some(effects));
        let mut effects = effects.map(live_effect);
        for slot in [&mut effects.transparent[0], &mut effects.post[0]] {
            if let Some(effect) = slot {
                effect.paint = Some(effect.pass.capture_paint());
            }
        }
        let decode = decode?;
        let assets = engine.assets.clone();
        let (composer, order_frame) =
            engine.compose_frame_with_companions(source_order.depth_companions(), |frame| {
                source_order
                    .freeze(frame, camera_world)
                    .expect("prepared world source order")
            })?;
        let composer = composer.with_transparent_order_provider(move |view| {
            source_order.resolve_frozen(&order_frame, view)
        });
        let (composer, gamma) = wire_world(composer, effects, ffx, frame, decode, world_labels);
        let composer = match retained {
            Some(retained) => wire_static_gx(composer, retained, cohort, Some(assets)),
            None => composer,
        };
        Some((composer, gamma))
    }

    fn graph_inputs<'a>(&'a mut self, effects: Option<&'a mut EffectsRuntime>) -> SourceWorldGraph<'a> {
        #[cfg(not(target_arch = "wasm32"))]
        self.precipitation.finish_preparation();
        let (far, near) = effects.map_or((None, None), |effects| {
            let (far, near) = effects.passes();
            (Some(far), Some(near))
        });
        SourceWorldGraph {
            source_order: &mut self.source_order,
            effects: WorldEffects {
                transparent: [
                    far,
                    self.target_ring.pass_mut(),
                    self.blob_shadows.pass_mut(),
                    self.footprints.pass_mut(),
                    self.reticle.pass_mut(),
                    self.water_foam.pass_mut(),
                ],
                post: [
                    near,
                    Some(&mut self.precipitation.pass),
                    Some(&mut self.precipitation.snow_pass),
                    Some(&mut self.precipitation.mist_pass),
                    Some(&mut self.drift.pass),
                    Some(&mut self.sky.celestial.glare_pass),
                ],
            },
            ffx: &mut self.ffx,
            frame: self.frame,
            decode: self.decode.as_ref(),
        }
    }

    fn prepare_order(&mut self, scene: &mut Scene, assets: &AssetServer) -> Option<Affine3A> {
        scene.flush_render_state();
        let camera_world = scene.world_transform(scene.active_camera?)?;
        self.source_order.prepare_scene(scene, assets);
        Some(camera_world)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn prepare_owned_order(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
    ) -> Option<(Affine3A, &crate::runtime::source_order::SourceOrder)> {
        ffx::configure_source_scene(scene);
        Self::configure_scene(scene);
        let camera = self.prepare_order(scene, assets)?;
        Some((camera, &self.source_order))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn capture_effects(&mut self, effects: &mut EffectsRuntime) -> AtmosphereEffectsFrame {
        let prepared = self.graph_inputs(Some(effects));
        AtmosphereEffectsFrame {
            effects: prepared.effects.map(|pass| pass.map(|pass| pass.capture_paint())),
            frame: prepared.frame,
        }
    }

    /// Read actual publication values, never reconstruct their clocks or curves.
    pub fn publication_diagnostics(
        &self,
        scene: &Scene,
        assets: &AssetServer,
    ) -> serde_json::Value {
        let liquid: Vec<_> = self
            .liquid
            .surfaces
            .iter()
            .filter_map(|surface| {
                let asset = assets.materials.get(surface.material)?;
                let material = asset.as_custom::<SourceLiquidMaterial>()?;
                Some(serde_json::json!({"runtime":material.runtime().to_array(),
                "visible":scene.node(surface.node).map(|node|node.visible)}))
            })
            .collect();
        serde_json::json!({"celestial":self.sky.celestial.diagnostics(scene),
            "visible_skybox":self.sky.skyboxes.visible_path(scene),
            "liquid":liquid,"ffx_uniform":self.frame.uniform})
    }

    pub fn audit(&self) -> serde_json::Value {
        let state = &self.weather.state;
        serde_json::json!({
            "status":if self.published {"published"} else if self.updates == 0 {"prepared"} else {"hidden"},
            "updates":self.updates,"source_seconds":self.source_seconds,"animation_seconds":self.animation_seconds,
            "minute":self.minute,"day":self.day,
            "published_sky_nodes":{"dome":1,"cloud":1,"skybox_parts":self.sky.skyboxes.part_count()},
            "sky_missing":self.sky_missing,"sky_paths":self.sky_paths,
            "skybox_missing_selected":self.sky.missing_skybox,
            "celestial_fallbacks":self.sky.celestial.fallback_assets,
            "wdl":self.sky.wdl.available(),"wdl_tiles":self.sky.wdl.loaded_tiles(),
            "liquid_surfaces":self.liquid.surfaces.len(),
            "water_foam":self.water_foam.diagnostics(),
            "liquid_missing_frame_sets":self.liquid.skipped_frame_sets,"liquid_missing":self.liquid_missing,
            "blob_shadow_vertices":self.blob_shadows.vertex_count(),
            "footprints":self.footprints.diagnostics(),
            "target_ring_vertices":self.target_ring.vertex_count(),
            "weather_state":{"kind":format!("{:?}",state.kind),"effect_kind":format!("{:?}",state.effect_kind),
                "intensity":state.intensity_a,"effect_density":state.effect_density,
                "sky_density":state.sky_density,"quality":state.weather_density,"cut_seq":state.cut_seq},
            "weather":self.precipitation.stats(),"drift":self.drift.stats(),
            "source_config":self.config.diagnostics(),"ffx_frames":self.ffx.submitted_frames(),
            "ffx_uniform":self.frame.uniform
        })
    }
}
