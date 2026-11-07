//! Fixed creature_anim/blood.rs: direct landed swing, victim blood row and flank.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use menilla_assets::source_blood::{BloodCatalog, BloodEffect};
use myth::prelude::{Quat, Vec3};
#[derive(Clone, Copy, Debug)]
pub struct BloodRequest {
    pub victim: u64,
    pub display: u32,
    pub victim_position: Vec3,
    pub victim_rotation: Quat,
    pub attacker_position: Option<Vec3>,
    pub damage: f32,
    pub connected: bool,
    pub crushing: bool,
}
#[derive(Clone, Debug)]
pub struct BloodPlay {
    pub victim: u64,
    pub effect: BloodEffect,
    pub attachment: u16,
}
pub fn resolve(table: &BloodCatalog, request: BloodRequest) -> Option<BloodPlay> {
    if !request.connected || !request.damage.is_finite() || request.damage <= 0. {
        return None;
    }
    let front = is_front(request);
    Some(BloodPlay {
        victim: request.victim,
        effect: table
            .effect(request.display, front, request.crushing)?
            .clone(),
        attachment: if front { 15 } else { 16 },
    })
}
fn is_front(request: BloodRequest) -> bool {
    request.attacker_position.is_none_or(|attacker| {
        let forward = request.victim_rotation * Vec3::NEG_Z;
        let d = attacker - request.victim_position;
        forward.x * d.x + forward.z * d.z >= 0.
    })
}
/// Native current-CVar variant. Reuse the source table's original three-tier
/// blood lookup instead of the legacy pre-resolved violence2 cold table.
pub fn resolve_with_catalog(
    table: &benilla_formats::BloodCatalog,
    creatures: &benilla_formats::CreatureCatalog,
    visuals: &benilla_formats::SpellVisualCatalog,
    violence: usize,
    request: BloodRequest,
) -> Option<BloodPlay> {
    if !request.connected || !request.damage.is_finite() || request.damage <= 0. {
        return None;
    }
    let model = creatures.model(request.display)?;
    let key = table.level_key(model.blood_display, model.blood_model)?;
    let front = is_front(request);
    let id = table.effect_id(key as i32, violence, front, request.crushing)?;
    Some(BloodPlay {
        victim: request.victim,
        effect: BloodEffect {
            effect_id: id,
            path: visuals.effect_path(id)?.to_owned(),
        },
        attachment: if front { 15 } else { 16 },
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn landed_melee_uses_victim_flank_and_crushing_never_critical() {
        let effect = |id| serde_json::json!({"effect_id":id,"path":format!("blood{id}.mdx")});
        let table: BloodCatalog = serde_json::from_value(serde_json::json!({"displays":{"1":1},
            "effects":{"1":[[effect(10),effect(11)],[effect(20),effect(21)]]}}))
        .unwrap();
        let request = BloodRequest {
            victim: 7,
            display: 1,
            victim_position: Vec3::ZERO,
            victim_rotation: Quat::IDENTITY,
            attacker_position: Some(Vec3::NEG_Z),
            damage: 8.,
            connected: true,
            crushing: false,
        };
        let front = resolve(&table, request).unwrap();
        assert_eq!((front.effect.effect_id, front.attachment), (10, 15));
        let back = resolve(
            &table,
            BloodRequest {
                attacker_position: Some(Vec3::Z),
                ..request
            },
        )
        .unwrap();
        assert_eq!((back.effect.effect_id, back.attachment), (20, 16));
        assert_eq!(
            resolve(
                &table,
                BloodRequest {
                    crushing: true,
                    ..request
                }
            )
            .unwrap()
            .effect
            .effect_id,
            11
        );
        assert_eq!(
            resolve(
                &table,
                BloodRequest {
                    attacker_position: None,
                    ..request
                }
            )
            .unwrap()
            .attachment,
            15
        );
        assert!(resolve(
            &table,
            BloodRequest {
                damage: 0.,
                ..request
            }
        )
        .is_none());
        assert!(resolve(
            &table,
            BloodRequest {
                connected: false,
                ..request
            }
        )
        .is_none());
    }
}
