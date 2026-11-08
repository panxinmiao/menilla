//! Pinned631 DynamicObject Initialize/Destroy and type-9 shard host.
//! This adapter is staged separately until the native candidate is frozen.
//! Canonical descriptors remain with ObjectWorld; only actual anchor identities
//! and the source Initialize snapshot are retained here.
use super::super::dynamic_object::{DynamicObjects, Owners};
use super::*;
#[derive(Clone)]
pub struct DynamicFrame {
    pub owner: RenderOwner,
    pub position: Vec3,
    pub facing: f32,
    pub radius: f32,
    pub definition: Option<Arc<SpellVisualDefinition>>,
}
#[derive(Clone, Debug)]
pub enum DynamicEdge {
    WarmModel(String),
    AreaBegin {
        owner: RenderOwner,
        spell: u32,
        binding: EffectBinding,
        placement: Mat4,
    },
    AreaEnd(RenderOwner),
    AreaMove {
        owner: RenderOwner,
        placement: Mat4,
    },
    SoundBegin {
        owner: RenderOwner,
        spell: u32,
        kit: u32,
        position: Vec3,
    },
    /// Source AUBlizzardObject destruction fades the area loop over three seconds.
    SoundMove {
        owner: RenderOwner,
        position: Vec3,
    },
    SoundEnd {
        owner: RenderOwner,
        fade_seconds: f32,
    },
    Shard {
        spell: u32,
        binding: EffectBinding,
        placement: Mat4,
    },
}
#[derive(Default)]
pub struct DynamicBindings {
    owners: Owners<RenderOwner>,
    emitters: DynamicObjects<RenderOwner, (u32, EffectBinding)>,
    sounds: BTreeSet<RenderOwner>,
    areas: BTreeSet<RenderOwner>,
}
impl DynamicBindings {
    pub fn clear(&mut self) {
        self.owners.clear();
        self.emitters.clear();
        self.sounds.clear();
        self.areas.clear();
    }
    pub fn release_guid(&mut self, guid: u64) -> Vec<DynamicEdge> {
        let ended = self.owners.forget_where(|o| o.guid == guid);
        let mut out = Vec::new();
        for owner in ended {
            if self.areas.remove(&owner) {
                out.push(DynamicEdge::AreaEnd(owner));
            }
            if self.sounds.remove(&owner) {
                out.push(DynamicEdge::SoundEnd {
                    owner,
                    fade_seconds: 3.,
                });
            }
        }
        self.emitters.retain(|o| o.guid != guid);
        out
    }
    /// Call once for actual active DynamicObject allocations, never inferred
    /// from cast success or a spell's duration. Missing visuals remain invisible.
    pub fn frame(
        &mut self,
        facts: &[DynamicFrame],
        effect_level: Option<i32>,
        dt: f32,
    ) -> Vec<DynamicEdge> {
        let changes = self.owners.sync(facts.iter().map(|f| f.owner));
        let mut out = Vec::new();
        for owner in changes.ended {
            if self.areas.remove(&owner) {
                out.push(DynamicEdge::AreaEnd(owner));
            }
            if self.sounds.remove(&owner) {
                out.push(DynamicEdge::SoundEnd {
                    owner,
                    fade_seconds: 3.,
                });
            }
        }
        self.emitters
            .retain(|o| facts.iter().any(|f| f.owner == *o));
        for owner in changes.begun {
            let Some(f) = facts.iter().find(|f| f.owner == owner) else {
                continue;
            };
            let Some(d) = &f.definition else { continue };
            if d.area_gate != 0 && d.area_effect_id != 0 {
                if let Some(binding) = d.bindings.iter().find(|b| b.stage == Stage::Area) {
                    self.areas.insert(owner);
                    out.push(DynamicEdge::AreaBegin {
                        owner,
                        spell: d.spell_id,
                        binding: binding.clone(),
                        placement: Mat4::from_rotation_translation(
                            Quat::from_rotation_y(f.facing),
                            f.position,
                        ),
                    });
                }
            }
            if let Some(shard) = &d.shard {
                out.push(DynamicEdge::WarmModel(shard.path.clone()));
                let binding = EffectBinding {
                    stage: Stage::Shard,
                    attachment: benilla_formats::WORLD_EFFECT_TAG,
                    effect_id: 0,
                    path: shard.path.clone(),
                };
                self.emitters.begin(
                    owner,
                    owner.allocation,
                    (d.spell_id, binding),
                    f.radius,
                    shard.rate,
                    effect_level.unwrap_or(2),
                );
            }
            if let Some(kit) = d.kit(Stage::Area).and_then(|k| k.sound) {
                self.sounds.insert(owner);
                out.push(DynamicEdge::SoundBegin {
                    owner,
                    spell: d.spell_id,
                    kit,
                    position: f.position,
                });
            }
        }
        for f in facts {
            if self.areas.contains(&f.owner) {
                out.push(DynamicEdge::AreaMove {
                    owner: f.owner,
                    placement: Mat4::from_rotation_translation(
                        Quat::from_rotation_y(f.facing),
                        f.position,
                    ),
                });
            }
            if self.sounds.contains(&f.owner) {
                out.push(DynamicEdge::SoundMove {
                    owner: f.owner,
                    position: f.position,
                });
            }
            for shard in self.emitters.step(&f.owner, f.position, dt) {
                out.push(DynamicEdge::Shard {
                    spell: shard.model.0,
                    binding: shard.model.1,
                    placement: Mat4::from_translation(shard.position),
                });
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn facts(owner: RenderOwner) -> DynamicFrame {
        DynamicFrame {
            owner,
            position: Vec3::Y,
            facing: 1.,
            radius: 8.,
            definition: Some(Arc::new(SpellVisualDefinition {
                spell_id: 10,
                area_gate: 1,
                area_effect_id: 3,
                bindings: vec![EffectBinding {
                    stage: Stage::Area,
                    attachment: benilla_formats::WORLD_EFFECT_TAG,
                    effect_id: 3,
                    path: "Spells\\Area.mdx".into(),
                }],
                shard: Some(menilla_assets::spell_visual::ShardDefinition {
                    path: "Spells\\Shard.mdx".into(),
                    rate: 10.,
                }),
                kits: vec![KitDefinition {
                    stage: Stage::Area,
                    id: 4,
                    animation_id: None,
                    sound: Some(7),
                    shake: None,
                    effects: vec![],
                    char_proc_slots: [None; 4],
                }],
                ..Default::default()
            })),
        }
    }
    #[test]
    fn initialize_snapshots_quality_radius_and_never_restarts_a_recurring_anchor() {
        let owner = (Owner {
            guid: 1,
            allocation: 2,
        })
        .unbound();
        let mut r = DynamicBindings::default();
        let mut f = facts(owner);
        let first = r.frame(&[f.clone()], Some(0), 1.);
        assert_eq!(
            first
                .iter()
                .filter(|e| matches!(e, DynamicEdge::AreaBegin { .. }))
                .count(),
            1
        );
        let births: Vec<_> = first
            .iter()
            .filter_map(|e| {
                if let DynamicEdge::Shard { placement, .. } = e {
                    Some(placement.w_axis.truncate())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(births.len(), 3);
        assert!(births.iter().all(|p| (p - Vec3::Y).length() <= 8.));
        f.radius = 100.;
        f.definition
            .as_mut()
            .map(|d| Arc::make_mut(d).shard.as_mut().unwrap().rate = 100.);
        let next = r.frame(&[f], Some(2), 1.);
        assert_eq!(
            next.iter()
                .filter(|e| matches!(e, DynamicEdge::Shard { .. }))
                .count(),
            3,
            "Initialize quality/rate are retained for this actual allocation"
        );
        assert!(next.iter().all(|e| !matches!(
            e,
            DynamicEdge::AreaBegin { .. } | DynamicEdge::SoundBegin { .. }
        )));
        let end = r.frame(&[], Some(2), 1.);
        assert!(
            end.iter()
                .any(|e| matches!(e,DynamicEdge::AreaEnd(o) if *o==owner))
        );
        assert!(
            end.iter()
                .any(|e| matches!(e,DynamicEdge::SoundEnd{owner:o,fade_seconds:3.} if *o==owner))
        );
        assert!(
            end.iter().all(|e| !matches!(e, DynamicEdge::Shard { .. })),
            "destruction stops births; prior shard entities keep their own clock"
        );
    }
    #[test]
    fn guid_reuse_is_a_new_initialize_and_a_missing_visual_never_gains_fake_geometry() {
        let mut r = DynamicBindings::default();
        let mut f = facts(
            (Owner {
                guid: 1,
                allocation: 2,
            })
            .unbound(),
        );
        f.definition = None;
        assert!(r.frame(&[f.clone()], None, 1.).is_empty());
        f.definition = facts(f.owner).definition;
        assert!(
            r.frame(&[f.clone()], None, 1.).is_empty(),
            "Added<ObjectStore> does not rerun a missing DBC lookup on every frame"
        );
        f.owner.owner.allocation = 3;
        let out = r.frame(&[f], None, 0.);
        assert!(
            out.iter()
                .any(|e| matches!(e,DynamicEdge::AreaBegin{owner,..} if owner.allocation==3))
        );
    }
}

impl ClientSpellEffects {
    pub fn set_dynamic_frames(&mut self, frames: Vec<DynamicFrame>, effect_level: Option<i32>) {
        self.dynamic_frames = frames;
        self.dynamic_level = effect_level;
    }
    pub(super) fn dynamic_edges(
        &mut self,
        edges: Vec<DynamicEdge>,
        now: f64,
        effects: &super::super::EffectsRuntime,
    ) {
        for edge in edges {
            match edge {
                DynamicEdge::WarmModel(path) => self.request(&path),
                DynamicEdge::AreaBegin {
                    owner,
                    spell,
                    binding,
                    placement,
                } => {
                    let serial = self.spawn(
                        None,
                        spell,
                        binding,
                        true,
                        Class::Hold,
                        false,
                        now,
                        effects,
                        Some(placement),
                    );
                    self.dynamic_models.insert(owner, serial);
                }
                DynamicEdge::AreaEnd(owner) => {
                    if let Some(serial) = self.dynamic_models.remove(&owner) {
                        if let Some(inst) = self.instances.iter_mut().find(|i| i.serial == serial) {
                            inst.retire();
                        }
                    }
                }
                DynamicEdge::AreaMove { owner, placement } => {
                    if let Some(serial) = self.dynamic_models.get(&owner) {
                        if let Some(inst) = self.instances.iter_mut().find(|i| i.serial == *serial)
                        {
                            inst.placement = placement;
                        }
                    }
                }
                DynamicEdge::SoundBegin {
                    owner,
                    spell,
                    kit,
                    position,
                } => self.consequences.push(Consequence::AreaSound {
                    owner,
                    spell,
                    kit,
                    position,
                }),
                DynamicEdge::SoundMove { owner, position } => self
                    .consequences
                    .push(Consequence::AreaSoundMove { owner, position }),
                DynamicEdge::SoundEnd { owner, .. } => {
                    self.consequences.push(Consequence::AreaSoundStop(owner))
                }
                DynamicEdge::Shard {
                    spell,
                    binding,
                    placement,
                } => {
                    self.spawn(
                        None,
                        spell,
                        binding,
                        false,
                        Class::Hold,
                        false,
                        now,
                        effects,
                        Some(placement),
                    );
                }
            }
        }
    }
}
