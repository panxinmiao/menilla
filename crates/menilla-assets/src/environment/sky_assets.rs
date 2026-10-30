//! CPU-only sky preparation for the map loading thread/Worker.
//! Pinned `benilla-world/src/{sun/setup,skybox}.rs`; no preview-pose bake.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{BoneSpin, Chain, RenderSubmesh};

use super::DecodedTexture;
use std::collections::{BTreeMap, BTreeSet};

pub const SUN_CENTER: &str = r"Textures\sunCenter.blp";
pub const SUN_GLARE: &str = r"Textures\sunGlare.blp";
pub const MOON: &str = r"textures\moon.blp";
pub const MOON02: &str = r"textures\moon02.blp";
pub const MOON_GLARE: &str = r"textures\moonglare.blp";
pub const STARS: &str = r"Environments\Stars\Stars.m2";
pub const STAR_WHITE: &str = r"Environments\Stars\Stars.blp";
pub const STAR_BLUE: &str = r"Environments\Stars\Stars2.blp";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SkyMissing {
    pub path: String,
    pub stage: String,
    pub reason: String,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SkyModel {
    /// Raw model-space WoW axes. The renderer rotates axes exactly once.
    pub batches: Vec<RenderSubmesh>,
    pub spins: BTreeMap<u16, BoneSpin>,
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SkyAssets {
    pub skyboxes: BTreeMap<String, SkyModel>,
    pub stars: Option<SkyModel>,
    /// Source full-map coarse heights. Shared by horizon draw and glare occlusion.
    pub wdl: Option<std::sync::Arc<benilla_formats::WdlFile>>,
    /// Keys retain authored paths; archive lookup stays case-insensitive.
    pub textures: BTreeMap<String, DecodedTexture>,
    pub missing: Vec<SkyMissing>,
}
/// Call during map preparation with MOSB plus this map's ghost skybox paths.
/// Missing optional art is recorded, never fabricated here. Deterministic
/// captures ignore spins at the consumer, as the source does.
pub fn load_sky_assets(chain: &mut Chain, skybox_paths: &[String], map_name: &str) -> SkyAssets {
    let mut out = SkyAssets::default();
    match benilla_formats::WdlFile::load(chain, map_name) {
        Ok(wdl) => out.wdl = Some(std::sync::Arc::new(wdl)),
        Err(e) => out.missing.push(SkyMissing {
            path: format!(r"World\Maps\{map_name}\{map_name}.wdl"),
            stage: "wdl".into(),
            reason: format!("{e:#}"),
        }),
    }
    let paths = skybox_paths
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<BTreeSet<_>>();
    for path in paths {
        if let Some(model) = load_model(chain, &path, &mut out.missing) {
            out.skyboxes.insert(path, model);
        }
    }
    out.stars = load_model(chain, STARS, &mut out.missing);
    let mut textures = BTreeSet::from(
        [
            SUN_CENTER, SUN_GLARE, MOON, MOON02, MOON_GLARE, STAR_WHITE, STAR_BLUE,
        ]
        .map(str::to_owned),
    );
    for model in out.skyboxes.values() {
        for batch in &model.batches {
            if let Some(path) = &batch.texture {
                textures.insert(path.clone());
            }
        }
    }
    for path in textures {
        match benilla_formats::read_texture_mip_chain(chain, &path) {
            Ok(t) => {
                out.textures.insert(
                    path,
                    DecodedTexture {
                        width: t.width,
                        height: t.height,
                        mips: t.mips,
                    },
                );
            }
            Err(e) => out.missing.push(SkyMissing {
                path,
                stage: "texture".into(),
                reason: format!("{e:#}"),
            }),
        }
    }
    out
}

/// Residency refresh for MOSB models only. The view's WDL, celestial art and
/// cloud state remain owned by their existing publication and are not reloaded.
pub fn load_skybox_assets(chain: &mut Chain, skybox_paths: &[String]) -> SkyAssets {
    let mut out = SkyAssets::default();
    for path in skybox_paths
        .iter()
        .filter(|p| !p.is_empty())
        .collect::<BTreeSet<_>>()
    {
        if let Some(model) = load_model(chain, path, &mut out.missing) {
            out.skyboxes.insert(path.clone(), model);
        }
    }
    let textures = out
        .skyboxes
        .values()
        .flat_map(|m| &m.batches)
        .filter_map(|b| b.texture.clone())
        .collect::<BTreeSet<_>>();
    for path in textures {
        match benilla_formats::read_texture_mip_chain(chain, &path) {
            Ok(t) => {
                out.textures.insert(
                    path,
                    DecodedTexture {
                        width: t.width,
                        height: t.height,
                        mips: t.mips,
                    },
                );
            }
            Err(e) => out.missing.push(SkyMissing {
                path,
                stage: "texture".into(),
                reason: format!("{e:#}"),
            }),
        }
    }
    out
}
fn load_model(chain: &mut Chain, path: &str, missing: &mut Vec<SkyMissing>) -> Option<SkyModel> {
    let batches = match benilla_formats::load_m2_mesh(chain, path) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => {
            missing.push(SkyMissing {
                path: path.into(),
                stage: "model".into(),
                reason: "source model has no render batches".into(),
            });
            return None;
        }
        Err(e) => {
            missing.push(SkyMissing {
                path: path.into(),
                stage: "model".into(),
                reason: format!("{e:#}"),
            });
            return None;
        }
    };
    // Source unwrap_or_default retained, but failure is separately diagnosed.
    let spins = match benilla_formats::load_m2_bone_spins(chain, path) {
        Ok(s) => s.into_iter().collect(),
        Err(e) => {
            missing.push(SkyMissing {
                path: path.into(),
                stage: "bone_spins".into(),
                reason: format!("{e:#}"),
            });
            BTreeMap::new()
        }
    };
    Some(SkyModel { batches, spins })
}
impl SkyAssets {
    /// Raw transport integrity, not a neutral-light/missing-art fallback.
    pub fn validate_transport(&self) -> anyhow::Result<()> {
        if let Some(wdl) = &self.wdl {
            anyhow::ensure!(wdl.present_count() <= 4096, "invalid WDL tile count");
        }
        anyhow::ensure!(
            self.skyboxes.len() <= 1024
                && self.textures.len() <= 8192
                && self.missing.len() <= 16384,
            "sky asset count limit"
        );
        for (path, t) in &self.textures {
            anyhow::ensure!(
                path.len() <= 4096
                    && t.width > 0
                    && t.height > 0
                    && t.width <= 16384
                    && t.height <= 16384,
                "sky texture dimensions/path"
            );
            anyhow::ensure!(!t.mips.is_empty() && t.mips.len() <= 15, "sky mip count");
            for (level, bytes) in t.mips.iter().enumerate() {
                anyhow::ensure!(
                    bytes.len()
                        == (t.width >> level).max(1) as usize
                            * (t.height >> level).max(1) as usize
                            * 4,
                    "sky mip byte length"
                );
            }
        }
        for model in self.skyboxes.values().chain(self.stars.iter()) {
            anyhow::ensure!(
                model.batches.len() <= 65535 && model.spins.len() <= 65535,
                "sky batch/track count"
            );
            for b in &model.batches {
                anyhow::ensure!(
                    b.positions.len() <= 4_000_000
                        && b.positions.len() == b.uvs.len()
                        && b.positions.iter().flatten().all(|x| x.is_finite())
                        && b.uvs.iter().flatten().all(|x| x.is_finite())
                        && b.indices.iter().all(|&i| (i as usize) < b.positions.len()),
                    "sky geometry"
                );
            }
            for spin in model.spins.values() {
                anyhow::ensure!(
                    spin.duration.is_finite()
                        && spin.pivot.iter().all(|x| x.is_finite())
                        && spin.keys.len() <= 1_000_000
                        && spin
                            .keys
                            .iter()
                            .all(|(t, q)| t.is_finite() && q.iter().all(|x| x.is_finite())),
                    "sky bone spin"
                );
            }
        }
        Ok(())
    }
}
