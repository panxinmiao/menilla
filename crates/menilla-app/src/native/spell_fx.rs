//! Actual source spell debts -> native model/particle/flight owner.
use crate::client::{
    spell_fx_input::{KitStage, PresentationDebt},
    NativeSession,
};
use anyhow::Result;
use menilla_assets::spell_visual::{self, SpellVisualDefinition, SpellVisualStage as Stage};
use menilla_world::{
    effects::client::{Class, ClientSpellEffects, Command, Consequence, Go, Owner, Unit},
    WorldView,
};
use myth::prelude::Engine;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
mod morph;
#[derive(Default)]
pub(super) struct SpellFxBindings {
    runtime: ClientSpellEffects,
    definitions: BTreeMap<(u32, Option<u32>), Arc<SpellVisualDefinition>>,
    errors: BTreeSet<String>,
    consequences: Vec<Consequence>,
    prepared_units: Option<Vec<Unit>>,
    morph: morph::MorphLatch,
}
impl SpellFxBindings {
    pub(super) fn queue(&mut self, command: Command) {
        self.runtime.queue(command);
    }
    fn configure_chain(
        &mut self,
        session: &NativeSession,
        spell: u32,
        kit: &spell_visual::KitDefinition,
    ) {
        let Some(proc) = kit.chain_proc() else { return };
        let Some(visuals) = session.catalogs.spell_visuals.as_ref() else {
            return;
        };
        let Some(effect) = visuals.chain_effect(proc.effect_id).cloned() else {
            return;
        };
        let tag = session
            .catalogs
            .spells
            .as_ref()
            .and_then(|s| s.catalog.get(spell))
            .and_then(|d| visuals.stages(d.visual))
            .and_then(|v| {
                benilla_formats::MISSILE_ATTACH_TABLE
                    .get(v.missile_attach as usize)
                    .copied()
            });
        self.runtime.configure_chain(spell, proc, effect, tag);
    }
    fn definition(
        &mut self,
        session: &NativeSession,
        id: u32,
        unit: Option<u64>,
    ) -> Option<Arc<SpellVisualDefinition>> {
        let weapon = unit.and_then(|u| session.spell_fx_weapon(u));
        let key = (id, weapon);
        if let Some(d) = self.definitions.get(&key) {
            return Some(d.clone());
        }
        match session.spell_fx_definition(id, weapon) {
            Ok(d) => {
                for kit in &d.kits {
                    self.configure_chain(session, id, kit);
                }
                let d = Arc::new(d);
                self.definitions.insert(key, d.clone());
                Some(d)
            }
            Err(error) => {
                self.errors.insert(format!("spell {id}: {error:#}"));
                None
            }
        }
    }
    pub(super) fn rebind_bank(&mut self) {
        self.runtime.rebind_bank();
    }
    pub(super) fn clear(&mut self) {
        self.runtime.clear();
        self.consequences.clear();
        self.prepared_units = None;
        self.morph.clear();
    }
    pub(super) fn action(&mut self, debt: &PresentationDebt, session: &NativeSession) -> bool {
        match debt {
            PresentationDebt::MorphArm {
                unit,
                allocation,
                spell_id,
                ..
            } => {
                self.morph.arm(
                    Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    *spell_id,
                );
                true
            }
            PresentationDebt::Kit {
                unit,
                allocation,
                spell_id,
                kit_id,
                stage,
                persistent,
                at,
                ..
            } => {
                let stage = match stage {
                    KitStage::Precast => Stage::Precast,
                    KitStage::Cast => Stage::Cast,
                    KitStage::Channel => Stage::Channel,
                };
                let Some(kit) = session
                    .catalogs
                    .spell_visuals
                    .as_ref()
                    .and_then(|v| spell_visual::kit_borrowed(v, *kit_id, stage))
                else {
                    return false;
                };
                self.configure_chain(session, *spell_id, &kit);
                let root = session
                    .catalogs
                    .spells
                    .as_ref()
                    .and_then(|s| s.catalog.get(*spell_id))
                    .is_some_and(|s| s.effect_apply_aura.contains(&26));
                self.runtime.queue(Command::Kit {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    spell: *spell_id,
                    kit,
                    persistent: *persistent,
                    class: Class::Hold,
                    follow_root: root,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::Reap {
                unit,
                allocation,
                spell_id,
                force,
                ..
            } => {
                self.runtime.queue(Command::Reap {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    spell: *spell_id,
                    force: *force,
                    class: Class::Hold,
                });
                true
            }
            PresentationDebt::AuraFxEdge {
                unit,
                allocation,
                at,
            } => {
                self.runtime.queue(Command::AuraStamp {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    at: *at,
                });
                true
            }
            PresentationDebt::StopHold {
                unit,
                allocation,
                spell_id,
                at,
                ..
            } => {
                self.runtime.queue(Command::StopSound {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    spell: *spell_id,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::ChannelCut {
                unit,
                allocation,
                stop_spell,
                reap_spell,
            } => {
                self.runtime.queue(Command::ChannelCut {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    stop_spell: *stop_spell,
                    reap_spell: *reap_spell,
                });
                true
            }
            PresentationDebt::ReleaseFx {
                unit,
                allocation,
                at,
            } => {
                self.morph.release(*unit, *allocation);
                self.runtime.queue(Command::ReleaseGuid {
                    guid: *unit,
                    allocation: *allocation,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::RebuildFx {
                unit,
                allocation,
                at,
            } => {
                self.morph.swapped(Owner {
                    guid: *unit,
                    allocation: *allocation,
                });
                self.runtime.queue(Command::Rebuild {
                    owner: Owner {
                        guid: *unit,
                        allocation: *allocation,
                    },
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::SpellGoFx(receipt) => {
                let benilla_protocol::SessionEvent::SpellGo {
                    caster,
                    spell_id,
                    hits,
                    misses,
                    target_mask,
                    source,
                    dest,
                    ammo_display_id,
                    ..
                } = &receipt.event
                else {
                    return false;
                };
                let owner = |guid: u64| {
                    receipt
                        .owners
                        .get(&guid)
                        .map(|&allocation| Owner { guid, allocation })
                };
                let Some(d) = self.definition(session, *spell_id, receipt.unit_caster) else {
                    return false;
                };
                let ammo_path = ammo_display_id
                    .and_then(|id| session.catalogs.item_displays.as_ref()?.get(id))
                    .and_then(|row| {
                        let (dir, col) = if row.model[0].is_some() {
                            ("Weapon", 0)
                        } else {
                            ("Ammo", 1)
                        };
                        Some(format!(
                            "Item\\ObjectComponents\\{dir}\\{}",
                            row.model[col].as_ref()?
                        ))
                    });
                let harmful = session
                    .catalogs
                    .spells
                    .as_ref()
                    .and_then(|s| s.catalog.get(*spell_id))
                    .is_some_and(|s| s.is_harmful());
                self.runtime.queue(Command::Go(Go {
                    at: Some(receipt.at),
                    caster: receipt.unit_caster.and_then(owner),
                    definition: d,
                    harmful,
                    target_mask: u32::from(*target_mask),
                    source: *source,
                    dest: *dest,
                    hits: hits.iter().filter_map(|g| owner(*g)).collect(),
                    misses: misses
                        .iter()
                        .filter_map(|m| Some((owner(m.target)?, m.info, m.reflect_result)))
                        .collect(),
                    ammo_path,
                    ammo_present: ammo_display_id.is_some_and(|a| a != 0),
                }));
                true
            }
            PresentationDebt::ChainTargetsFx(receipt) => {
                let benilla_protocol::SessionEvent::SpellChainTargets {
                    caster, targets, ..
                } = &receipt.event
                else {
                    return false;
                };
                let owner = |guid| {
                    receipt
                        .owners
                        .get(&guid)
                        .map(|&allocation| Owner { guid, allocation })
                };
                if let Some(caster) = owner(*caster) {
                    self.runtime.queue(Command::ChainHops {
                        caster,
                        targets: targets.iter().filter_map(|g| owner(*g)).collect(),
                    });
                }
                true
            }
            _ => false,
        }
    }
    fn units(&mut self, session: &NativeSession) -> Vec<Unit> {
        let raw: Vec<_> = session
            .objects()
            .objects()
            .filter(|(_, r)| r.is_unit())
            .map(|(guid, r)| {
                (
                    Owner {
                        guid,
                        allocation: r.allocation,
                    },
                    r.fields.is_dead_or_ghost(),
                    r.pose().map_or([0.; 3], |p| p.position),
                    r.fields
                        .unit_auras()
                        .map(|a| a.spell_id)
                        .collect::<Vec<_>>(),
                    r.fields.unit_channel_spell(),
                    r.fields.unit_channel_object(),
                )
            })
            .collect();
        let owners: BTreeMap<_, _> = raw.iter().map(|r| (r.0.guid, r.0)).collect();
        raw.into_iter()
            .map(
                |(owner, dead, position_wow, auras, channel, channel_object)| Unit {
                    owner,
                    dead,
                    position_wow,
                    auras: auras
                        .into_iter()
                        .filter_map(|id| self.definition(session, id, None))
                        .collect(),
                    channel,
                    channel_visual: (channel != 0)
                        .then(|| self.definition(session, channel, None))
                        .flatten(),
                    channel_object: channel_object.and_then(|g| owners.get(&g).copied()),
                },
            )
            .collect()
    }
    pub(super) fn prepare(&mut self, session: &NativeSession, now: f32) -> Vec<Consequence> {
        let units = self.units(session);
        let owners: BTreeSet<_> = units.iter().map(|unit| unit.owner).collect();
        for replay in self.morph.advance(&owners) {
            // Consumed even if the visual/impact row is unavailable.
            if let Some(kit) = self
                .definition(session, replay.spell, None)
                .and_then(|definition| definition.kit(Stage::Impact).cloned())
            {
                self.runtime.queue(Command::MorphReplay {
                    owner: replay.owner,
                    spell: replay.spell,
                    kit,
                });
            }
        }
        self.runtime.prepare_at(&units, now as f64);
        self.prepared_units = Some(units);
        let effects = self.runtime.take_consequences();
        for effect in &effects {
            match effect {
                Consequence::AuraBodyBegin {
                    owner,
                    spell,
                    procs,
                    animation,
                } => session.spell_body_begin(*owner, *spell, procs, *animation, now),
                Consequence::AuraBodyReap { owner, spell } => {
                    session.spell_body_reap(*owner, *spell, now)
                }
                Consequence::BodyRelease(owner) => session.spell_body_release(*owner),
                Consequence::Animation { .. }
                | Consequence::PriorAnimation { .. }
                | Consequence::Wound(_)
                | Consequence::Defense { .. } => {
                    session.spell_fx_consequence(effect);
                }
                _ => self.consequences.push(effect.clone()),
            }
        }
        effects
    }
    pub(super) fn before_display_rebuild(
        &mut self,
        rebuilds: &[(u64, Option<u64>)],
        session: &NativeSession,
    ) {
        let objects = session.objects();
        for &(guid, serial) in rebuilds {
            if let Some(record) = objects.object(guid).filter(|record| record.is_unit()) {
                self.runtime.before_display_rebuild(
                    Owner {
                        guid,
                        allocation: record.allocation,
                    },
                    serial,
                );
            }
        }
    }
    fn dynamic_frames(
        &mut self,
        session: &NativeSession,
    ) -> Vec<menilla_world::effects::client::dynamic::DynamicFrame> {
        let raw: Vec<_> = session
            .objects()
            .objects()
            .filter_map(|(guid, r)| {
                let menilla_session::world::ObjectBody::World {
                    kind: benilla_protocol::EntityKind::DynamicObject,
                    position,
                    ..
                } = &r.body
                else {
                    return None;
                };
                Some((
                    Owner {
                        guid,
                        allocation: r.allocation,
                    },
                    r.pose().map_or(*position, |p| p.position),
                    r.fields.dynamicobject_position().map_or(0., |(_, f)| f),
                    r.fields.dynamicobject_radius().unwrap_or(0.),
                    r.fields.dynamicobject_spell_id(),
                ))
            })
            .collect();
        raw.into_iter()
            .map(|(owner, position, facing, radius, spell)| {
                menilla_world::effects::client::dynamic::DynamicFrame {
                    owner,
                    position: menilla_assets::wow_to_myth(position),
                    facing,
                    radius,
                    definition: spell.and_then(|id| self.definition(session, id, None)),
                }
            })
            .collect()
    }
    pub(super) fn frame(
        &mut self,
        engine: &mut Engine,
        world: &mut WorldView,
        session: &NativeSession,
        dt: f32,
        now: f64,
    ) -> Result<()> {
        let units = self
            .prepared_units
            .take()
            .unwrap_or_else(|| self.units(session));
        let known: Vec<_> = session
            .spell_fx_known()
            .into_iter()
            .filter_map(|id| self.definition(session, id, None))
            .collect();
        self.runtime.warm(session.chain(), known);
        let dynamic = self.dynamic_frames(session);
        self.runtime
            .set_dynamic_frames(dynamic, session.spell_fx_effect_level());
        world.update_client_spell_effects(
            engine,
            &mut self.runtime,
            session.chain(),
            &units,
            now,
            dt,
        )?;
        self.consequences.extend(self.runtime.take_consequences());
        Ok(())
    }
    pub(super) fn take_consequences(&mut self) -> Vec<Consequence> {
        std::mem::take(&mut self.consequences)
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"runtime":self.runtime.diagnostics(),"definition_errors":self.errors,"morph":self.morph.diagnostics()})
    }
    #[cfg(test)]
    pub(super) fn morph_drawn(&self, owner: Owner, spell: u32) -> bool {
        self.runtime
            .authored_effect_drawn(owner, spell, Stage::Impact)
    }
}
