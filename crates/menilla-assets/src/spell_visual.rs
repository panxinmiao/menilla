//! Prepared Spell -> SpellVisual -> kit facts shared by animation, FX and audio.
//! Source: pinned benilla creature_anim/spell_visual.rs and entities/dest_fx.rs.
//! This module resolves authored data only; hosts supply cast edges, owners,
//! targets and weapon facts. It owns no gameplay state, clocks or output device.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{Context, Result};
use benilla_formats::{
    self as bf, Chain, SpellCatalog, SpellRadiusCatalog, SpellVisualCatalog, VisualStages,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// Keep the established FX Worker enum order, including its last shard lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpellVisualStage {
    Precast,
    Cast,
    Impact,
    State,
    Channel,
    Missile,
    Area,
    Shard,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectBinding {
    pub stage: SpellVisualStage,
    pub attachment: u16,
    pub effect_id: u32,
    pub path: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellSounds {
    pub precast: Option<u32>,
    pub cast: Option<u32>,
    pub impact: Option<u32>,
    pub state: Option<u32>,
    pub channel: Option<u32>,
    pub missile: Option<u32>,
    pub area: Option<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CharProcDefinition {
    pub ty: i32,
    pub params: [f32; 4],
}
impl CharProcDefinition {
    fn source(self) -> bf::CharProc {
        bf::CharProc {
            ty: self.ty,
            params: self.params,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KitDefinition {
    pub stage: SpellVisualStage,
    pub id: u32,
    /// Stand (0) is a real animation; negative source values alone are absent.
    pub animation_id: Option<u16>,
    pub sound: Option<u32>,
    pub shake: Option<u32>,
    pub effects: Vec<EffectBinding>,
    pub char_proc_slots: [Option<CharProcDefinition>; bf::KIT_CHAR_PROCS],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationIntent {
    Play(u16),
    Wound,
    Recompute(u16),
}
impl KitDefinition {
    /// Only source hold/pin/release gates ask for an animation above Stand.
    pub fn positive_anim(&self) -> Option<u16> {
        self.animation_id.filter(|&id| id > 0)
    }
    /// Source play_kit: state compares the id, wound ids use the wound lane,
    /// and every other nonnegative id (including Stand) plays as a one-shot.
    /// DynamicObject's area kit never calls the unit animation dispatcher.
    pub fn animation_intent(&self) -> Option<AnimationIntent> {
        if matches!(
            self.stage,
            SpellVisualStage::Area | SpellVisualStage::Missile | SpellVisualStage::Shard
        ) {
            return None;
        }
        let id = self.animation_id?;
        Some(if self.stage == SpellVisualStage::State {
            AnimationIntent::Recompute(id)
        } else if (8..=10).contains(&id) {
            AnimationIntent::Wound
        } else {
            AnimationIntent::Play(id)
        })
    }
    pub fn char_procs(&self) -> impl Iterator<Item = bf::CharProc> + '_ {
        self.char_proc_slots
            .iter()
            .flatten()
            .copied()
            .map(CharProcDefinition::source)
    }
    pub fn chain_proc(&self) -> Option<bf::ChainProc> {
        self.char_procs().find_map(|p| p.as_chain())
    }
    pub fn trail_proc(&self) -> Option<bf::TrailProc> {
        self.char_procs().find_map(|p| p.as_weapon_trail())
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShardDefinition {
    pub path: String,
    pub rate: f32,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SpellVisualDefinition {
    pub spell_id: u32,
    /// The spell's own visual id. Weapon fallback never rewrites its identity.
    pub visual_id: u32,
    pub weapon_visual: Option<u32>,
    pub has_visual: bool,
    pub speed: f32,
    pub source_radius: f32,
    pub channeled: bool,
    #[serde(default)]
    pub root_aura: bool,
    /// Source row references, including an id whose kit row is unavailable:
    /// precast, cast, impact, state, channel, then DynamicObject area kit.
    pub kit_ids: [u32; 6],
    pub kits: Vec<KitDefinition>,
    /// Kit slots retain file order, followed by Missile then Area model lanes.
    pub bindings: Vec<EffectBinding>,
    pub sounds: SpellSounds,
    pub missile_effect_id: u32,
    pub missile_path: Option<String>,
    pub missile_attach_index: u32,
    pub missile_attach: Option<u16>,
    pub missile_gate: u32,
    pub area_effect_id: u32,
    pub area_gate: u32,
    pub flags: u32,
    pub strike_sound: Option<u32>,
    pub shard: Option<ShardDefinition>,
}
impl SpellVisualDefinition {
    pub fn kit_id(&self, stage: SpellVisualStage) -> u32 {
        match stage {
            SpellVisualStage::Precast => self.kit_ids[0],
            SpellVisualStage::Cast => self.kit_ids[1],
            SpellVisualStage::Impact => self.kit_ids[2],
            SpellVisualStage::State => self.kit_ids[3],
            SpellVisualStage::Channel => self.kit_ids[4],
            SpellVisualStage::Area => self.kit_ids[5],
            SpellVisualStage::Missile | SpellVisualStage::Shard => 0,
        }
    }
    pub fn kit(&self, stage: SpellVisualStage) -> Option<&KitDefinition> {
        self.kits.iter().find(|kit| kit.stage == stage)
    }
    pub fn precast_animation(&self) -> Option<u16> {
        self.kit(SpellVisualStage::Precast)?.positive_anim()
    }
    pub fn cast_animation(&self) -> Option<u16> {
        self.kit(SpellVisualStage::Cast)?.positive_anim()
    }
    pub fn channel_animation(&self) -> Option<u16> {
        self.kit(SpellVisualStage::Channel)?.positive_anim()
    }
    pub fn source_metadata(&self) -> serde_json::Value {
        if !self.has_visual {
            return serde_json::json!({"spell_id":self.spell_id,"visual_id":self.visual_id,"native_visual":"none"});
        }
        serde_json::json!({"spell_id":self.spell_id,"visual_id":self.visual_id,
            "dbc_speed":self.speed,"missile_effect_id":self.missile_effect_id,"missile_path":self.missile_path,
            "cast_kit":self.kit_id(SpellVisualStage::Cast),
            "impact_kit":self.kit_id(SpellVisualStage::Impact),"cast_animation":self.cast_animation()})
    }
}

/// Catalog ownership is explicit: one source snapshot can share these immutable
/// definitions across loader Workers and Native/Web audio consumers.
pub struct SourceSpellCatalog {
    spells: SpellCatalog,
    visuals: SpellVisualCatalog,
    radii: SpellRadiusCatalog,
    definitions: Mutex<HashMap<(u32, Option<u32>), Arc<SpellVisualDefinition>>>,
    visual_definitions: Mutex<HashMap<u32, Arc<SpellVisualDefinition>>>,
}
impl SourceSpellCatalog {
    pub fn load(chain: &mut Chain) -> Result<Self> {
        Ok(Self::from_catalogs(
            bf::load_spell_catalog(chain)?,
            bf::load_spell_visual_catalog(chain)?,
            bf::load_spell_radii(chain)?,
        ))
    }
    pub fn from_catalogs(
        spells: SpellCatalog,
        visuals: SpellVisualCatalog,
        radii: SpellRadiusCatalog,
    ) -> Self {
        Self {
            spells,
            visuals,
            radii,
            definitions: Default::default(),
            visual_definitions: Default::default(),
        }
    }
    pub fn spells(&self) -> &SpellCatalog {
        &self.spells
    }
    pub fn visuals(&self) -> &SpellVisualCatalog {
        &self.visuals
    }
    pub fn resolve(
        &self,
        spell_id: u32,
        weapon_visual: Option<u32>,
    ) -> Result<Arc<SpellVisualDefinition>> {
        let mut cache = self
            .definitions
            .lock()
            .expect("source spell definitions poisoned");
        if let Some(definition) = cache.get(&(spell_id, weapon_visual)) {
            return Ok(definition.clone());
        }
        let definition = Arc::new(resolve_borrowed(
            &self.spells,
            &self.visuals,
            &self.radii,
            spell_id,
            weapon_visual,
        )?);
        cache.insert((spell_id, weapon_visual), definition.clone());
        Ok(definition)
    }
    /// A raw ItemDisplayInfo/kit preview visual, without inventing a spell row.
    pub fn resolve_visual(&self, visual_id: u32) -> Result<Arc<SpellVisualDefinition>> {
        let mut cache = self
            .visual_definitions
            .lock()
            .expect("source visual definitions poisoned");
        if let Some(definition) = cache.get(&visual_id) {
            return Ok(definition.clone());
        }
        let stages = self
            .visuals
            .stages(visual_id)
            .copied()
            .with_context(|| format!("missing SpellVisual {visual_id}"))?;
        let definition = Arc::new(prepare(
            &self.visuals,
            0,
            visual_id,
            None,
            Some(stages),
            0.,
            0.,
            false,
        ));
        cache.insert(visual_id, definition.clone());
        Ok(definition)
    }
}

/// Native session adapter: borrow the unique immutable DBC owners rather than
/// loading another catalog. The existing cached resolver uses this same route.
pub fn resolve_borrowed(
    spells: &SpellCatalog,
    visuals: &SpellVisualCatalog,
    radii: &SpellRadiusCatalog,
    spell_id: u32,
    weapon_visual: Option<u32>,
) -> Result<SpellVisualDefinition> {
    let spell = spells
        .get(spell_id)
        .with_context(|| format!("missing spell {spell_id}"))?;
    let own = visuals.stages(spell.visual).copied();
    let fallback = spell.ranged_slot().then_some(weapon_visual).flatten();
    let stages = match fallback.and_then(|id| visuals.stages(id)) {
        Some(weapon) => Some(own.unwrap_or_default().merged_over_weapon(weapon)),
        None => own,
    };
    if spell.visual != 0 && stages.is_none() {
        anyhow::bail!("missing SpellVisual {} for spell {spell_id}", spell.visual);
    }
    let radius = spell
        .effect_radius_index
        .iter()
        .filter_map(|id| radii.get(*id))
        .map(|r| r.radius)
        .fold(0., f32::max);
    let mut definition = prepare(
        visuals,
        spell_id,
        spell.visual,
        fallback,
        stages,
        spell.speed,
        radius,
        spell.tooltip_channeled(),
    );
    definition.root_aura = spell.effect_apply_aura.contains(&26);
    Ok(definition)
}

/// Raw server kit pushes use the same authored attachment and char-proc decoder.
pub fn kit_borrowed(
    visuals: &SpellVisualCatalog,
    id: u32,
    stage: SpellVisualStage,
) -> Option<KitDefinition> {
    let source = visuals.kit(id)?;
    Some(KitDefinition {
        stage,
        id,
        animation_id: source.anim_id,
        sound: source.sound,
        shake: source.shake,
        effects: source
            .effects()
            .filter_map(|(attachment, effect_id)| {
                Some(EffectBinding {
                    stage,
                    attachment,
                    effect_id,
                    path: visuals.effect_path(effect_id)?.to_owned(),
                })
            })
            .collect(),
        char_proc_slots: source.char_proc_slots.map(|p| {
            p.map(|p| CharProcDefinition {
                ty: p.ty,
                params: p.params,
            })
        }),
    })
}

const SHARD_MODELS: [&str; 7] = [
    "Spells\\Blizzard_Impact_Base.mdx",
    "Spells\\RainOfFire_Impact_Base.mdx",
    "Spells\\CallLightning_Impact.mdx",
    "Spells\\FlamestrikeSmall_Impact_Base.mdx",
    "Spells\\DeathAndDecay_Area_Base.mdx",
    "Spells\\ArcaneShot_Area.mdx",
    "Spells\\StarShards_Impact_Base.mdx",
];
fn prepare(
    visuals: &SpellVisualCatalog,
    spell_id: u32,
    visual_id: u32,
    weapon_visual: Option<u32>,
    stages: Option<VisualStages>,
    speed: f32,
    source_radius: f32,
    channeled: bool,
) -> SpellVisualDefinition {
    let has_visual = stages.is_some();
    let stages = stages.unwrap_or_default();
    let mut bindings = Vec::new();
    let kits: Vec<_> = [
        (SpellVisualStage::Precast, stages.precast),
        (SpellVisualStage::Cast, stages.cast),
        (SpellVisualStage::Impact, stages.impact),
        (SpellVisualStage::State, stages.state),
        (SpellVisualStage::Channel, stages.channel),
    ]
    .into_iter()
    .chain([(SpellVisualStage::Area, stages.area_kit)])
    .filter_map(|(stage, id)| {
        if id == 0 {
            return None;
        }
        let kit = kit_borrowed(visuals, id, stage)?;
        // DynamicObject area attaches its area_effect, not the kit's unit slots.
        if stage != SpellVisualStage::Area {
            bindings.extend(kit.effects.iter().cloned());
        }
        Some(kit)
    })
    .collect();
    let sound = |stage| {
        kits.iter()
            .find(|kit| kit.stage == stage)
            .and_then(|kit| kit.sound)
    };
    let sounds = SpellSounds {
        precast: sound(SpellVisualStage::Precast),
        cast: sound(SpellVisualStage::Cast),
        impact: sound(SpellVisualStage::Impact),
        state: sound(SpellVisualStage::State),
        channel: sound(SpellVisualStage::Channel),
        missile: stages.missile_sound,
        area: sound(SpellVisualStage::Area),
    };
    for (stage, effect_id) in [
        (SpellVisualStage::Missile, stages.missile_model),
        (SpellVisualStage::Area, stages.area_effect),
    ] {
        if let Some(path) = visuals.effect_path(effect_id) {
            bindings.push(EffectBinding {
                stage,
                attachment: bf::WORLD_EFFECT_TAG,
                effect_id,
                path: path.to_owned(),
            });
        }
    }
    let shard = visuals
        .kit(stages.area_kit)
        .and_then(|kit| kit.char_procs().find(|p| p.ty == 9))
        .map(|proc| {
            let index = (proc.small_int(0) as usize).min(SHARD_MODELS.len() - 1);
            ShardDefinition {
                path: SHARD_MODELS[index].to_owned(),
                rate: proc.params[1],
            }
        });
    SpellVisualDefinition {
        spell_id,
        visual_id,
        weapon_visual,
        has_visual,
        speed,
        source_radius,
        channeled,
        root_aura: false,
        kit_ids: [
            stages.precast,
            stages.cast,
            stages.impact,
            stages.state,
            stages.channel,
            stages.area_kit,
        ],
        kits,
        bindings,
        sounds,
        missile_effect_id: stages.missile_model,
        missile_path: visuals.effect_path(stages.missile_model).map(str::to_owned),
        missile_attach_index: stages.missile_attach,
        missile_attach: bf::MISSILE_ATTACH_TABLE
            .get(stages.missile_attach as usize)
            .copied(),
        missile_gate: stages.missile_gate,
        area_effect_id: stages.area_effect,
        area_gate: stages.area_gate,
        flags: stages.flags,
        strike_sound: stages.strike_sound,
        shard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bf::{SpellDisplay, VisualKit};

    fn catalog(
        spells: HashMap<u32, SpellDisplay>,
        stages: HashMap<u32, VisualStages>,
        kits: HashMap<u32, VisualKit>,
    ) -> SourceSpellCatalog {
        let paths = [
            (101, "Spells\\Head.mdx"),
            (102, "Spells\\Chest.mdx"),
            (103, "Spells\\Base.mdx"),
            (104, "Spells\\World.mdx"),
            (105, "Spells\\Missile.mdx"),
            (106, "Spells\\Area.mdx"),
        ]
        .into_iter()
        .map(|(id, path)| (id, path.to_owned()))
        .collect();
        SourceSpellCatalog::from_catalogs(
            SpellCatalog::from_displays(spells),
            SpellVisualCatalog::from_tables_with_paths(stages, kits, paths),
            SpellRadiusCatalog::default(),
        )
    }

    #[test]
    fn stage_actions_distinguish_stand_wound_and_state_recompute() {
        // Source 0x60f366 / 0x60f3ad: Stand must not become "missing", and a
        // state kit compares its animation even when that id is a wound id.
        let definitions = catalog(
            HashMap::from([(
                1,
                SpellDisplay {
                    visual: 1,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                1,
                VisualStages {
                    precast: 10,
                    cast: 11,
                    impact: 12,
                    state: 12,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    10,
                    VisualKit {
                        anim_id: Some(0),
                        ..Default::default()
                    },
                ),
                (
                    11,
                    VisualKit {
                        anim_id: Some(52),
                        ..Default::default()
                    },
                ),
                (
                    12,
                    VisualKit {
                        anim_id: Some(8),
                        ..Default::default()
                    },
                ),
            ]),
        );
        let definition = definitions.resolve(1, None).unwrap();
        assert_eq!(definition.precast_animation(), None, "hold rejects Stand");
        assert_eq!(
            definition
                .kit(SpellVisualStage::Precast)
                .unwrap()
                .animation_intent(),
            Some(AnimationIntent::Play(0))
        );
        assert_eq!(
            definition
                .kit(SpellVisualStage::Impact)
                .unwrap()
                .animation_intent(),
            Some(AnimationIntent::Wound)
        );
        assert_eq!(
            definition
                .kit(SpellVisualStage::State)
                .unwrap()
                .animation_intent(),
            Some(AnimationIntent::Recompute(8))
        );
        assert_eq!(definition.cast_animation(), Some(52));
    }

    #[test]
    fn weapon_fallback_is_ranged_only_and_keeps_source_slot_and_stage_order() {
        let mut weapon_cast = VisualKit {
            anim_id: Some(18),
            sound: Some(700),
            world_effect: Some(104),
            ..Default::default()
        };
        weapon_cast.effect_slots[0] = Some(101);
        weapon_cast.effect_slots[1] = Some(102);
        let definitions = catalog(
            HashMap::from([
                (
                    1,
                    SpellDisplay {
                        visual: 1,
                        attributes: 2,
                        ..Default::default()
                    },
                ),
                (
                    2,
                    SpellDisplay {
                        visual: 1,
                        ..Default::default()
                    },
                ),
                (
                    75,
                    SpellDisplay {
                        attributes: 2,
                        ..Default::default()
                    },
                ),
            ]),
            HashMap::from([
                (
                    1,
                    VisualStages {
                        impact: 12,
                        state: 13,
                        ..Default::default()
                    },
                ),
                (
                    2,
                    VisualStages {
                        precast: 10,
                        cast: 11,
                        impact: 99,
                        state: 99,
                        channel: 99,
                        missile_gate: 7,
                        missile_model: 105,
                        area_effect: 106,
                        area_kit: 99,
                        ..Default::default()
                    },
                ),
            ]),
            HashMap::from([
                (
                    10,
                    VisualKit {
                        sound: Some(600),
                        ..Default::default()
                    },
                ),
                (11, weapon_cast),
                (
                    12,
                    VisualKit {
                        sound: Some(800),
                        world_effect: Some(103),
                        ..Default::default()
                    },
                ),
                (
                    13,
                    VisualKit {
                        sound: Some(900),
                        ..Default::default()
                    },
                ),
            ]),
        );
        let ranged = definitions.resolve(1, Some(2)).unwrap();
        assert_eq!(
            ranged.sounds,
            SpellSounds {
                precast: Some(600),
                cast: Some(700),
                impact: Some(800),
                state: Some(900),
                ..Default::default()
            }
        );
        assert_eq!(
            ranged
                .bindings
                .iter()
                .map(|b| (b.stage, b.attachment, b.effect_id))
                .collect::<Vec<_>>(),
            vec![
                (SpellVisualStage::Cast, bf::KIT_SLOT_TAGS[0], 101),
                (SpellVisualStage::Cast, bf::KIT_SLOT_TAGS[1], 102),
                (SpellVisualStage::Cast, bf::WORLD_EFFECT_TAG, 104),
                (SpellVisualStage::Impact, bf::WORLD_EFFECT_TAG, 103),
                (SpellVisualStage::Missile, bf::WORLD_EFFECT_TAG, 105),
            ]
        );
        assert_eq!(
            ranged.missile_gate, 1,
            "source carries a literal gate, not weapon value 7"
        );
        assert_eq!(
            ranged.area_effect_id, 0,
            "destination fields are never borrowed"
        );
        assert_eq!(ranged.sounds.channel, None, "channel is never borrowed");
        assert_eq!(
            definitions.resolve(2, Some(2)).unwrap().cast_animation(),
            None,
            "ordinary spells never consult weapon fallback"
        );
        assert_eq!(
            definitions.resolve(75, Some(2)).unwrap().cast_animation(),
            Some(18),
            "a basic shot with no own row still borrows its weapon"
        );
        assert!(
            Arc::ptr_eq(&ranged, &definitions.resolve(1, Some(2)).unwrap()),
            "consumers share one immutable prepared definition"
        );
    }

    #[test]
    fn first_shard_proc_uses_source_clamp_and_invalid_missile_ordinal_has_no_bone_tag() {
        let definitions = catalog(
            HashMap::new(),
            HashMap::from([(
                1,
                VisualStages {
                    area_kit: 10,
                    missile_attach: 999,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                10,
                VisualKit {
                    char_proc_slots: [
                        Some(bf::CharProc {
                            ty: 9,
                            params: [200., 0.75, 0., 0.],
                        }),
                        Some(bf::CharProc {
                            ty: 9,
                            params: [0., 99., 0., 0.],
                        }),
                        None,
                        None,
                    ],
                    ..Default::default()
                },
            )]),
        );
        let definition = definitions.resolve_visual(1).unwrap();
        let shard = definition.shard.as_ref().unwrap();
        assert_eq!(shard.path, "Spells\\StarShards_Impact_Base.mdx");
        assert_eq!(shard.rate, 0.75, "first type-9 slot owns the emitter");
        assert_eq!(
            definition.missile_attach, None,
            "out-of-table tag aims at base; never fabricate 0xf"
        );
    }
}
