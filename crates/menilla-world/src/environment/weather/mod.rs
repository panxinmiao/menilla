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
    effects::{FxBatch, FxBlend, FxFrame, FxLighting, FxVertex, WowEffectPass},
    model_lighting::ModelLightHeader,
};
use mist::{push_mist, run_mist, Mist};
use myth::prelude::*;
use pool::{run_kind, HeightCache, Pool};
use render::{push_flakes, push_patters, push_streaks, FlakeView};
pub use state::{storm_blend, WeatherKind, WeatherState};
use wind::{wow_azimuth_to_bevy, WeatherWind};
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
                self.state.apply(WeatherKind::from_wire(kind), grade, instant, now);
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
        self.publish(f);
    }

    pub(crate) fn publish(&mut self, f: WeatherFrame<'_>) {
        let mut main = FxFrame::default();
        let mut snow_frame = FxFrame::default();
        let mut mist_frame = FxFrame::default();
        let simulation = &self.simulation;
        if !f.indoors {
            let mut vertices = vec![];
            push_streaks(&mut vertices, &simulation.rain.drops, simulation.wind.tilt, f.eye);
            if self.available[0] {
                append(&mut main, vertices, 0, FxBlend::Mod2x, true, false);
            }
            let mut vertices = vec![];
            push_patters(&mut vertices, &simulation.rain.patters, f.right, f.up);
            if self.available[1] {
                append(&mut main, vertices, 1, FxBlend::Mod2x, true, false);
            }
            let mut vertices = vec![];
            push_flakes(
                &mut vertices,
                &simulation.snow.drops,
                &simulation.snow.patters,
                &FlakeView {
                    eye: f.eye,
                    forward: f.forward,
                    right: f.right,
                    up: f.up,
                    world_per_px: (f.fov_y * 0.5).tan() / SNOW_PX_REF_HEIGHT,
                },
            );
            if self.available[2] {
                append(&mut snow_frame, vertices, 2, FxBlend::Alpha, false, true);
            }
            let mut vertices = vec![];
            push_mist(
                &mut vertices,
                &simulation.mist,
                f.right,
                f.up,
                f.eye,
                f.fog_color.to_array(),
            );
            if self.available[3] {
                append(&mut mist_frame, vertices, 3, FxBlend::Alpha, false, true);
            }
        }
        self.pass
            .set_source_light(Some(f.light), f.eye, f.eye + f.forward);
        self.pass.set_frame(main, f.view_projection);
        self.snow_pass
            .set_source_light(Some(f.light), Vec3::ZERO, f.forward);
        self.snow_pass
            .set_frame(snow_frame, f.relative_view_projection);
        self.mist_pass
            .set_source_light(Some(f.light), f.eye, f.eye + f.forward);
        self.mist_pass.set_frame(mist_frame, f.view_projection);
    }
    pub fn stats(&self) -> serde_json::Value {
        let simulation = &self.simulation;
        serde_json::json!({"rain":simulation.rain.drops.len(),"rain_pending":simulation.rain.pending_len(),"rain_ground":simulation.rain.patters.len(),"snow":simulation.snow.drops.len(),"snow_pending":simulation.snow.pending_len(),"mist":simulation.mist.len(),"missing":self.missing})
    }
}

impl PrecipitationSimulation {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn has_active_work(&self, weather: &WeatherState, input: PrecipitationInput) -> bool {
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
