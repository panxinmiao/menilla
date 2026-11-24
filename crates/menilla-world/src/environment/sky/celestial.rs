//! Source sun/setup.rs and follow.rs, using the same resolved sky and coverage.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    celestial_math::*,
    clouds::{occ1_moon, occ1_sun, CloudCoverage},
    resources::{node, wow, SkyResources},
};
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxLighting, FxTexture, FxVertex, WowEffectPass},
    environment::sky_assets::*,
    environment::DecodedTexture,
    model_lighting::{daynight, ResolvedModelLighting},
};
use myth::assets::AssetServer;
use myth::prelude::*;
use myth::resources::{material::MaterialSettings, myth_material, uniforms::Mat3Uniform};

const SHADER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../menilla-assets/src/environment/shaders/source_celestial_backend.wgsl"
));
#[myth_material(shader="wow/source_celestial",shader_template_src=SHADER,depth_shader_template_src=SHADER,extracted_rendering,crate_path="myth::resources")]
pub struct SourceCelestialMaterial {
    /// Linear source StandardMaterial tint; sRGB textures decode before multiply.
    #[uniform(default = "Vec4::ONE")]
    pub tint: Vec4,
    #[uniform]
    pub fade: Vec4,
    #[uniform]
    pub span: Vec4,
    /// Source star.wgsl uses alpha only, regardless of blue/white texture RGB.
    #[uniform]
    pub star: u32,
    #[texture]
    pub map: TextureSlot,
}
impl SourceCelestialMaterial {
    pub fn source(texture: Option<TextureHandle>, glare: bool, star: bool, bias: f32) -> Self {
        let m = Self::default();
        m.set_map(texture);
        m.set_star(u32::from(star));
        *m.settings_mut() = MaterialSettings {
            alpha_mode: AlphaMode::Blend,
            blend_state: Some(if glare {
                wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }
            } else {
                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
            }),
            alpha_to_coverage: false,
            depth_write: false,
            depth_test: true,
            side: Side::Double,
        };
        m.pipeline_overrides_mut().depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
        m.pipeline_overrides_mut().transparent_sort_bias = Some(bias);
        m
    }
}
#[derive(Clone, Copy)]
enum Body {
    Sun,
    SunGlare,
    Moon,
    MoonGlare,
    Moon02,
    Stars(f32),
}
struct Part {
    node: NodeHandle,
    material: MaterialHandle,
    body: Body,
    last: Option<[Vec4; 3]>,
    glare_texture: Option<usize>,
}
pub struct SourceCelestial {
    resources: SkyResources,
    parts: Vec<Part>,
    sun_gate: FlareGate,
    moon_gate: FlareGate,
    pub glare_enabled: bool,
    pub fallback_assets: Vec<String>,
    /// Draw after precipitation and before FFX, preserving the source glare rung.
    pub glare_pass: WowEffectPass,
}
/// Inputs are explicit so no second clock, camera room election or cloud field
/// can accidentally become authoritative. day_continuous is source world day.
pub struct CelestialFrame<'a> {
    pub eye: Vec3,
    pub forward: Vec3,
    pub projection_far: f32,
    pub minute_f: f32,
    pub day_continuous: f64,
    pub delta_seconds: f32,
    pub light: &'a ResolvedModelLighting,
    pub cloud: &'a CloudCoverage,
    pub sky_suppressed: bool,
    pub disabled: bool,
    pub camera_interior: bool,
    pub submerged_depth: f32,
    pub view_projection: [[f32; 4]; 4],
}
impl SourceCelestial {
    #[cfg(test)]
    pub(crate) fn source_nodes(&self) -> Vec<(String, NodeHandle)> {
        self.parts
            .iter()
            .enumerate()
            .map(|(index, part)| {
                let role = match part.body {
                    Body::Sun => "sun",
                    Body::SunGlare => "sun_glare",
                    Body::Moon => "moon",
                    Body::MoonGlare => "moon_glare",
                    Body::Moon02 => "moon02",
                    Body::Stars(_) => "stars",
                };
                (format!("celestial/{role}/{index}"), part.node)
            })
            .collect()
    }
    /// Read the published scene and material values without resampling a curve.
    pub fn diagnostics(&self, scene: &Scene) -> serde_json::Value {
        let parts: Vec<_> = self.parts.iter().filter_map(|part| {
            let node = scene.node(part.node)?;
            let body = match part.body {
                Body::Sun => "sun",
                Body::SunGlare => "sun_glare",
                Body::Moon => "moon",
                Body::MoonGlare => "moon_glare",
                Body::Moon02 => "moon02",
                Body::Stars(_) => "stars",
            };
            let material = self.resources.assets.materials.get(part.material)
                .and_then(|asset| asset.as_custom::<SourceCelestialMaterial>().map(|m| {
                    serde_json::json!({"tint":m.tint().to_array(),"fade":m.fade().to_array(),"span":m.span().to_array()})
                }));
            Some(serde_json::json!({"body":body,"position":node.transform.position.to_array(),
                "rotation":node.transform.rotation.to_array(),"scale":node.transform.scale.to_array(),
                "visible":node.visible,"material":material}))
        }).collect();
        serde_json::json!(parts)
    }

    pub fn despawn(self, scene: &mut Scene) {
        for part in &self.parts {
            scene.remove_node(part.node);
        }
    }

    pub fn spawn(assets: &AssetServer, scene: &mut Scene, data: &SkyAssets) -> Self {
        let mut r = SkyResources::new(assets);
        let mut parts = vec![];
        let mut fallback_assets = vec![];
        let mut glare_textures = vec![];
        let positions = [
            [-0.5, -0.5, 0.],
            [0.5, -0.5, 0.],
            [0.5, 0.5, 0.],
            [-0.5, 0.5, 0.],
        ];
        let uv = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
        let quad = r.geometry(&positions, &[], &uv, &[], &[0, 1, 2, 0, 2, 3]);
        for (name, body, bias, glare, size, core, edge) in [
            (SUN_CENTER, Body::Sun, -8.2e5, false, 128, 0.55, 0.95),
            (SUN_GLARE, Body::SunGlare, 2.0e4, true, 128, 0., 1.),
            (MOON, Body::Moon, -8.1e5, false, 128, 0.7, 0.97),
            (MOON02, Body::Moon02, -8.0e5, false, 128, 0.7, 0.97),
            (MOON_GLARE, Body::MoonGlare, 2.0e4, true, 64, 0., 1.),
        ] {
            let fallback;
            let decoded = if let Some(t) = data.textures.get(name) {
                t
            } else {
                fallback_assets.push(name.into());
                fallback = radial_sprite(size, core, edge);
                &fallback
            };
            let texture = r.texture(name, Some(decoded), [false, false], true);
            let glare_texture = glare.then(|| {
                let index = glare_textures.len();
                glare_textures.push(FxTexture {
                    width: decoded.width,
                    height: decoded.height,
                    rgba: decoded.mips[0].clone(),
                    mipmaps: decoded.mips.iter().skip(1).cloned().collect(),
                });
                index
            });
            let material = r.material(Material::new_custom(SourceCelestialMaterial::source(
                texture, glare, false, bias,
            )));
            parts.push(Part {
                node: node(scene, quad, material),
                material,
                body,
                last: None,
                glare_texture,
            });
        }
        if let Some(stars) = &data.stars {
            let radius = stars
                .batches
                .iter()
                .flat_map(|s| s.positions.iter())
                .map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt())
                .fold(0.0_f32, f32::max)
                .max(1e-3);
            for sub in &stars.batches {
                let p = sub
                    .positions
                    .iter()
                    .map(|p| (wow(*p) / radius).to_array())
                    .collect::<Vec<_>>();
                let geometry = r.geometry(&p, &[], &sub.uvs, &[], &sub.indices);
                let name = if sub
                    .texture
                    .as_deref()
                    .is_some_and(|t| t.to_lowercase().contains("stars2"))
                {
                    STAR_BLUE
                } else {
                    STAR_WHITE
                };
                let texture = r.texture(name, data.textures.get(name), [true, true], true);
                let weight = sub
                    .alpha_anim
                    .as_ref()
                    .and_then(|a| a.seq(None).weight.as_ref())
                    .map_or(1., |w| w.sample(0.));
                let material = r.material(Material::new_custom(SourceCelestialMaterial::source(
                    texture, false, true, -1.0e6,
                )));
                parts.push(Part {
                    node: node(scene, geometry, material),
                    material,
                    body: Body::Stars(weight),
                    last: None,
                    glare_texture: None,
                });
            }
        } else {
            fallback_assets.push(STARS.into());
            let (p, uv, idx) = star_field(350);
            let geometry = r.geometry(&p, &[], &uv, &[], &idx);
            let dot = radial_sprite(32, 0.2, 1.);
            let texture = r.texture(
                "source procedural star dot",
                Some(&dot),
                [false, false],
                true,
            );
            let material = r.material(Material::new_custom(SourceCelestialMaterial::source(
                texture, false, true, -1.0e6,
            )));
            parts.push(Part {
                node: node(scene, geometry, material),
                material,
                body: Body::Stars(1.),
                last: None,
                glare_texture: None,
            });
        }
        Self {
            resources: r,
            parts,
            sun_gate: FlareGate::default(),
            moon_gate: FlareGate::default(),
            glare_enabled: true,
            fallback_assets,
            glare_pass: WowEffectPass::new(glare_textures),
        }
    }
    /// `height_under` must consult real resident raw ADT then available WDL in
    /// these same scene axes. Source treats a missing column as non-occluding;
    /// hosts without WDL must expose that remaining coverage limitation.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        f: CelestialFrame<'_>,
        height_under: impl Fn(Vec3) -> Option<f32>,
    ) {
        let sun = f.light.sky.celestial_dir.normalize_or_zero();
        let moon = daynight::moon_direction(f.minute_f).normalize_or_zero();
        let (moon02, scale02) = daynight::moon02_state(f.day_continuous);
        let sun_scale = daynight::sun_disc_scale(f.minute_f);
        let moon_scale = daynight::moon_disc_scale(f.minute_f);
        let tint = f.light.spec.map(|x| (x * 255.).round() / 255.);
        let tint = Vec3::from_array(tint.map(srgb_to_linear));
        let seed = celestial_alpha_seed(f.light.clouds.storm_bcc);
        let env_sun = self.sun_gate.envelope(
            f.delta_seconds,
            f.eye,
            sun,
            daynight::sun_flare_dn(f.minute_f),
            occ1_sun(f.cloud.coverage(sun * GLARE_DIST)),
            (0.5 * SUN_SIZE * sun_scale).atan(),
            SUN_FLARE_RISE,
            f.submerged_depth,
            f.camera_interior,
            self.glare_enabled,
            &height_under,
        );
        let env_moon = self.moon_gate.envelope(
            f.delta_seconds,
            f.eye,
            moon,
            daynight::moon_flare_dn(f.minute_f),
            occ1_moon(f.cloud.coverage(moon * GLARE_DIST)),
            (0.5 * SUN_SIZE * 1.75 * moon_scale).atan(),
            MOON_FLARE_RISE,
            f.submerged_depth,
            f.camera_interior,
            self.glare_enabled,
            &height_under,
        );
        let mut glare_frame = FxFrame::default();
        for p in &mut self.parts {
            let glare = matches!(p.body, Body::SunGlare | Body::MoonGlare);
            if let Some(n) = scene.node_mut(p.node) {
                // Glare is drawn in the same authored source lane after weather.
                // Keeping the scene node hidden avoids the old early transparent draw.
                n.visible = !glare && !f.disabled && !f.sky_suppressed;
            }
            let (position, rotation, scale, color, fade, span) = match p.body {
                Body::Stars(weight) => {
                    let byte = (daynight::star_alpha(f.minute_f) * 254. + 1.).trunc();
                    let alpha = if f.disabled || byte < 2. {
                        0.
                    } else {
                        byte / 255.
                    };
                    (
                        f.eye,
                        Quat::IDENTITY,
                        f.projection_far * 0.88,
                        Vec4::new(1., 1., 1., quant(alpha * weight, 255.)),
                        Vec4::ZERO,
                        Vec4::ZERO,
                    )
                }
                kind => {
                    let dir = match kind {
                        Body::Sun | Body::SunGlare => sun,
                        Body::Moon02 => moon02,
                        _ => moon,
                    };
                    let rotation = Quat::from_rotation_arc(Vec3::Z, -dir);
                    if glare {
                        let view = view_lerp(f.forward, dir);
                        let (size, alpha) = if matches!(kind, Body::SunGlare) {
                            (3. + 17. * view, (0.5 + 0.5 * view) * env_sun)
                        } else {
                            (2. * moon_scale, (0.1 + 0.9 * view) * env_moon)
                        };
                        let alpha = if self.glare_enabled {
                            quant(alpha * seed.unwrap_or(1.), 255.)
                        } else {
                            0.
                        };
                        (
                            f.eye + dir * GLARE_DIST,
                            rotation,
                            size,
                            tint.extend(alpha),
                            Vec4::new(0., 1., 1., 0.),
                            Vec4::ZERO,
                        )
                    } else {
                        let size = SUN_SIZE
                            * match kind {
                                Body::Sun => sun_scale,
                                Body::Moon => 1.75 * moon_scale,
                                _ => scale02,
                            };
                        let black = matches!(kind, Body::Moon02);
                        let tint = if black { Vec3::ZERO } else { tint };
                        (
                            f.eye + dir * f.projection_far * 0.85,
                            rotation,
                            size * f.projection_far * 0.85,
                            tint.extend(1.),
                            Vec4::new(
                                30.,
                                1.,
                                0.,
                                quant(seed.unwrap_or(if black { 0. } else { 1. }), 255.),
                            ),
                            quant_span(disc_span(dir.y, size)),
                        )
                    }
                }
            };
            if glare && !f.disabled {
                let mut lighting = FxLighting::unlit();
                lighting.rows[8][3] = 1.;
                lighting.rows[7] = color.to_array();
                let corners = [
                    (Vec3::new(-0.5, -0.5, 0.), [0., 1.]),
                    (Vec3::new(0.5, -0.5, 0.), [1., 1.]),
                    (Vec3::new(0.5, 0.5, 0.), [1., 0.]),
                    (Vec3::new(-0.5, 0.5, 0.), [0., 0.]),
                ];
                glare_frame.batches.push(FxBatch {
                    texture: p.glare_texture.expect("glare has source texture"),
                    blend: FxBlend::NoAlphaAdd,
                    vertices: corners
                        .into_iter()
                        .map(|(p, uv)| FxVertex {
                            position: (position + rotation * (p * scale)).to_array(),
                            uv,
                            color: [1.; 4],
                        })
                        .collect(),
                    indices: vec![0, 1, 2, 0, 2, 3],
                    lighting: Some(lighting),
                    ..Default::default()
                });
            }
            scene
                .edit_node(p.node)
                .set_position_vec(position)
                .set_rotation(rotation)
                .set_scale(scale);
            let uniforms = [color, fade, span];
            if p.last != Some(uniforms) {
                if let Some(material) = self.resources.assets.materials.get(p.material) {
                    if let Some(m) = material.as_custom::<SourceCelestialMaterial>() {
                        m.set_tint(color);
                        m.set_fade(fade);
                        m.set_span(span);
                        p.last = Some(uniforms);
                    }
                }
            }
        }
        self.glare_pass
            .set_source_light(None, f.eye, f.eye + f.forward);
        self.glare_pass.set_frame(glare_frame, f.view_projection);
    }
    pub fn set_visible(&mut self, scene: &mut Scene, visible: bool) {
        for p in &self.parts {
            if let Some(n) = scene.node_mut(p.node) {
                n.visible = visible && p.glare_texture.is_none();
            }
        }
        if !visible {
            self.glare_pass.set_frame(FxFrame::default(), [[0.; 4]; 4]);
        }
    }
}
fn quant(x: f32, n: f32) -> f32 {
    (x * n).round() / n
}
fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
/// Original source procedural fallback, explicitly reported by fallback_assets.
fn radial_sprite(size: u32, core: f32, edge: f32) -> DecodedTexture {
    let mut data = vec![0; size as usize * size as usize * 4];
    let c = (size as f32 - 1.) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - c) / c;
            let dy = (y as f32 - c) / c;
            let r = (dx * dx + dy * dy).sqrt();
            let t = ((r - core) / (edge - core)).clamp(0., 1.);
            let a = 1. - (t * t * (3. - 2. * t));
            let i = ((y * size + x) * 4) as usize;
            data[i..i + 3].fill(255);
            data[i + 3] = (a * 255.) as u8;
        }
    }
    DecodedTexture {
        width: size,
        height: size,
        mips: vec![data],
    }
}
fn hash01(n: u32) -> f32 {
    let mut x = n.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    x = (x ^ (x >> 16)).wrapping_mul(2_246_822_519);
    x ^= x >> 13;
    (x & 0x00ff_ffff) as f32 / 0x0100_0000 as f32
}
fn star_field(count: u32) -> (Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) {
    let (mut p, mut uv, mut ix) = (vec![], vec![], vec![]);
    for i in 0..count {
        let az = hash01(i * 3) * std::f32::consts::TAU;
        let y = 0.04 + 0.95 * hash01(i * 3 + 1);
        let s = 0.0022 * (0.6 + 0.9 * hash01(i * 3 + 2));
        let h = (1. - y * y).max(0.).sqrt();
        let dir = Vec3::new(h * az.cos(), y, h * az.sin());
        let mut right = dir.cross(Vec3::Y);
        if right.length_squared() < 1e-6 {
            right = dir.cross(Vec3::X);
        }
        let right = right.normalize();
        let upq = dir.cross(right).normalize();
        let base = p.len() as u32;
        for (dx, dy, t) in [
            (-1., -1., [0., 1.]),
            (1., -1., [1., 1.]),
            (1., 1., [1., 0.]),
            (-1., 1., [0., 0.]),
        ] {
            p.push((dir + (right * dx + upq * dy) * s).to_array());
            uv.push(t);
        }
        ix.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (p, uv, ix)
}
