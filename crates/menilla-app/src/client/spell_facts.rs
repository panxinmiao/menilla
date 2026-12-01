//! Pinned631 borrowed spell audience: descriptors, relations, skills, equipment,
//! movement, range, failure-tail gates and IsSpellUsableNow. No gameplay owner is
//! copied into this view and no borrow may cross the host's Lua settlement.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    actions,
    casting_inventory::CastingInventory,
    clock::UiClockReading,
    cvars::Cvars,
    game_time::GameTime,
    group::GroupRoster,
    host::SharedState,
    names::{creature_type::CreatureTypeSources, NameCache},
    query_cache::Ask,
    relations::{LiveRelations, RelUnit, Relations},
    reputations::Reputations,
    spells::{self, ladder::CastContext, targeting::UnitBindFacts, SpellLevel, SpellState},
    world::motion::control::SelfController,
    ClientCatalogs,
};
use benilla_formats::{RangeTargets, RangeUnit, SpellDisplay, UnitMotion};
use benilla_protocol::{messages::ObjectType, ObjectFields};
use crossbeam_channel::Sender;
use menilla_session::{
    world::{motion::move_flags as f, ObjectRecord, ObjectWorld},
    ClientCommand,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

/// Split fields let the selection seam borrow this read audience beside its
/// mutable selection, attack and cast owners. Construct again after each signal.
pub(crate) struct ActualFacts<'a> {
    pub objects: &'a ObjectWorld,
    pub names: &'a NameCache,
    pub reputations: &'a Reputations,
    pub roster: &'a GroupRoster,
    pub actions: &'a actions::Actions,
    pub items: &'a CastingInventory,
    pub controller: &'a RefCell<SelfController>,
    pub sheaths: &'a super::sheath::Sheaths,
    pub cvars: &'a Cvars,
    pub game_time: &'a GameTime,
    pub outdoors: Option<bool>,
    pub bar_unit_outdoors: Option<(u64, bool)>,
    pub pet: &'a super::pet_host::PetBar,
    pub selected: Option<u64>,
    pub engaged: bool,
    /// The real loot owner supplies a nonzero open-object guid when installed.
    pub loot_guid: Option<u64>,
    pub clock: UiClockReading,
    pub commands: &'a Sender<ClientCommand>,
}
impl<'a> ActualFacts<'a> {
    pub(crate) fn from_state(state: &'a SharedState) -> Self {
        Self {
            objects: &state.objects,
            names: &state.names,
            reputations: &state.reputations,
            roster: &state.group_roster,
            actions: &state.action_state,
            items: &state.casting_items,
            controller: state.controller.as_ref(),
            sheaths: &state.sheaths,
            cvars: &state.cvars,
            game_time: &state.game_time,
            outdoors: state.caster_outdoors,
            bar_unit_outdoors: state.bar_unit_outdoors,
            pet: &state.pet,
            selected: state.selection.guid,
            engaged: state
                .objects
                .active_player()
                .is_some_and(|g| state.attack.engaged(g)),
            loot_guid: state.loot.source(),
            clock: state.ui_clock.borrow().reading(),
            commands: &state.commands,
        }
    }
    fn player(&self) -> Option<(u64, &'a ObjectRecord)> {
        let guid = self.objects.active_player()?;
        Some((guid, self.objects.object(guid)?))
    }
    pub(crate) fn relations<'b>(&'b self, catalogs: &'b ClientCatalogs) -> LiveRelations<'b> {
        LiveRelations {
            objects: self.objects,
            names: self.names,
            factions: Some(&catalogs.factions),
            reputations: self.reputations,
            roster: Some(self.roster),
            self_guid: self.objects.self_guid(),
        }
    }
    fn range_unit_with_flags(&self, guid: u64, flags: Option<u32>) -> Option<RangeUnit> {
        let record = self.objects.object(guid).filter(|r| r.is_unit())?;
        let flags = flags.unwrap_or_else(|| record.animation_motion().flags);
        // Source unit_motion: no speed stream means no running bonus; a live
        // spline's authored length/duration wins over the flags' speed selector.
        let motion = record.motion.speeds().map_or(
            UnitMotion {
                flags,
                ..Default::default()
            },
            |s| {
                let speed = if flags & f::ANY_MOVE == 0 {
                    0.
                } else if let Some(spline) = record.motion.spline() {
                    spline.speed()
                } else if flags & f::SWIMMING != 0 {
                    if flags & f::BACKWARD != 0 {
                        s.swim_back.min(s.swim)
                    } else {
                        s.swim
                    }
                } else if flags & f::WALK_MODE != 0 {
                    s.walk.min(s.run)
                } else if flags & f::BACKWARD != 0 {
                    s.run_back.min(s.run)
                } else {
                    s.run
                };
                UnitMotion {
                    flags,
                    speed,
                    walk_speed: s.walk,
                }
            },
        );
        Some(RangeUnit {
            reach: record.fields.unit_combat_reach(),
            player: record.fields.object_type() == Some(ObjectType::Player),
            motion,
            ranged_mod_range: None,
        })
    }
    pub(crate) fn range_unit(&self, guid: u64) -> Option<RangeUnit> {
        let flags = (Some(guid) == self.objects.active_player())
            .then(|| self.controller.borrow().spell_move_flags(self.objects));
        self.range_unit_with_flags(guid, flags)
    }
    pub(crate) fn range_caster(&self) -> RangeUnit {
        let mut caster = self
            .player()
            .and_then(|(g, _)| self.range_unit(g))
            .unwrap_or_else(|| RangeUnit::still(1.5));
        caster.ranged_mod_range = (|| {
            let (_, me) = self.player()?;
            let item = self
                .objects
                .object(me.fields.player_inv_slot(17).filter(|&g| g != 0)?)?;
            if !item.fields.is_item() {
                return None;
            }
            Some(
                self.items
                    .template(item.fields.object_entry()?, 0, Ask::Read)?
                    .ranged_mod_range,
            )
        })();
        caster
    }
    pub(crate) fn level(&self, catalogs: &ClientCatalogs, d: &SpellDisplay) -> u32 {
        self.level_for(self.player().map(|(_, r)| &r.fields), catalogs, d)
    }
    fn level_for(
        &self,
        fields: Option<&ObjectFields>,
        catalogs: &ClientCatalogs,
        d: &SpellDisplay,
    ) -> u32 {
        spells::level::player_spell_level(
            fields,
            catalogs.skill_lines.as_ref(),
            catalogs.spells.as_ref().map(|s| &s.catalog),
            d,
            &|entry| self.items.template(entry, 0, Ask::Read),
        )
    }
    fn group_relation(
        &self,
        predicates: &Relations<'_>,
        pair: Option<(RelUnit, RelUnit)>,
        raid: bool,
    ) -> bool {
        let (Some(me), Some((a, b))) = (predicates.me, pair) else {
            return false;
        };
        if !a.player_controlled() || !b.player_controlled() {
            return false;
        }
        let (Some(a), Some(b)) = (predicates.controller(&a), predicates.controller(&b)) else {
            return false;
        };
        let member = |g| {
            self.roster.in_party(Some(me), g) || raid && g != 0 && self.roster.raid.contains(&g)
        };
        a.guid == me && member(b.guid) || b.guid == me && member(a.guid)
    }
    pub(crate) fn unit_facts<'b>(
        &'b self,
        catalogs: &'b ClientCatalogs,
        guid: u64,
    ) -> UnitBindFacts<'b> {
        self.unit_facts_for(catalogs, self.objects.active_player(), guid)
    }

    pub(crate) fn unit_facts_for<'b>(
        &'b self,
        catalogs: &'b ClientCatalogs,
        caster: Option<u64>,
        guid: u64,
    ) -> UnitBindFacts<'b> {
        let fields = self
            .objects
            .object(guid)
            .filter(|r| r.is_unit())
            .map(|r| &r.fields);
        let is_caster = caster == Some(guid);
        let rel = self.relations(catalogs);
        let pair = caster.and_then(|g| Some((rel.unit(g)?, rel.unit(guid)?)));
        // Benilla's TargetRelations uses this cast's caster for GroupInputs.self_guid.
        let predicates = Relations {
            me: caster,
            ..rel.get()
        };
        let types = CreatureTypeSources {
            names: Some(self.names),
            forms: catalogs.spells.as_ref().map(|s| &s.forms),
            words: catalogs.creature_types.as_ref(),
        };
        UnitBindFacts {
            fields,
            creature_type: fields.map_or(0, |f| types.of(f)),
            is_caster,
            in_party: is_caster || self.group_relation(&predicates, pair, false),
            in_group: is_caster || self.group_relation(&predicates, pair, true),
            assistable: is_caster || pair.is_some_and(|(a, b)| predicates.can_assist(&a, &b)),
            attackable: !is_caster && pair.is_some_and(|(a, b)| predicates.can_attack(&a, &b)),
        }
    }
    /// Source ReportCastFailure's precise early-return gates. Its cache lookup
    /// asks; the separate line formatter owns callback registration/redisplay.
    pub(crate) fn report_reaches(
        &self,
        catalogs: &ClientCatalogs,
        id: u32,
        reason: u8,
        arg: Option<u32>,
    ) -> bool {
        match reason {
            0x17 => false,
            0x56 => catalogs.spells.as_ref().is_some_and(|s| {
                s.catalog.get(id).is_some_and(|d| {
                    (0..32).any(|b| {
                        d.stances & (1 << b) != 0
                            && s.forms.get(&(b + 1)).is_some_and(|f| !f.name.is_empty())
                    })
                })
            }),
            0x5c | 0x78 => arg.is_some_and(|entry| {
                self.items
                    .template(entry, 0, Ask::Event(self.commands))
                    .is_some()
            }),
            _ => true,
        }
    }
    pub(crate) fn precast_resolves(&self, catalogs: &ClientCatalogs, unit: u64, id: u32) -> bool {
        // The source resolves a ranged weapon fallback only for a ranged spell.
        let weapon = catalogs
            .spells
            .as_ref()
            .and_then(|s| s.catalog.get(id))
            .filter(|d| d.ranged_attack())
            .and_then(|_| {
                super::combat_presentation::ranged_weapon_visual(
                    self.objects,
                    unit,
                    catalogs.item_displays.as_ref(),
                    |entry| self.items.template(entry, 0, Ask::Read),
                )
            });
        super::combat_presentation::precast_resolves(
            self.objects,
            catalogs.spells.as_ref(),
            catalogs.spell_visuals.as_ref(),
            unit,
            id,
            weapon,
        )
    }
    pub(crate) fn with_cast_context<R>(
        &self,
        catalogs: &ClientCatalogs,
        permitted: bool,
        run: impl FnOnce(&CastContext<'_>) -> R,
    ) -> Option<R> {
        self.with_caster_context(catalogs, permitted, None, run)
    }

    /// Re-read the record caster's descriptors and spatial facts on each continuation.
    pub(crate) fn with_caster_context<R>(
        &self,
        catalogs: &ClientCatalogs,
        permitted: bool,
        unit: Option<u64>,
        run: impl FnOnce(&CastContext<'_>) -> R,
    ) -> Option<R> {
        let (me, player_record) = self.player()?;
        let guid = unit.unwrap_or(me);
        let record = self
            .objects
            .object(guid)
            .filter(|record| record.is_unit())?;
        let caster = &record.fields;
        let player = &player_record.fields;
        let active = unit.is_none();
        let level = |d: &SpellDisplay| self.level_for(Some(caster), catalogs, d);
        let standing = |id| {
            super::reputations::live::faction_standing(
                &catalogs.factions,
                self.reputations,
                player.unit_race().unwrap_or(0),
                player.unit_class().unwrap_or(0),
                id,
            )
        };
        let knows = |id| match unit {
            None => self.actions.book.spells.contains(&id),
            Some(guid) => {
                catalogs.skill_lines.is_some()
                    && catalogs
                        .spells
                        .as_ref()
                        .and_then(|s| s.catalog.get(id))
                        .is_some_and(|d| d.in_pet_book())
                    && self
                        .pet
                        .book_for(guid)
                        .is_some_and(|book| book.iter().any(|entry| entry.action() == id))
            }
        };
        // Pet training's family/rank learn check is a separate query from the bar's cast.
        let pet_learn = |_, _| None;
        let inventory = |d: &SpellDisplay| {
            self.items
                .reagent_totem_refusal(d, Some(player), self.objects)
                .map(|(r, a)| (r, Some(a)))
                .or_else(|| {
                    self.items.equipped_failure(
                        d,
                        Some(player),
                        self.objects,
                        catalogs.item_sub_classes.as_ref(),
                    )
                })
        };
        let unit_bind = |d: Option<&SpellDisplay>, word, g| {
            spells::targeting::unit_bind(d, word, &self.unit_facts_for(catalogs, Some(guid), g))
        };
        let range = |g| self.range_unit(g);
        let report = |id, r, a| self.report_reaches(catalogs, id, r, a);
        let precast = |unit, id| self.precast_resolves(catalogs, unit, id);
        let item_record = |entry| self.items.template(entry, 0, Ask::Read);
        let mut stand_state = caster.unit_stand_state();
        let mut sheathe_state = caster.unit_sheath_state().unwrap_or(0);
        let (move_flags, outdoors, range_caster) = if active {
            let controller = self.controller.borrow();
            stand_state = controller.stand_state(stand_state);
            sheathe_state = self.sheaths.state(guid, sheathe_state);
            (
                controller.spell_move_flags(self.objects),
                self.outdoors.unwrap_or(true),
                self.range_caster(),
            )
        } else {
            let range = self.range_unit(guid).unwrap_or(RangeUnit::still(1.5));
            let outdoors = self
                .bar_unit_outdoors
                .filter(|(id, _)| *id == guid)
                .is_none_or(|(_, outdoors)| outdoors);
            (range.motion.flags, outdoors, range)
        };
        let ctx = CastContext {
            spells: catalogs.spells.as_ref(),
            objects: self.objects,
            actor: Some(guid),
            caster: spells::validator::CasterState {
                fields: caster,
                guid: Some(me),
                active,
                stand_state,
                sheathe_state,
                move_flags,
                daytime: self.game_time.is_daytime(),
                outdoors,
            },
            selection: self.selected,
            auto_self_cast: self.cvars.flag("autoSelfCast").unwrap_or(false),
            engaged: self.engaged,
            loot_guid: self.loot_guid,
            permitted,
            level: SpellLevel::Player(&level),
            knows: &knows,
            standing: &standing,
            pet_learn: &pet_learn,
            inventory_refusal: &inventory,
            unit_bind: &unit_bind,
            range_caster,
            range_unit: &range,
            report_reaches: &report,
            precast_resolves: &precast,
            item_record: &item_record,
        };
        Some(run(&ctx))
    }
    fn inventory_ready(
        &self,
        catalogs: &ClientCatalogs,
        d: &SpellDisplay,
        me: &ObjectFields,
    ) -> bool {
        self.items
            .reagent_totem_refusal(d, Some(me), self.objects)
            .is_none()
            && self
                .items
                .equipped_failure(
                    d,
                    Some(me),
                    self.objects,
                    catalogs.item_sub_classes.as_ref(),
                )
                .is_none()
    }
    /// One atomic UI time mapping. Queries inside a signal may have advanced
    /// GetTime relative to the sampled frame; they never re-anchor to wall time.
    pub(crate) fn query_instant(&self, ui_now: f64) -> Instant {
        let seconds = ui_now - self.clock.ui_now;
        if seconds >= 0. {
            self.clock
                .anchor
                .checked_add(Duration::from_secs_f64(seconds))
                .unwrap_or(self.clock.anchor)
        } else {
            self.clock
                .anchor
                .checked_sub(Duration::from_secs_f64(-seconds))
                .unwrap_or(self.clock.anchor)
        }
    }
    pub(crate) fn spell_read(
        &self,
        catalogs: &ClientCatalogs,
        state: &SpellState,
        id: u32,
        pet: bool,
        ui_now: f64,
    ) -> actions::live::SpellRead {
        // The source pet-bar/book gate is an unbound owner, not an ordinary
        // player's resource bank or relation context.
        if pet {
            return Default::default();
        }
        let Some((spells, d)) = catalogs
            .spells
            .as_ref()
            .and_then(|s| s.catalog.get(id).map(|d| (s, d)))
        else {
            return Default::default();
        };
        let now = self.query_instant(ui_now);
        let cooldown = state
            .cooldowns
            .info(id, 0, Some(d), now)
            .ui_triple(self.clock.anchor, self.clock.ui_now);
        let row = spells.ranges.get(d.range_index);
        let has_range = state
            .modifiers
            .min_max_range(d, row, self.range_caster(), RangeTargets::default())
            .is_some_and(|(min, max)| {
                [min, max]
                    .into_iter()
                    .any(|x| x.abs() >= f32::from_bits(0x3480_0000) || x.is_nan())
            });
        let mut read = actions::live::SpellRead {
            usable: (true, false),
            has_range,
            in_range: None,
            cooldown,
        };
        let Some((_, me)) = self.player() else {
            return read;
        };
        let level = |d: &SpellDisplay| self.level(catalogs, d);
        let form_is_stance = spells
            .forms
            .get(&u32::from(me.fields.unit_shapeshift_form()))
            .is_some_and(|f| f.is_stance());
        let target = self.selected.and_then(|g| {
            let facts = self.unit_facts(catalogs, g);
            Some((facts.fields?, facts.attackable, facts.assistable))
        });
        read.usable = spells::usable::spell_usable(
            id,
            d,
            &spells.catalog,
            &spells::usable::UsableContext {
                fields: &me.fields,
                control_lost: self.objects.control_lost,
                inventory_ready: self.inventory_ready(catalogs, d, &me.fields),
                form_is_stance,
                target,
                level: SpellLevel::Player(&level),
            },
            &state.cooldowns,
            &state.modifiers,
        );
        let passes = self.range_precheck(catalogs, d, || {
            self.with_cast_context(catalogs, true, |ctx| {
                self.selected
                    .is_none_or(|g| ctx.range_refusal(d, g, &state.modifiers).is_none())
            })
            .unwrap_or(true)
        });
        read.in_range = if !passes {
            Some(false)
        } else {
            ([6, 21, 23, 25, 26, 35, 45, 57, 61].contains(&d.effect_implicit_target_a[0])
                && self.selected.is_some())
            .then_some(true)
        };
        read
    }
    /// Source CheckSpellTargetRange's relation precheck. A target outside the
    /// spell's admitted relation passes untested; range is not a cast refusal.
    fn range_precheck(
        &self,
        catalogs: &ClientCatalogs,
        d: &SpellDisplay,
        in_range: impl FnOnce() -> bool,
    ) -> bool {
        let Some(g) = self.selected else {
            return true;
        };
        let Some(target) = self.objects.object(g) else {
            return true;
        };
        let fields = &target.fields;
        let mut mask = d.targets as u16;
        for t in d.effect_implicit_target_a {
            match t {
                1 => mask &= !0x400,
                5 => mask &= !0x8000,
                6 | 53 => mask |= 0x80,
                21 | 45 => mask |= 0x100,
                23 => mask |= 0x800,
                25 | 63 => mask |= 2,
                26 => mask |= 0x4000,
                35 => mask |= 8,
                57 | 61 => mask |= 4,
                _ => {}
            }
        }
        let compares = if target.is_unit() {
            let facts = self.unit_facts(catalogs, g);
            let alive = fields.unit_health().is_none_or(|h| h as i32 > 0);
            if fields.unit_flags() & 0x10000 != 0
                || !d.admits_creature_type(facts.creature_type)
                || alive && mask & 0x400 != 0
                || !alive
                    && !fields.unit_dynflag_dead()
                    && mask & 0x8600 == 0
                    && !d.allows_dead_target()
            {
                return true;
            }
            if mask & 8 != 0 && facts.in_party && facts.assistable
                || mask & 4 != 0 && facts.in_group && facts.assistable
                || mask & 0x100 != 0 && facts.assistable
                || mask & 0x80 != 0 && facts.attackable
                || mask & 2 != 0 && fields.unit_flags() & 0x100 == 0
            {
                true
            } else if mask & 0x8000 != 0
                && !alive
                && (fields.object_type() == Some(ObjectType::Player)
                    || fields.unit_pet_number() != 0)
            {
                facts.assistable
            } else {
                mask & 0x200 != 0
                    && !alive
                    && fields.object_type() == Some(ObjectType::Player)
                    && !facts.assistable
            }
        } else if fields.object_type() == Some(ObjectType::GameObject) {
            mask & 0x4800 != 0
        } else if fields.created_as() == Some(ObjectType::Corpse) {
            let friendly = super::relations::corpse_friendly(
                fields,
                Some(&catalogs.factions),
                self.player().map(|(_, r)| &r.fields),
            );
            fields.corpse_flags() & 1 == 0
                && (mask & 0x8000 != 0 && friendly || mask & 0x200 != 0 && !friendly)
        } else {
            false
        };
        !compares || in_range()
    }
}
