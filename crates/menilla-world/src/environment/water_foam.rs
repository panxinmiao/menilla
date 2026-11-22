//! Native post-water pass for the source CWater0Ripple pool.
use crate::{
    WorldView,
    runtime::{
        source_environment_config::SourceWorldOptions,
        source_surface_feedback::{
            RING_TEXTURE, SurfaceTextures, SurfaceUnit, WAKE_TEXTURE, water::WaterFoam,
        },
    },
};
use anyhow::{Context, Result};
use benilla_formats::Chain;
use menilla_assets::{
    effects::{FxTexture, WowEffectPass},
    source_wmo_portal::{FoamSurfaceId, PreparedEnvironment},
};
use myth::prelude::*;
use std::{cell::OnceCell, collections::BTreeMap};

pub(crate) const FOAM_RUNG: i32 = -10_000;

pub(crate) struct WaterFoamDraw {
    feedback: WaterFoam,
    pass: OnceCell<Option<WowEffectPass>>,
    generation: Option<u32>,
    keys: Vec<Option<FoamSurfaceId>>,
    vertices: usize,
}

impl Default for WaterFoamDraw {
    fn default() -> Self {
        Self {
            feedback: WaterFoam::new(&[]),
            pass: OnceCell::new(),
            generation: None,
            keys: Vec::new(),
            vertices: 0,
        }
    }
}

impl WaterFoamDraw {
    pub(crate) fn hide(&mut self) {
        self.vertices = 0;
    }

    pub(crate) fn pass_mut(&mut self) -> Option<&mut WowEffectPass> {
        (self.vertices != 0).then_some(())?;
        self.pass.get_mut()?.as_mut()
    }

    pub(crate) fn diagnostics(&self) -> serde_json::Value {
        let mut info = self.feedback.diagnostics();
        info["vertices"] = self.vertices.into();
        info
    }

    fn rebind(&mut self, generation: u32, environment: &PreparedEnvironment) {
        if self.generation == Some(generation) {
            return;
        }
        let keys = environment.foam_keys();
        let lookup: BTreeMap<_, _> = keys
            .iter()
            .enumerate()
            .filter_map(|(index, &key)| Some((key?, index)))
            .collect();
        let next: Vec<_> = self
            .keys
            .iter()
            .map(|old| lookup.get(old.as_ref()?).copied())
            .collect();
        self.feedback.rebind(environment.liquid_surfaces(), &next);
        self.keys.clear();
        self.keys.extend_from_slice(keys);
        self.generation = Some(generation);
    }

    fn sync(
        &mut self,
        chain: &Chain,
        environment: &PreparedEnvironment,
        units: impl IntoIterator<Item = SurfaceUnit>,
        scene: FoamFrame,
    ) {
        self.rebind(scene.generation, environment);
        self.feedback.sync(
            environment.liquid_surfaces(),
            units,
            scene.now,
            scene.dt,
            scene.ripples,
        );

        let texture_ids = SurfaceTextures {
            ring: 0,
            wake: 1,
            ..Default::default()
        };
        let frame = self.feedback.frame(
            &texture_ids,
            scene.origin,
            scene.eye,
            scene.forward,
            scene.now,
        );
        self.vertices = frame.batches.iter().map(|batch| batch.vertices.len()).sum();
        if self.vertices == 0 {
            return;
        }
        self.pass.get_or_init(|| match textures(chain) {
            Ok(textures) => Some(WowEffectPass::new(textures)),
            Err(error) => {
                log::warn!("source water foam textures: {error:#}");
                None
            }
        });
        if let Some(pass) = self.pass_mut() {
            pass.set_frame(frame, scene.view_projection.to_cols_array_2d());
        }
    }
}

struct FoamFrame {
    generation: u32,
    origin: Vec3,
    eye: Vec3,
    forward: Vec3,
    view_projection: Mat4,
    now: f32,
    dt: f32,
    ripples: i32,
}

fn textures(chain: &Chain) -> Result<Vec<FxTexture>> {
    [RING_TEXTURE, WAKE_TEXTURE]
        .into_iter()
        .map(|path| {
            let decoded = benilla_blp::decode(&chain.read(path)?)?;
            let base = decoded
                .mips
                .into_iter()
                .next()
                .context("empty water foam stencil")?;
            Ok(FxTexture {
                width: base.width,
                height: base.height,
                rgba: base.rgba,
                mipmaps: Vec::new(),
            })
        })
        .collect()
}

impl WorldView {
    pub fn has_client_liquid_receivers(&self) -> bool {
        self.rooms
            .prepared()
            .is_some_and(|rooms| !rooms.liquid_surfaces().is_empty())
    }

    pub fn present_client_water_feedback(
        &mut self,
        engine: &Engine,
        units: impl IntoIterator<Item = SurfaceUnit>,
        now: f32,
        dt: f32,
        options: SourceWorldOptions,
    ) {
        if self.source_config.particulates != options.particulates
            || self.source_config.water_ripples != options.water_ripples
        {
            let mut config = self.source_config;
            config.particulates = options.particulates;
            config.water_ripples = options.water_ripples;
            self.set_source_environment_config(config);
        }

        let projection = self.client_camera_projection(engine, engine.size());
        let (eye, facing) = self.camera_pose();
        let Some(atmosphere) = self.atmosphere.as_mut() else {
            return;
        };
        let (Some(environment), Some(projection)) = (self.rooms.prepared(), projection) else {
            atmosphere.water_foam.hide();
            return;
        };
        atmosphere.water_foam.sync(
            &self.chain,
            environment,
            units,
            FoamFrame {
                generation: self.rooms.preparation_generation(),
                origin: self.origin,
                eye,
                forward: facing * Vec3::NEG_Z,
                view_projection: projection.view_projection,
                now,
                dt,
                ripples: options.water_ripples,
            },
        );
    }
}
