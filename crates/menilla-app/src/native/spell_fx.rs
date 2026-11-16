//! Actual source spell debts -> native model/particle/flight owner.
use crate::client::{
    NativeSession,
    spell_fx_input::{KitStage, PresentationDebt},
};
use anyhow::Result;
use menilla_assets::spell_visual::{self, SpellVisualDefinition, SpellVisualStage as Stage};
use menilla_world::{
    WorldView,
    effects::client::{
        Class, ClientSpellEffects, Command, Consequence, Go, Owner, RenderOwner, Unit,
    },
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
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    diagnostic_frame_times: [std::time::Duration; 2],
    definitions: BTreeMap<(u32, Option<u32>), Arc<SpellVisualDefinition>>,
    errors: BTreeSet<String>,
    consequences: Vec<Consequence>,
    prepared_units: Option<Vec<Unit>>,
    morph: morph::MorphLatch,
    entities: BTreeMap<(u64, u64), myth::prelude::NodeHandle>,
    rebuilds: Vec<(RenderOwner, u64)>,
    retiring: BTreeMap<RenderOwner, Retiring>,
    retiring_frames: Vec<(
        RenderOwner,
        menilla_world::presentation::actors::ActorCombatFrame,
    )>,
    body: crate::client::SpellBodyState<RenderOwner>,
}
struct Retiring {
    channel: u32,
    hold_spell: Option<u32>,
    hold: Option<u16>,
}
impl SpellFxBindings {
    pub(super) fn queue(&mut self, command: Command) {
        let command = match command {
            Command::KitPush { owner, kit, at } => {
                let Some(owner) = owner
                    .entity
                    .map(|_| owner)
                    .or_else(|| self.bound(owner.logical()))
                else {
                    self.errors.insert(format!(
                        "missing render entity {}:{}",
                        owner.guid, owner.allocation
                    ));
                    return;
                };
                Command::KitPush { owner, kit, at }
            }
            Command::Kit {
                owner,
                spell,
                kit,
                persistent,
                class,
                follow_root,
                at,
            } => {
                let Some(owner) = owner
                    .entity
                    .map(|_| owner)
                    .or_else(|| self.bound(owner.logical()))
                else {
                    self.errors.insert(format!(
                        "missing render entity {}:{}",
                        owner.guid, owner.allocation
                    ));
                    return;
                };
                Command::Kit {
                    owner,
                    spell,
                    kit,
                    persistent,
                    class,
                    follow_root,
                    at,
                }
            }
            other => other,
        };
        self.runtime.queue(command);
    }
    pub(super) fn bound(&self, owner: Owner) -> Option<RenderOwner> {
        self.entities
            .get(&(owner.guid, owner.allocation))
            .copied()
            .map(|entity| owner.at_entity(entity))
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
        self.entities.clear();
        self.rebuilds.clear();
        self.retiring.clear();
        self.retiring_frames.clear();
        self.body.clear();
    }
    pub(super) fn action(&mut self, debt: &PresentationDebt, session: &NativeSession) -> bool {
        let logical = match debt {
            PresentationDebt::MorphArm {
                unit, allocation, ..
            }
            | PresentationDebt::Kit {
                unit, allocation, ..
            }
            | PresentationDebt::KitPush {
                unit, allocation, ..
            }
            | PresentationDebt::Reap {
                unit, allocation, ..
            }
            | PresentationDebt::AuraFxEdge {
                unit, allocation, ..
            }
            | PresentationDebt::StopHold {
                unit, allocation, ..
            }
            | PresentationDebt::ChannelCut {
                unit, allocation, ..
            }
            | PresentationDebt::RebuildFx {
                unit, allocation, ..
            }
            | PresentationDebt::RetiringCombat {
                unit, allocation, ..
            } => Some(Owner {
                guid: *unit,
                allocation: *allocation,
            }),
            _ => None,
        };
        let bound = logical.and_then(|owner| self.bound(owner));
        if logical.is_some() && bound.is_none() {
            return true;
        }
        match debt {
            PresentationDebt::KitPush { kit_id, at, .. } => {
                let Some(kit) = session
                    .catalogs
                    .spell_visuals
                    .as_ref()
                    .and_then(|v| spell_visual::kit_borrowed(v, *kit_id, Stage::Cast))
                else {
                    return false;
                };
                self.configure_chain(session, 0, &kit);
                self.runtime.queue(Command::KitPush {
                    owner: bound.expect("resolved render entity"),
                    kit,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::RenderEntityBind {
                unit,
                allocation,
                entity,
            } => {
                self.entities.insert((*unit, *allocation), *entity);
                true
            }
            PresentationDebt::RenderEntityRelease {
                unit,
                allocation,
                entity,
                at,
            } => {
                let owner = Owner {
                    guid: *unit,
                    allocation: *allocation,
                }
                .at_entity(*entity);
                self.runtime.queue(Command::EntityRelease {
                    owner,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::RetiringCombat {
                frame,
                channel,
                hold_spell,
                ..
            } => {
                let owner = bound.expect("resolved render entity");
                self.retiring.insert(
                    owner,
                    Retiring {
                        channel: *channel,
                        hold_spell: *hold_spell,
                        hold: frame.cast_hold,
                    },
                );
                self.retiring_frames.push((owner, frame.clone()));
                true
            }
            PresentationDebt::MorphArm {
                unit,
                allocation,
                spell_id,
                ..
            } => {
                self.morph
                    .arm(bound.expect("resolved render entity"), *spell_id);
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
                    owner: bound.expect("resolved render entity"),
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
                at,
                ..
            } => {
                self.runtime.queue(Command::Reap {
                    owner: bound.expect("resolved render entity"),
                    spell: *spell_id,
                    force: *force,
                    class: Class::Hold,
                    at: Some(*at),
                });
                true
            }
            PresentationDebt::AuraFxEdge {
                unit,
                allocation,
                at,
            } => {
                self.runtime.queue(Command::AuraStamp {
                    owner: bound.expect("resolved render entity"),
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
                    owner: bound.expect("resolved render entity"),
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
                    owner: bound.expect("resolved render entity"),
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
                let owners: Vec<_> = self
                    .entities
                    .iter()
                    .filter(|((guid, serial), _)| {
                        *guid == *unit && allocation.is_none_or(|a| a == *serial)
                    })
                    .map(|(&(guid, allocation), &entity)| {
                        Owner { guid, allocation }.at_entity(entity)
                    })
                    .collect();
                for owner in owners {
                    self.runtime.queue(Command::EntityRelease {
                        owner,
                        at: Some(*at),
                    });
                }
                true
            }
            PresentationDebt::RebuildFx {
                unit,
                allocation,
                at,
            } => {
                self.rebuilds
                    .push((bound.expect("resolved render entity"), *at));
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
                let entities = self.entities.clone();
                let owner = |guid: u64| {
                    receipt.owners.get(&guid).and_then(|&allocation| {
                        entities
                            .get(&(guid, allocation))
                            .map(|&entity| Owner { guid, allocation }.at_entity(entity))
                    })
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
                let entities = self.entities.clone();
                let owner = |guid| {
                    receipt.owners.get(&guid).and_then(|&allocation| {
                        entities
                            .get(&(guid, allocation))
                            .map(|&entity| Owner { guid, allocation }.at_entity(entity))
                    })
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
    fn units_bound(&mut self, world: &WorldView, session: &NativeSession) -> Vec<Unit> {
        let objects = session.objects();
        let raw: Vec<_> = world
            .client_actor_entities()
            .into_iter()
            .filter_map(|actor| {
                let logical = actor.owner?;
                let fields = if actor.retiring {
                    world.client_actor_retired_store(actor.entity)?
                } else {
                    &objects
                        .object(logical.guid)
                        .filter(|r| r.allocation == logical.allocation && r.is_unit())?
                        .fields
                };
                // A render Entity can outlive its Guid/UnitToken. Its retained source
                // ObjectStore remains the authoritative field sampler during fade.
                Some((
                    logical.at_entity(actor.entity),
                    fields.is_dead_or_ghost(),
                    fields.unit_auras().map(|a| a.spell_id).collect::<Vec<_>>(),
                    fields.unit_channel_spell(),
                    fields.unit_channel_object(),
                ))
            })
            .collect();
        let owners: BTreeMap<_, _> = world
            .client_actor_entities()
            .into_iter()
            .filter(|a| !a.retiring)
            .filter_map(|a| Some((a.owner?.guid, a.owner?.at_entity(a.entity))))
            .collect();
        drop(objects);
        raw.into_iter()
            .map(|(owner, dead, auras, channel, channel_object)| Unit {
                owner,
                dead,
                // Replaced by the actual entity transform immediately before FX routing.
                position_wow: [0.; 3],
                auras: auras
                    .into_iter()
                    .filter_map(|id| self.definition(session, id, None))
                    .collect(),
                channel,
                channel_visual: (channel != 0)
                    .then(|| self.definition(session, channel, None))
                    .flatten(),
                channel_object: channel_object.and_then(|g| owners.get(&g).copied()),
            })
            .collect()
    }
    pub(super) fn prepare_bound(
        &mut self,
        world: &mut WorldView,
        session: &NativeSession,
        now: f32,
    ) -> Vec<Consequence> {
        let units = self.units_bound(world, session);
        let alive: BTreeSet<_> = world
            .client_actor_entities()
            .into_iter()
            .map(|a| a.entity)
            .collect();
        self.entities.retain(|_, entity| alive.contains(entity));
        self.retiring
            .retain(|owner, _| owner.entity.is_some_and(|entity| alive.contains(&entity)));
        for (owner, mut frame) in std::mem::take(&mut self.retiring_frames) {
            if let Some(entity) = owner.entity {
                let no_wound = session.spell_fx_no_wound_anim(
                    world
                        .client_actor_retired_store(entity)
                        .and_then(|f| f.object_entry()),
                );
                for request in &mut frame.requests {
                    if let menilla_assets::source_creature_animation::Request::Wound(wound) =
                        request
                    {
                        wound.no_wound_anim = no_wound;
                    }
                }
                world.queue_client_actor_entity_combat(entity, frame);
            }
        }
        for (owner, at) in std::mem::take(&mut self.rebuilds) {
            // refresh_live_display processes record rebuilds even when no body
            // is attached yet; only DespawnFade excludes the actual entity.
            if world
                .client_actor_entities()
                .iter()
                .any(|actor| Some(actor.entity) == owner.entity && !actor.retiring)
            {
                self.morph.swapped(owner);
                self.runtime.queue(Command::Rebuild {
                    owner,
                    at: Some(at),
                });
            }
        }
        self.poll_retiring_channels(world, session, &units);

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
                } => {
                    let base = Self::base_alpha(world, session, *owner);
                    self.body
                        .begin(*owner, *spell, procs, *animation, base, now);
                }
                Consequence::AuraBodyReap { owner, spell } => self.body.reap(*owner, *spell, now),
                Consequence::BodyRelease(owner) => self.body.retain(|key| key != owner),
                Consequence::Animation { .. }
                | Consequence::PriorAnimation { .. }
                | Consequence::Wound(_)
                | Consequence::Defense { .. } => {
                    apply_animation(world, session, effect);
                }
                _ => self.consequences.push(effect.clone()),
            }
        }
        effects
    }
    fn base_alpha(world: &WorldView, _session: &NativeSession, owner: RenderOwner) -> f32 {
        owner
            .entity
            .map_or(1., |entity| world.client_spell_entity_base_alpha(entity))
    }
    /// Exactly one AuraNodes tick; callers reuse these frames for metadata replay.
    pub(super) fn body_frames_bound(
        &mut self,
        world: &WorldView,
        session: &NativeSession,
        now: f32,
    ) -> Vec<(
        myth::prelude::NodeHandle,
        menilla_world::presentation::actors::SpellBodyFrame,
    )> {
        let entities = world.client_actor_entities();
        let alive: BTreeSet<_> = entities
            .iter()
            .filter_map(|a| Some(a.owner?.at_entity(a.entity)))
            .collect();
        self.body.retain(|owner| alive.contains(owner));
        entities
            .into_iter()
            .filter_map(|actor| {
                let owner = actor.owner?.at_entity(actor.entity);
                let base = Self::base_alpha(world, session, owner);
                Some((
                    actor.entity,
                    self.body.frame_for(owner, owner.logical(), base, now),
                ))
            })
            .collect()
    }
    fn poll_retiring_channels(
        &mut self,
        world: &mut WorldView,
        session: &NativeSession,
        units: &[Unit],
    ) {
        for unit in units {
            let Some(old) = self.retiring.get_mut(&unit.owner) else {
                continue;
            };
            let prev = old.channel;
            if unit.channel == prev
                || session.catalogs.spells.is_none()
                || session.catalogs.spell_visuals.is_none()
            {
                continue;
            }
            old.channel = unit.channel;
            if unit.channel != 0 {
                self.runtime.queue(Command::ChannelCut {
                    owner: unit.owner,
                    stop_spell: None,
                    reap_spell: (prev != 0).then_some(prev),
                });
                if let Some(kit) = unit
                    .channel_visual
                    .as_ref()
                    .and_then(|d| d.kit(Stage::Channel))
                {
                    if let Some(animation) = kit.animation_id.filter(|id| *id > 0) {
                        old.hold = Some(animation);
                        old.hold_spell = Some(unit.channel);
                    }
                    self.runtime.queue(Command::Kit {
                        owner: unit.owner,
                        spell: unit.channel,
                        kit: kit.clone(),
                        persistent: true,
                        class: Class::Hold,
                        follow_root: unit.channel_visual.as_ref().is_some_and(|d| d.root_aura),
                        at: None,
                    });
                }
            } else {
                if old.hold_spell == Some(prev) {
                    old.hold_spell = None;
                    old.hold = None;
                }
                self.runtime.queue(Command::ChannelCut {
                    owner: unit.owner,
                    stop_spell: Some(prev),
                    reap_spell: Some(prev),
                });
            }
            if let Some(entity) = unit.owner.entity {
                world.queue_client_actor_entity_combat(
                    entity,
                    menilla_world::presentation::actors::ActorCombatFrame {
                        cast_hold: old.hold,
                        ..Default::default()
                    },
                );
            }
        }
    }
    pub(super) fn before_display_rebuild(
        &mut self,
        rebuilds: &[(u64, Option<u64>)],
        session: &NativeSession,
    ) {
        let objects = session.objects();
        for &(guid, serial) in rebuilds {
            if let Some(record) = objects.object(guid).filter(|record| record.is_unit()) {
                if let Some(owner) = self.bound(Owner {
                    guid,
                    allocation: record.allocation,
                }) {
                    self.runtime.before_display_rebuild(owner, serial);
                }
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
                    self.bound(Owner {
                        guid,
                        allocation: r.allocation,
                    })?,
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
            .unwrap_or_else(|| self.units_bound(world, session));
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let warm_started = std::time::Instant::now();
        let known: Vec<_> = session
            .spell_fx_known()
            .into_iter()
            .filter_map(|id| self.definition(session, id, None))
            .collect();
        self.runtime.warm(session.chain(), known);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let dynamic_started = {
            self.diagnostic_frame_times[0] = warm_started.elapsed();
            std::time::Instant::now()
        };
        let dynamic = self.dynamic_frames(session);
        self.runtime
            .set_dynamic_frames(dynamic, session.spell_fx_effect_level());
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.diagnostic_frame_times[1] = dynamic_started.elapsed();
        }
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
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(super) fn diagnostic_frame_timings(&self) -> [(&'static str, std::time::Duration); 6] {
        let world = self.runtime.diagnostic_frame_timings();
        [
            ("spell_fx/visual_warm", self.diagnostic_frame_times[0]),
            ("spell_fx/visual_dynamic", self.diagnostic_frame_times[1]),
            world[0],
            world[1],
            world[2],
            world[3],
        ]
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"runtime":self.runtime.diagnostics(),"definition_errors":self.errors,"morph":self.morph.diagnostics()})
    }
    #[cfg(test)]
    pub(super) fn authored_effect_drawn(
        &self,
        owner: RenderOwner,
        spell: u32,
        stage: Stage,
    ) -> bool {
        self.runtime.authored_effect_drawn(owner, spell, stage)
    }
    #[cfg(test)]
    pub(super) fn morph_drawn(&self, owner: Owner, spell: u32) -> bool {
        self.bound(owner).is_some_and(|owner| {
            self.runtime
                .authored_effect_drawn(owner, spell, Stage::Impact)
        })
    }
}

/// Dispatch an FX intent to the captured render entity. Canonical combat owns
/// the current live driver; a fading incarnation has its own retained driver.
pub(super) fn apply_animation(
    world: &mut WorldView,
    session: &NativeSession,
    effect: &Consequence,
) -> bool {
    use menilla_assets::spell_visual::AnimationIntent as I;
    let (owner, intent) = match effect {
        Consequence::Animation { owner, intent }
        | Consequence::PriorAnimation { owner, intent } => (*owner, *intent),
        Consequence::Wound(owner) => (*owner, I::Wound),
        Consequence::Defense {
            owner,
            victim_state,
        } => (
            *owner,
            I::Play(match victim_state {
                2 => 30,
                5 => 24,
                _ => return false,
            }),
        ),
        _ => return false,
    };
    let Some(entity) = owner.entity else {
        return false;
    };
    if world.client_actor_entity_for_owner(owner.logical()) == Some(entity) {
        session.spell_fx_consequence(effect)
    } else {
        if intent == I::Wound {
            use menilla_assets::source_creature_animation::{Request, WoundEdge, WoundRequest};
            let no_wound_anim = session.spell_fx_no_wound_anim(
                world
                    .client_actor_retired_store(entity)
                    .and_then(|f| f.object_entry()),
            );
            let request = Request::Wound(WoundRequest {
                edge: WoundEdge::Spell,
                no_wound_anim,
                proc11_rate_node: false,
            });
            return if matches!(effect, Consequence::PriorAnimation { .. }) {
                world.queue_client_actor_entity_prior_request(entity, request)
            } else {
                world.queue_client_actor_entity_request(entity, request)
            };
        }
        if matches!(effect, Consequence::PriorAnimation { .. }) {
            world.queue_client_actor_entity_prior_intent(entity, intent)
        } else {
            world.queue_client_actor_entity_intent(entity, intent)
        }
    }
}
