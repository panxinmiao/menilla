//! Pinned sound/footsteps.rs and entities/collision_height.rs selectors.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{CreatureCatalog, CreatureVoiceCatalog};
use menilla_assets::source_wmo_portal::AudioEnvironmentFrame;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Display {
    pub class: u32,
    pub foley_material: Option<u32>,
    pub collision_height: Option<f32>,
    pub display_scale: Option<f32>,
}
impl Display {
    pub fn read(id: u32, creatures: &CreatureCatalog, voices: &CreatureVoiceCatalog) -> Self {
        Self {
            class: voices.for_display(id).map_or(0, |v| v.footstep_class),
            foley_material: creatures.foley_material(id),
            collision_height: creatures.collision_height(id),
            display_scale: creatures.display_scale(id),
        }
    }
    pub fn collision_height(self, scale: f32) -> f32 {
        let raw = self
            .collision_height
            .filter(|h| *h > 0.0)
            .unwrap_or(2.0277777);
        let k = self
            .display_scale
            .map_or(scale, |s| scale.max(s))
            .max(f32::MIN_POSITIVE);
        raw * k
    }
}

/// Source state from the actual stepping unit and its root; no inferred cadence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FootfallKind {
    Player,
    Creature,
}
#[derive(Clone, Copy, Debug)]
pub struct FootfallFrame {
    pub kind: FootfallKind,
    pub display_id: u32,
    /// Native display remains authoritative for depth lines while transformed.
    pub native_display_id: u32,
    pub scale: f32,
    pub origin: [f32; 3],
    pub point: [f32; 3],
    /// Explicit authoritative chest/creature material, never guessed from a player body.
    pub foley_material: Option<u32>,
    pub environment: AudioEnvironmentFrame,
    pub hover: bool,
    pub stealth: bool,
    pub ghost: bool,
}
impl FootfallFrame {
    pub fn gated(self) -> bool {
        self.hover || self.stealth || self.ghost
    }
}

/// Foley is evaluated before this selector, including class 0 / swimming.
pub fn step_kit(
    class: u32,
    depth: Option<f32>,
    height: f32,
    row: Option<(u32, u32)>,
) -> Option<u32> {
    if class == 0 {
        return None;
    }
    let depth = depth.filter(|d| *d > 0.0);
    if depth.is_some_and(|d| d > 0.75 * height) {
        return None;
    }
    let (dry, splash) = row?;
    let kit = match depth {
        Some(_) if splash != 0 => splash,
        _ => dry,
    };
    (kit != 0).then_some(kit)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_pinned_depth_and_collision_fixture_matches_bits() {
        let f: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/footstep_audio/source-selector.json"
        )))
        .unwrap();
        let float = |v: &serde_json::Value| v.as_u64().map(|n| f32::from_bits(n as u32));
        for c in f["step"].as_array().unwrap() {
            let row: Option<(u32, u32)> = serde_json::from_value(c[3].clone()).unwrap();
            let actual = step_kit(
                c[0].as_u64().unwrap() as u32,
                float(&c[2]),
                float(&c[1]).unwrap(),
                row,
            );
            assert_eq!(actual, c[4].as_u64().map(|n| n as u32), "{c}");
        }
        for c in f["height"].as_array().unwrap() {
            let d = Display {
                collision_height: float(&c[0]),
                display_scale: float(&c[2]),
                ..Default::default()
            };
            assert_eq!(
                d.collision_height(float(&c[1]).unwrap()).to_bits(),
                c[3].as_u64().unwrap() as u32,
                "{c}"
            );
        }
    }
    #[test]
    fn authored_depth_boundary_splash_fallback_and_native_scale_are_distinct() {
        let native = Display {
            collision_height: Some(2.),
            display_scale: Some(1.5),
            ..Default::default()
        };
        assert_eq!(native.collision_height(1.), 3.);
        assert_eq!(native.collision_height(2.), 4.);
        assert_eq!(Display::default().collision_height(1.), 2.0277777);
        assert_eq!(step_kit(1, None, 3., Some((11, 12))), Some(11));
        assert_eq!(step_kit(1, Some(0.), 3., Some((11, 12))), Some(11));
        assert_eq!(step_kit(1, Some(2.25), 3., Some((11, 12))), Some(12));
        assert_eq!(
            step_kit(
                1,
                Some(f32::from_bits(2.25f32.to_bits() + 1)),
                3.,
                Some((11, 12))
            ),
            None
        );
        assert_eq!(step_kit(1, Some(1.), 3., Some((11, 0))), Some(11));
        assert_eq!(step_kit(0, Some(1.), 3., Some((11, 12))), None);
        assert_eq!(step_kit(1, None, 3., None), None);
    }
}
