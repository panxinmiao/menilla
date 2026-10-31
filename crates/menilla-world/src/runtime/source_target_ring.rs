//! Fixed benilla target/ring.rs palette, sizing, camera UV and decal policy.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{Context, Result};
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxTexture, FxVertex},
    source_blob_shadow::{DecalFrame, DecalVertex, SourceDecalReceivers, DECAL_RASTER},
};
use myth::prelude::Vec3;
use serde_json::Value;

pub const RING_TEXTURE: &str = "Textures\\UnitSelectTexture.blp";
const RING_SORT: f32 = -5.4e4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingVariant {
    Hostile,
    Unfriendly,
    Neutral,
    Friendly,
    Player,
    Dead,
    Party,
    PartyPvp,
}
impl RingVariant {
    /// Authored gamma bytes are the source framebuffer's linear inputs.
    pub fn color(self) -> [f32; 3] {
        match self {
            Self::Hostile => [1., 0., 0.],
            Self::Unfriendly => [1., 0.502, 0.],
            Self::Neutral => [1., 1., 0.],
            Self::Friendly => [0., 1., 0.],
            Self::Player => [0.376, 0.376, 1.],
            Self::Dead => [0.498; 3],
            Self::Party => [0.667, 0.667, 1.],
            Self::PartyPvp => [0.667, 1., 0.667],
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct PlayerPath {
    pub attacks_us: bool,
    pub attackable: bool,
    pub pvp: bool,
    pub in_party: bool,
}
#[derive(Clone, Copy, Debug)]
pub enum SelectorInput {
    Player(PlayerPath),
    Npc { rank: u8, dead: bool },
}
pub fn ring_variant(input: SelectorInput) -> RingVariant {
    match input {
        SelectorInput::Player(p) => match (p.attacks_us, p.attackable, p.pvp, p.in_party) {
            (true, true, ..) => RingVariant::Hostile,
            (true, false, ..) => RingVariant::Player,
            (false, true, ..) => RingVariant::Neutral,
            (false, false, true, true) => RingVariant::PartyPvp,
            (false, false, true, false) => RingVariant::Friendly,
            (false, false, false, true) => RingVariant::Party,
            (false, false, false, false) => RingVariant::Player,
        },
        SelectorInput::Npc { dead: true, .. } => RingVariant::Dead,
        SelectorInput::Npc { rank, .. } => match rank {
            0..=1 => RingVariant::Hostile,
            2 => RingVariant::Unfriendly,
            3 => RingVariant::Neutral,
            _ => RingVariant::Friendly,
        },
    }
}

/// Canonical source bounds were already prepared with the model, including its
/// Stand-box degenerate answer. A not-yet-attached model takes the source 1.2.
pub fn model_footprint(metadata: &Value) -> f32 {
    metadata["source_model_bounds"]["ring_footprint"]
        .as_f64()
        .map(|v| v as f32)
        .unwrap_or(benilla_formats::DEGENERATE_RING_FOOTPRINT)
}
pub fn texture(chain: &benilla_formats::Chain) -> Result<FxTexture> {
    let decoded = benilla_blp::decode(&chain.read(RING_TEXTURE)?)?;
    let base = decoded
        .mips
        .first()
        .context("empty source selection texture")?;
    Ok(FxTexture {
        width: base.width,
        height: base.height,
        rgba: base.rgba.clone(),
        mipmaps: decoded
            .mips
            .iter()
            .skip(1)
            .map(|m| m.rgba.clone())
            .collect(),
    })
}

#[derive(Clone, Copy)]
pub struct MountedFootprint {
    pub local_radius: f32,
    pub scale: f32,
}
#[derive(Clone, Copy)]
pub struct RingSubject {
    /// Same-frame actual unit root in the host's source-render local origin.
    pub feet: Vec3,
    pub local_radius: f32,
    pub scale_x: f32,
    pub mount: Option<MountedFootprint>,
    pub relation: SelectorInput,
    /// The selector's combat-flash first branch, when supplied by its owner.
    pub combat_flash: Option<[f32; 3]>,
}
#[derive(Clone, Copy, PartialEq)]
struct RingKey {
    feet: Vec3,
    radius: f32,
    angle: f32,
    surfaces: usize,
}

#[derive(Default)]
pub struct SourceTargetRing {
    receivers: Option<std::sync::Arc<SourceDecalReceivers>>,
    origin: Vec3,
    key: Option<RingKey>,
    angle: f32,
    vertices: Vec<DecalVertex>,
    color: [f32; 3],
    sort_key: f32,
}
impl SourceTargetRing {
    pub fn prepare(
        raw: Option<&benilla_formats::environment::RegionEnvironment>,
        origin: Vec3,
    ) -> Result<Self> {
        Ok(Self {
            receivers: raw
                .map(SourceDecalReceivers::from_environment)
                .transpose()?
                .map(std::sync::Arc::new),
            origin,
            ..Default::default()
        })
    }
    pub fn from_receivers(receivers: SourceDecalReceivers, origin: Vec3) -> Self {
        Self {
            receivers: Some(std::sync::Arc::new(receivers)),
            origin,
            ..Default::default()
        }
    }
    pub fn from_shared_receivers(
        receivers: Option<std::sync::Arc<SourceDecalReceivers>>,
        origin: Vec3,
    ) -> Self {
        Self {
            receivers,
            origin,
            ..Default::default()
        }
    }
    pub fn update(&mut self, subject: Option<RingSubject>, eye: Vec3, forward: Vec3) {
        let Some(subject) = subject else {
            self.key = None;
            self.vertices.clear();
            return;
        };
        let flat = Vec3::new(forward.x, 0., forward.z);
        if flat.length_squared() >= 1e-6 {
            self.angle = -std::f32::consts::FRAC_PI_2 - flat.z.atan2(flat.x);
        }
        let (local, mount_scale) = subject.mount.map_or((subject.local_radius, 1.), |mount| {
            (mount.local_radius, mount.scale)
        });
        let key = RingKey {
            feet: subject.feet + self.origin,
            radius: local * (subject.scale_x * mount_scale).max(0.01),
            angle: self.angle,
            surfaces: self
                .receivers
                .as_ref()
                .map_or(0, |receivers| receivers.receiver_count()),
        };
        if self.key != Some(key) {
            self.key = Some(key);
            self.vertices.clear();
            if let Some(receivers) = &self.receivers {
                let (sin, cos) = key.angle.sin_cos();
                let vertical = 2. * key.radius;
                let frame = DecalFrame {
                    center: key.feet,
                    sin,
                    cos,
                    min_x: -key.radius,
                    max_x: key.radius,
                    min_z: -key.radius,
                    max_z: key.radius,
                    min_y: -vertical,
                    max_y: vertical,
                };
                receivers.project(
                    &mut self.vertices,
                    &frame,
                    |p| ((vertical - p.y.abs()) / (1.5 * key.radius)).clamp(0., 1.),
                    |x, z| frame.rect_uv(x, z),
                );
            }
        }
        self.color = subject
            .combat_flash
            .unwrap_or_else(|| ring_variant(subject.relation).color());
        self.sort_key = -(subject.feet - eye).dot(forward.normalize_or(Vec3::NEG_Z)) + RING_SORT;
    }
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }
    pub fn frame(&self, texture_base: usize) -> FxFrame {
        if self.vertices.is_empty() {
            return FxFrame::default();
        }
        let vertices = self
            .vertices
            .iter()
            .map(|vertex| FxVertex {
                position: (Vec3::from_array(vertex.position) - self.origin).to_array(),
                uv: vertex.uv,
                color: [self.color[0], self.color[1], self.color[2], vertex.color[3]],
            })
            .collect();
        FxFrame {
            batches: vec![FxBatch {
                owner_sort_key: Some(self.sort_key),
                texture: texture_base,
                blend: FxBlend::Add,
                vertices,
                indices: (0..self.vertices.len() as u32).collect(),
                depth_bias: DECAL_RASTER,
                ..Default::default()
            }],
        }
    }
}
