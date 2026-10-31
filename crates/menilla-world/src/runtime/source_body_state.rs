//! Source aura slot/head lifetime bound to the creature driver and material writer.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_creature_animation::SourceCreatureAnimation, wow_material_animation};
use menilla_assets::source_auras::{StateKit, UnitAuras};
use myth::prelude::*;

#[derive(Default)]
pub struct SourceBodyState {
    slots: Vec<(u32, StateKit)>,
    auras: UnitAuras,
    materials: Option<wow_material_animation::AuraInputs>,
}
impl SourceBodyState {
    pub fn alpha(&self) -> f32 {
        self.auras.nodes.alpha()
    }
    /// Actual occupied aura slots in host order. Refreshing a slot never rearms it.
    pub fn set_slots(&mut self, slots: &[(u32, StateKit)]) {
        self.slots.clear();
        self.slots.extend_from_slice(slots);
    }
    /// Equipment publication changes the material subtree, not aura lifetimes.
    pub fn refresh_materials(&mut self) {
        self.materials = None;
    }
    pub fn sync(
        &mut self,
        scene: &Scene,
        root: NodeHandle,
        driver: &mut SourceCreatureAnimation,
        now: f32,
    ) {
        let recompute = self.auras.sync(&self.slots, 1., now);
        driver.set_aura_state(
            self.auras.pin(),
            self.auras.nodes.head_anim_rate(),
            recompute,
        );
        if self.materials.is_none() {
            self.materials = wow_material_animation::aura_inputs(scene, root);
        }
        if let Some(materials) = &self.materials {
            materials.publish(self.auras.nodes.alpha(), self.auras.nodes.head_tint());
        }
    }
}
