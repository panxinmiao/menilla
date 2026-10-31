//! Fixed camera_shake::collect_shakes inputs; no sound $FSD substitutions.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::source_camera_shake::{CameraShakes, ShakeData};
use menilla_assets::UnitDisplayFacts;
use myth::prelude::Vec3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelEntityKind {
    Player,
    Unit,
    GameObject,
    DynamicObject,
    Doodad,
    Item,
}
#[derive(Clone, Debug)]
pub struct ModelShakeEvent {
    pub kind: ModelEntityKind,
    pub ident: [u8; 4],
    pub data: u32,
    pub point: Vec3,
    pub unit_position: Vec3,
    pub display: Option<UnitDisplayFacts>,
    pub hover: bool,
    pub stealth: bool,
    pub ghost: bool,
}
pub fn footfall_side(ident: &[u8; 4]) -> Option<u8> {
    matches!(
        &ident[..3],
        b"$FL" | b"$FR" | b"$RL" | b"$RR" | b"$SL" | b"$SR" | b"$BL" | b"$BR" | b"$WL" | b"$WR"
    )
    .then_some(ident[2])
}
pub fn is_shake_event(ident: &[u8; 4]) -> bool {
    ident == b"$DTH" || ident == b"$SHK" || footfall_side(ident).is_some()
}
fn footfall_culls(eye: Vec3, point: Vec3) -> bool {
    let d = |p: f32, q: f32| p as f64 - q as f64;
    let (x, y, z) = (d(eye.x, point.x), d(eye.y, point.y), d(eye.z, point.z));
    (x * x + y * y + z * z) as f32 > 2500.
}
impl CameraShakes {
    /// $SHK belongs only to GameObject/DynamicObject handlers. Unit presets
    /// come from the root display, independently of the model event payload.
    pub fn consume_model_events(
        &mut self,
        events: &[ModelShakeEvent],
        table: &ShakeData,
        eye: Vec3,
        now: f32,
    ) {
        for event in events {
            if event.ident == *b"$SHK" {
                if matches!(
                    event.kind,
                    ModelEntityKind::GameObject | ModelEntityKind::DynamicObject
                ) {
                    self.add_group(event.data, table, event.point, now);
                }
                continue;
            }
            let thud = event.ident == *b"$DTH";
            if !thud && footfall_side(&event.ident).is_none() {
                continue;
            }
            if !matches!(event.kind, ModelEntityKind::Unit | ModelEntityKind::Player) {
                continue;
            }
            let Some(display) = &event.display else {
                continue;
            };
            let preset = if thud {
                display.death_thud_shake
            } else {
                display.footstep_shake
            };
            let Some(row) = preset.and_then(|id| table.presets.get(&id)) else {
                continue;
            };
            if thud {
                self.add(*row, event.unit_position, now);
            } else if !event.hover
                && !event.stealth
                && !event.ghost
                && !footfall_culls(eye, event.point)
            {
                self.add(*row, event.point, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::source_camera_shake::CameraShake;
    #[test]
    fn visual_feet_death_and_gameobject_groups_keep_distinct_dispatch_and_gates() {
        let row = CameraShake {
            id: 1,
            shake_type: 0,
            direction: 2,
            amplitude: 1.,
            frequency: 1.,
            duration: 1.,
            phase: 0.,
            coefficient: 1.,
        };
        let table = ShakeData {
            presets: std::collections::BTreeMap::from([(1, row)]),
            groups: std::collections::BTreeMap::from([(9, [1, 0, 0])]),
        };
        let mut live = CameraShakes::default();
        let base = ModelShakeEvent {
            kind: ModelEntityKind::Unit,
            ident: *b"$FSD",
            data: 9,
            point: Vec3::ZERO,
            unit_position: Vec3::Y,
            display: Some(UnitDisplayFacts {
                display_id: 1,
                base_alpha: 1.,
                footstep_shake: Some(1),
                death_thud_shake: Some(1),
            }),
            hover: false,
            stealth: false,
            ghost: false,
        };
        live.consume_model_events(&[base.clone()], &table, Vec3::ZERO, 0.);
        assert!(live.is_empty(), "$FSD is not the visual footfall channel");
        let mut event = base.clone();
        event.ident = *b"$FL0";
        event.point = Vec3::X * 50.;
        live.consume_model_events(&[event.clone()], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 1);
        event.point = Vec3::X * 50.001;
        live.consume_model_events(&[event.clone()], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 1);
        event.ident = *b"$DTH";
        event.hover = true;
        event.stealth = true;
        event.ghost = true;
        live.consume_model_events(&[event], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 2, "death is not foot-gated");
        let mut event = base;
        event.ident = *b"$SHK";
        live.consume_model_events(&[event.clone()], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 2);
        event.kind = ModelEntityKind::GameObject;
        live.consume_model_events(&[event.clone()], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 3);
        event.kind = ModelEntityKind::DynamicObject;
        live.consume_model_events(&[event], &table, Vec3::ZERO, 0.);
        assert_eq!(live.len(), 4);
    }
}
