//! Fixed benilla underwater particulate state and geometry on the shared Myth FX lane.
//! Source: benilla 03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3 liquid/drift.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use benilla_formats::{Chain, Submersion};
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxLighting, FxTexture, FxVertex, WowEffectPass},
    model_lighting::ModelLightHeader,
};
use myth::prelude::*;
#[derive(Clone, Copy)]
enum EffectFog {
    Off,
    Scene,
}
fn rand01(rng: &mut u32) -> f32 {
    let mut x = *rng;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *rng = x;
    (x >> 8) as f32 / (1u32 << 24) as f32
}
/// The population, `[0x81038c] = 4000.0f` through `0x68e650`'s one caller; nothing scales it.
const COUNT: usize = 4000;

/// The wrap box's edge (`+0xfa1c`, ctor `30.0f` via `0x68e680`): motes live in `[−15, +15)`.
const BOX_EDGE: f32 = 30.0;
const BOX_HALF: f32 = BOX_EDGE * 0.5;

/// A one-frame camera jump this long re-scatters the field (`0x68e99a` loads the edge, not half).
const TELEPORT: f32 = BOX_EDGE;

/// The mote edge base (`+0xfa18`, set by `0x68e670`): `1/36` for water and ocean (`0x680b1d`),
/// `1/9` for magma (`0x680b5c`). An edge is uniform in `[base·0.5, base·1.5)`.
const SCALE_WATER: f32 = 1.0 / 36.0;
const SCALE_MAGMA: f32 = 1.0 / 9.0;

/// Gust frequency (`[0x807a4c]`) and amplitude (`[0x807a3c]`) units: each roll is `m·unit`,
/// `m ∈ [1, 2)`.
const GUST_FREQ_UNIT: f32 = 0.0125;
const GUST_AMP_UNIT: f32 = 0.005;

/// The vertical squash on a rolled gust (`[0x8029b0]`), before normalising: a bias, not a bound
/// (`atan(0.25)` is the median elevation). The `fchs` at `0x68e27d` keeps `z ≥ 0`.
const GUST_RISE: f32 = 0.25;

/// Magma sinks at `0.02` yd/s (`[0x86a098]`), the one mode the reference scales by `dt`.
const MAGMA_SINK: f32 = -0.02;

/// Deviation: the water gust moves `speed·dt·60` a frame where the reference (`0x68e4f0`,
/// `mode <= 1`) moves `speed` with no `dt`, because the reference's drift doubles from 30 to
/// 60 fps; 60 Hz holds the top of the era's range at any frame rate.
const GUST_REF_HZ: f32 = 60.0;

/// The draw's cap: `0x68f2cd` stops the fill at `0xa68` = 2664 vertices, 666 quads, about the
/// share of the cube inside the 90° cone, so it rarely bites.
const SUBMIT_CAP: usize = 666;

/// The atlas cell pitch, `[0x810334] = 51/256`.
const CELL: f32 = 51.0 / 256.0;

/// The `Textures\WaterPoop02.blp` atlas as `(column, row)` cells, as the CRT initialiser
/// `[0x68ebf0, 0x68efae)` fills it: four columns per row, plus cell 8 alone at column 4 of row 0.
/// Deviation: cell 12 is completed, because the initialiser's last store (`0x68efa5`) leaves its
/// bottom-right corner at zero and one magma mote in four would smear across the atlas diagonal.
const ATLAS: [(f32, f32); 13] = [
    (0.0, 0.0),
    (1.0, 0.0),
    (2.0, 0.0),
    (3.0, 0.0),
    (0.0, 1.0),
    (1.0, 1.0),
    (2.0, 1.0),
    (3.0, 1.0),
    (4.0, 0.0),
    (0.0, 2.0),
    (1.0, 2.0),
    (2.0, 2.0),
    (3.0, 2.0),
];

/// The atlas cells a mode draws from (`[0x86a0a0]`): water and ocean cycle 0–7, magma 9–12.
const CELLS_WATER: [usize; 8] = [0, 1, 2, 3, 4, 5, 6, 7];
const CELLS_MAGMA: [usize; 8] = [9, 10, 11, 12, 9, 10, 11, 12];

/// The cull's per-axis tangent limits: the reference's fixed 90° cone about the view axis
/// (`0x68f1c9`: `vz > 0 && |vx| < vz && |vy| < vz`), which sizes [`SUBMIT_CAP`]. Deviation: floored
/// at the frustum, because the cone stops containing the view at about 21:9, and a wider window
/// would lose motes in bands down its sides.
fn cull_limits(fov_y: f32, aspect: f32) -> (f32, f32) {
    let ty = (fov_y * 0.5).tan();
    ((ty * aspect).max(1.0), ty.max(1.0))
}

/// One mote, the reference's 16-byte record: a camera-relative position and the billboard edge.
#[derive(Clone, Copy, Default)]
struct Mote {
    pos: Vec3,
    edge: f32,
}

/// The liquid class the field is configured for. Slime has no motes: its dispatch arm
/// (`0x680b6f`) clears the enable byte without a re-scatter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DriftMode {
    /// Liquid types 0 and 1, water and ocean.
    Water,
    /// Liquid type 2.
    Magma,
}

impl DriftMode {
    fn scale_base(self) -> f32 {
        match self {
            DriftMode::Water => SCALE_WATER,
            DriftMode::Magma => SCALE_MAGMA,
        }
    }

    fn cells(self) -> &'static [usize; 8] {
        match self {
            DriftMode::Water => &CELLS_WATER,
            DriftMode::Magma => &CELLS_MAGMA,
        }
    }

    /// Fog is on for magma alone (`0x68f36e` sets gx id `0x0f` to `mode == 2`).
    fn fog(self) -> EffectFog {
        match self {
            DriftMode::Water => EffectFog::Off,
            DriftMode::Magma => EffectFog::Scene,
        }
    }
}

/// The mote field, allocated once, as the reference's object lives from process init to exit.

struct DriftCloud {
    motes: Vec<Mote>,
    /// The camera position at the previous advect (`+0xfa04`).
    last_cam: Vec3,
    /// `None`: the enable byte is clear (never configured, or slime).
    mode: Option<DriftMode>,
    /// Last frame's [`Underwater`]; an unchanged liquid type skips reconfiguring (`[0xc7f288]`).
    was: Submersion,
    gust_dir: Vec3,
    gust_freq: f32,
    gust_phase: f32,
    gust_amp: f32,
    rng: u32,
    /// `WOW_NO_PARTICLES`, the particle family's kill switch, read once.
    off: bool,
    submitted: usize,
    wrapped: usize,
}

impl Default for DriftCloud {
    fn default() -> Self {
        Self {
            motes: vec![Mote::default(); COUNT],
            last_cam: Vec3::ZERO,
            mode: None,
            was: Submersion::Dry,
            gust_dir: Vec3::X,
            gust_freq: GUST_FREQ_UNIT,
            gust_phase: 0.0,
            gust_amp: GUST_AMP_UNIT,
            // Any odd seed: only uniformity matters, not the reference generator's exact stream.
            rng: 0x9e37_79b9,
            off: std::env::var_os("WOW_NO_PARTICLES").is_some(),
            submitted: 0,
            wrapped: 0,
        }
    }
}

impl DriftCloud {
    /// Scatter the field and redraw each edge (`0x68e720`): on a liquid-type change or a teleport.
    fn scatter(&mut self, mode: DriftMode) {
        let base = mode.scale_base();
        let lo = base * 0.5;
        let span = base * 1.5 - lo;
        let mut rng = self.rng;
        for m in &mut self.motes {
            // Uniform in `[−15, +15)` per axis: the reference's `(m − 1)·extent − half`.
            m.pos = Vec3::new(
                rand01(&mut rng) * BOX_EDGE - BOX_HALF,
                rand01(&mut rng) * BOX_EDGE - BOX_HALF,
                rand01(&mut rng) * BOX_EDGE - BOX_HALF,
            );
            m.edge = rand01(&mut rng) * span + lo;
        }
        self.rng = rng;
        self.mode = Some(mode);
    }

    /// Roll a fresh gust direction, period and amplitude (`0x68e1c0`).
    fn roll_gust(&mut self) {
        let mut rng = self.rng;
        let angle = |r: &mut u32| (rand01(r) * 2.0 - 1.0) * std::f32::consts::PI;
        let (sa, ca) = angle(&mut rng).sin_cos();
        let (se, ce) = angle(&mut rng).sin_cos();
        // WoW z is up, Bevy y is up: the reference's (x, y, z) is our (x, z, y).
        let dir = Vec3::new(ce * sa, (ca * GUST_RISE).abs(), se * sa);
        self.gust_dir = dir.normalize_or(Vec3::Y);
        self.gust_freq = (1.0 + rand01(&mut rng)) * GUST_FREQ_UNIT;
        self.gust_amp = (1.0 + rand01(&mut rng)) * GUST_AMP_UNIT;
        self.gust_phase = 0.0;
        self.rng = rng;
    }

    /// This frame's whole-field displacement (`0x68e4f0`).
    fn gust(&mut self, mode: DriftMode, dt: f32) -> Vec3 {
        match mode {
            DriftMode::Magma => Vec3::new(0.0, MAGMA_SINK * dt, 0.0),
            DriftMode::Water => {
                self.gust_phase += dt;
                let mut term = self.gust_phase * self.gust_freq;
                // Strictly greater (`0x68e542`): each gust is one non-negative half-sine over 20
                // to 40 s, then a new roll.
                if term > 0.5 {
                    self.roll_gust();
                    term = 0.0;
                }
                let speed = (term * std::f32::consts::TAU).sin() * self.gust_amp;
                // The `GUST_REF_HZ` deviation: the reference has no `dt` here.
                self.gust_dir * (speed * dt * GUST_REF_HZ)
            }
        }
    }

    /// Advance the field (`0x68e930`): `delta` is the camera's backward step, so the
    /// camera-relative cloud stands still in the world and only the gust moves it.
    fn advect(&mut self, mode: DriftMode, eye: Vec3, dt: f32) {
        let mut delta = self.last_cam - eye;
        self.last_cam = eye;
        if delta.length_squared() > TELEPORT * TELEPORT {
            self.scatter(mode);
            delta = Vec3::ZERO;
        }
        let add = delta + self.gust(mode, dt);
        let wrap = |v: f32| {
            if v > BOX_HALF {
                v - BOX_EDGE
            } else if v < -BOX_HALF {
                v + BOX_EDGE
            } else {
                v
            }
        };
        let mut wrapped = 0usize;
        for m in &mut self.motes {
            let moved = m.pos + add;
            m.pos = Vec3::new(wrap(moved.x), wrap(moved.y), wrap(moved.z));
            if m.pos != moved {
                wrapped += 1;
            }
        }
        self.wrapped = wrapped;
    }
}

pub struct DriftFrame<'a> {
    pub submersion: Submersion,
    pub particulates: bool,
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub fov_y: f32,
    pub aspect: f32,
    pub delta_seconds: f32,
    pub light: &'a ModelLightHeader,
    pub relative_view_projection: [[f32; 4]; 4],
}

/// One independent source underwater field. Draw after weather, before glare.
pub struct UnderwaterDrift {
    cloud: DriftCloud,
    pub pass: WowEffectPass,
    pub missing: Vec<String>,
    status: &'static str,
}

impl UnderwaterDrift {
    pub fn load(chain: &mut Chain) -> Result<Self> {
        let mut missing = vec![];
        let textures =
            match benilla_formats::read_texture_mip_chain(chain, r"Textures\WaterPoop02.blp") {
                Ok(t) => vec![FxTexture {
                    width: t.width,
                    height: t.height,
                    rgba: t.mips[0].clone(),
                    mipmaps: t.mips.into_iter().skip(1).collect(),
                }],
                Err(error) => {
                    missing.push(format!("Textures\\WaterPoop02.blp: {error:#}"));
                    // Unbound placeholder only: the missing diagnostic gate below
                    // withholds the draw, while GPU slot validation stays valid.
                    vec![FxTexture {
                        width: 1,
                        height: 1,
                        rgba: vec![0; 4],
                        mipmaps: vec![],
                    }]
                }
            };
        Ok(Self {
            cloud: DriftCloud::default(),
            pass: WowEffectPass::new(textures),
            missing,
            status: "dry",
        })
    }

    pub fn sync(&mut self, f: DriftFrame<'_>) {
        let cloud = &mut self.cloud;
        let now = f.submersion;
        if now != cloud.was {
            cloud.was = now;
            match now {
                Submersion::Dry => {}
                Submersion::Slime => cloud.mode = None,
                _ if !f.particulates => {}
                Submersion::Water | Submersion::Ocean => {
                    cloud.scatter(DriftMode::Water);
                    cloud.last_cam = f.eye;
                }
                Submersion::Magma => {
                    cloud.scatter(DriftMode::Magma);
                    cloud.last_cam = f.eye;
                }
            }
        }
        if f.particulates && now.any() && !cloud.off {
            if let Some(mode) = cloud.mode {
                cloud.advect(mode, f.eye, f.delta_seconds);
            }
        }
        let mut frame = FxFrame::default();
        cloud.submitted = 0;
        self.status = 'draw: {
            if !f.particulates {
                break 'draw "off (waterParticulates)";
            }
            if !now.any() {
                break 'draw "dry";
            }
            if cloud.off {
                break 'draw "off (WOW_NO_PARTICLES)";
            }
            let Some(mode) = cloud.mode else {
                break 'draw "disabled (slime, or never configured)";
            };
            if !self.missing.is_empty() {
                break 'draw "missing WaterPoop02 texture";
            }
            let (tan_x, tan_y) = cull_limits(f.fov_y, f.aspect);
            let cells = mode.cells();
            let mut vertices = vec![];
            let mut indices = vec![];
            for (i, m) in cloud.motes.iter().enumerate() {
                if cloud.submitted == SUBMIT_CAP {
                    break;
                }
                let rel = m.pos;
                let vz = rel.dot(f.forward);
                if vz <= 0.
                    || rel.dot(f.right).abs() >= vz * tan_x
                    || rel.dot(f.up).abs() >= vz * tan_y
                {
                    continue;
                }
                let (col, row) = ATLAS[cells[i & 7]];
                let (u0, v0) = (col * CELL, row * CELL);
                let half = m.edge * 0.5;
                let r = f.right * half;
                let u = f.up * half;
                let base = vertices.len() as u32;
                for (pos, uv) in [
                    (rel - r - u, [u0, v0 + CELL]),
                    (rel + r - u, [u0 + CELL, v0 + CELL]),
                    (rel + r + u, [u0 + CELL, v0]),
                    (rel - r + u, [u0, v0]),
                ] {
                    vertices.push(FxVertex {
                        position: pos.to_array(),
                        uv,
                        color: [1.; 4],
                    });
                }
                indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                cloud.submitted += 1;
            }
            let mut lighting = FxLighting::unlit();
            if matches!(mode.fog(), EffectFog::Scene) {
                lighting.rows[8][2] = 1.;
            }
            frame.batches.push(FxBatch {
                texture: 0,
                blend: FxBlend::Alpha,
                vertices,
                indices,
                lighting: Some(lighting),
                ..Default::default()
            });
            if cloud.submitted == 0 {
                "submerged, but every mote culled"
            } else {
                "drawing"
            }
        };
        self.pass
            .set_source_light(Some(f.light), Vec3::ZERO, f.forward);
        self.pass.set_frame(frame, f.relative_view_projection);
    }

    pub fn stats(&self) -> serde_json::Value {
        serde_json::json!({"status":self.status,"submitted":self.cloud.submitted,"population":COUNT,"cap":SUBMIT_CAP,"wrapped":self.cloud.wrapped,"missing":self.missing})
    }
}
