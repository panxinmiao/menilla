//! World-owned source blobs: raw texture, multiply, original raster/rung policy.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod native;
pub(crate) use native::BlobDraw;

use super::sky::resources::{node, SkyResources};
use benilla_formats::environment::RegionEnvironment;
pub use menilla_assets::source_blob_shadow::BlobPose;
use menilla_assets::{
    source_blob_shadow::{
        BlobBounds, SourceBlobShadow, SourceDecalReceivers, DECAL_RASTER, SHADOW_SORT,
        SHADOW_TEXTURE,
    },
    DecodedTexture,
};
use myth::resources::uniforms::Mat3Uniform;
use myth::resources::{material::MaterialSettings, myth_material, Attribute, BoundingBox};
use myth::{assets::AssetServer, prelude::*};
use serde_json::{json, Value};
use std::collections::HashMap;

pub(crate) const SHADOW_RUNG: i32 = SHADOW_SORT as i32;

/// The reference's 0x6d7480 decal bias, relative to its registered 0.1 default.
pub fn decal_depth_bias(bias: f32) -> i32 {
    if bias <= 0. {
        0
    } else {
        (DECAL_RASTER as f32 * (bias / 0.1)).round() as i32
    }
}

pub const BLOB_SHADER: &str = menilla_assets::source_blob_shadow::BLOB_SHADOW_SHADER;
#[myth_material(shader="wow/source_blob_shadow",shader_template_src=BLOB_SHADER,depth_shader_template_src=BLOB_SHADER,extracted_rendering,crate_path="myth::resources")]
pub struct SourceBlobMaterial {
    #[texture]
    pub map: TextureSlot,
    /// Source farclip wall and current view's texture mip bias; no fog tint.
    #[uniform]
    pub runtime: Vec4,
}
impl SourceBlobMaterial {
    pub fn source(texture: TextureHandle) -> Self {
        let m = Self::default();
        m.set_map(Some(texture));
        *m.settings_mut() = MaterialSettings {
            alpha_mode: AlphaMode::Blend,
            blend_state: Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            }),
            alpha_to_coverage: false,
            depth_write: false,
            depth_test: true,
            side: Side::Double,
        };
        {
            let mut p = m.pipeline_overrides_mut();
            p.depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
            p.transparent_sort_bias = Some(SHADOW_SORT);
            p.raster_depth_bias = Some(wgpu::DepthBiasState {
                constant: DECAL_RASTER,
                slope_scale: 0.,
                clamp: 0.,
            });
        }
        m
    }
}

pub struct BlobActor<'a> {
    /// Stable live unit root handle; no corpses/game objects/mount children.
    pub owner: NodeHandle,
    pub metadata: &'a Value,
    pub pose: BlobPose,
}
struct Entry {
    core: SourceBlobShadow,
    node: Option<NodeHandle>,
    geometry: Option<GeometryHandle>,
    uploaded: u64,
    origin: Option<Vec3>,
    seen: u64,
    unavailable: Option<String>,
}
pub struct SourceBlobWorld {
    resources: SkyResources,
    material: Option<MaterialHandle>,
    receivers: Option<SourceDecalReceivers>,
    entries: HashMap<NodeHandle, Entry>,
    frame: u64,
    unavailable: Vec<String>,
}
impl SourceBlobWorld {
    pub fn set_view_policy(&self, farclip: f32, mip_bias: f32) {
        if let Some(material) = self
            .material
            .and_then(|h| self.resources.assets.materials.get(h))
        {
            if let Some(m) = material.as_custom::<SourceBlobMaterial>() {
                m.set_runtime(Vec4::new(farclip, mip_bias, 0., 0.));
            }
        }
    }
    pub fn spawn(
        assets: &AssetServer,
        raw: Option<&RegionEnvironment>,
        texture: Option<&DecodedTexture>,
    ) -> Self {
        let mut resources = SkyResources::new(assets);
        let mut unavailable = Vec::new();
        let receivers = match raw.map(SourceDecalReceivers::from_environment) {
            Some(Ok(r)) => Some(r),
            Some(Err(e)) => {
                unavailable.push(e.to_string());
                None
            }
            None => {
                unavailable.push("source decal receivers not loaded".into());
                None
            }
        };
        let material = resources
            .texture(SHADOW_TEXTURE, texture, [false, false], false)
            .map(|t| resources.material(Material::new_custom(SourceBlobMaterial::source(t))));
        if material.is_none() {
            unavailable.push(format!("missing source texture {SHADOW_TEXTURE}"));
        }
        Self {
            resources,
            material,
            receivers,
            entries: HashMap::new(),
            frame: 0,
            unavailable,
        }
    }
    pub fn sync<'a>(
        &mut self,
        scene: &mut Scene,
        origin: Vec3,
        actors: impl IntoIterator<Item = BlobActor<'a>>,
    ) {
        self.frame = self.frame.wrapping_add(1);
        for actor in actors {
            let e = self.entries.entry(actor.owner).or_insert_with(|| Entry {
                core: SourceBlobShadow::new(None),
                node: None,
                geometry: None,
                uploaded: 0,
                origin: None,
                seen: 0,
                unavailable: None,
            });
            e.seen = self.frame;
            let bound = source_bounds(actor.metadata);
            e.unavailable = bound.as_ref().err().cloned();
            e.core.set_bounds(bound.unwrap_or(None));
            let Some(receivers) = &self.receivers else {
                if let Some(n) = e.node {
                    scene.edit_node(n).set_visible(false);
                }
                continue;
            };
            e.core.sync(actor.pose, receivers);
            let Some(material) = self.material else {
                continue;
            };
            let visible = e.unavailable.is_none() && !e.core.vertices().is_empty();
            if !visible {
                if let Some(n) = e.node {
                    scene.edit_node(n).set_visible(false);
                }
                continue;
            }
            if e.uploaded != e.core.rebuilds() || e.origin != Some(origin) || e.node.is_none() {
                let mut g = Geometry::new();
                let verts = e.core.vertices();
                let p: Vec<_> = verts
                    .iter()
                    .map(|v| (Vec3::from(v.position) - origin).to_array())
                    .collect();
                let uv: Vec<_> = verts.iter().map(|v| v.uv).collect();
                let c: Vec<_> = verts.iter().map(|v| v.color).collect();
                g.set_attribute(
                    "position",
                    Attribute::new_planar(&p, wgpu::VertexFormat::Float32x3),
                );
                g.set_attribute(
                    "uv",
                    Attribute::new_planar(&uv, wgpu::VertexFormat::Float32x2),
                );
                g.set_attribute(
                    "color",
                    Attribute::new_planar(&c, wgpu::VertexFormat::Float32x4),
                );
                g.set_indices_u32(&(0..p.len() as u32).collect::<Vec<_>>());
                // Source stores absolute decal verts; only culling uses the node
                // anchor. Do not add/subtract feet in the GPU position path.
                let anchor = e.core.anchor() - origin;
                g.set_bounding_volume(BoundingBox {
                    min: g.bounding_box.min - anchor,
                    max: g.bounding_box.max - anchor,
                });
                let geometry = self.resources.assets.geometries.add(g);
                if let Some(n) = e.node {
                    scene.remove_node(n);
                }
                if let Some(g) = e.geometry {
                    self.resources.assets.geometries.remove(g);
                }
                let n = node(scene, geometry, material);
                scene
                    .edit_node(n)
                    .set_position_vec(anchor)
                    .set_visible(true);
                e.node = Some(n);
                e.geometry = Some(geometry);
                e.uploaded = e.core.rebuilds();
                e.origin = Some(origin);
            } else if let Some(n) = e.node {
                scene.edit_node(n).set_visible(true);
            }
        }
        let stale: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.seen != self.frame)
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            if let Some(e) = self.entries.remove(&id) {
                if let Some(n) = e.node {
                    scene.remove_node(n);
                }
                if let Some(g) = e.geometry {
                    self.resources.assets.geometries.remove(g);
                }
            }
        }
    }
    pub fn diagnostics(&self) -> Value {
        json!({"source":"benilla blob_shadow/update_shadows + GroundDecalSurface","texture_ready":self.material.is_some(),
            "receivers":self.receivers.as_ref().map(|r|r.receiver_count()),"triangles":self.receivers.as_ref().map(|r|r.triangle_count()),
            "owners":self.entries.len(),"shown":self.entries.values().filter(|e|!e.core.vertices().is_empty()&&e.unavailable.is_none()&&self.material.is_some()).count(),
            "rebuilds":self.entries.values().map(|e|e.core.rebuilds()).sum::<u64>(),"unavailable":self.unavailable,
            "owner_unavailable":self.entries.values().filter_map(|e|e.unavailable.as_ref()).collect::<Vec<_>>(),
            "sort_bias":SHADOW_SORT,"raster_bias":DECAL_RASTER,"liquid_receivers":false,"corpse_registration":false})
    }
}
impl Drop for SourceBlobWorld {
    fn drop(&mut self) {
        for e in self.entries.values() {
            if let Some(g) = e.geometry {
                self.resources.assets.geometries.remove(g);
            }
        }
    }
}
/// Ready + null is the source's no-Stand-clip gate. Absent metadata is an error,
/// never a fallback to a posed/election/header box.
pub fn source_bounds(metadata: &Value) -> Result<Option<BlobBounds>, String> {
    if metadata["source_blob_bounds_status"].as_str() != Some("ready") {
        return Err("resolved Stand blob bounds unavailable".into());
    }
    // Cold resolve(0) never needs AnimationData DBC: lookup row zero or literal zero.
    let key = "source_blob_bounds";
    let b = metadata.get(key).ok_or_else(|| format!("missing {key}"))?;
    if b.is_null() {
        return Ok(None);
    }
    if b["space"].as_str() != Some("source_render_model_local")
        || b["selector"].as_str() != Some("resolved_stand_sequence")
    {
        return Err("blob bounds source-space/selector mismatch".into());
    }
    let read = |name: &str| -> Result<Vec3, String> {
        let a = b[name]
            .as_array()
            .filter(|a| a.len() == 3)
            .ok_or_else(|| format!("invalid blob {name}"))?;
        let mut v = [0.; 3];
        for i in 0..3 {
            v[i] = a[i]
                .as_f64()
                .ok_or_else(|| format!("invalid blob {name}"))? as f32;
        }
        let v = Vec3::from(v);
        if !v.is_finite() {
            return Err("nonfinite blob bounds".into());
        }
        Ok(v)
    };
    let min = read("min")?;
    let max = read("max")?;
    if !min.cmple(max).all() {
        return Err("reversed blob bounds".into());
    }
    Ok(Some(BlobBounds { min, max }))
}
