//! World-owned preparation of authored static lights. No renderer allocation.
//! Owns recipes for this package only; the parent supplies its single same-frame
//! camera verdict. Render residency and GPU publication remain separate steps.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use benilla_formats::environment::{PlacementId, RegionEnvironment, SourceTransform};
use menilla_assets::{
    model_lighting::{Probe, WorldPointLight},
    source_wmo_portal::CameraVerdict,
    source_world_lights::{
        placed_m2_lights, region_wmo_lights, PlacedPointLight, PreparedWmoLighting,
        StaticM2LightInput, WorldLightFrame,
    },
    DecodedModel,
};
use serde_json::{json, Value};

/// A prepared SH value has no slot until its actual render owner allocates it.
pub struct PreparedPropProbe {
    /// A particular MODS occurrence, not merely a MODD table index. A default
    /// set and the selected set may both include the same original definition.
    pub source_placement_key: String,
    pub placement: PlacementId,
    pub doodad_index: usize,
    pub asset_key: Option<String>,
    pub probe: Probe,
}

/// Borrowed CPU inputs. `incomplete_sources` must remain visible to the eventual
/// publisher: the known fixtures do not establish that omitted fixtures are dark.
pub struct WorldLightSample<'a> {
    pub point_lights: &'a [WorldPointLight],
    pub prop_probes: &'a [PreparedPropProbe],
    pub incomplete_sources: usize,
    /// Successful MODD classification includes exterior props with no probe.
    /// Absence from this set is missing input, not an exterior light law.
    pub successful_modd_keys: &'a BTreeSet<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{M2Light, Submersion};
    use menilla_assets::{source_liquid::EyeLiquid, source_wmo_portal::ExteriorWindows};
    use myth::prelude::Vec3;

    fn model() -> Arc<DecodedModel> {
        let light = M2Light {
            light_type: 1,
            bone: 4,
            position: [1., 2., 3.],
            ambient_color: [0.; 3],
            ambient_intensity: 0.,
            diffuse_color: [0.5; 3],
            diffuse_intensity: 2.,
            attenuation_start: 1.,
            attenuation_end: 9.,
            bone_z: [0., 0., 1.],
            visibility_off: false,
        };
        Arc::new(DecodedModel {
            source_rig: None,
            source_info: None,
            meshes: vec![],
            textures: Default::default(),
            bones: vec![],
            clips: vec![],
            metadata: json!({
                "source_model_lighting_version":1,"source_model_lighting_status":"ready",
                "source_model_lighting_space":"wow_model_local","source_model_bounds":null,
                "source_model_lights":[{"def":light,"bone_pivot":[999.,999.,999.]}]
            }),
        })
    }
    fn camera() -> CameraVerdict {
        CameraVerdict {
            claim: None,
            fog: None,
            liquid: EyeLiquid {
                submersion: Submersion::Dry,
                depth: 0.,
                eye_z: 0.,
                probe_z: 0.,
            },
            windows: ExteriorWindows::Unrestricted,
            placements: vec![],
            terrain_z: None,
        }
    }
    fn instance(x: f32) -> Value {
        json!({"asset_key":"lamp","position":[900.,900.,900.],"rotation":[0.,0.,0.,1.],
            "source_render_transform":{"translation":[x,20.,30.],"rotation":[0.,0.,0.,1.],"scale":[2.,2.,2.]}})
    }

    #[test]
    fn resident_inputs_preserve_each_absolute_placement_and_clear_off_world() {
        let models = BTreeMap::from([("lamp".into(), model())]);
        let region = json!({"instances":[instance(10.),instance(12.)],
            "effect_doodads":[{"effect_only":false,"asset_key":"lamp"}]});
        let mut input = WorldLights::prepare(Some(&RegionEnvironment::default()), &region, &models);
        assert!(input.errors.is_empty());
        assert_eq!(
            input.recipes.len(),
            2,
            "geometry FX record is not another light"
        );
        assert!(input.sample_inputs().is_none());
        input.sample(&camera());
        let frame = input.sample_inputs().unwrap();
        assert_eq!(frame.incomplete_sources, 0);
        assert!(frame.prop_probes.is_empty());
        assert_eq!(frame.point_lights[0].position, Vec3::new(6., 26., 28.));
        assert_eq!(frame.point_lights[1].position, Vec3::new(8., 26., 28.));
        assert!(frame.point_lights.iter().all(|l| l.room_admitted));
        assert_eq!(input.diagnostics()["used_by_renderer"], false);
        input.clear_frame();
        assert!(input.sample_inputs().is_none());
        assert!(input.frame.is_empty());
    }

    #[test]
    fn absent_source_srt_is_reported_not_invented_from_display_or_preview_pose() {
        let models = BTreeMap::from([("lamp".into(), model())]);
        let mut row = instance(10.);
        row.as_object_mut()
            .unwrap()
            .remove("source_render_transform");
        let region = json!({"instances":[row]});
        let mut input = WorldLights::prepare(Some(&RegionEnvironment::default()), &region, &models);
        assert_eq!(input.errors.len(), 1);
        assert!(input.recipes.is_empty());
        input.sample(&camera());
        assert_eq!(input.sample_inputs().unwrap().incomplete_sources, 1);
        assert_eq!(input.diagnostics()["status"], "partial");
    }

    #[test]
    fn missing_environment_and_effect_payload_do_not_claim_empty_complete_world() {
        let mut absent = WorldLights::prepare(None, &json!({}), &BTreeMap::new());
        absent.sample(&camera());
        assert!(absent.sample_inputs().is_none());
        assert_eq!(absent.diagnostics()["status"], "unavailable");
        let input = WorldLights::prepare(
            Some(&RegionEnvironment::default()),
            &json!({"effect_doodads":[{"effect_only":true,"source_placement_path":"missing.m2"}]}),
            &BTreeMap::new(),
        );
        assert_eq!(input.errors.len(), 1);
        assert_eq!(input.diagnostics()["status"], "partial");
    }

    #[test]
    fn outdoor_meshless_effect_uses_absolute_mddf_pose_without_a_wmo_owner() {
        let mut effect = model().metadata.clone();
        effect.as_object_mut().unwrap().extend(
            json!({"kind":"mddf", "effect_only":true,
                "source_placement_path":"outdoor-lamp.m2",
                "source_render_transform":{"translation":[10.,20.,30.],
                    "rotation":[0.,0.,0.,1.], "scale":[2.,2.,2.]}})
            .as_object()
            .unwrap()
            .clone(),
        );
        let mut state = WorldLights::prepare(
            Some(&RegionEnvironment::default()),
            &json!({"effect_doodads":[effect]}),
            &BTreeMap::new(),
        );
        assert!(state.errors.is_empty(), "{:?}", state.errors);
        state.sample(&camera());
        let frame = state.sample_inputs().unwrap();
        assert_eq!(frame.point_lights.len(), 1);
        assert_eq!(frame.point_lights[0].position, Vec3::new(6., 26., 28.));
        assert!(frame.point_lights[0].room_admitted);
        assert!(frame.prop_probes.is_empty());
        assert_eq!(state.effect_only_sources, 1);
    }
}

#[derive(Default)]
pub struct WorldLights {
    recipes: Vec<PlacedPointLight>,
    probes: Vec<PreparedPropProbe>,
    successful_modd_keys: BTreeSet<String>,
    frame: Vec<WorldPointLight>,
    errors: Vec<Value>,
    available: bool,
    frame_ready: bool,
    molt_count: usize,
    modd_sources: usize,
    mddf_sources: usize,
    effect_only_sources: usize,
    ready_empty_m2: usize,
    frames: u64,
}

impl WorldLights {
    pub fn prepare(
        environment: Option<&RegionEnvironment>,
        region: &Value,
        models: &BTreeMap<String, Arc<DecodedModel>>,
    ) -> Self {
        let mut state = Self::default();
        let Some(environment) = environment else {
            state.error("environment", "no resident raw source environment");
            return state;
        };
        match region_wmo_lights(environment) {
            Ok(recipes) => {
                state.molt_count = recipes.len();
                state.recipes = recipes;
                state.available = true;
            }
            Err(error) => {
                state.error("environment", &error.to_string());
                return state;
            }
        }
        // Once per source model, not once per light and not once per frame.
        let prepared: Vec<_> = environment
            .wmo_models
            .iter()
            .map(PreparedWmoLighting::new)
            .collect();
        for instance in region["instances"].as_array().into_iter().flatten() {
            let kind = instance["kind"].as_str();
            if matches!(kind, Some("wmo" | "global_wmo" | "liquid")) {
                continue;
            }
            let label = instance["asset_key"]
                .as_str()
                .unwrap_or("missing asset key");
            let result = (|| -> Result<()> {
                let key = instance["asset_key"]
                    .as_str()
                    .context("static source asset key missing")?;
                let model = models
                    .get(key)
                    .context("published static M2 payload missing")?;
                let input = StaticM2LightInput::from_metadata(&model.metadata)?;
                if kind == Some("wmo_doodad") {
                    state.modd_sources += 1;
                    state.prepare_modd(environment, &prepared, instance, Some(key), &input)?;
                } else {
                    state.mddf_sources += 1;
                    state.prepare_mddf(instance, &input)?;
                }
                if input.lights.is_empty() {
                    state.ready_empty_m2 += 1;
                }
                Ok(())
            })();
            if let Err(error) = result {
                state.error(label, &error.to_string());
            }
        }
        for effect in region["effect_doodads"].as_array().into_iter().flatten() {
            // A prop with geometry is already represented by instances above.
            // Its FX record carries the same lights but is not another emitter.
            if effect["effect_only"].as_bool() != Some(true) {
                continue;
            }
            let result = (|| -> Result<()> {
                let input = StaticM2LightInput::from_metadata(effect)?;
                state.effect_only_sources += 1;
                if effect["kind"].as_str() == Some("mddf") {
                    state.prepare_mddf(effect, &input)?;
                } else {
                    // Older interior packages predate the explicit kind field.
                    // Their required owner/index still identify a MODD; no
                    // owner is invented for an outdoor MDDF effect carrier.
                    state.prepare_modd(environment, &prepared, effect, None, &input)?;
                }
                if input.lights.is_empty() {
                    state.ready_empty_m2 += 1;
                }
                Ok(())
            })();
            if let Err(error) = result {
                state.error(
                    effect["source_placement_path"]
                        .as_str()
                        .unwrap_or("effect-only M2"),
                    &error.to_string(),
                );
            }
        }
        state
    }

    fn prepare_modd(
        &mut self,
        environment: &RegionEnvironment,
        prepared: &[Result<PreparedWmoLighting<'_>>],
        instance: &Value,
        key: Option<&str>,
        input: &StaticM2LightInput,
    ) -> Result<()> {
        let owner = PlacementId(
            instance["wmo_placement_id"]
                .as_u64()
                .context("MODD owner missing")?,
        );
        let index = instance["wmo_doodad_index"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .context("published MODD index missing")?;
        let placement = environment
            .wmo_placements
            .iter()
            .find(|p| p.id == owner)
            .context("MODD source placement missing")?;
        let source = prepared
            .get(placement.model as usize)
            .context("MODD source model missing")?
            .as_ref()
            .map_err(|error| anyhow::anyhow!("MODD source model: {error}"))?;
        let prop = source
            .doodad(placement, index)
            .context("published MODD source entry missing")?;
        let source_placement_key = instance["source_placement_key"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("modd:{}:0:{index}", owner.0));
        self.successful_modd_keys
            .insert(source_placement_key.clone());
        self.recipes.extend(prop.point_lights(input));
        // No slot is allocated here. An effect-only prop may need the same
        // folded value for particles, but has no fabricated render mesh owner.
        if let Some(probe) = prop.probe(input) {
            self.probes.push(PreparedPropProbe {
                source_placement_key,
                placement: owner,
                doodad_index: index,
                asset_key: key.map(str::to_owned),
                probe,
            });
        }
        Ok(())
    }

    fn prepare_mddf(&mut self, instance: &Value, input: &StaticM2LightInput) -> Result<()> {
        // Even a ready empty table is a positive decoded source result. There
        // is no reason to manufacture a placement for an empty light list.
        if !input.lights.iter().any(|l| l.def.casts()) {
            return Ok(());
        }
        let transform: SourceTransform = serde_json::from_value(
            instance
                .get("source_render_transform")
                .context(
                    "absolute source MDDF SRT missing; relative/preview pose is not a replacement",
                )?
                .clone(),
        )
        .context("invalid absolute source MDDF SRT")?;
        ensure!(
            transform
                .translation
                .iter()
                .chain(transform.rotation.iter())
                .chain(transform.scale.iter())
                .all(|v| v.is_finite()),
            "nonfinite source MDDF SRT"
        );
        self.recipes
            .extend(placed_m2_lights(&input.lights, &transform, None));
        Ok(())
    }

    fn error(&mut self, source: &str, reason: &str) {
        self.errors.push(json!({"source":source,"reason":reason}));
    }

    pub fn sample(&mut self, camera: &CameraVerdict) {
        self.clear_frame();
        if !self.available {
            return;
        }
        let frame = WorldLightFrame::new(camera);
        self.frame
            .extend(self.recipes.iter().map(|light| frame.resolve(light)));
        self.frame_ready = true;
        self.frames += 1;
    }

    pub fn clear_frame(&mut self) {
        self.frame.clear();
        self.frame_ready = false;
    }

    pub fn sample_inputs(&self) -> Option<WorldLightSample<'_>> {
        self.frame_ready.then_some(WorldLightSample {
            point_lights: &self.frame,
            prop_probes: &self.probes,
            incomplete_sources: self.errors.len(),
            successful_modd_keys: &self.successful_modd_keys,
        })
    }

    pub fn diagnostics(&self) -> Value {
        json!({
            "status":if !self.available {"unavailable"} else if self.errors.is_empty() {"prepared"} else {"partial"},
            "scope":"resident_source_cpu_recipes_and_same_frame_room_admission",
            "used_by_renderer":false,"gpu_slots_allocated":false,
            "render_residency_qualification":"prepared decoded package inputs; actual node lifetime publication remains pending",
            "recipes":self.recipes.len(),"molt_fixtures":self.molt_count,
            "modd_sources":self.modd_sources,"mddf_sources":self.mddf_sources,
            "effect_only_sources":self.effect_only_sources,"ready_empty_m2":self.ready_empty_m2,
            "prepared_prop_probes":self.probes.len(),"frames":self.frames,
            "same_frame_camera_available":self.frame_ready,
            "room_admitted":self.frame.iter().filter(|l| l.room_admitted).count(),
            "room_rejected":self.frame.iter().filter(|l| !l.room_admitted).count(),
            "finite_inputs":self.frame.iter().all(|l| l.position.is_finite() && l.color.iter().all(|v| v.is_finite()) && l.intensity.is_finite() && l.range.is_finite()),
            "sample_lights":self.frame.iter().take(8).map(|l| json!({"position":l.position.to_array(),"color":l.color,"intensity":l.intensity,"range":l.range,"room_admitted":l.room_admitted})).collect::<Vec<_>>(),
            "finite_prop_probes":self.probes.iter().all(|p| p.probe.iter().all(|row| row.is_finite())),
            "missing_sources":self.errors,
            "remaining":"render owner replacement/despawn, probe slots, shared GPU publication and carried actor/equipment lights"
        })
    }
}
