//! Source model-light inputs and equations, without Bevy resources or GPU allocation.
//!
//! Ported from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! `benilla-world/src/lighting/{resolve,global_light,sh,daynight}.rs`,
//! `benilla-world/src/weather/mod.rs::storm_blend`, and
//! `benilla-assets/src/shaders/wow_model.wgsl`. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Host responsibilities remain explicit: a loaded Light.dbc catalog, camera eye/map/clock,
//! liquid and room classification, admitted point lights, and populated interior/rig probes.
//! This is the source's 21-row header, not its complete storage buffer (point/probe/skin/
//! material-animation regions follow it). It does not replace those regions with zeroes.
//! All light colours and model math retain the source's authored gamma-space convention.
//! The backend must supply the corresponding gamma framebuffer/composite boundary.

use benilla_formats::{Atmosphere, LightCatalog, Submersion};
use glam::{Vec3, Vec4};

use crate::model_material::ModelUniforms;

pub const LIGHT_HEADER_ROWS: usize = 21;
pub const MAX_POINT_LIGHTS: usize = 256;
pub const MAX_PROP_PROBES: usize = 8192;
const POINT_PACK_RADIUS: f32 = 300.0;
pub type Probe = [Vec4; 7];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogSpan {
    pub color: [f32; 3],
    pub start: f32,
    pub end: f32,
}

/// A target already selected by the camera's WMO portal/room/MFOG classifier.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WmoFogTarget {
    pub color: [f32; 3],
    pub end: f32,
    pub start_scalar: f32,
}

/// Source 4-second MFOG fade; room-to-room target switches intentionally snap the staged
/// target, the same known upstream limitation. Liquid bypass does not advance this state.
#[derive(Default, Clone, Debug)]
pub struct WmoCrossfade {
    t: f32,
    staged: Option<WmoFogTarget>,
}

impl WmoCrossfade {
    pub fn t(&self) -> f32 {
        self.t
    }

    pub fn blend(
        &mut self,
        target: Option<WmoFogTarget>,
        scene: FogSpan,
        farclip: f32,
        dt: f32,
    ) -> FogSpan {
        if target.is_some() {
            self.staged = target;
        }
        let dir = if target.is_some() { 1.0 } else { -1.0 };
        self.t = (self.t + dir * 0.25 * dt).clamp(0.0, 1.0);
        let Some(s) = self.staged else {
            return scene;
        };
        if self.t <= 0.0 {
            self.staged = None;
            return scene;
        }
        let end = s.end.min(farclip);
        let start = end * s.start_scalar;
        let mut color = scene.color;
        for (c, w) in color.iter_mut().zip(s.color) {
            *c += (w - *c) * self.t;
        }
        FogSpan {
            color,
            start: scene.start + (start - scene.start) * self.t,
            end: scene.end + (end - scene.end) * self.t,
        }
    }
}

/// Source band distances are already in yards; the negative storm fraction is intentional.
pub fn scene_fog(atmosphere: &Atmosphere, farclip: f32) -> FogSpan {
    let end = atmosphere.fog_end.min(farclip);
    FogSpan {
        color: atmosphere.fog_color,
        start: atmosphere.fog_start_frac * end,
        end,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LightingSampleInput {
    pub map: u32,
    /// Camera eye in raw WoW (+X north, +Y west, +Z up), never the player position.
    pub camera_wow: [f32; 3],
    /// Whole game minute of day for the DBC's half-minute sample.
    pub minute: u32,
    /// Fractional game minute of day for the continuous directional/SIDN curves.
    pub minute_f: f32,
    pub submersion: Submersion,
    /// Source EyeLiquid::eye_z: absolute camera WoW Z, not depth below the surface.
    pub eye_z: f32,
    pub ghost: bool,
    /// The weather producer's current sky density, already advanced for this frame.
    pub sky_density: f32,
    pub farclip: f32,
    pub wmo_fog_target: Option<WmoFogTarget>,
    pub delta_seconds: f32,
}

/// Sky consumers' fields from the same resolved atmosphere, before material-byte quantization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedSky {
    pub sky: [[f32; 3]; 5],
    /// Scene fog, never the camera-WMO interpolated fog.
    pub fog_color: [f32; 3],
    /// Source render axes, camera-to-visible-sun direction (not the lighting sun).
    pub celestial_dir: Vec3,
    pub warp: f32,
}

/// Cloud fields from this frame's sampled atmosphere; no second Light.dbc query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedClouds {
    pub density: f32,
    pub colors: [[f32; 3]; 3],
    pub storm_bcc: f32,
    pub glow_dir: Vec3,
    pub glow_track: f32,
}

/// Model consumers' subset of WowLighting; no guessed neutral ambient or PBR lights.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedModelLighting {
    pub sky: ResolvedSky,
    pub clouds: ResolvedClouds,
    /// Same-sample authored LightFloatBand glow, before source FFX quantization.
    pub zone_glow: f32,
    pub ambient: [f32; 3],
    pub diffuse: [f32; 3],
    pub spec: [f32; 3],
    /// Source render axes (-WoW Y, WoW Z, -WoW X), direction of light travel.
    pub sun_dir: Vec3,
    pub scene_fog: FogSpan,
    pub wmo_fog: FogSpan,
    pub sidn_night: f32,
    pub river: [[f32; 3]; 2],
    pub ocean: [[f32; 3]; 2],
    pub river_alpha: [f32; 2],
    pub ocean_alpha: [f32; 2],
    pub farclip: f32,
}

/// Calls the existing source format implementation rather than reimplementing area/DBC
/// sampling. A missing catalog cannot reach this function. Note that upstream's catalog
/// itself retains a documented DEFAULT base for seven maps with local rows but no global;
/// this adapter neither hides nor changes that upstream limitation.
pub fn sample_model_lighting(
    catalog: &LightCatalog,
    input: LightingSampleInput,
    wmo_ramp: &mut WmoCrossfade,
) -> ResolvedModelLighting {
    let clear = catalog.sample_blended(
        input.map,
        input.camera_wow,
        input.minute * 2,
        false,
        input.submersion,
        input.ghost,
    );
    let storm = (input.sky_density * 4.0).min(1.0);
    let atmo = if storm > 0.0 {
        let stormy = catalog.sample_blended(
            input.map,
            input.camera_wow,
            input.minute * 2,
            true,
            input.submersion,
            input.ghost,
        );
        clear.lerp(&stormy, storm)
    } else {
        clear
    };
    resolve_model_lighting(&atmo, input, wmo_ramp)
}

/// The post-sample part of lighting/resolve.rs, exposed for independent DBC fixtures.
pub fn resolve_model_lighting(
    atmo: &Atmosphere,
    input: LightingSampleInput,
    wmo_ramp: &mut WmoCrossfade,
) -> ResolvedModelLighting {
    let scene_fog = scene_fog(atmo, input.farclip);
    let wmo_fog = if input.submersion.any() {
        scene_fog
    } else {
        wmo_ramp.blend(
            input.wmo_fog_target,
            scene_fog,
            input.farclip,
            input.delta_seconds,
        )
    };
    let (fac1, fac2) = input
        .submersion
        .ocean_depth_factors(input.eye_z)
        .unwrap_or((1.0, 1.0));
    ResolvedModelLighting {
        sky: ResolvedSky {
            sky: atmo.sky,
            fog_color: atmo.fog_color,
            celestial_dir: celestial_sun_direction(input.minute_f),
            warp: sky_warp(input.minute_f, atmo.highlight_sky),
        },
        clouds: ResolvedClouds {
            density: atmo.cloud_density,
            colors: atmo.cloud_colors,
            storm_bcc: (input.sky_density * 4.0).min(1.0),
            glow_dir: if daynight::cloud_glow_is_sun(input.minute_f) {
                daynight::celestial_sun_direction(input.minute_f)
            } else {
                daynight::moon_direction(input.minute_f)
            },
            glow_track: daynight::cloud_glow_track(input.minute_f),
        },
        zone_glow: atmo.glow,
        // Source HSV value-only scaling equals channel multiplication; no byte repack.
        ambient: atmo.ambient.map(|c| c * fac1),
        diffuse: atmo.sun_diffuse.map(|c| c * fac2),
        spec: atmo.sun_color,
        sun_dir: sun_direction(input.minute_f),
        scene_fog,
        wmo_fog,
        sidn_night: sidn_night_fraction(input.minute_f),
        river: atmo.water_river,
        ocean: atmo.water_ocean,
        river_alpha: atmo.water_river_alpha,
        ocean_alpha: atmo.water_ocean_alpha,
        farclip: input.farclip,
    }
}

/// Exact source shader prefix. The point-count row is zero until pack_point_lights writes
/// real admitted lights. This alone must not be bound as the complete upstream WowLight.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelLightHeader {
    pub rows: [[f32; 4]; LIGHT_HEADER_ROWS],
}

impl ModelLightHeader {
    pub fn pack(light: &ResolvedModelLighting, fog_enabled: bool) -> Self {
        let mut rows = [[0.0; 4]; LIGHT_HEADER_ROWS];
        let fog_enable = if fog_enabled { 1.0 } else { 0.0 };
        rows[3] = [light.spec[0], light.spec[1], light.spec[2], 20.0];
        rows[4] = Vec3::from_array(light.scene_fog.color)
            .extend(fog_enable)
            .to_array();
        rows[5] = [
            light.scene_fog.start,
            light.scene_fog.end,
            0.0,
            light.farclip,
        ];
        rows[13] = Vec3::from_array(light.river[0])
            .extend(light.river_alpha[0])
            .to_array();
        rows[14] = Vec3::from_array(light.river[1])
            .extend(light.river_alpha[1])
            .to_array();
        rows[15] = Vec3::from_array(light.ocean[0])
            .extend(light.ocean_alpha[0])
            .to_array();
        rows[16] = Vec3::from_array(light.ocean[1])
            .extend(light.ocean_alpha[1])
            .to_array();
        rows[17][0] = light.sidn_night;
        rows[18] = Vec3::from_array(light.wmo_fog.color)
            .extend(fog_enable)
            .to_array();
        rows[19] = [light.wmo_fog.start, light.wmo_fog.end, 0.0, 0.0];
        pack_model_core_rows(&mut rows, light.ambient, light.diffuse, light.sun_dir);
        Self { rows }
    }

    pub fn ambient(&self) -> Vec3 {
        Vec4::from_array(self.rows[0]).truncate()
    }

    pub fn diffuse(&self) -> Vec3 {
        Vec4::from_array(self.rows[1]).truncate()
    }

    /// Planar main-camera eye depth, not Euclidean range or the shadow camera's depth.
    pub fn clips(&self, eye_depth: f32) -> bool {
        self.rows[5][3] > 0.0 && eye_depth > self.rows[5][3]
    }

    /// After stage 1, before Add weighting / Mod fade. Interior fog is instance tag bit 30,
    /// independent of the material's interior lighting classification. Fullbright is fogged.
    pub fn fog_rgb(&self, rgb: Vec3, eye_depth: f32, markers: u16, instance_tag: u32) -> Vec3 {
        let (color_row, span_row) = if instance_tag & (1 << 30) != 0 {
            (18, 19)
        } else {
            (4, 5)
        };
        let policy = (markers >> 4) & 7;
        let color = Vec4::from_array(self.rows[color_row]);
        if color.w <= 0.5 || policy == 4 {
            return rgb;
        }
        let span = self.rows[span_row];
        let denom = (span[1] - span[0]).max(0.001);
        let factor = ((span[1] - eye_depth) / denom).clamp(0.0, 1.0);
        let fog = match policy {
            1 => Vec3::ZERO,
            2 => Vec3::ONE,
            3 => Vec3::splat(0.50196078),
            _ => color.truncate(),
        };
        fog * (1.0 - factor) + rgb * factor
    }
}

/// Source global_light::pack_model_core_rows, with glam replacing bevy::math only.
pub fn pack_model_core_rows(
    rows: &mut [[f32; 4]; LIGHT_HEADER_ROWS],
    ambient: [f32; 3],
    diffuse: [f32; 3],
    sun_dir: Vec3,
) {
    rows[0] = [ambient[0], ambient[1], ambient[2], 1.0];
    rows[1] = [diffuse[0], diffuse[1], diffuse[2], 1.0];
    rows[2] = [sun_dir.x, sun_dir.y, sun_dir.z, 1.0];
    let sun = prop_probe_coeffs([0.0; 3], &[(-sun_dir, diffuse)]);
    for (i, row) in sun.iter().enumerate().take(6) {
        rows[6 + i] = row.to_array();
    }
    rows[6][3] = ambient[0];
    rows[7][3] = ambient[1];
    rows[8][3] = ambient[2];
    rows[12][0] = sun[6].x;
    rows[12][1] = sun[6].y;
    rows[12][2] = sun[6].z;
    rows[17][1] = sun[0].w;
    rows[17][2] = sun[1].w;
    rows[17][3] = sun[2].w;
}

/// Source sh::prop_probe_coeffs. Lobes are toward-light directions and pre-gained colours.
/// E = ambient + C*(3 + 16*mu + 15*mu^2)/34; clamp only after summing all lobes.
pub fn prop_probe_coeffs(ambient: [f32; 3], lobes: &[(Vec3, [f32; 3])]) -> Probe {
    const K: f32 = 4.0 / 17.0;
    let mut c = [Vec4::ZERO; 7];
    for (ch, a) in ambient.iter().enumerate() {
        c[ch].w = *a;
    }
    c[6].w = 1.0;
    for (u, col) in lobes {
        let u = u.normalize_or_zero();
        let (ux, uy, uz) = (u.x, u.y, u.z);
        let dc = K * (0.375 + 0.9375 * (ux * ux + uy * uy));
        let z2 = 1.875 * K * (uz * uz - 0.5 * (ux * ux + uy * uy));
        let x2y2 = 0.9375 * K * (ux * ux - uy * uy);
        for ch in 0..3 {
            let s = col[ch];
            c[ch] += Vec4::new(2.0 * K * s * ux, 2.0 * K * s * uy, 2.0 * K * s * uz, s * dc);
            c[3 + ch] += Vec4::new(
                3.75 * K * s * ux * uy,
                3.75 * K * s * uy * uz,
                s * z2,
                3.75 * K * s * ux * uz,
            );
            c[6][ch] += s * x2y2;
        }
    }
    c
}

pub fn evaluate_probe(probe: &Probe, normal: Vec3) -> Vec3 {
    evaluate_probe_normalized(probe, wow_normalize(normal))
}

fn evaluate_probe_normalized(probe: &Probe, n: Vec3) -> Vec3 {
    let quad = Vec4::new(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
    let n1 = n.extend(1.0);
    let x2y2 = n.x * n.x - n.y * n.y;
    Vec3::from_array(std::array::from_fn(|ch| {
        probe[ch].dot(n1) + probe[3 + ch].dot(quad) + probe[6][ch] * x2y2
    }))
    .clamp(Vec3::ZERO, Vec3::ONE)
}

/// Populated probe supplied by the host, identified by its source slot. Rig materials use
/// their own buffer with slot 0; a caller must supply that buffer's probe, not a world probe.
pub struct ProbeSample<'a> {
    pub slot: u32,
    pub coefficients: &'a Probe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingProbe {
    pub required_slot: u32,
    pub rig: bool,
}

/// Mirror of source tag/merged-slot selection; this does not classify rooms or allocate slots.
pub fn required_probe_slot(
    material: &ModelUniforms,
    instance_tag: u32,
    merged_slot: Option<u32>,
) -> Option<u32> {
    let is_wmo = material.model_flags[0] > 0.5;
    let interior = material.model_flags[2] > 0.5;
    let rig = material.sun_scale[0] >= 1.5;
    (rig || (interior && !is_wmo))
        .then(|| merged_slot.unwrap_or(((instance_tag & 0x3fff_ffff) >> 6) & 0x1fff))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightingTerms {
    pub diffuse: Vec3,
    pub sidn: Vec3,
    pub highlight: Vec3,
}

/// Model shader lighting selector. `normal` is the submitted authored world normal, before
/// any backend double-sided normal flip. Point lighting remains a separate per-vertex term.
pub fn lighting_terms(
    header: &ModelLightHeader,
    material: &ModelUniforms,
    instance_tag: u32,
    normal: Vec3,
    vertex_alpha: Option<f32>,
    merged_slot: Option<u32>,
    probe: Option<ProbeSample<'_>>,
) -> Result<LightingTerms, MissingProbe> {
    let n = wow_normalize(normal);
    let l = -Vec4::from_array(header.rows[2]).truncate().normalize();
    let ndotl = n.dot(l).max(0.0);
    let ambient = header.ambient();
    let direct = header.diffuse();
    let lit_nl = (ambient + direct * ndotl).clamp(Vec3::ZERO, Vec3::ONE);
    let is_wmo = material.model_flags[0] > 0.5;
    let interior = material.model_flags[2] > 0.5;
    let clutter = material.clutter_fade[3] > 0.5;
    let shade = material.sun_scale[0];
    let rig = shade >= 1.5;
    let mut lit = lit_nl;
    if header.rows[2][3] > 0.5 && !clutter && !is_wmo {
        let inst_shade = if interior {
            0.0
        } else {
            ((instance_tag >> 6) & 0xff) as f32 / 255.0
        };
        let mat_shade: f32 = if shade < 0.5 { 1.0 } else { 0.0 };
        let shade_t = mat_shade.max(inst_shade);
        let intensity = if (0.5..0.85).contains(&shade) {
            1.0
        } else {
            2.5 * (1.0 - shade_t) + 0.5 * shade_t
        }
        .min(1.0);
        let quad = Vec4::new(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
        let x2y2 = n.x * n.x - n.y * n.y;
        lit = Vec3::from_array(std::array::from_fn(|ch| {
            let c10 = Vec4::from_array(header.rows[6 + ch]);
            let c13 = Vec4::from_array(header.rows[9 + ch]);
            c10.w
                + header.rows[17][1 + ch] * intensity
                + intensity * (c10.truncate().dot(n) + c13.dot(quad) + header.rows[12][ch] * x2y2)
        }))
        .clamp(Vec3::ZERO, Vec3::ONE);
    }
    let trans_alpha = vertex_alpha.unwrap_or(1.0);
    let class = material.tint[3];
    if interior && is_wmo {
        let mid = 0.5 * (ambient + direct);
        let window = (mid + Vec3::splat(16.0 / 255.0) + mid * ndotl).clamp(Vec3::ZERO, Vec3::ONE);
        let base = if material.sidn[3] > 0.5 {
            window
        } else {
            lit_nl
        };
        lit = if class > 1.5 {
            Vec3::ONE * (1.0 - trans_alpha) + base * trans_alpha
        } else if class < 0.5 {
            base
        } else {
            Vec3::ONE
        };
    }
    if let Some(slot) = required_probe_slot(material, instance_tag, merged_slot) {
        let Some(probe) = probe.filter(|p| p.slot == slot && slot < MAX_PROP_PROBES as u32) else {
            return Err(MissingProbe {
                required_slot: slot,
                rig,
            });
        };
        lit = evaluate_probe_normalized(probe.coefficients, n);
    }
    let sidn_weight = if interior && is_wmo {
        if class > 1.5 {
            trans_alpha
        } else if class > 0.5 {
            0.0
        } else {
            1.0
        }
    } else {
        1.0
    };
    Ok(LightingTerms {
        diffuse: lit,
        sidn: Vec4::from_array(material.sidn).truncate() * (header.rows[17][0] * sidn_weight),
        highlight: if instance_tag & (1 << 31) != 0 {
            ambient
        } else {
            Vec3::ZERO
        },
    })
}

/// Lit stage-0 colour before stage 1 and fog. `base` is texture times vertex colour (the
/// source Bevy fold), `anim_tint` is material tint plus its actual M2Color animation delta.
/// WMO INT uses its explicit final framebuffer clamp and ignores the ordinary light sum.
pub fn lit_stage0_rgb(
    material: &ModelUniforms,
    base: Vec3,
    vertex_color: Option<Vec4>,
    anim_tint: Vec3,
    body_tint: Vec3,
    point_diffuse: Vec3,
    terms: LightingTerms,
) -> Vec3 {
    if material.model_flags[0] > 0.5 {
        if let Some(vertex) = vertex_color {
            let vc = vertex.truncate();
            let tex = base / vc.max(Vec3::splat(1.0 / 255.0));
            let tint = Vec4::from_array(material.tint).truncate();
            if material.model_flags[2] > 0.5 && material.tint[3] > 0.5 && material.tint[3] < 1.5 {
                return (tex * tint * vc * (1.0 + 4.0 * vertex.w)).clamp(Vec3::ZERO, Vec3::ONE);
            }
            let primary = (vc * (terms.diffuse + point_diffuse) + terms.sidn + terms.highlight)
                .clamp(Vec3::ZERO, Vec3::ONE);
            return tex * tint * primary;
        }
    }
    let primary = (body_tint * (terms.diffuse + point_diffuse) + terms.sidn + terms.highlight)
        .clamp(Vec3::ZERO, Vec3::ONE);
    base * anim_tint * primary
}

/// Authored light after global transform propagation; room admission is a host PVS result.
#[derive(Clone, Copy, Debug)]
pub struct WorldPointLight {
    pub position: Vec3,
    pub color: [f32; 3],
    /// Source component convention: 4*pi times authored intensity. Packer undoes it once.
    pub intensity: f32,
    pub range: f32,
    pub room_admitted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackedPointLight {
    pub rows: [[f32; 4]; 2],
}

/// Caller uploads these rows after the header, retaining the source's fixed 256-light region
/// before any probe region. The vector contains only live entries; count guards the old tail.
pub fn pack_point_lights(
    header: &mut ModelLightHeader,
    camera: Vec3,
    lights: &[WorldPointLight],
) -> Vec<PackedPointLight> {
    let mut pts: Vec<_> = lights
        .iter()
        .filter(|p| p.room_admitted)
        .filter_map(|p| {
            let d2 = p.position.distance_squared(camera);
            (d2 < POINT_PACK_RADIUS * POINT_PACK_RADIUS).then(|| {
                let s = p.intensity / (4.0 * std::f32::consts::PI);
                let rgb = p.color.map(|c| (c * s).max(0.0));
                (
                    d2,
                    PackedPointLight {
                        rows: [
                            p.position.extend(p.range).to_array(),
                            [rgb[0], rgb[1], rgb[2], 0.0],
                        ],
                    },
                )
            })
        })
        .collect();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    pts.truncate(MAX_POINT_LIGHTS);
    header.rows[20] = [pts.len() as f32, 0.0, 0.0, 0.0];
    pts.into_iter().map(|(_, p)| p).collect()
}

/// Source point_light_sum, evaluated at vertices before raster interpolation. Selection is
/// by instance anchor (clutter: MCNK-cell anchor), not distance to this vertex. WMO and
/// interior M2 materials must skip this term; their room lights live in the interior probes.
/// The source's coincident-light singularity is deliberately not silently regularized.
pub fn point_light_sum(
    points: &[PackedPointLight],
    position: Vec3,
    normal: Vec3,
    anchor: Vec3,
) -> Vec3 {
    let mut sel = [0usize; 3];
    let mut sd = [1e30; 3];
    for (i, p) in points.iter().take(MAX_POINT_LIGHTS).enumerate() {
        let pr = Vec4::from_array(p.rows[0]);
        let d2 = pr.truncate().distance_squared(anchor);
        if d2 > pr.w * pr.w {
            continue;
        }
        if d2 < sd[0] {
            sd[2] = sd[1];
            sel[2] = sel[1];
            sd[1] = sd[0];
            sel[1] = sel[0];
            sd[0] = d2;
            sel[0] = i;
        } else if d2 < sd[1] {
            sd[2] = sd[1];
            sel[2] = sel[1];
            sd[1] = d2;
            sel[1] = i;
        } else if d2 < sd[2] {
            sd[2] = d2;
            sel[2] = i;
        }
    }
    let mut sum = Vec3::ZERO;
    for s in 0..3 {
        if sd[s] > 9.9e29 {
            break;
        }
        let p = points[sel[s]];
        let to_light = Vec4::from_array(p.rows[0]).truncate() - position;
        let d = to_light.length();
        let atten = 1.0 / (0.7 * d + 0.03 * d * d);
        let nl = normal.dot(to_light / d.max(1e-4)).max(0.0);
        sum += Vec4::from_array(p.rows[1]).truncate() * (atten * nl);
    }
    sum
}

/// Source vertex selector around point_light_sum. The submitted vertex normal reaches this
/// lane as-is; do not substitute the fragment's normalized or face-flipped normal.
pub fn vertex_point_lighting(
    material: &ModelUniforms,
    points: &[PackedPointLight],
    position: Vec3,
    normal: Vec3,
    instance_origin: Vec3,
) -> Vec3 {
    if material.model_flags[0] > 0.5 || material.model_flags[2] > 0.5 {
        return Vec3::ZERO;
    }
    let anchor = if material.clutter_fade[3] > 0.5 {
        mcnk_cell_anchor(position)
    } else {
        instance_origin
    };
    point_light_sum(points, position, normal, anchor)
}

pub fn mcnk_cell_anchor(position: Vec3) -> Vec3 {
    let cell = 533.333_3 / 16.0;
    let half = 32.0 * 533.333_3;
    let ix = ((half + position.x) / cell).floor();
    let iz = ((half + position.z) / cell).floor();
    Vec3::new(
        (ix + 0.5) * cell - half,
        position.y,
        (iz + 0.5) * cell - half,
    )
}

fn wow_normalize(v: Vec3) -> Vec3 {
    let l2 = v.length_squared();
    if l2 > 1e-12 {
        v / l2.sqrt()
    } else {
        Vec3::ZERO
    }
}

/// Unmodified pinned day/night tables, shared by material, cloud and celestial consumers.
pub mod daynight;
pub use daynight::{celestial_sun_direction, sidn_night_fraction, sky_warp, sun_direction};
