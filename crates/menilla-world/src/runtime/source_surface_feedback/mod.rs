//! Pinned source water foam and visual footprint pools over resident query geometry.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub(crate) mod footprints;
mod params;
pub(crate) mod water;
use anyhow::Result;
use benilla_formats::{self as bf, Chain};
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxVertex},
    source_blob_shadow::SourceDecalReceivers,
    source_liquid::WaterChunkInfo,
};
use myth::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

pub const RING_TEXTURE: &str = "xtextures/splash/splash.blp";
pub const WAKE_TEXTURE: &str = "xtextures/splash/wake.blp";
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct FootprintSpec {
    pub texture_id: u32,
    pub length: f32,
    pub width: f32,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct BodySurfaceFacts {
    pub collision_height: Option<f32>,
    pub display_scale: Option<f32>,
    pub footprint: Option<FootprintSpec>,
}
impl BodySurfaceFacts {
    pub fn height(self, scale: f32) -> f32 {
        let raw = self
            .collision_height
            .filter(|h| *h > 0.)
            .unwrap_or(2.0277777);
        raw * self
            .display_scale
            .map_or(scale, |s| scale.max(s))
            .max(f32::MIN_POSITIVE)
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreparedSurfaceFeedback {
    pub displays: BTreeMap<u32, BodySurfaceFacts>,
    pub inks: BTreeMap<u32, String>,
}
impl PreparedSurfaceFeedback {
    pub fn read(chain: &mut Chain) -> Result<Self> {
        let creatures = bf::load_creature_catalog(chain)?;
        Self::read_with_creatures(chain, &creatures)
    }
    pub fn read_with_creatures(chain: &mut Chain, creatures: &bf::CreatureCatalog) -> Result<Self> {
        let inks = bf::load_footprint_textures(chain)?
            .into_iter()
            .map(|(id, path)| (id, format!("{}.blp", path.replace('\\', "/"))))
            .collect();
        let displays = creatures
            .display_models()
            .map(|(display, _)| {
                (
                    display,
                    BodySurfaceFacts {
                        collision_height: creatures.collision_height(display),
                        display_scale: creatures.display_scale(display),
                        footprint: creatures.footprint(display).map(|p| FootprintSpec {
                            texture_id: p.texture_id,
                            length: p.length,
                            width: p.width,
                        }),
                    },
                )
            })
            .collect();
        Ok(Self { displays, inks })
    }
    pub fn texture_paths(&self) -> &BTreeMap<u32, String> {
        &self.inks
    }
    pub fn body(&self, display: u32) -> BodySurfaceFacts {
        self.displays.get(&display).copied().unwrap_or_default()
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SurfaceTextures {
    pub ring: usize,
    pub wake: usize,
    pub inks: BTreeMap<u32, usize>,
}
/// Actual root-unit facts. Local mover uses its real flags; remote units use source motion proxies.
pub struct SurfaceUnit {
    pub root: NodeHandle,
    pub local: bool,
    pub position: Vec3,
    pub yaw: f32,
    pub scale: f32,
    pub height: f32,
    pub movement_flags: Option<u32>,
}
pub struct FootPlant {
    pub local: bool,
    pub point: Vec3,
    pub yaw: f32,
    pub scale: f32,
    pub spec: FootprintSpec,
    pub side: u8,
    pub admitted: bool,
    pub hover: bool,
    pub stealth: bool,
    pub ghost: bool,
}
pub struct SurfaceFeedback {
    water: water::WaterFoam,
    prints: footprints::Footprints,
    origin: Vec3,
    receivers: Option<Arc<SourceDecalReceivers>>,
}
impl SurfaceFeedback {
    pub fn new(
        liquids: &[WaterChunkInfo],
        receivers: Option<Arc<SourceDecalReceivers>>,
        origin: Vec3,
    ) -> Self {
        Self {
            water: water::WaterFoam::new(liquids),
            prints: Default::default(),
            origin,
            receivers,
        }
    }
    pub fn sync(
        &mut self,
        liquids: &[WaterChunkInfo],
        units: impl IntoIterator<Item = SurfaceUnit>,
        plants: impl IntoIterator<Item = FootPlant>,
        eye: Vec3,
        now: f32,
        dt: f32,
        ripples: i32,
    ) {
        self.water.sync(liquids, units, now, dt, ripples);
        self.prints
            .sync(plants, self.receivers.as_deref(), self.origin, eye, now);
    }
    /// Footprints before water; foam after all water. Existing source HDR lanes own raster state.
    pub fn frames(
        &self,
        textures: &SurfaceTextures,
        eye: Vec3,
        forward: Vec3,
        now: f32,
    ) -> (FxFrame, FxFrame) {
        (
            self.prints.frame(textures, self.origin, eye, forward, now),
            self.water.frame(textures, self.origin, eye, forward, now),
        )
    }
    pub fn diagnostics(&self) -> Value {
        json!({"foam":self.water.diagnostics(),"footprints":self.prints.diagnostics(),"receiver_shared":self.receivers.is_some()})
    }
}
fn batch(
    vertices: Vec<FxVertex>,
    texture: usize,
    blend: FxBlend,
    depth_bias: i32,
    sort: f32,
) -> FxBatch {
    FxBatch {
        indices: (0..vertices.len() as u32).collect(),
        vertices,
        texture,
        blend,
        depth_bias,
        owner_sort_key: Some(sort),
        ..Default::default()
    }
}
