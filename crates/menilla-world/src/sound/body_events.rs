//! Pinned631 independent $FSD/$DTH source selectors; no cadence or guessed sounds.
use crate::runtime::source_footfall::{self, Display, FootfallFrame, FootfallKind};
use benilla_formats::{self as bf, Chain};
use menilla_assets::source_wmo_portal::{AudioEnvironmentFrame, UnitSurface};

pub struct BodyEventTables {
    pub voices: Option<bf::CreatureVoiceCatalog>,
    steps: Option<bf::FootstepCatalog>,
    materials: Option<bf::MaterialCatalog>,
    thuds: Option<bf::DeathThudCatalog>,
    pub failures: Vec<String>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyCue {
    pub kit: u32,
    pub position: [f32; 3],
    pub footstep_lane: bool,
}
impl BodyEventTables {
    pub fn load(chain: &mut Chain) -> Self {
        fn optional<T>(
            value: anyhow::Result<T>,
            name: &str,
            failures: &mut Vec<String>,
        ) -> Option<T> {
            value
                .map_err(|e| failures.push(format!("{name}: {e:#}")))
                .ok()
        }
        let mut failures = vec![];
        Self {
            voices: optional(
                bf::load_creature_voice_catalog(chain),
                "CreatureSoundData",
                &mut failures,
            ),
            steps: optional(
                bf::load_footstep_catalog(chain),
                "FootstepTerrainLookup",
                &mut failures,
            ),
            materials: optional(bf::load_material_catalog(chain), "Material", &mut failures),
            thuds: optional(
                bf::load_death_thud_catalog(chain),
                "DeathThudLookups",
                &mut failures,
            ),
            failures,
        }
    }
    pub fn terrain(
        &self,
        environment: AudioEnvironmentFrame,
        outdoor_effect: Option<u32>,
    ) -> Option<u32> {
        match environment.unit_surface {
            UnitSurface::Unknown => None,
            UnitSurface::Wmo(terrain) => terrain,
            UnitSurface::Outdoors => {
                outdoor_effect.and_then(|e| self.steps.as_ref()?.terrain_of(e))
            }
        }
    }
    pub fn terrain_leaves_footprints(&self, terrain: u32) -> bool {
        self.steps.as_ref().is_some_and(|steps| steps.terrain_leaves_footprints(terrain))
    }

    pub fn footsteps(
        &self,
        frame: FootfallFrame,
        display: Display,
        native: Display,
        terrain: Option<u32>,
    ) -> Vec<BodyCue> {
        if frame.gated() {
            return vec![];
        }
        let (Some(steps), Some(_voices)) = (&self.steps, &self.voices) else {
            return vec![];
        };
        let mut cues = Vec::with_capacity(2);
        let material = frame.foley_material.or_else(|| {
            (frame.kind == FootfallKind::Creature)
                .then_some(display.foley_material)
                .flatten()
        });
        if let Some(kit) = material.and_then(|m| self.materials.as_ref()?.foley_kit(m)) {
            let mut position = frame.origin;
            position[1] += 2.;
            cues.push(BodyCue {
                kit,
                position,
                footstep_lane: false,
            });
        }
        let row = terrain.and_then(|t| steps.resolve_terrain(display.class, t));
        if let Some(kit) = source_footfall::step_kit(
            display.class,
            frame.environment.unit_water_depth,
            native.collision_height(frame.scale),
            row,
        ) {
            cues.push(BodyCue {
                kit,
                position: frame.point,
                footstep_lane: true,
            });
        }
        cues
    }
    pub fn death_thud(
        &self,
        size_class: Option<u32>,
        terrain: Option<u32>,
        depth: Option<f32>,
        origin: [f32; 3],
    ) -> Option<BodyCue> {
        if depth.is_some_and(|d| d > 2.) {
            return None;
        }
        let size = size_class.filter(|&s| s <= 4)?;
        let sound = self.steps.as_ref()?.sound_class_of(terrain?)?;
        self.thuds
            .as_ref()?
            .kit(size, sound, depth.is_some())
            .map(|kit| BodyCue {
                kit,
                position: origin,
                footstep_lane: false,
            })
    }
    pub fn hard_landing(
        &self,
        display: Option<u32>,
        descent: f32,
        origin: [f32; 3],
    ) -> Option<BodyCue> {
        if !(descent > 13.) {
            return None;
        }
        let kit = self.voices.as_ref()?.for_display(display?)?.injury[0];
        (kit != 0).then_some(BodyCue {
            kit,
            position: origin,
            footstep_lane: false,
        })
    }
}

#[cfg(test)]
mod tests;
