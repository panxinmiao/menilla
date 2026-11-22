//! Pinned Benilla target/reticle.rs on the resident Myth terrain/WMO BVH.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::runtime::camera::collision::CollisionWorld;
use anyhow::{Context, Result};
use benilla_formats::Chain;
use menilla_assets::{
    effects::{FxBatch, FxFrame, FxTexture, FxVertex, WowEffectPass},
    source_blob_shadow::{DecalFrame, DecalVertex, DECAL_RASTER},
};
use myth::prelude::{Mat4, Vec3};
use std::cell::OnceCell;

pub(crate) const RETICLE_RUNG: i32 = -48_000;
const DEFAULT_RADIUS: f32 = 1.388_889;
const VERTICAL: f32 = 2.0;
const TEXTURES: [&str; 2] = [
    "interface/spellshadow/spell-shadow-acceptable.blp",
    "interface/spellshadow/spell-shadow-unacceptable.blp",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundReticle {
    /// The same scene-local point as the camera ray and static collision world.
    pub point: Vec3,
    pub radius: f32,
    pub acceptable: bool,
}

impl GroundReticle {
    fn footprint(self) -> f32 {
        if self.acceptable && self.radius > 0.0 {
            self.radius
        } else {
            DEFAULT_RADIUS
        }
    }

    fn frame(self, world: &CollisionWorld, vertices: &mut Vec<DecalVertex>) {
        vertices.clear();
        let radius = self.footprint();
        let slab = Vec3::new(radius, VERTICAL, radius);
        let frame = DecalFrame {
            center: self.point,
            sin: 0.,
            cos: 1.,
            min_x: -radius,
            max_x: radius,
            min_z: -radius,
            max_z: radius,
            min_y: -VERTICAL,
            max_y: VERTICAL,
        };
        world.visit_decal_receivers(self.point - slab, self.point + slab, &mut |tri| {
            frame.append_triangle(
                vertices,
                tri,
                |p| ((VERTICAL - p.y.abs()) / VERTICAL).clamp(0., 1.),
                |x, z| frame.rect_uv(x, z),
            );
        });
    }
}

fn texture(chain: &Chain, path: &str) -> Result<FxTexture> {
    let decoded = benilla_blp::decode(&chain.read(path)?)?;
    let mut mips = decoded.mips.into_iter();
    let base = mips.next().context("empty source ground reticle texture")?;
    Ok(FxTexture {
        width: base.width,
        height: base.height,
        rgba: base.rgba,
        mipmaps: mips.map(|m| m.rgba).collect(),
    })
}

#[derive(Default)]
pub(crate) struct ReticleDraw {
    pass: OnceCell<Option<WowEffectPass>>,
    key: Option<(GroundReticle, u64)>,
    vertices: Vec<DecalVertex>,
}

impl ReticleDraw {
    pub(crate) fn hide(&mut self) {
        self.key = None;
    }

    pub(crate) fn update(
        &mut self,
        chain: &Chain,
        preview: GroundReticle,
        world: &CollisionWorld,
        revision: u64,
        view_projection: Mat4,
    ) {
        let key = Some((preview, revision));
        let changed = self.key != key;
        self.key = key;
        if changed {
            preview.frame(world, &mut self.vertices);
        }
        if self.vertices.is_empty() {
            return;
        }
        self.pass.get_or_init(|| {
            let textures = TEXTURES
                .into_iter()
                .map(|path| texture(chain, path))
                .collect::<Result<_>>();
            match textures {
                Ok(textures) => Some(WowEffectPass::new(textures)),
                Err(error) => {
                    log::warn!("source ground reticle textures: {error:#}");
                    None
                }
            }
        });
        let Some(pass) = self.pass.get_mut().and_then(Option::as_mut) else {
            return;
        };
        let view_projection = view_projection.to_cols_array_2d();
        if !changed {
            pass.set_view_projection(view_projection);
            return;
        }
        pass.set_frame(
            FxFrame {
                batches: vec![FxBatch {
                    texture: usize::from(!preview.acceptable),
                    vertices: self
                        .vertices
                        .iter()
                        .map(|v| FxVertex {
                            position: v.position,
                            uv: v.uv,
                            color: v.color,
                        })
                        .collect(),
                    indices: (0..self.vertices.len() as u32).collect(),
                    depth_bias: DECAL_RASTER,
                    ..Default::default()
                }],
            },
            view_projection,
        );
    }

    pub(crate) fn pass_mut(&mut self) -> Option<&mut WowEffectPass> {
        if self.key.is_none() || self.vertices.is_empty() {
            return None;
        }
        self.pass.get_mut()?.as_mut()
    }
}
