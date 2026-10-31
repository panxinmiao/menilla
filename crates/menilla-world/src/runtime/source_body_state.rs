//! Source aura slot/head lifetime bound to the creature driver and material writer.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{source_creature_animation::SourceCreatureAnimation, wow_material_animation};
use menilla_assets::source_auras::{StateKit, UnitAuras};
use myth::prelude::*;

pub struct SourceBodyState {
    slots: Vec<(u32, StateKit)>,
    auras: UnitAuras,
    materials: Option<wow_material_animation::AuraInputs>,
    base_alpha: f32,
    terrain_tilt: u8,
    conform: Option<super::source_conform::TerrainConform>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn display_alpha_retargets_the_same_source_cubic_ramp() {
        let mut body = SourceBodyState::default();
        let mut display = menilla_assets::UnitDisplayFacts {
            display_id: 4613,
            base_alpha: 102. / 255.,
            footstep_shake: None,
            death_thud_shake: None,
        };
        body.set_display(Some(&display));
        body.auras.sync(&[], body.base_alpha, 0.);
        assert_eq!(body.alpha(), 1.);
        body.auras.sync(&[], body.base_alpha, 0.5);
        assert!((body.alpha() - 0.925).abs() < 1e-5);
        body.auras.sync(&[], body.base_alpha, 1.);
        assert!((body.alpha() - 0.4).abs() < 1e-5);
        display.display_id = 1;
        display.base_alpha = 1.;
        body.set_display(Some(&display));
        body.auras.sync(&[], body.base_alpha, 1.);
        assert!(
            (body.alpha() - 0.4).abs() < 1e-5,
            "display replacement retains current alpha"
        );
        body.auras.sync(&[], body.base_alpha, 1.5);
        assert!((body.alpha() - 0.475).abs() < 1e-5);
        body.auras.sync(&[], body.base_alpha, 2.);
        assert_eq!(body.alpha(), 1.);
    }
}
impl Default for SourceBodyState {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            auras: UnitAuras::default(),
            materials: None,
            base_alpha: 1.,
            terrain_tilt: 0,
            conform: None,
        }
    }
}
impl SourceBodyState {
    pub fn set_display(&mut self, display: Option<&menilla_assets::UnitDisplayFacts>) {
        self.base_alpha = display.map_or(1., |display| display.base_alpha);
    }
    pub fn set_model(&mut self, model: &menilla_assets::DecodedModel) {
        self.set_display(
            model
                .source_info
                .as_ref()
                .and_then(|source| source.display.as_ref()),
        );
        self.terrain_tilt = model
            .source_info
            .as_ref()
            .map_or(0, |source| source.terrain_tilt);
    }
    pub fn needs_conform(&self) -> bool {
        self.terrain_tilt != 0
    }
    /// Model/root replacement keeps the logical unit's aura and alpha ramp,
    /// while dropping graph/material bindings owned by its former model.
    pub fn unbind_model(&mut self, scene: &mut Scene, root: NodeHandle) {
        if let Some(conform) = self.conform.take() {
            conform.detach(scene, root);
        }
        self.materials = None;
        self.terrain_tilt = 0;
    }
    pub fn conform(
        &mut self,
        scene: &mut Scene,
        root: NodeHandle,
        normal: Option<Vec3>,
        dt: f32,
        parked: bool,
    ) -> anyhow::Result<Option<NodeHandle>> {
        if self.terrain_tilt == 0 {
            return Ok(None);
        }
        if self.conform.is_none() {
            self.conform = Some(super::source_conform::TerrainConform::attach(
                scene,
                root,
                self.terrain_tilt,
            )?);
        }
        let conform = self.conform.as_mut().unwrap();
        conform.sync(scene, root, normal, dt, parked)?;
        Ok(Some(conform.carrier()))
    }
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
        let recompute = self.auras.sync(&self.slots, self.base_alpha, now);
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
