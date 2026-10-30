//! Pinned benilla sky, authored-gamma scene writer (MIT OR Apache-2.0).
//! Source: 7a403d0506fc4958f9aedb1f358d8032e3720240, sky.rs/skybox.rs.
//! This owns no game clock, Light.dbc sampler or room election. Every frame uses
//! the world's already resolved atmosphere and actual same-frame camera/PVS.
use benilla_formats::{LightCatalog, Submersion};
use menilla_assets::environment_data::RegionEnvironment;
use menilla_assets::model_lighting::ResolvedSky;
use menilla_assets::source_wmo_portal::PlacementPvs;

#[path = "celestial.rs"]
pub mod celestial;
#[path = "celestial_math.rs"]
pub mod celestial_math;
#[path = "scene.rs"]
pub mod scene;
#[path = "wdl.rs"]
pub mod wdl;
pub use scene::{SkyFrame, SourceSkyScene};

#[path = "resources.rs"]
pub(crate) mod resources;
#[path = "skyboxes.rs"]
pub mod skyboxes;

#[path = "cloud_kernel.rs"]
mod cloud_kernel;
#[path = "cloud_tables.rs"]
mod cloud_tables;
#[path = "clouds.rs"]
pub mod clouds;

#[path = "material.rs"]
pub mod material;
pub use material::{SourceDome, SourceSkyMaterial};

/// Exact SkyExt uniform order. Quantization is rounding, with no clamp: source
/// deliberately keeps float values rather than performing an actual u8 cast.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkyColors {
    pub sky: [[f32; 4]; 5],
    pub fog: [f32; 4],
    pub warp: [f32; 4],
}
impl SkyColors {
    pub fn from_resolved(light: &ResolvedSky) -> Self {
        let q = |x: f32, n: f32| (x * n).round() / n;
        Self {
            sky: light
                .sky
                .map(|c| [q(c[0], 255.), q(c[1], 255.), q(c[2], 255.), 1.]),
            fog: [
                q(light.fog_color[0], 255.),
                q(light.fog_color[1], 255.),
                q(light.fog_color[2], 255.),
                0.,
            ],
            warp: [
                q(light.warp, 4096.),
                q(light.celestial_dir.z.atan2(light.celestial_dir.x), 4096.),
                0.,
                0.,
            ],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkyboxSelection {
    pub path: Option<String>,
    pub weight: f32,
}
impl SkyboxSelection {
    pub fn replaces_celestial(&self) -> bool {
        self.weight > 0.99
    }
    pub fn draws(&self) -> bool {
        self.path.is_some() && self.weight > 0.0
    }
    pub fn fade_blend(&self) -> bool {
        self.weight < 1.0
    }
}
/// Source skybox selection. The caller requires a completed environment verdict;
/// missing required environment input must not be passed as an empty region.
/// Missing PVS group entries fail closed, exactly as source skybox.rs (unlike culling).
pub fn resolve_skybox(
    environment: &RegionEnvironment,
    pvs: &[PlacementPvs],
    catalog: Option<&LightCatalog>,
    map: u32,
    actual_camera_wow: [f32; 3],
    ghost: bool,
    wmo_crossfade: f32,
) -> SkyboxSelection {
    if ghost {
        if let Some(path) = catalog.and_then(|c| c.ghost_skybox(map, actual_camera_wow)) {
            return SkyboxSelection {
                path: Some(path.to_owned()),
                weight: 1.,
            };
        }
    }
    let path = environment
        .wmo_placements
        .iter()
        .filter_map(|p| {
            let model = environment.wmo_models.get(p.model as usize)?;
            let sky = model.skybox.as_deref()?;
            // The source query is over WmoPortalInstance, not every WMO placement.
            if model.wmo_id == 0 && (model.portal_refs.is_empty() || model.portal_infos.is_empty())
            {
                return None;
            }
            let vis = pvs.iter().find(|v| v.id == p.id)?;
            model
                .groups
                .iter()
                .enumerate()
                .any(|(i, g)| {
                    g.as_ref().is_some_and(|g| g.nav.flags & 0x40000 != 0)
                        && vis.visible.get(i).copied().unwrap_or(false)
                })
                .then_some(sky)
        })
        .min()
        .map(str::to_owned);
    let weight = if path.is_some() { wmo_crossfade } else { 0. };
    SkyboxSelection { path, weight }
}

pub fn dome_visible(disabled: bool, skybox: &SkyboxSelection, submerged: Submersion) -> bool {
    !(disabled || skybox.replaces_celestial() || submerged.any())
}

/// Exact pinned dome_mesh generation; normals/UV omitted from the upload because
/// this unlit source fragment only consumes world position. Topology unchanged.
pub fn dome_mesh() -> (Vec<[f32; 3]>, Vec<u32>) {
    const STACKS: usize = 24;
    const SECTORS: usize = 48;
    let mut positions = Vec::new();
    for i in 0..=STACKS {
        let v = i as f32 / STACKS as f32;
        let phi = v * std::f32::consts::PI;
        let (sp, cp) = phi.sin_cos();
        for j in 0..=SECTORS {
            let u = j as f32 / SECTORS as f32;
            let theta = u * std::f32::consts::TAU;
            let (st, ct) = theta.sin_cos();
            positions.push([sp * ct, cp, sp * st]);
        }
    }
    let mut indices = Vec::new();
    let stride = SECTORS + 1;
    for i in 0..STACKS {
        for j in 0..SECTORS {
            let a = (i * stride + j) as u32;
            let b = a + 1;
            let c = a + stride as u32;
            let d = c + 1;
            indices.extend_from_slice(&[a, b, c, b, d, c]);
        }
    }
    (positions, indices)
}
