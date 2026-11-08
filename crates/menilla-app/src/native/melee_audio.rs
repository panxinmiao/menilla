//! Pinned631 sound/combat.rs: packet exertion, CSS, then contact/victim dispatch.
//! No attack clock, second unit registry, vocal slot, or independent RNG.
use crate::{
    client::{
        combat_fx_input::MeleeReceipt, melee_audio::MeleeUnit, spell_fx_input::PresentationDebt,
        NativeSession,
    },
    sound::{
        source_channels::{SourcePlay, SourceSoundOwner},
        ViewerAudio,
    },
};
use benilla_formats::{self as bf, impact_slot};
use benilla_protocol::messages::AttackerState;
use menilla_assets::source_attachments::SourceEndpoints;
use menilla_world::{
    effects::client::RenderOwner,
    runtime::actor_pose::CastAnimationEvent,
    sound::combat::{Cue, WeaponFacts},
    WorldView,
};
use myth::prelude::Engine;
use std::collections::BTreeMap;

const CRITICAL: u32 = 0x80;
const CRUSHING: u32 = 0x8000;
const MISS: u32 = 0x10;
const ABSORB_OR_RESIST: u32 = 0x60;

struct Tables {
    impacts: Option<bf::WeaponImpactCatalog>,
    swings: Option<bf::WeaponSwingCatalog>,
    materials: Option<bf::MaterialCatalog>,
    subclasses: Option<bf::ItemSubClassCatalog>,
}
pub(super) struct MeleeAudioBindings {
    tables: Tables,
    last: BTreeMap<RenderOwner, AttackerState>,
    exertions: Vec<(RenderOwner, bool)>,
    events: Vec<(RenderOwner, CastAnimationEvent)>,
    impacts: Vec<MeleeReceipt>,
    endpoints: BTreeMap<String, SourceEndpoints>,
    cues: u64,
    failed: u64,
    #[cfg(test)]
    pub(super) observed: Vec<(u32, [f32; 3], u8)>,
}
fn loaded<T>(table: &str, result: anyhow::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            log::warn!("melee sound {table}: {error:#}");
            None
        }
    }
}
fn whiffed(state: u32) -> bool {
    matches!(state, 0 | 2 | 6)
}
fn no_contact(swing: &AttackerState) -> bool {
    swing.hit_info & MISS != 0 || matches!(swing.victim_state, 2 | 6 | 7 | 8)
}
fn defended(state: u32) -> bool {
    matches!(state, 3 | 5)
}
fn injury_eligible(swing: &AttackerState) -> bool {
    // Retained upstream deviation: positive damage stands in for AFFECTS_VICTIM.
    swing.damage > 0 && swing.hit_info & ABSORB_OR_RESIST == 0 && !defended(swing.victim_state)
}
fn chance(threshold: u32, roll: u32) -> bool {
    ((101u64 * u64::from(roll)) >> 32) as u32 <= threshold
}
fn armed(hand: Option<WeaponFacts>) -> Option<WeaponFacts> {
    hand.filter(|h| !h.disarmed)
}
fn weapon(unit: Option<MeleeUnit>, off: bool, mats: Option<&bf::MaterialCatalog>) -> (u32, bool) {
    match unit
        .and_then(|u| armed(u.hands[usize::from(off)]))
        .filter(|h| h.class == 2)
    {
        Some(hand) => (
            hand.subclass,
            mats.is_some_and(|m| m.is_metal(hand.material)),
        ),
        None => (13, false),
    }
}
fn defending_item(unit: Option<MeleeUnit>, block: bool) -> Option<WeaponFacts> {
    let unit = unit?;
    if !block {
        if let Some(hand) = armed(unit.hands[0]).filter(|h| h.class == 2) {
            return Some(hand);
        }
    }
    armed(unit.hands[1]).filter(|h| matches!(h.class, 2 | 4))
}
fn defense_slot(hand: WeaponFacts, mats: Option<&bf::MaterialCatalog>) -> usize {
    match (hand.class, mats.is_some_and(|m| m.is_metal(hand.material))) {
        (2, true) => impact_slot::PARRY_METAL,
        (2, false) => impact_slot::PARRY_WOOD,
        (4, true) => impact_slot::SHIELD_METAL,
        (4, false) => impact_slot::SHIELD_WOOD,
        _ => impact_slot::FLESH,
    }
}
fn lifted(mut point: [f32; 3]) -> [f32; 3] {
    point[1] += 2.;
    point
}
fn miss_fallback(mut point: [f32; 3]) -> [f32; 3] {
    point[1] += 1.;
    point
}
impl MeleeAudioBindings {
    pub(super) fn new(chain: &mut bf::Chain) -> Self {
        Self {
            tables: Tables {
                impacts: loaded("WeaponImpactSounds", bf::load_weapon_impact_catalog(chain)),
                swings: loaded("WeaponSwingSounds2", bf::load_weapon_swing_catalog(chain)),
                materials: loaded("Material", bf::load_material_catalog(chain)),
                subclasses: loaded("ItemSubClass", bf::load_item_sub_classes(chain)),
            },
            last: BTreeMap::new(),
            exertions: vec![],
            events: vec![],
            impacts: vec![],
            endpoints: BTreeMap::new(),
            cues: 0,
            failed: 0,
            #[cfg(test)]
            observed: vec![],
        }
    }
    pub(super) fn clear(&mut self) {
        self.last.clear();
        self.exertions.clear();
        self.events.clear();
        self.impacts.clear();
    }
    pub(super) fn discard_held_events(&mut self) {
        self.exertions.clear();
        self.events.clear();
        self.impacts.clear();
    }
    pub(super) fn action(&mut self, debt: &PresentationDebt) -> bool {
        let PresentationDebt::MeleeSwing { swing, attacker } = debt else {
            return false;
        };
        if let Some(owner) = attacker {
            self.last.insert(*owner, swing.clone());
            if swing.victim_state != 0 {
                self.exertions
                    .push((*owner, swing.hit_info & CRITICAL != 0));
            }
        }
        true
    }
    pub(super) fn animation(&mut self, owner: RenderOwner, event: &CastAnimationEvent) {
        if event.ident == *b"$CSS" {
            self.events.push((owner, event.clone()));
        }
    }
    pub(super) fn impact(&mut self, receipt: MeleeReceipt) {
        if !receipt.text_only {
            self.impacts.push(receipt);
        }
    }
    /// Original Present order. Fired points survive display replacement, while
    /// display/held-item facts are read from the same actual Entity now.
    pub(super) fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        voices: Option<&bf::CreatureVoiceCatalog>,
        audio: &mut ViewerAudio,
    ) -> anyhow::Result<()> {
        if self.last.len() > 128 {
            self.last.retain(|owner, _| {
                owner
                    .entity
                    .is_some_and(|entity| world.client_actor_entity_world(engine, entity).is_some())
            });
        }
        let exertions = std::mem::take(&mut self.exertions);
        let events = std::mem::take(&mut self.events);
        let impacts = std::mem::take(&mut self.impacts);
        // The source requires both resources before every melee-audio branch.
        if self.tables.impacts.is_none() || voices.is_none() {
            return Ok(());
        }
        let voices = voices.unwrap();
        let unit = |owner| session.melee_audio_unit(engine, world, owner);
        let object_sound = |audio: &ViewerAudio, unit: MeleeUnit| {
            unit.owner.entity.is_some_and(|entity| {
                audio.source_object_sound_playing(SourceSoundOwner {
                    scene: world.client_actor_scene_handle(),
                    entity,
                })
            })
        };
        for (owner, critical) in exertions {
            let Some(attacker) = unit(owner) else {
                continue;
            };
            if !attacker.player && object_sound(audio, attacker) {
                continue;
            }
            if !critical && !chance(if attacker.player { 35 } else { 70 }, audio.source_roll()) {
                continue;
            }
            let kit = attacker
                .display
                .and_then(|d| voices.for_display(d))
                .map_or(0, |v| v.exertion[usize::from(critical)]);
            self.play(audio, Cue::new(kit, attacker.position, 5));
        }
        for (owner, event) in events {
            let Some(swing) = self.last.get(&owner).cloned() else {
                continue;
            };
            let Some(attacker) = unit(owner) else {
                continue;
            };
            let off = swing.hit_info & 4 != 0;
            if whiffed(swing.victim_state) {
                let (subclass, _) = weapon(Some(attacker), off, self.tables.materials.as_ref());
                let kit = if [1, 5, 6, 8, 10, 17].contains(&subclass) {
                    7081
                } else {
                    7080
                };
                let at = match world.client_actor_source_attachment_point(
                    engine,
                    attacker.owner.entity.unwrap(),
                    1,
                    &mut self.endpoints,
                ) {
                    Ok(point) => point.map_or(miss_fallback(attacker.position), |p| p.to_array()),
                    Err(error) => {
                        self.failed += 1;
                        log::warn!("combat sound attachment: {error:#}");
                        miss_fallback(attacker.position)
                    }
                };
                self.play(audio, Cue::new(kit, at, 0));
                continue;
            }
            let (Some(swings), Some(subclasses)) = (&self.tables.swings, &self.tables.subclasses)
            else {
                continue;
            };
            let weight = match armed(attacker.hands[usize::from(off)]) {
                None => Some(0),
                Some(hand) if hand.class == 2 => subclasses.weapon_swing_size(2, hand.subclass),
                Some(_) => None,
            };
            let Some(kit) =
                weight.and_then(|weight| swings.kit(weight, swing.hit_info & CRITICAL != 0))
            else {
                continue;
            };
            self.play(
                audio,
                Cue {
                    kit,
                    position: event.world_point.unwrap_or(attacker.position),
                    bus: 6,
                    volume_mult: if swing.hit_info & MISS != 0 { 0.5 } else { 1. },
                },
            );
        }
        for receipt in impacts {
            let swing = &receipt.swing;
            let attacker = receipt.attacker.and_then(unit);
            let victim = receipt.victim.and_then(unit);
            let Some(pos) = receipt
                .pos
                .or(attacker.map(|u| u.position))
                .or(victim.map(|u| u.position))
            else {
                continue;
            };
            let critical = swing.hit_info & CRITICAL != 0;
            if !no_contact(swing) {
                let (subclass, metal) = weapon(
                    attacker,
                    swing.hit_info & 4 != 0,
                    self.tables.materials.as_ref(),
                );
                let row = self
                    .tables
                    .impacts
                    .as_ref()
                    .and_then(|c| c.get(subclass, metal));
                let mut contact = vec![];
                if let Some(natural) = receipt.natural {
                    let kit = attacker
                        .and_then(|u| u.display)
                        .and_then(|d| voices.for_display(d))
                        .and_then(|v| v.custom_attack.get(usize::from(natural)))
                        .copied()
                        .unwrap_or(0);
                    contact.push(Cue::new(kit, pos, 10));
                } else if !defended(swing.victim_state) {
                    if let Some(row) = row {
                        let slot = match (victim, self.tables.materials.as_ref()) {
                            (Some(v), Some(mats)) if v.player => v
                                .chest_material
                                .map_or(impact_slot::FLESH, |m| mats.armor_impact_slot(m) as usize),
                            _ => menilla_world::sound::combat::creature_impact_slot(
                                victim
                                    .and_then(|v| v.display)
                                    .and_then(|d| voices.for_display(d))
                                    .map_or(0, |v| v.impact_type),
                            ),
                        };
                        contact.push(Cue::new(
                            if critical {
                                row.crit[slot]
                            } else {
                                row.impact[slot]
                            },
                            pos,
                            10,
                        ));
                    }
                }
                if let (true, Some(row), Some(hand)) = (
                    defended(swing.victim_state),
                    row,
                    defending_item(victim, swing.victim_state == 5),
                ) {
                    contact.push(Cue::new(
                        row.impact[defense_slot(hand, self.tables.materials.as_ref())],
                        lifted(victim.map_or(pos, |v| v.position)),
                        10,
                    ));
                }
                for cue in contact {
                    self.play(audio, cue);
                }
            }
            if let Some(victim) = victim {
                if swing.victim_state == 8 {
                    self.play(audio, Cue::new(3262, lifted(victim.position), 0));
                }
                if swing.hit_info & ABSORB_OR_RESIST != 0 || swing.victim_state == 7 {
                    self.play(audio, Cue::new(3334, lifted(victim.position), 0));
                }
                if injury_eligible(swing) {
                    let crushing = swing.hit_info & CRUSHING != 0;
                    if !crushing && !victim.player && object_sound(audio, victim) {
                        continue;
                    }
                    if !crushing
                        && !critical
                        && !chance(if victim.player { 30 } else { 60 }, audio.source_roll())
                    {
                        continue;
                    }
                    let kit = victim
                        .display
                        .and_then(|d| voices.for_display(d))
                        .map_or(0, |v| {
                            v.injury[if crushing { 2 } else { usize::from(critical) }]
                        });
                    self.play(
                        audio,
                        Cue::new(kit, victim.position, if victim.local { 8 } else { 7 }),
                    );
                }
            }
        }
        Ok(())
    }
    fn play(&mut self, audio: &mut ViewerAudio, cue: Cue) {
        if cue.kit == 0 {
            return;
        }
        #[cfg(test)]
        self.observed.push((cue.kit, cue.position, cue.bus));
        match audio.source_play_kit(
            cue.kit,
            Some(cue.position),
            menilla_audio::Bus::Sfx,
            SourcePlay {
                bus: cue.bus,
                volume_mult: cue.volume_mult,
                ..Default::default()
            },
        ) {
            Ok(Some(_)) => self.cues += 1,
            Ok(None) => {}
            Err(error) => {
                self.failed += 1;
                log::warn!("combat sound {}: {error:#}", cue.kit);
            }
        }
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"played":self.cues,"failed":self.failed,"latest_swings":self.last.len(),
            "pending_impacts":self.impacts.len()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn swing() -> AttackerState {
        AttackerState {
            attacker: 7,
            victim: 8,
            hit_info: 2,
            damage: 4,
            victim_state: 1,
            school: 0,
            blocked: 0,
            absorb: 0,
            resist: 0,
            melee_spell_id: 0,
        }
    }
    #[test]
    fn victim_dispatch_keeps_miss_whoosh_contact_stub_and_wound_gates_independent() {
        for (state, whiff, contact) in [
            (0, true, true),
            (1, false, true),
            (2, true, false),
            (3, false, true),
            (4, false, true),
            (5, false, true),
            (6, true, false),
            (7, false, false),
            (8, false, false),
        ] {
            let s = AttackerState {
                victim_state: state,
                ..swing()
            };
            assert_eq!(whiffed(state), whiff);
            assert_eq!(!no_contact(&s), contact);
        }
        for bits in [0x20, 0x40, 0x60] {
            assert!(!injury_eligible(&AttackerState {
                hit_info: bits,
                ..swing()
            }));
        }
        for state in [3, 5] {
            assert!(!injury_eligible(&AttackerState {
                victim_state: state,
                ..swing()
            }));
        }
        assert!(!injury_eligible(&AttackerState {
            damage: 0,
            ..swing()
        }));
        assert!(
            injury_eligible(&AttackerState {
                hit_info: 0x80,
                ..swing()
            }),
            "upstream's explicit positive-damage deviation does not require bit 2"
        );
        assert!(no_contact(&AttackerState {
            hit_info: MISS,
            ..swing()
        }));
    }
    #[test]
    fn the_class_roll_uses_inclusive_mulhi_101_with_the_original_player_threshold() {
        let first_roll_for = |n: u64| ((n << 32).div_ceil(101)) as u32;
        assert!(chance(35, first_roll_for(35)));
        assert!(!chance(35, first_roll_for(36)));
        assert!(chance(70, first_roll_for(70)));
        assert!(!chance(70, first_roll_for(71)));
        assert!(chance(30, first_roll_for(30)));
        assert!(!chance(30, first_roll_for(31)));
        assert!(chance(60, first_roll_for(60)));
        assert!(!chance(60, first_roll_for(61)));
    }
    fn unit(hands: [Option<WeaponFacts>; 2]) -> MeleeUnit {
        MeleeUnit {
            owner: menilla_world::effects::client::Owner {
                guid: 7,
                allocation: 1,
            }
            .unbound(),
            player: false,
            local: false,
            display: None,
            position: [0.; 3],
            hands,
            chest_material: None,
        }
    }
    #[test]
    fn defending_class_and_disarmed_hand_follow_the_selected_item_not_the_outcome() {
        let sword = WeaponFacts {
            class: 2,
            subclass: 7,
            material: 1,
            disarmed: false,
        };
        let shield = WeaponFacts {
            class: 4,
            subclass: 6,
            material: 6,
            disarmed: false,
        };
        assert_eq!(
            defending_item(Some(unit([Some(sword), Some(shield)])), false)
                .unwrap()
                .class,
            2
        );
        assert_eq!(
            defending_item(Some(unit([Some(sword), Some(shield)])), true)
                .unwrap()
                .class,
            4
        );
        let hidden = WeaponFacts {
            disarmed: true,
            ..sword
        };
        assert_eq!(
            defending_item(Some(unit([Some(hidden), Some(shield)])), false)
                .unwrap()
                .class,
            4
        );
        assert_eq!(
            weapon(Some(unit([Some(hidden), Some(shield)])), false, None),
            (13, false)
        );
        assert!(defending_item(Some(unit([None, None])), false).is_none());
        assert!(defending_item(Some(unit([Some(sword), None])), true).is_none());
    }
    #[test]
    fn installed_weapon_and_material_rows_preserve_the_shipped_sword_clang_and_chest_kits() {
        let data = bf::wow_data_or_skip!();
        let mut chain = bf::open_chain(&data).expect("open chain");
        let mats = bf::load_material_catalog(&mut chain).expect("Material.dbc");
        let impacts = bf::load_weapon_impact_catalog(&mut chain).expect("WeaponImpactSounds.dbc");
        let row = impacts.get(7, true).expect("metal 1H sword");
        let item = |class, material| WeaponFacts {
            class,
            subclass: 0,
            material,
            disarmed: false,
        };
        assert_eq!(
            row.impact[defense_slot(item(2, 1), Some(&mats))],
            1002,
            "metal parry"
        );
        assert_eq!(
            row.impact[defense_slot(item(2, 2), Some(&mats))],
            1001,
            "wood parry"
        );
        assert_eq!(
            row.impact[defense_slot(item(4, 6), Some(&mats))],
            3263,
            "plate shield"
        );
        assert_eq!(
            row.impact[defense_slot(item(4, 8), Some(&mats))],
            3262,
            "leather shield"
        );
        assert_eq!(
            row.impact[defense_slot(item(4, 0), Some(&mats))],
            3262,
            "unknown material"
        );
        assert_eq!(
            row.impact[mats.armor_impact_slot(6) as usize],
            147,
            "plate chest"
        );
        assert_eq!(
            row.impact[mats.armor_impact_slot(5) as usize],
            145,
            "chain chest"
        );
        assert_eq!(
            row.impact[mats.armor_impact_slot(7) as usize],
            143,
            "cloth chest"
        );
        assert_eq!(
            row.crit[mats.armor_impact_slot(6) as usize],
            148,
            "critical plate chest"
        );
    }
}
