//! Source combat cue decisions, fixed benilla 03b99f4 sound/combat.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Hosts supply accepted results and actual animation crossings; no attack clock lives here.
use anyhow::Result;
use benilla_formats as bf;

#[derive(Clone, Debug)]
pub struct CombatAnimationEvent {
    pub attacker: u64,
    pub instance: u64,
    pub ident: [u8; 4],
    pub position: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImpactKind {
    Melee,
    Spell,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CombatHand {
    Main,
    Off,
}
/// Receipt of an accepted result at an actual M2 contact crossing. This is not
/// another hit or animation clock; missing source facts remain explicit.
#[derive(Clone, Copy, Debug)]
pub struct VictimImpact {
    pub victim: u64,
    pub critical: Option<bool>,
    pub kind: ImpactKind,
    pub source_hand: Option<CombatHand>,
    pub source_position: [f32; 3],
}
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct CreatureSounds {
    pub aggro: u32,
    pub death: u32,
    pub impact_type: u32,
    pub exertion: [u32; 2],
    pub injury: [u32; 3],
    pub custom_attack: [u32; 4],
}
impl CreatureSounds {
    pub fn from_voice(v: &bf::CreatureVoice) -> Self {
        Self {
            aggro: v.aggro,
            death: v.death,
            impact_type: v.impact_type,
            exertion: v.exertion,
            injury: v.injury,
            custom_attack: v.custom_attack,
        }
    }
    pub fn kit_ids(self) -> impl Iterator<Item = u32> {
        [self.aggro, self.death]
            .into_iter()
            .chain(self.exertion)
            .chain(self.injury)
            .chain(self.custom_attack)
            .filter(|&v| v != 0)
    }
}
#[derive(Clone, Copy)]
pub struct WeaponFacts {
    pub class: u32,
    pub subclass: u32,
    pub material: u32,
    pub disarmed: bool,
}
#[derive(Clone, Copy)]
pub struct WeaponRoute {
    pub swing: [u32; 2],
    pub impact: [[u32; 10]; 2],
    pub miss: u32,
}
pub struct CombatCatalog {
    swings: bf::WeaponSwingCatalog,
    impacts: bf::WeaponImpactCatalog,
    materials: bf::MaterialCatalog,
    subclasses: bf::ItemSubClassCatalog,
}
impl CombatCatalog {
    pub fn load(chain: &mut bf::Chain) -> Result<Self> {
        Ok(Self {
            swings: bf::load_weapon_swing_catalog(chain)?,
            impacts: bf::load_weapon_impact_catalog(chain)?,
            materials: bf::load_material_catalog(chain)?,
            subclasses: bf::load_item_sub_classes(chain)?,
        })
    }
    pub fn weapon(&self, hand: Option<WeaponFacts>) -> WeaponRoute {
        let hand = hand.filter(|h| !h.disarmed);
        let subclass = hand.filter(|h| h.class == 2).map_or(13, |h| h.subclass);
        let metal = hand
            .filter(|h| h.class == 2)
            .is_some_and(|h| self.materials.is_metal(h.material));
        let weight = match hand {
            None => Some(0),
            Some(h) if h.class == 2 => self.subclasses.weapon_swing_size(2, h.subclass),
            _ => None,
        };
        let swing = [false, true].map(|critical| {
            weight
                .and_then(|w| self.swings.kit(w, critical))
                .unwrap_or(0)
        });
        let impact = self
            .impacts
            .get(subclass, metal)
            .map_or([[0; 10]; 2], |r| [r.impact, r.crit]);
        WeaponRoute {
            swing,
            impact,
            miss: if [1, 5, 6, 8, 10, 17].contains(&subclass) {
                7081
            } else {
                7080
            },
        }
    }
    pub fn player_impact_slot(&self, chest_material: Option<u32>) -> usize {
        chest_material.map_or(bf::impact_slot::FLESH, |m| {
            self.materials.armor_impact_slot(m) as usize
        })
    }
}
pub fn creature_impact_slot(kind: u32) -> usize {
    match kind {
        1 => bf::impact_slot::STONE,
        2 => bf::impact_slot::WOOD,
        3 => bf::impact_slot::ETHEREAL,
        _ => bf::impact_slot::FLESH,
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Cue {
    pub kit: u32,
    pub position: [f32; 3],
    pub bus: u8,
    pub volume_mult: f32,
}
impl Cue {
    pub fn new(kit: u32, position: [f32; 3], bus: u8) -> Self {
        Self {
            kit,
            position,
            bus,
            volume_mult: 1.,
        }
    }
}
/// The source cap table's occupied combat lanes; category/budget ownership stays in output.
pub fn bus_cap(bus: u8) -> usize {
    match bus {
        5 | 8 | 11 => 1,
        6 | 7 | 12 => 2,
        10 => 4,
        _ => usize::MAX,
    }
}
pub fn chance(threshold: u32, rng: &mut u32) -> bool {
    ((101u64 * u64::from(super::variation::random_word(rng))) >> 32) as u32 <= threshold
}
pub fn exertion(
    voice: CreatureSounds,
    player: bool,
    critical: bool,
    position: [f32; 3],
    rng: &mut u32,
) -> Option<Cue> {
    if !critical && !chance(if player { 35 } else { 70 }, rng) {
        return None;
    }
    let kit = voice.exertion[usize::from(critical)];
    (kit != 0).then(|| Cue::new(kit, position, 5))
}
pub fn injury(
    voice: CreatureSounds,
    player: bool,
    local_player: bool,
    critical: bool,
    crushing: bool,
    position: [f32; 3],
    rng: &mut u32,
) -> Option<Cue> {
    if !critical && !crushing && !chance(if player { 30 } else { 60 }, rng) {
        return None;
    }
    let kit = voice.injury[if crushing { 2 } else { usize::from(critical) }];
    (kit != 0).then(|| Cue::new(kit, position, if local_player { 8 } else { 7 }))
}
pub fn swing(
    route: WeaponRoute,
    connected: bool,
    critical: bool,
    position: [f32; 3],
) -> Option<Cue> {
    let kit = if connected {
        route.swing[usize::from(critical)]
    } else {
        route.miss
    };
    (kit != 0).then(|| Cue::new(kit, position, if connected { 6 } else { 0 }))
}
/// Natural $AHn replaces generic weapon contact, including an authored zero column.
pub fn impact(
    route: WeaponRoute,
    attacker: CreatureSounds,
    ident: [u8; 4],
    victim_slot: usize,
    critical: bool,
    position: [f32; 3],
) -> Option<Cue> {
    let kit = match &ident {
        b"$AH0" | b"$AH1" | b"$AH2" | b"$AH3" => {
            attacker.custom_attack[usize::from(ident[3] - b'0')]
        }
        b"$CAH" => route.impact[usize::from(critical)][victim_slot.min(9)],
        _ => return None,
    };
    (kit != 0).then(|| Cue::new(kit, position, 10))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn natural_contact_replaces_generic_and_silent_column_stays_silent() {
        let route = WeaponRoute {
            swing: [2, 3],
            impact: [[9; 10]; 2],
            miss: 7080,
        };
        let voice = CreatureSounds {
            custom_attack: [11, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(
            impact(route, voice, *b"$AH0", 0, false, [0.; 3])
                .unwrap()
                .kit,
            11
        );
        assert!(impact(route, voice, *b"$AH1", 0, false, [0.; 3]).is_none());
        assert_eq!(
            impact(route, voice, *b"$CAH", 8, false, [0.; 3])
                .unwrap()
                .kit,
            9
        );
        assert_eq!(swing(route, false, false, [0.; 3]).unwrap().kit, 7080);
    }
    #[test]
    fn critical_wound_does_not_roll_or_fallback_and_local_lane_is_separate() {
        let mut rng = 42;
        let voice = CreatureSounds {
            injury: [10, 0, 12],
            ..Default::default()
        };
        assert!(injury(voice, true, true, true, false, [0.; 3], &mut rng).is_none());
        assert_eq!(rng, 42);
        assert_eq!(
            injury(voice, true, true, false, true, [0.; 3], &mut rng)
                .unwrap()
                .bus,
            8
        );
    }
}
