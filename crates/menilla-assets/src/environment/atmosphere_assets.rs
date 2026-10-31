//! CPU preparation shared by native loaders and Web Workers.
//! Source loaders: benilla weather/precip and liquid/drift at 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3;
//! sky/liquid preparation retains its own pinned source contracts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{
    liquid_assets::{load_liquid_assets, LiquidAssets},
    sky_assets::{load_sky_assets, SkyAssets},
};
use crate::{effects::FxTexture, environment_data::RegionEnvironment};
use anyhow::{ensure, Context, Result};
use benilla_formats::Chain;
use std::collections::BTreeSet;

pub const ENVIRONMENT_ASSETS_VERSION: u32 = 1;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct WeatherAssets {
    /// Rain, ground patter, snow, mist: source texture IDs remain fixed.
    pub textures: Vec<FxTexture>,
    pub available: [bool; 4],
    pub missing: Vec<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct DriftAssets {
    pub textures: Vec<FxTexture>,
    pub missing: Vec<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct EnvironmentAssets {
    pub sky: SkyAssets,
    pub liquid: LiquidAssets,
    pub weather: WeatherAssets,
    pub drift: DriftAssets,
}

pub fn load_environment_assets(
    chain: &mut Chain,
    environment: &RegionEnvironment,
    map: &str,
) -> Result<EnvironmentAssets> {
    let paths: Vec<_> = environment
        .wmo_placements
        .iter()
        .filter_map(|p| environment.wmo_models.get(p.model as usize))
        .filter_map(|m| m.skybox.clone())
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let result = EnvironmentAssets {
        sky: load_sky_assets(chain, &paths, map),
        liquid: load_liquid_assets(chain, environment),
        weather: load_weather_assets(chain),
        drift: load_drift_assets(chain),
    };
    result.validate_transport()?;
    Ok(result)
}

pub fn load_weather_assets(chain: &mut Chain) -> WeatherAssets {
    let mut missing = Vec::new();
    let mut textures = Vec::new();
    let mut available = [false; 4];
    for (path, all_mips) in [
        (r"textures\weather\raindrop01.blp", true),
        (r"textures\weather\raindropsplash01.blp", false),
        (r"textures\weather\snowflake01.blp", true),
        (r"textures\weather\snowmist01.blp", false),
    ] {
        match benilla_formats::read_texture_mip_chain(chain, path)
            .with_context(|| format!("weather texture {path}"))
        {
            Ok(image) => {
                available[textures.len()] = true;
                textures.push(FxTexture {
                    width: image.width,
                    height: image.height,
                    rgba: image.mips[0].clone(),
                    mipmaps: if all_mips {
                        image.mips.into_iter().skip(1).collect()
                    } else {
                        vec![]
                    },
                });
            }
            Err(error) => {
                missing.push(format!("{error:#}"));
                // Never drawn: preserve the source ID while withholding unavailable art.
                textures.push(unbound_texture());
            }
        }
    }
    WeatherAssets {
        textures,
        available,
        missing,
    }
}

pub fn load_drift_assets(chain: &mut Chain) -> DriftAssets {
    let mut missing = Vec::new();
    let textures = match benilla_formats::read_texture_mip_chain(chain, r"Textures\WaterPoop02.blp")
    {
        Ok(t) => vec![FxTexture {
            width: t.width,
            height: t.height,
            rgba: t.mips[0].clone(),
            mipmaps: t.mips.into_iter().skip(1).collect(),
        }],
        Err(error) => {
            missing.push(format!("Textures\\WaterPoop02.blp: {error:#}"));
            vec![unbound_texture()]
        }
    };
    DriftAssets { textures, missing }
}

fn unbound_texture() -> FxTexture {
    FxTexture {
        width: 1,
        height: 1,
        rgba: vec![0; 4],
        mipmaps: vec![],
    }
}

impl EnvironmentAssets {
    pub fn validate_transport(&self) -> Result<()> {
        self.sky.validate_transport()?;
        self.liquid.validate_transport()?;
        self.weather.validate_transport()?;
        self.drift.validate_transport()
    }
}
impl WeatherAssets {
    pub fn validate_transport(&self) -> Result<()> {
        ensure!(
            self.textures.len() == 4 && self.missing.len() <= 4,
            "invalid weather source texture slots"
        );
        validate_fx_textures(&self.textures)
    }
}
impl DriftAssets {
    pub fn validate_transport(&self) -> Result<()> {
        ensure!(
            self.textures.len() == 1 && self.missing.len() <= 1,
            "invalid underwater source texture slot"
        );
        validate_fx_textures(&self.textures)
    }
}
fn validate_fx_textures(textures: &[FxTexture]) -> Result<()> {
    for t in textures {
        ensure!(
            t.width > 0
                && t.height > 0
                && t.width <= 16384
                && t.height <= 16384
                && t.mipmaps.len() <= 14,
            "invalid environment effect texture dimensions"
        );
        let (mut width, mut height) = (t.width, t.height);
        ensure!(
            t.rgba.len() == width as usize * height as usize * 4,
            "invalid environment effect base bytes"
        );
        for mip in &t.mipmaps {
            ensure!(width > 1 || height > 1, "excess environment effect mip");
            width = (width / 2).max(1);
            height = (height / 2).max(1);
            ensure!(
                mip.len() == width as usize * height as usize * 4,
                "invalid environment effect mip bytes"
            );
        }
    }
    Ok(())
}
