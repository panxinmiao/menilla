//! CMapWeather state, wind, packet pools and geometry with explicit Myth inputs.
//! Source: benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3 weather/{mod,precip}.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod mist;
mod pool;
mod render;
mod state;
mod wind;
use anyhow::Result;
use benilla_formats::Chain;
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxGeometry, FxLighting, FxVertex, WowEffectPass},
    model_lighting::ModelLightHeader,
};
use mist::{Mist, push_mist, run_mist};
use myth::prelude::*;
use pool::{HeightCache, Pool, run_kind};
use render::{FlakeView, push_flakes, push_patters, push_streaks};
pub use state::{WeatherKind, WeatherState, storm_blend};
use std::sync::Arc;
use wind::{WeatherWind, wow_azimuth_to_bevy};
include!("constants.rs");

/// The exact source stream vertex before the GPU backend's field naming.
struct EffectVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct WeatherStep {
    pub at: f64,
    pub kind: u32,
    pub grade: f32,
    pub instant: bool,
}
pub fn parse_script(value: &str) -> Vec<WeatherStep> {
    value
        .split(';')
        .filter_map(|segment| {
            let (segment, at) = match segment.rsplit_once('@') {
                Some((s, at)) => (s, at.trim().parse().ok()?),
                None => (segment, 0.),
            };
            let mut fields = segment.split(',');
            Some(WeatherStep {
                at,
                kind: fields.next()?.trim().parse().ok()?,
                grade: fields.next()?.trim().parse().ok()?,
                instant: fields.next().map(str::trim) != Some("smooth"),
            })
        })
        .collect()
}

/// The prior ECS Local script becomes state owned by the environment, not a second clock.
pub struct WeatherTimeline {
    pub state: WeatherState,
    steps: Vec<WeatherStep>,
    forced: bool,
}
impl Default for WeatherTimeline {
    fn default() -> Self {
        Self {
            state: WeatherState::default(),
            steps: std::env::var("WOW_WEATHER")
                .map(|s| parse_script(&s))
                .unwrap_or_default(),
            forced: false,
        }
    }
}
impl WeatherTimeline {
    pub fn from_script(value: &str) -> Self {
        Self {
            state: WeatherState::default(),
            steps: parse_script(value),
            forced: false,
        }
    }

    pub fn tick(&mut self, now: f64) {
        self.tick_wire(now, std::iter::empty());
    }

    /// Apply this frame's commands in server order at the real clock sample.
    /// A scripted panel override stays armed and consumes wire commands.
    pub fn tick_wire(&mut self, now: f64, commands: impl IntoIterator<Item = (u32, f32, bool)>) {
        let mut override_step = None;
        while self.steps.first().is_some_and(|step| step.at <= now) {
            override_step = Some(self.steps.remove(0));
        }
        if let Some(step) = override_step {
            self.forced = true;
            self.state.apply(
                WeatherKind::from_wire(step.kind),
                step.grade,
                step.instant,
                now,
            );
        }
        if !self.forced {
            for (kind, grade, instant) in commands {
                self.state
                    .apply(WeatherKind::from_wire(kind), grade, instant, now);
            }
        }
        self.state.resolve(now);
    }
}

/// Ground returns absolute render Y at the first hit of the downward source ray.
/// The caller supplies the same resident terrain + WMO + doodad collision oracle.
pub struct WeatherFrame<'a> {
    pub now: f64,
    pub delta_seconds: f32,
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub fov_y: f32,
    pub wind_position: Vec3,
    pub wind_facing: Vec3,
    pub wind_planar_speed: f32,
    pub indoors: bool,
    pub fog_color: Vec3,
    pub light: &'a ModelLightHeader,
    pub view_projection: [[f32; 4]; 4],
    pub relative_view_projection: [[f32; 4]; 4],
    pub ground: &'a dyn Fn(Vec3, f32) -> Option<f32>,
}

#[derive(Clone, Copy)]
pub(crate) struct PrecipitationInput {
    pub now: f64,
    pub delta_seconds: f32,
    pub eye: Vec3,
    pub wind_position: Vec3,
    pub wind_facing: Vec3,
    pub wind_planar_speed: f32,
    pub indoors: bool,
}

pub(crate) type PreparedPrecipitation = [Arc<FxGeometry>; 3];

struct WeatherView {
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    fov_y: f32,
    fog_color: Vec3,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PrecipitationWork {
    simulation: PrecipitationSimulation,
    weather: WeatherState,
    input: PrecipitationInput,
    available: [bool; 4],
    texture_counts: [usize; 3],
}

#[cfg(not(target_arch = "wasm32"))]
impl PrecipitationWork {
    pub(crate) fn prepare(
        mut self,
        rotation: Quat,
        fov_y: f32,
        fog_color: Vec3,
        ground: &dyn Fn(Vec3, f32) -> Option<f32>,
    ) -> (PrecipitationSimulation, PreparedPrecipitation) {
        self.simulation.advance(&self.weather, self.input, ground);
        let view = WeatherView {
            forward: rotation * Vec3::NEG_Z,
            right: rotation * Vec3::X,
            up: rotation * Vec3::Y,
            fov_y,
            fog_color,
        };
        let frames =
            self.simulation
                .draw_frames(self.available, self.input.eye, self.input.indoors, &view);
        let geometry =
            std::array::from_fn(|i| FxGeometry::prepare(&frames[i], self.texture_counts[i]));
        (self.simulation, geometry)
    }
}

pub(crate) struct PrecipitationSimulation {
    rain: Pool,
    snow: Pool,
    mist: Mist,
    heights: HeightCache,
    wind: WeatherWind,
    rng: u32,
    last_cut: u32,
}
impl Default for PrecipitationSimulation {
    fn default() -> Self {
        Self {
            rain: Pool::default(),
            snow: Pool::default(),
            mist: Mist::default(),
            heights: HeightCache::default(),
            wind: WeatherWind::default(),
            rng: 0x9E37_79B9,
            last_cut: 0,
        }
    }
}

pub struct Precipitation {
    pub(crate) simulation: PrecipitationSimulation,
    pub pass: WowEffectPass,
    /// Source snowpoint vertices remain camera-relative through projection.
    pub snow_pass: WowEffectPass,
    /// Source order is rain, patters, snow, then mist.
    pub mist_pass: WowEffectPass,
    pub missing: Vec<String>,
    available: [bool; 4],
}
impl Precipitation {
    pub fn load(chain: &mut Chain) -> Result<Self> {
        Ok(Self::from_assets(
            &menilla_assets::environment::atmosphere_assets::load_weather_assets(chain),
        ))
    }

    /// Publish already decoded source art; CPU workers own MPQ I/O.
    pub fn from_assets(
        data: &menilla_assets::environment::atmosphere_assets::WeatherAssets,
    ) -> Self {
        Self {
            simulation: PrecipitationSimulation::default(),
            pass: WowEffectPass::new(data.textures.clone()),
            snow_pass: WowEffectPass::new(data.textures.clone()),
            mist_pass: WowEffectPass::new(data.textures.clone()),
            missing: data.missing.clone(),
            available: data.available,
        }
    }

    pub fn hide(&mut self) {
        for pass in [&mut self.pass, &mut self.snow_pass, &mut self.mist_pass] {
            pass.set_frame(FxFrame::default(), Mat4::IDENTITY.to_cols_array_2d());
        }
    }

    pub fn sync(&mut self, weather: &WeatherState, f: WeatherFrame<'_>) {
        self.simulation.advance(
            weather,
            PrecipitationInput {
                now: f.now,
                delta_seconds: f.delta_seconds,
                eye: f.eye,
                wind_position: f.wind_position,
                wind_facing: f.wind_facing,
                wind_planar_speed: f.wind_planar_speed,
                indoors: f.indoors,
            },
            f.ground,
        );
        let view = WeatherView {
            forward: f.forward,
            right: f.right,
            up: f.up,
            fov_y: f.fov_y,
            fog_color: f.fog_color,
        };
        let frames = self
            .simulation
            .draw_frames(self.available, f.eye, f.indoors, &view);
        for ((pass, projection), frame) in self.bind_view(&f).into_iter().zip(frames) {
            pass.set_frame(frame, projection);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn take_active_work(
        &mut self,
        weather: WeatherState,
        input: PrecipitationInput,
    ) -> Option<PrecipitationWork> {
        self.simulation
            .has_active_work(&weather, input)
            .then(|| PrecipitationWork {
                simulation: std::mem::take(&mut self.simulation),
                weather,
                input,
                available: self.available,
                texture_counts: [
                    self.pass.texture_count(),
                    self.snow_pass.texture_count(),
                    self.mist_pass.texture_count(),
                ],
            })
    }

    pub(crate) fn publish_prepared(
        &mut self,
        f: WeatherFrame<'_>,
        geometry: PreparedPrecipitation,
    ) {
        for ((pass, projection), geometry) in self.bind_view(&f).into_iter().zip(geometry) {
            pass.set_prepared_frame(geometry, projection);
        }
    }

    fn bind_view(&mut self, f: &WeatherFrame<'_>) -> [(&mut WowEffectPass, [[f32; 4]; 4]); 3] {
        self.pass
            .set_source_light(Some(f.light), f.eye, f.eye + f.forward);
        self.snow_pass
            .set_source_light(Some(f.light), Vec3::ZERO, f.forward);
        self.mist_pass
            .set_source_light(Some(f.light), f.eye, f.eye + f.forward);
        [
            (&mut self.pass, f.view_projection),
            (&mut self.snow_pass, f.relative_view_projection),
            (&mut self.mist_pass, f.view_projection),
        ]
    }

    pub fn stats(&self) -> serde_json::Value {
        let simulation = &self.simulation;
        serde_json::json!({"rain":simulation.rain.drops.len(),"rain_pending":simulation.rain.pending_len(),"rain_ground":simulation.rain.patters.len(),"snow":simulation.snow.drops.len(),"snow_pending":simulation.snow.pending_len(),"mist":simulation.mist.len(),"missing":self.missing})
    }
}

impl PrecipitationSimulation {
    fn draw_frames(
        &self,
        available: [bool; 4],
        eye: Vec3,
        indoors: bool,
        view: &WeatherView,
    ) -> [FxFrame; 3] {
        let mut main = FxFrame::default();
        let mut snow_frame = FxFrame::default();
        let mut mist_frame = FxFrame::default();
        if !indoors {
            let mut vertices = vec![];
            push_streaks(&mut vertices, &self.rain.drops, self.wind.tilt, eye);
            if available[0] {
                append(&mut main, vertices, 0, FxBlend::Mod2x, true, false);
            }
            let mut vertices = vec![];
            push_patters(&mut vertices, &self.rain.patters, view.right, view.up);
            if available[1] {
                append(&mut main, vertices, 1, FxBlend::Mod2x, true, false);
            }
            let mut vertices = vec![];
            push_flakes(
                &mut vertices,
                &self.snow.drops,
                &self.snow.patters,
                &FlakeView {
                    eye: eye,
                    forward: view.forward,
                    right: view.right,
                    up: view.up,
                    world_per_px: (view.fov_y * 0.5).tan() / SNOW_PX_REF_HEIGHT,
                },
            );
            if available[2] {
                append(&mut snow_frame, vertices, 2, FxBlend::Alpha, false, true);
            }
            let mut vertices = vec![];
            push_mist(
                &mut vertices,
                &self.mist,
                view.right,
                view.up,
                eye,
                view.fog_color.to_array(),
            );
            if available[3] {
                append(&mut mist_frame, vertices, 3, FxBlend::Alpha, false, true);
            }
        }
        [main, snow_frame, mist_frame]
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_active_work(
        &self,
        weather: &WeatherState,
        input: PrecipitationInput,
    ) -> bool {
        !input.indoors
            && input.delta_seconds > 0.
            && (weather.effect_density > 0.
                || [&self.rain, &self.snow].into_iter().any(|pool| {
                    !pool.drops.is_empty() || !pool.patters.is_empty() || pool.pending_len() > 0
                })
                || self.mist.len() != 0)
    }

    pub(crate) fn advance(
        &mut self,
        weather: &WeatherState,
        f: PrecipitationInput,
        ground: &dyn Fn(Vec3, f32) -> Option<f32>,
    ) {
        // Preserved source benilla behavior: this whole effect freezes indoors.
        if !f.indoors && f.delta_seconds > 0. {
            self.wind.update(
                f.wind_position,
                f.wind_facing,
                f.wind_planar_speed,
                f.delta_seconds,
            );
            if weather.cut_seq != self.last_cut {
                self.last_cut = weather.cut_seq;
                self.rain.cut(f.now as f32);
                self.snow.cut(f.now as f32);
                self.mist.cut();
            }
            run_kind(
                &mut self.rain,
                WeatherKind::Rain,
                weather,
                &self.wind,
                &mut self.heights,
                ground,
                &mut self.rng,
                f.now as f32,
                f.delta_seconds,
                f.eye,
            );
            run_kind(
                &mut self.snow,
                WeatherKind::Snow,
                weather,
                &self.wind,
                &mut self.heights,
                ground,
                &mut self.rng,
                f.now as f32,
                f.delta_seconds,
                f.eye,
            );
            run_mist(
                &mut self.mist,
                weather,
                &self.wind,
                &mut self.heights,
                ground,
                &mut self.rng,
                f.delta_seconds,
                f.eye,
            );
        }
    }
}

fn append(
    frame: &mut FxFrame,
    vertices: Vec<EffectVertex>,
    texture: usize,
    blend: FxBlend,
    rain: bool,
    quads: bool,
) {
    if vertices.is_empty() {
        return;
    }
    let mut lighting = FxLighting::unlit();
    if rain {
        lighting.rows[8][2] = 4.;
        lighting.rows[15] = [RAIN_FOG_START, RAIN_FOG_END, 1., 0.];
    }
    let count = vertices.len();
    let indices = if quads {
        (0..count / 4)
            .flat_map(|i| {
                let b = i as u32 * 4;
                [b, b + 1, b + 2, b, b + 2, b + 3]
            })
            .collect()
    } else {
        (0..count as u32).collect()
    };
    frame.batches.push(FxBatch {
        texture,
        blend,
        vertices: vertices
            .into_iter()
            .map(|v| FxVertex {
                position: v.pos,
                uv: v.uv,
                color: v.color,
            })
            .collect(),
        indices,
        lighting: Some(lighting),
        ..Default::default()
    });
}

#[cfg(all(test, feature = "scene-profile", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use menilla_assets::{effects::FxTexture, environment::atmosphere_assets::WeatherAssets};

    #[test]
    fn prepared_precipitation_matches_serial_draw_buffers_and_view() {
        let assets = WeatherAssets {
            textures: vec![FxTexture::default(); 4],
            available: [true; 4],
            missing: vec![],
        };
        let mut serial = Precipitation::from_assets(&assets);
        let mut parallel = Precipitation::from_assets(&assets);
        let eye = Vec3::new(11., 4., -8.);
        let ground = |_: Vec3, _: f32| Some(1.);
        let rotation = Quat::from_rotation_y(0.62) * Quat::from_rotation_x(-0.2);
        let header = ModelLightHeader {
            rows: [[0.21; 4]; 21],
        };
        let mut weather = WeatherState::default();
        let mut input = PrecipitationInput {
            now: 0.,
            delta_seconds: 1. / 30.,
            eye,
            wind_position: eye,
            wind_facing: Vec3::Z,
            wind_planar_speed: 1.5,
            indoors: false,
        };
        for kind in [WeatherKind::Rain, WeatherKind::Snow] {
            weather.apply(kind, 1., true, input.now);
            weather.resolve(input.now);
            // Open and replay source packets, so both paths compare real visible draws.
            for _ in 0..120 {
                input.now += f64::from(input.delta_seconds);
                serial.simulation.advance(&weather, input, &ground);
                parallel.simulation.advance(&weather, input, &ground);
            }
            input.now += f64::from(input.delta_seconds);
            input.eye += Vec3::X;
            let view = WeatherView {
                forward: rotation * Vec3::NEG_Z,
                right: rotation * Vec3::X,
                up: rotation * Vec3::Y,
                fov_y: 1.05,
                fog_color: Vec3::new(0.1, 0.3, 0.7),
            };
            let frame = || WeatherFrame {
                now: input.now,
                delta_seconds: input.delta_seconds,
                eye: input.eye,
                wind_position: input.wind_position,
                wind_facing: input.wind_facing,
                wind_planar_speed: input.wind_planar_speed,
                indoors: input.indoors,
                forward: view.forward,
                right: view.right,
                up: view.up,
                fov_y: view.fov_y,
                fog_color: view.fog_color,
                light: &header,
                ground: &ground,
                view_projection: Mat4::from_translation(-input.eye).to_cols_array_2d(),
                relative_view_projection: Mat4::from_quat(rotation.inverse()).to_cols_array_2d(),
            };
            let before = parallel.pass.capture_paint();
            let work = parallel.take_active_work(weather, input).unwrap();
            let (_, (simulation, geometry)) = rayon::join(
                || serial.sync(&weather, frame()),
                || work.prepare(rotation, view.fov_y, view.fog_color, &ground),
            );
            assert!(before == parallel.pass.capture_paint());
            parallel.simulation = simulation;
            parallel.publish_prepared(frame(), geometry);
            assert_eq!(serial.stats(), parallel.stats());
            let passes = |p: &Precipitation| {
                [
                    p.pass.capture_paint(),
                    p.snow_pass.capture_paint(),
                    p.mist_pass.capture_paint(),
                ]
            };
            assert!(passes(&serial) == passes(&parallel));
            if kind == WeatherKind::Rain {
                assert_eq!(serial.pass.stats()["draws"], 2, "rain streaks and patters");
            } else {
                assert!(serial.snow_pass.stats()["vertices"].as_u64().unwrap() > 0);
            }
            assert!(serial.mist_pass.stats()["vertices"].as_u64().unwrap() > 0);
        }
    }
}
