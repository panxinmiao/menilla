//! Cold blood rows resolved by the fixed creature_anim/blood.rs lookup.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use benilla_formats as bf;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BloodEffect {
    pub effect_id: u32,
    pub path: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct BloodCatalog {
    displays: BTreeMap<u32, u32>,
    effects: BTreeMap<u32, [[Option<BloodEffect>; 2]; 2]>,
}
impl BloodCatalog {
    pub fn load(chain: &mut bf::Chain) -> Result<Self> {
        let creatures = bf::load_creature_catalog(chain)?;
        Self::load_with_creatures(chain, &creatures)
    }
    pub fn load_with_creatures(
        chain: &mut bf::Chain,
        creatures: &bf::CreatureCatalog,
    ) -> Result<Self> {
        let blood = bf::load_blood_catalog(chain)?;
        let visuals = bf::load_spell_visual_catalog(chain)?;
        let mut out = Self::default();
        for (display, _) in creatures.display_models() {
            let Some(model) = creatures.model(display) else {
                continue;
            };
            let Some(key) = blood.level_key(model.blood_display, model.blood_model) else {
                continue;
            };
            out.displays.insert(display, key);
            out.effects.entry(key).or_insert_with(|| {
                std::array::from_fn(|side| {
                    std::array::from_fn(|large| {
                        let id = blood.effect_id(key as i32, 2, side == 0, large != 0)?;
                        Some(BloodEffect {
                            effect_id: id,
                            path: visuals.effect_path(id)?.to_owned(),
                        })
                    })
                })
            });
        }
        Ok(out)
    }
    pub fn effect(&self, display: u32, front: bool, crushing: bool) -> Option<&BloodEffect> {
        self.effects.get(self.displays.get(&display)?)?[usize::from(!front)][usize::from(crushing)]
            .as_ref()
    }
    pub fn models(&self) -> impl Iterator<Item = &BloodEffect> {
        self.effects
            .values()
            .flat_map(|sides| sides.iter().flatten().filter_map(Option::as_ref))
    }
}
