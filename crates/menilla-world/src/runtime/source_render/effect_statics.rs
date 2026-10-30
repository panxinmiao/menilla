//! Entity-less static M2 FX hosts have the same source material law as a prop
//! with mesh entities. Their probe carrier still owns a real table reference.
use super::*;
use crate::effects::SourceEffectMaterial;

#[derive(Default)]
pub struct EffectStatics {
    bindings: Vec<Binding>,
    pub errors: Vec<String>,
}
struct Binding {
    key: String,
    holder: String,
    modd: bool,
    origin: Vec3,
    fog: FogMembership,
    initialized: bool,
    interior_source: bool,
    slot: Option<u16>,
    probe: [[f32; 4]; 7],
}
impl EffectStatics {
    pub fn register(&mut self, publisher: &mut SourceLightPublisher, region: &Value) {
        for binding in self.bindings.drain(..) {
            publisher.remove_probe(&binding.holder);
        }
        self.errors.clear();
        for row in region["effect_doodads"].as_array().into_iter().flatten() {
            if row["effect_only"].as_bool() != Some(true) {
                continue;
            }
            let result = (|| -> anyhow::Result<Binding> {
                use anyhow::{ensure, Context};
                let key = row["source_placement_key"]
                    .as_str()
                    .context("missing source placement key")?
                    .to_owned();
                ensure!(
                    !self.bindings.iter().any(|b| b.key == key),
                    "duplicate effect placement key"
                );
                let modd = match row["kind"].as_str() {
                    Some("wmo_doodad") => true,
                    Some("mddf") => false,
                    _ => anyhow::bail!("unknown source placement kind"),
                };
                StaticM2LightInput::from_metadata(row)?;
                let transform: benilla_formats::environment::SourceTransform =
                    serde_json::from_value(row["source_render_transform"].clone())
                        .context("missing absolute source render transform")?;
                let origin = Vec3::from_array(transform.translation);
                ensure!(origin.is_finite(), "invalid effect source origin");
                Ok(Binding {
                    holder: format!("effect-static:{key}"),
                    key,
                    modd,
                    origin,
                    fog: FogMembership::read(row, &Value::Null, None),
                    initialized: false,
                    interior_source: false,
                    slot: None,
                    probe: [[0.; 4]; 7],
                })
            })();
            match result {
                Ok(binding) => self.bindings.push(binding),
                Err(error) => self
                    .errors
                    .push(format!("{}: {error:#}", row["source_placement_key"])),
            }
        }
    }
    pub fn sample(
        &mut self,
        publisher: &mut SourceLightPublisher,
        sample: &RenderSample<'_>,
        lights: &WorldLightSample<'_>,
    ) -> BTreeMap<String, SourceEffectMaterial> {
        let mut output = BTreeMap::new();
        for binding in &mut self.bindings {
            if binding.modd && !binding.initialized {
                if !lights.successful_modd_keys.contains(&binding.key) {
                    continue;
                }
                if let Some(source) = lights
                    .prop_probes
                    .iter()
                    .find(|p| p.source_placement_key == binding.key)
                {
                    binding.interior_source = true;
                    binding.slot = publisher.replace_static_probe(&binding.holder, source.probe);
                    if binding.slot.is_some() {
                        binding.probe = source.probe.map(|v| v.to_array());
                    }
                }
                binding.initialized = true;
            }
            let interior = binding.slot.is_some();
            let family = if binding.interior_source {
                0.6
            } else {
                match sample.environment.sample_ground_shadow(binding.origin) {
                    Ok(true) => 0.2,
                    Ok(false) => 0.6,
                    Err(_) => continue,
                }
            };
            output.insert(
                binding.key.clone(),
                SourceEffectMaterial {
                    family,
                    interior,
                    interior_fog: binding.fog.sample(sample.camera).unwrap_or(interior),
                    probe: binding.probe,
                },
            );
        }
        output
    }
}
