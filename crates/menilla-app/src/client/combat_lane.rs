//! Combat/book/aura packet places in the existing shared notification lane.
use super::{
    actions, auras, combat, combat_watch, host::SharedState, relation_host::FieldNotice,
    ClientHost, HostAction, NativeSession,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{ScriptValue, UiScript};
use menilla_session::world::ObjectNotice;
use std::time::Instant;
pub(super) enum CombatNotice {
    Spell(super::spells::SpellEffect),
    Action(actions::ActionDebt),
    Feedback(SessionEvent),
    ItemAnswer(super::casting_inventory::InventoryLanded),
}
impl NativeSession {
    pub(super) fn combat_event(&mut self, event: &SessionEvent) -> bool {
        let macros = self.world_ui.as_ref().map(|u| u.script.macro_bindings());
        let mut s = self.shared.borrow_mut();
        let now = s.world_elapsed;
        let tick = s.ui_clock.borrow().frame().elapsed.as_millis() as u32;
        let time = s.game_time.on_message(event, tick).is_some();
        let aura = s.auras.event(event, now);
        let item = s.casting_items.event(event);
        let SharedState {
            objects,
            spell_state,
            action_state,
            casting_items,
            commands,
            combat_presentation,
            ..
        } = &mut *s;
        if matches!(event, SessionEvent::Connected { .. }) {
            spell_state.connected();
            casting_items.free_store_callbacks();
        }
        let resolves = |unit, id| {
            super::combat_presentation::precast_resolves(
                objects,
                self.catalogs.spells.as_ref(),
                self.catalogs.spell_visuals.as_ref(),
                unit,
                id,
                super::combat_presentation::ranged_weapon_visual(
                    objects,
                    unit,
                    self.catalogs.item_displays.as_ref(),
                    |entry| casting_items.template(entry, 0, super::query_cache::Ask::Read),
                ),
            )
        };
        let cast = spell_state.event(
            event,
            objects,
            self.catalogs.spells.as_ref(),
            Some(casting_items),
            commands,
            Instant::now(),
            &resolves,
        );
        let debts = actions::net::event(
            action_state,
            event,
            self.catalogs.spells.as_ref(),
            self.catalogs.skill_lines.as_ref(),
            objects
                .active_player()
                .and_then(|g| objects.object(g))
                .map(|o| &o.fields),
            macros.as_ref(),
            &mut |entry| {
                casting_items
                    .template(entry, 0, super::query_cache::Ask::Read)
                    .and_then(|i| {
                        i.spells
                            .iter()
                            .find(|sp| sp.trigger == 0)
                            .map(|sp| sp.spell_id)
                    })
            },
            commands,
        );
        let action = debts.is_some();
        self.combat_lane.extend(
            casting_items
                .take_landed()
                .into_iter()
                .map(|answer| (super::group::stamp(), CombatNotice::ItemAnswer(answer))),
        );
        self.combat_lane.extend(
            debts
                .into_iter()
                .flatten()
                .map(|d| (super::group::stamp(), CombatNotice::Action(d))),
        );
        self.combat_lane.extend(
            spell_state
                .take_effects()
                .into_iter()
                .map(|(stamp, e)| (stamp, CombatNotice::Spell(e))),
        );
        // Presentation has its own actual packet requests, never health authority.
        combat_presentation.event(event, objects);
        let feedback =
            combat::spell_feedback(event, self.catalogs.spells.as_ref().map(|s| &s.catalog))
                .is_some();
        if feedback {
            self.combat_lane
                .push((super::group::stamp(), CombatNotice::Feedback(event.clone())));
        }
        cast || action || aura || item || time || feedback
    }
    pub(super) fn combat_object_notice(
        &mut self,
        n: &ObjectNotice,
    ) -> Vec<((u16, bool), FieldNotice)> {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            spell_state,
            casting_items,
            combat_presentation,
            commands,
            selection,
            ..
        } = &mut *s;
        spell_state.notice(n);
        casting_items.notice(n, objects, commands);
        combat_presentation.notice(n);
        let mut out: Vec<_> = combat_watch::notice(n, objects, selection.guid)
            .into_iter()
            .map(|n| ((n.range, n.object), FieldNotice::Vital(n.notice)))
            .collect();
        out.extend(
            auras::field_notices(n, objects)
                .into_iter()
                .map(|n| ((n.range_start, n.object_watch), FieldNotice::Aura(n.notice))),
        );
        out
    }
    pub(super) fn deliver_combat_notice(&mut self, notice: CombatNotice) {
        let Some(ui) = &mut self.world_ui else { return };
        ui.script.host_out(|script| match notice {
            CombatNotice::Spell(effect) => ui.host.deliver_spell_effect(script, effect),
            CombatNotice::Action(debt) => ui.host.apply_action_debts_now(script, vec![debt]),
            CombatNotice::ItemAnswer(answer) => match answer.callback {
                super::casting_inventory::InventoryWait::CastFailure { spell, reason } => ui
                    .host
                    .show_cast_failure(script, spell, reason, Some(answer.entry), true),
                super::casting_inventory::InventoryWait::ActionSlots if answer.known => {
                    ui.host.recount_action_entry(script, answer.entry)
                }
                super::casting_inventory::InventoryWait::ActionSlots => {}
            },
            CombatNotice::Feedback(event) => {
                if let Some(feedback) = combat::spell_feedback(
                    &event,
                    ui.host.catalogs.spells.as_ref().map(|s| &s.catalog),
                ) {
                    script.hosted(&mut ui.host, |s| combat::fire(s, feedback));
                }
                ui.host
                    .shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::CombatLog(event));
            }
        });
    }
    pub(crate) fn actor_combat_frame(
        &self,
        guid: u64,
    ) -> Option<menilla_world::presentation::actors::ActorCombatFrame> {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            attack,
            names,
            combat_presentation,
            ..
        } = &mut *s;
        combat_presentation.frame(
            objects,
            guid,
            attack.engaged(guid),
            self.catalogs.spells.as_ref(),
            self.catalogs.spell_visuals.as_ref(),
            names,
        )
    }
    pub(crate) fn actor_combat_marker(
        &self,
        guid: u64,
        event: &menilla_world::runtime::actor_pose::CastAnimationEvent,
    ) {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            names,
            combat_presentation,
            ..
        } = &mut *s;
        combat_presentation.marker(objects, names, guid, event);
    }
    pub(crate) fn collect_combat_presentation(&mut self) {
        use super::aura_host::AuraHostAction;
        let actions = std::mem::take(&mut self.shared.borrow_mut().actions);
        for action in actions {
            if let HostAction::Aura(AuraHostAction::StopSpellKits {
                unit,
                allocation,
                spell_id,
            }) = &action
            {
                let mut s = self.shared.borrow_mut();
                let SharedState {
                    objects,
                    combat_presentation,
                    ..
                } = &mut *s;
                if objects
                    .object(*unit)
                    .is_some_and(|r| r.allocation == *allocation)
                {
                    combat_presentation.reap(objects, *unit, *spell_id, false);
                }
            }
            self.shared.borrow_mut().actions.push(action);
        }
        let debts = self.shared.borrow_mut().combat_presentation.take_debts();
        for debt in debts {
            if let super::combat_presentation::PresentationDebt::MeleeImpact {
                swing,
                text_only: false,
                ..
            } = &debt
            {
                if swing.displayed()
                    && self
                        .shared
                        .borrow()
                        .objects
                        .object(swing.victim)
                        .is_some_and(|r| r.is_unit())
                {
                    if let (Some(ui), Some(feedback)) =
                        (&mut self.world_ui, combat::melee_feedback(swing))
                    {
                        ui.script
                            .hosted(&mut ui.host, |s| combat::fire(s, feedback));
                    }
                }
            }
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::Combat(debt));
        }
    }
}
impl ClientHost {
    pub(super) fn combat_arrival(&mut self, script: &mut UiScript) {
        let ids = actions::net::arrival_begin(&mut self.shared.borrow_mut().action_state);
        for id in ids {
            let debts = actions::net::arrival_learn(
                &mut self.shared.borrow_mut().action_state,
                id,
                self.catalogs.spells.as_ref(),
            );
            self.apply_action_debts_now(script, debts);
            script.signal_point(self);
        }
        self.apply_action_debts_now(script, actions::net::arrival_book_ready());
        // Derive the existing VM macro records against the now-sorted book,
        // after its listeners and before any staged action word is loaded.
        script.hosted(self, |script| script.derive_macro_bindings(|_, _| true));
        let mut debts = actions::net::arrival_slots(&mut self.shared.borrow_mut().action_state);
        let slots_changed = debts.pop();
        self.apply_action_debts_now(script, debts);
        self.seed_action_vm(script);
        if let Some(signal) = slots_changed {
            self.apply_action_debts_now(script, vec![signal]);
        }
    }
    pub(super) fn combat_world_enter_action_bar(&mut self, script: &mut UiScript) {
        let debts = self.action_usable_debts(script, false);
        let offset = self.bonus_action_bar_offset();
        self.apply_action_debts_now(script, debts);
        script.set_bonus_bar_offset(offset);
        script.fire_event("UPDATE_BONUS_ACTIONBAR", vec![]);
        script.signal_point(self);
    }
    /// Source 0x5debcc, after the cascade/death/logout legs: class-family
    /// modifier gate first, then the silent edits queued by later book packets.
    pub(super) fn combat_arrival_tail(&mut self, _script: &mut UiScript) {
        let mut shared = self.shared.borrow_mut();
        if let Some(class) = shared
            .objects
            .active_player()
            .and_then(|g| shared.objects.object(g))
            .and_then(|p| p.fields.unit_class())
        {
            let family = self.catalogs.classes.spell_family(u32::from(class));
            if shared.spell_state.modifiers.class_family() != family {
                shared.spell_state.modifiers.set_class_family(family);
            }
        }
        actions::net::arrival_form_edits(
            &mut shared.action_state,
            self.catalogs.spells.as_ref(),
            false,
        );
    }
    pub(super) fn aura_entry(&mut self, script: &mut UiScript) {
        let snapshot = {
            let mut s = self.shared.borrow_mut();
            let now = s.world_elapsed;
            let SharedState { auras, objects, .. } = &mut *s;
            auras
                .player
                .enter_world(objects, self.catalogs.spells.as_ref(), now)
        };
        if let Some(snapshot) = snapshot {
            script.hosted(self, |s| snapshot.publish(s, auras::Publish::Entry));
        }
    }
    pub(super) fn deliver_vital(&mut self, script: &mut UiScript, n: combat_watch::VitalNotice) {
        use combat_watch::VitalNotice as N;
        match n {
            N::Usable => self.refresh_action_usable(script, true),
            N::Global(event) => {
                script.fire_event(event, vec![]);
                script.signal_point(self);
            }
            N::Signal {
                guid,
                event,
                bridge,
            } => {
                if !bridge || script.unit_has_field_watchers(guid) {
                    for token in script.unit_tokens_of(guid) {
                        script.fire_event(event, vec![ScriptValue::Str(token)]);
                    }
                }
                script.signal_point(self);
            }
            N::Died { guid } => {
                self.shared.borrow_mut().attack.died(guid);
                self.died_selection(script, guid);
            }
            N::Shapeshift => {
                self.commit_cast_views(script);
                script.fire_event("ACTIONBAR_UPDATE_STATE", vec![]);
                script.signal_point(self);
                script.fire_event("CURRENT_SPELL_CAST_CHANGED", vec![]);
                script.signal_point(self);
                script.set_bonus_bar_offset(self.bonus_action_bar_offset());
                script.fire_event("UPDATE_BONUS_ACTIONBAR", vec![]);
                script.signal_point(self);
            }
            // Visual/loot/death windows stay explicit rather than changing HP.
            other => self
                .shared
                .borrow_mut()
                .actions
                .push(HostAction::Vital(other)),
        }
    }
    pub(super) fn deliver_aura(&mut self, script: &mut UiScript, n: auras::AuraNotice) {
        match n {
            auras::AuraNotice::Unit { guid, bridge } => {
                if !bridge || script.unit_has_field_watchers(guid) {
                    for token in script.unit_tokens_of(guid) {
                        script.fire_event("UNIT_AURA", vec![ScriptValue::Str(token)]);
                    }
                }
                script.signal_point(self);
            }
            auras::AuraNotice::PlayerRebuild => {
                let snapshot = {
                    let mut s = self.shared.borrow_mut();
                    let now = s.world_elapsed;
                    let SharedState { auras, objects, .. } = &mut *s;
                    objects
                        .active_player()
                        .and_then(|g| objects.object(g))
                        .map(|o| {
                            auras
                                .player
                                .rebuild(&o.fields, self.catalogs.spells.as_ref(), now)
                        })
                };
                if let Some(snapshot) = snapshot {
                    script.hosted(self, |s| snapshot.publish(s, auras::Publish::Watch));
                }
            }
            auras::AuraNotice::Watch(watch) => self
                .shared
                .borrow_mut()
                .actions
                .push(HostAction::AuraWatch(watch)),
        }
    }
}
