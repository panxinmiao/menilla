//! Combat/book/aura packet places in the existing shared notification lane.
use super::{
    actions, auras, combat, combat_watch, host::SharedState, relation_host::FieldNotice,
    ClientHost, HostAction, NativeSession,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{ScriptValue, UiScript};
use menilla_session::world::ObjectNotice;
use std::time::Instant;

#[cfg(test)]
#[path = "combat_lane/world_cut_tests.rs"]
mod world_cut_tests;

pub(super) enum CombatNotice {
    LevelUp(benilla_protocol::messages::LevelUpInfo),
    ChestTarget {
        caster: u64,
        spell_id: u32,
        guid: u64,
    },
    Spell(super::spells::SpellEffect),
    Action(actions::ActionDebt),
    Feedback(SessionEvent),
    MeleeFeedback(combat::UnitCombat),
    ItemAnswer(super::casting_inventory::InventoryLanded),
    ItemRecord {
        entry: u32,
        known: bool,
    },
    ItemRefusal {
        entry: u32,
        callbacks: Vec<super::casting_inventory::InventoryWait>,
    },
}
impl NativeSession {
    pub(super) fn combat_event(&mut self, event: &SessionEvent) -> bool {
        let macros = self.world_ui.as_ref().map(|u| u.script.macro_bindings());
        let watch_trade_skill = self.world_ui.as_ref().is_some_and(|ui| ui.script.trade_skill_repeat().0 != 0);
        let mut s = self.shared.borrow_mut();
        let now = s.world_elapsed;
        let tick = s.ui_clock.borrow().frame().elapsed.as_millis() as u32;
        let time = s.game_time.on_message(event, tick).is_some();
        let aura = s.auras.event(event, now);
        let item = s.casting_items.event(event);
        if let SessionEvent::ItemTemplate { entry, info: Some(_) } = event {
            s.worn.item_landed(*entry);
        }
        let level_up = if let SessionEvent::LevelUp(info) = event {
            // SMSG_LEVELUP_INFO (0x5e38c0) owes a packet-place notice for the held player.
            if s.objects.active_player().is_some() {
                self.combat_lane
                    .push((super::group::stamp(), CombatNotice::LevelUp(*info)));
            }
            true
        } else {
            false
        };
        let SharedState {
            objects,
            spell_state,
            action_state,
            casting_items,
            commands,
            combat_presentation,
            cvars,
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
            watch_trade_skill,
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
        if let SessionEvent::ItemTemplate { entry, info } = event {
            self.combat_lane.push((
                super::group::stamp(),
                CombatNotice::ItemRecord {
                    entry: *entry,
                    known: info.is_some(),
                },
            ));
        }
        let landed = casting_items.take_landed();
        if let SessionEvent::ItemTemplate { entry, info: None } = event {
            if !landed.is_empty() {
                self.combat_lane.push((
                    super::group::stamp(),
                    CombatNotice::ItemRefusal {
                        entry: *entry,
                        callbacks: landed.into_iter().map(|a| a.callback).collect(),
                    },
                ));
            }
        } else {
            self.combat_lane.extend(
                landed
                    .into_iter()
                    .map(|answer| (super::group::stamp(), CombatNotice::ItemAnswer(answer))),
            );
        }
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
        if let SessionEvent::SpellGo {
            caster,
            spell_id,
            go_target: Some(guid),
            ..
        } = event
        {
            self.combat_lane.push((
                super::group::stamp(),
                CombatNotice::ChestTarget {
                    caster: *caster,
                    spell_id: *spell_id,
                    guid: *guid,
                },
            ));
        }
        // Presentation has its own actual packet requests, never health authority.
        let presentation = combat_presentation.event(event, objects);
        self.combat_lane.extend(
            combat_presentation
                .take_melee_feedback()
                .into_iter()
                .map(|feedback| (super::group::stamp(), CombatNotice::MeleeFeedback(feedback))),
        );
        let floating = super::combat_text_input::CombatTextReceipt::capture_packet(
            event,
            objects,
            self.catalogs.spells.as_ref(),
            cvars,
        );
        let has_floating = !floating.is_empty();
        for receipt in floating {
            combat_presentation.queue_fx_notice(
                super::combat_presentation::PresentationDebt::CombatText(receipt),
            );
        }
        let feedback =
            combat::spell_feedback(event, self.catalogs.spells.as_ref().map(|s| &s.catalog))
                .is_some();
        if feedback {
            self.combat_lane
                .push((super::group::stamp(), CombatNotice::Feedback(event.clone())));
        }
        cast || action || aura || item || time || feedback || has_floating || level_up || presentation
    }
    pub(super) fn combat_object_notice(
        &mut self,
        n: &ObjectNotice,
    ) -> Vec<((u16, bool), FieldNotice)> {
        if let ObjectNotice::Destroyed(guid) = n {
            self.chat_feed.xp_awarded.remove(guid);
        }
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
        if let Some(debt) = super::spell_fx_receipts::display_notice(
            n,
            objects,
            &self.names_watch,
            Some(&self.catalogs.creatures),
        ) {
            combat_presentation.queue_fx_notice(debt);
        }
        if let Some(debt) = super::spell_fx_receipts::aura_notice(n, objects) {
            combat_presentation.queue_fx_notice(debt);
        }
        for debt in super::spell_fx_receipts::morph_notice(
            n,
            objects,
            self.catalogs.spells.as_ref().map(|s| &s.catalog),
        ) {
            combat_presentation.queue_fx_notice(debt);
        }
        if let Some(receipt) = super::unit_fx_receipts::level_notice(n, objects) {
            combat_presentation.queue_fx_notice(
                super::combat_presentation::PresentationDebt::LevelUpFx(receipt),
            );
        }
        let mut out: Vec<_> = combat_watch::notice(n, objects, selection.guid)
            .into_iter()
            .map(|n| ((n.range, n.object), FieldNotice::Vital(n.notice)))
            .collect();
        out.extend(
            auras::field_notices(n, objects)
                .into_iter()
                .map(|n| ((n.range_start, n.object_watch), FieldNotice::Aura(n.notice))),
        );
        if let Some((index, line)) = super::chat::combat_events::watch::field_line(n, objects) {
            out.push(((index, false), FieldNotice::CombatChat(line)));
        }
        out
    }
    pub(super) fn deliver_combat_notice(&mut self, notice: CombatNotice) {
        if let CombatNotice::ChestTarget {
            caster,
            spell_id,
            guid,
        } = notice
        {
            let mut s = self.shared.borrow_mut();
            let opens = self.catalogs.spells.as_ref()
                .and_then(|spells| spells.catalog.get(spell_id))
                .is_some_and(|spell| spell.open_lock.is_some());
            if opens {
                if let Some(object) = s.objects.object(guid).filter(|record| {
                    record.fields.object_type()
                        == Some(benilla_protocol::messages::ObjectType::GameObject)
                }) {
                    let target = super::selection::ObjectRef::of(guid, object);
                    let loot = s.objects.self_guid() == Some(caster)
                        && object.fields.gameobject_type_id() == 3;
                    s.gameobject_animations.open(target);
                    if loot {
                        s.loot_latch.0 = Some(guid);
                    }
                }
            }
            return;
        }
        if let CombatNotice::ItemRefusal { entry, callbacks } = notice {
            self.shared
                .borrow_mut()
                .casting_items
                .begin_refusal_walk(entry, callbacks);
            loop {
                let callback = self.shared.borrow_mut().casting_items.next_refusal_step();
                let Some(callback) = callback else {
                    break;
                };
                self.deliver_combat_notice(CombatNotice::ItemAnswer(
                    super::casting_inventory::InventoryLanded {
                        entry,
                        callback,
                        known: false,
                    },
                ));
            }
            self.shared.borrow_mut().casting_items.end_refusal_walk();
            return;
        }
        if let CombatNotice::ItemAnswer(answer) = &notice {
            if answer.callback == super::casting_inventory::InventoryWait::LockKey {
                if let Some(ui) = self.world_ui.as_mut().filter(|_| answer.known) {
                    // OnLockKeyItem rebuilds the object currently held by GameTooltip (0x52ad10).
                    ui.script
                        .hosted(&mut ui.host, UiScript::tooltip_object_refresh);
                }
                return;
            }
            if let super::casting_inventory::InventoryWait::CombatLog(kind) = answer.callback {
                self.combat_log_item_answered(answer.entry, kind, answer.known);
                return;
            }
            if answer.callback == super::casting_inventory::InventoryWait::Stationery {
                super::mail_host::stationery_answer(
                    &mut self.shared.borrow_mut(),
                    &self.catalogs,
                    answer.entry,
                );
                return;
            }
            if answer.callback == super::casting_inventory::InventoryWait::ItemCooldown {
                let mut shared = self.shared.borrow_mut();
                let SharedState {
                    spell_state,
                    casting_items,
                    ..
                } = &mut *shared;
                spell_state.cooldowns.item_record_landed(
                    answer.entry,
                    casting_items.template(answer.entry, 0, super::query_cache::Ask::Read),
                    |id| {
                        self.catalogs
                            .spells
                            .as_ref()
                            .and_then(|s| s.catalog.get(id))
                    },
                );
            }
        }
        let Some(ui) = &mut self.world_ui else {
            if let CombatNotice::Spell(super::spells::SpellEffect::PrecastEnd {
                unit,
                tail: true,
                ..
            }) = &notice
            {
                let moving = {
                    let s = self.shared.borrow();
                    (s.objects.active_player() == Some(*unit))
                        .then(|| s.controller.borrow().spell_move_flags(&s.objects) & 0x200f != 0)
                };
                if let Some(moving) = moving {
                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .loot_precast_end_without_vm(moving);
                }
            }
            if let CombatNotice::ItemAnswer(answer) = notice {
                if matches!(
                    answer.callback,
                    super::casting_inventory::InventoryWait::Quest
                        | super::casting_inventory::InventoryWait::QuestReward
                ) {
                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .quest_item_answered_without_vm(
                            answer.entry,
                            answer.callback == super::casting_inventory::InventoryWait::QuestReward,
                        );
                }
                ClientHost::new(self.shared.clone(), self.catalogs.clone())
                    .merchant_record_without_vm(answer);
                {
                    let mut shared = self.shared.borrow_mut();
                    let SharedState {
                        inventory,
                        objects,
                        casting_items,
                        ..
                    } = &mut *shared;
                    inventory.answer_without_vm(answer, objects, casting_items);
                }
                if super::loot::handles_record(answer.callback) {
                    ClientHost::new(self.shared.clone(), self.catalogs.clone())
                        .loot_record_without_vm(answer);
                }
            }
            return;
        };
        ui.script.host_out(|script| match notice {
            CombatNotice::LevelUp(info) => ui.host.deliver_level_up(script, info),
            CombatNotice::ChestTarget { .. } => unreachable!("chest tail dispatched above"),
            CombatNotice::ItemRefusal { .. } => unreachable!("refusal walker dispatched above"),
            CombatNotice::ItemRecord { entry, known } => {
                ui.host.inventory_record_landed(script, entry, known)
            }
            CombatNotice::Spell(effect) => ui.host.deliver_spell_effect(script, effect),
            CombatNotice::Action(debt) => ui.host.apply_action_debts_now(script, vec![debt]),
            CombatNotice::ItemAnswer(answer) => {
                if ui.host.quest_log_answer(script, answer) {
                    return;
                }
                if matches!(
                    answer.callback,
                    super::casting_inventory::InventoryWait::Quest
                        | super::casting_inventory::InventoryWait::QuestReward
                ) {
                    if answer.known
                        || answer.callback == super::casting_inventory::InventoryWait::QuestReward
                    {
                        ui.host.quest_item_answered_here(
                            script,
                            answer.entry,
                            answer.callback == super::casting_inventory::InventoryWait::QuestReward,
                        );
                    }
                    return;
                }
                if ui.host.merchant_answer(script, answer) {
                    return;
                }
                if ui.host.profession_answer(script, answer) || ui.host.inventory_answer(script, answer) {
                    return;
                }
                if super::loot::handles_record(answer.callback) {
                    ui.host.loot_record_answer_here(script, answer);
                    return;
                }
                match answer.callback {
                    super::casting_inventory::InventoryWait::ItemCooldown => {
                        ui.host.replay_cooldowns(script, None);
                    }
                    super::casting_inventory::InventoryWait::CooldownQuery => {
                        if !answer.known {
                            return;
                        }
                        let mut shared = ui.host.shared.borrow_mut();
                        if let Some(u) = shared
                            .casting_items
                            .template(answer.entry, 0, super::query_cache::Ask::Read)
                            .and_then(|t| t.use_spell)
                        {
                            let spell = ui
                                .host
                                .catalogs
                                .spells
                                .as_ref()
                                .and_then(|s| s.catalog.get(u.spell_id));
                            if shared
                                .spell_state
                                .cooldowns
                                .info_item(
                                    u.spell_id,
                                    answer.entry,
                                    u.category,
                                    spell,
                                    Instant::now(),
                                )
                                .remaining_ms
                                > 0
                            {
                                shared.spell_state.cooldowns.flush_item_leg();
                            }
                        }
                        drop(shared);
                        ui.host.replay_cooldowns(script, None);
                    }
                    super::casting_inventory::InventoryWait::CastFailure { spell, reason } => ui
                        .host
                        .show_cast_failure(script, spell, reason, Some(answer.entry), true),
                    super::casting_inventory::InventoryWait::ActionSlots if answer.known => {
                        ui.host.recount_action_entry(script, answer.entry)
                    }
                    super::casting_inventory::InventoryWait::ActionSlots => {}
                    _ => unreachable!(
                        "inventory callback must have its source owner: {:?}",
                        answer.callback
                    ),
                }
            }
            CombatNotice::MeleeFeedback(feedback) => {
                script.hosted(&mut ui.host, |s| combat::fire(s, feedback));
            }
            CombatNotice::Feedback(event) => {
                if let Some(feedback) = combat::spell_feedback(
                    &event,
                    ui.host.catalogs.spells.as_ref().map(|s| &s.catalog),
                ) {
                    script.hosted(&mut ui.host, |s| combat::fire(s, feedback));
                }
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
            loot_latch,
            sheaths,
            spell_state,
            ..
        } = &mut *s;
        let mut frame = combat_presentation.frame(
            objects,
            guid,
            attack.engaged(guid),
            self.catalogs.spells.as_ref(),
            self.catalogs.spell_visuals.as_ref(),
            names,
        )?;
        frame.looting = super::loot::kneels(objects, loot_latch, guid);
        frame.sheath = sheaths.input(
            objects,
            guid,
            &self.catalogs.classes,
            objects.active_player() == Some(guid) && spell_state.auto_repeat.0.is_some(),
        );
        if let Some(input) = &mut frame.sheath {
            input.ranged_hold = frame.ranged_hold;
        }
        Some(frame)
    }
    /// The actual scanner/impact phase precedes EntityVisuals. It captures
    /// old Entity endpoints even when the same allocation reactivates now.
    pub(crate) fn actor_combat_entity_marker(
        &mut self,
        world: &menilla_world::WorldView,
        owner: menilla_world::effects::client::RenderOwner,
        event: &menilla_world::runtime::actor_pose::CastAnimationEvent,
    ) {
        let feedback = {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                objects,
                combat_presentation,
                ..
            } = &mut *s;
            combat_presentation.marker_bound(objects, world, owner, event);
            combat_presentation.take_melee_feedback()
        };
        // ChatDrain already passed when the scanner fires. This queue is read
        // by the following Net/ChatDrain, before any newly queued packet line.
        self.combat_lane.extend(
            feedback
                .into_iter()
                .map(|feedback| (super::group::stamp(), CombatNotice::MeleeFeedback(feedback))),
        );
    }
    pub(crate) fn finish_actor_combat_markers(&self, world: &menilla_world::WorldView) {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            combat_presentation,
            ..
        } = &mut *s;
        combat_presentation.retain_melee_entities(objects, world);
    }
    /// No incoming packet is required to drain last frame's marker feedback.
    /// Invoke at the existing next-pump chat drain, before the driver phase.
    pub(crate) fn flush_pending_melee_feedback(&mut self) {
        let lane = std::mem::take(&mut self.combat_lane);
        for (stamp, notice) in lane {
            if let CombatNotice::MeleeFeedback(feedback) = notice {
                self.deliver_combat_notice(CombatNotice::MeleeFeedback(feedback));
            } else {
                self.combat_lane.push((stamp, notice));
            }
        }
    }
    pub(crate) fn actor_melee_request(
        &self,
        owner: menilla_world::effects::client::Owner,
        request: menilla_assets::source_creature_animation::Request,
    ) -> bool {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            combat_presentation,
            ..
        } = &mut *s;
        combat_presentation.melee_request(objects, owner, request)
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
                    combat_presentation.reap(objects, *unit, *spell_id);
                }
            }
            self.shared.borrow_mut().actions.push(action);
        }
        let debts = self.shared.borrow_mut().combat_presentation.take_debts();
        for debt in debts {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::Combat(debt));
        }
    }
    /// Actor markers are produced after Engine.update. Only drain their new
    /// presentation work here; other synchronous VM work stays in the pump.
    pub(crate) fn take_render_combat_actions(
        &mut self,
    ) -> Vec<super::combat_presentation::PresentationDebt> {
        let mut shared = self.shared.borrow_mut();
        let actions = std::mem::take(&mut shared.actions);
        let mut debts = Vec::new();
        for action in actions {
            if let HostAction::Combat(debt) = action {
                debts.push(debt);
            } else {
                shared.actions.push(action);
            }
        }
        debts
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
    fn deliver_level_up(
        &mut self,
        script: &mut UiScript,
        info: benilla_protocol::messages::LevelUpInfo,
    ) {
        let level = info.level as i32;
        // 0x5e4086-0x5e410e: the level tutorials run ahead of the event.
        for &(threshold, id) in &super::tutorial::LEVEL_TRIGGERS {
            if level >= threshold {
                super::host::trigger_tutorial(script, &self.shared, id);
                script.signal_point(self);
            }
        }
        let [strength, agility, stamina, intellect, spirit] = info.stats;
        script.fire_event(
            "PLAYER_LEVEL_UP",
            [
                level,
                info.health,
                info.powers[0],
                i32::from(level >= 10),
                strength,
                agility,
                stamina,
                intellect,
                spirit,
            ]
            .into_iter()
            .map(|value| ScriptValue::Int(i64::from(value)))
            .collect(),
        );
        script.signal_point(self);
    }

    pub(super) fn deliver_vital(&mut self, script: &mut UiScript, n: combat_watch::VitalNotice) {
        use combat_watch::VitalNotice as N;
        match n {
            N::Usable => self.refresh_action_usable(script, true),
            N::Tutorial(id) => super::host::trigger_tutorial(script, &self.shared, id),
            N::Global(event) => {
                script.fire_event(event, vec![]);
                script.signal_point(self);
            }
            N::Player(event) => {
                script.fire_event(event, vec![ScriptValue::Str("player".into())]);
                script.signal_point(self);
            }
            N::RestState(state) => {
                script.fire_event("UPDATE_EXHAUSTION", vec![]);
                script.signal_point(self);
                let key = match state {
                    1 => Some("ERR_EXHAUSTION_RESTED"),
                    2 => Some("ERR_EXHAUSTION_NORMAL"),
                    _ => None,
                };
                if let Some(key) = key {
                    super::host::display_key(script, &self.shared, key);
                    script.signal_point(self);
                }
                if state == 1 {
                    super::host::trigger_tutorial(script, &self.shared, super::tutorial::id::RESTED);
                    script.signal_point(self);
                }
            }
            N::Signal {
                guid,
                event,
                bridge,
            } => {
                let signal = |script: &mut UiScript| {
                    if !bridge || script.unit_has_field_watchers(guid) {
                        for token in script.unit_tokens_of(guid) {
                            script.fire_event(event, vec![ScriptValue::Str(token)]);
                        }
                    }
                };
                if bridge && matches!(event, "UNIT_HEALTH" | "UNIT_MAXHEALTH") {
                    let vital = self
                        .shared
                        .borrow()
                        .objects
                        .object(guid)
                        .map(|object| {
                            (
                                object.fields.unit_health().unwrap_or(0),
                                object.fields.unit_max_health().unwrap_or(0),
                            )
                        });
                    script.hosted(self, |s| {
                        s.unit_health_watchers(
                            guid,
                            benilla_ui::script::HealthWatch {
                                bar: vital.map(|(health, max)| (health as i32 as f32, max as i32 as f32)),
                                tooltip: vital.filter(|_| event == "UNIT_HEALTH"),
                            },
                            signal,
                        )
                    });
                } else {
                    script.hosted(self, signal);
                }
            }
            N::Died { guid } => {
                let (own, latched) = {
                    let s = self.shared.borrow();
                    (
                        s.objects.active_player() == Some(guid),
                        s.interaction_guid == Some(guid),
                    )
                };
                if own {
                    self.death_arm_release_here();
                    self.selection_call(script, &benilla_ui::script::ScriptCall::ClearTarget);
                }
                if own || latched {
                    self.release_latch_here(script, own);
                }
                if own {
                    // OnDied's player leg: loot release, the light questgiver
                    // sweep, then CancelCast(1,1,0x1c), with listeners in place.
                    self.loot_leave_here(script);
                    self.quest_query_death();
                    {
                        let mut s = self.shared.borrow_mut();
                        let me = s.objects.active_player();
                        let commands = s.commands.clone();
                        s.spell_state.cancel_reaping(
                            true,
                            true,
                            0x1c,
                            self.catalogs.spells.as_ref().map(|s| &s.catalog),
                            me,
                            &commands,
                        );
                    }
                    self.finish_casts(script);
                    self.death_taxi_repop_here();
                }
                self.shared.borrow_mut().attack.died(guid);
                if own {
                    self.death_signal_here(script);
                }
                self.cancel_cast_bound_to_dead_unit(guid, Some(script));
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
            N::HealthColour { guid } => super::nameplate_facts::refresh_nameplate_colour_here(
                script, &self.shared, &self.catalogs, guid,
            ),
            N::HealthFlash { guid } => script.flash_nameplate(guid),
            N::Revived => {
                script.unlock_all_items();
                self.inventory_sync_locks(script);
                script.fire_event("PLAYER_ALIVE", vec![]);
                script.signal_point(self);
            }
            N::InputTick { guid } => self.stop_mover_auto_move_here(Some(script), guid, true),
            N::AutoMoveStop { guid } => self.stop_mover_auto_move_here(Some(script), guid, false),
        }
    }
    pub(super) fn deliver_aura(&mut self, script: &mut UiScript, n: auras::AuraNotice) {
        match n {
            auras::AuraNotice::Unit { guid, bridge } => {
                script.hosted(self, |s| {
                    if !bridge || s.unit_has_field_watchers(guid) {
                        for token in s.unit_tokens_of(guid) {
                            s.fire_event("UNIT_AURA", vec![ScriptValue::Str(token)]);
                        }
                    }
                });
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
            auras::AuraNotice::Watch(_) => {} // consumed by the session's combat chat lane
        }
    }
}
