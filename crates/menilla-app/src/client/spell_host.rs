//! Synchronous player cast continuation over the canonical owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    host,
    selection::{
        self,
        host::{SelectionVm, Signalled},
    },
    spells::{self, ladder::CastStage, CastBarEdge, SpellEffect},
    ClientHost, HostAction,
};
use benilla_ui::script::{ScriptCall, ScriptValue, UiScript};
use std::time::Instant;

impl ClientHost {
    pub(super) fn control_effects_here(
        &mut self,
        script: &mut UiScript,
        effects: impl IntoIterator<Item = super::control::ControlEffect>,
    ) {
        for effect in effects {
            match effect {
                super::control::ControlEffect::CancelForInput { mover_is_player } => {
                    self.cancel_cast_here(script, false, mover_is_player)
                }
                super::control::ControlEffect::AbortCast => {
                    self.cancel_cast_here(script, true, false)
                }
                super::control::ControlEffect::ClearAfk => {
                    let remote_view = self.shared.borrow().far_sight.on();
                    if !remote_view {
                        self.clear_afk_for_movement(script);
                    }
                }
                super::control::ControlEffect::CloseLoot => self.loot_move_here(script),
                super::control::ControlEffect::StopAutoMove => self.stop_auto_move_here(script),
                super::control::ControlEffect::AutoFollowEnd => self.signal_follow_end(script),
                super::control::ControlEffect::ApproachArrived { guid, allocation, verb } => {
                    self.approach_arrived_here(
                        script,
                        super::selection::ObjectRef { guid, allocation },
                        verb,
                    );
                }
                super::control::ControlEffect::UsableRefresh => {
                    self.refresh_action_usable(script, true)
                }
                effect => {
                    host::control_effects(script, &self.shared, [effect]);
                    script.signal_point(self);
                }
            }
        }
    }
    pub(super) fn with_spell_context<R>(
        &mut self,
        permitted: bool,
        run: impl FnOnce(
            &mut spells::SpellState,
            &spells::ladder::CastContext<'_>,
            &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        ) -> R,
    ) -> Option<R> {
        self.with_cast_actor(permitted, None, run)
    }

    pub(super) fn with_cursor_context<R>(
        &mut self,
        permitted: bool,
        run: impl FnOnce(
            &mut spells::SpellState,
            &spells::ladder::CastContext<'_>,
            &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        ) -> R,
    ) -> Option<R> {
        let caster = self.shared.borrow().spell_state.targeting.caster();
        self.with_cast_actor(permitted, caster, run)
    }

    fn with_cast_actor<R>(
        &mut self,
        permitted: bool,
        unit: Option<u64>,
        run: impl FnOnce(
            &mut spells::SpellState,
            &spells::ladder::CastContext<'_>,
            &crossbeam_channel::Sender<menilla_session::ClientCommand>,
        ) -> R,
    ) -> Option<R> {
        // No Lua executes while the state is lent. The actual record is restored
        // before any signal point, including a nested call's live reads.
        let mut s = self.shared.borrow_mut();
        let mut state = std::mem::take(&mut s.spell_state);
        let mut facts = super::spell_facts::ActualFacts::from_state(&s);
        if let Some(caster) = unit {
            facts.engaged = s.attack.engaged(caster);
        }
        let result = facts.with_caster_context(&self.catalogs, permitted, unit, |ctx| {
            run(&mut state, ctx, &s.commands)
        });
        s.spell_state = state;
        result
    }
    /// CGItem::Use reaches this same ladder with its actual item commit. The
    /// item source has no attack-pick hold and preserves its opcode/ordinal.
    pub(super) fn try_item_cast_here(
        &mut self,
        script: &mut UiScript,
        id: u32,
        commit: spells::CastCommit,
        on_self: bool,
        may_cast: bool,
    ) {
        let mut mark = self.report_mark();
        let stage = self
            .with_spell_context(may_cast, |state, ctx, commands| {
                state.start_commit_attempt(id, commit, on_self, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }
    pub(super) fn try_cast_here(
        &mut self,
        script: &mut UiScript,
        id: u32,
        on_self: bool,
        may_cast: bool,
    ) {
        let mut mark = self.report_mark();
        let stage = self
            .with_spell_context(may_cast, |state, ctx, commands| {
                state.start_attempt(id, on_self, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }
    pub(super) fn pet_cast_here(
        &mut self,
        script: &mut UiScript,
        id: u32,
        caster: u64,
        target: Option<u64>,
    ) {
        let mut mark = self.report_mark();
        let stage = self
            .with_cast_actor(true, Some(caster), |state, ctx, commands| {
                state.start_pet_attempt(id, caster, target, false, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, true);
    }
    /// Source SendAtObject is the ordinary ladder with its caller-bound GUID
    /// pair. It never resolves that GameObject as the selected unit.
    pub(super) fn gameobject_cast_here(
        &mut self,
        script: &mut UiScript,
        id: u32,
        guid: u64,
        may_cast: bool,
    ) {
        let mut mark = self.report_mark();
        let stage = self
            .with_spell_context(may_cast, |state, ctx, commands| {
                state.start_object_attempt(id, guid, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }
    /// CastDuelSpell supplies a unit without changing the live selection.
    pub(super) fn unit_cast_here(&mut self, script: &mut UiScript, id: u32, guid: u64) {
        let mut mark = self.report_mark();
        let stage = self
            .with_spell_context(true, |state, ctx, commands| {
                state.start_unit_attempt(id, guid, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, true);
    }
    /// InteractWithSpell runs the ordinary attempt with the press's body.
    pub(super) fn body_cast_here(
        &mut self,
        script: &mut UiScript,
        spell_id: u32,
        body: super::selection::ObjectRef,
        may_cast: bool,
    ) {
        let mut mark = self.report_mark();
        let stage = self
            .with_spell_context(may_cast, |state, ctx, commands| {
                state.start_body_attempt(spell_id, body, ctx, commands, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }
    /// The source object was admitted by the press's word/lock picker. This
    /// cursor arm has no second range/lock gate; the server owns its refusal.
    pub(super) fn bind_gameobject_cursor_here(
        &mut self,
        script: &mut UiScript,
        guid: u64,
        may_cast: bool,
    ) {
        let mut mark = self.report_mark();
        let sent = {
            let mut s = self.shared.borrow_mut();
            let charmed = s
                .objects
                .active_player()
                .and_then(|g| s.objects.object(g))
                .is_some_and(|r| r.fields.unit_charmed_by().is_some());
            let held = s.objects.object(guid).is_some_and(|r| {
                r.fields.object_type() == Some(benilla_protocol::messages::ObjectType::GameObject)
            });
            if !may_cast || charmed || !held || !s.spell_state.pending.has_caster() {
                false
            } else if let Some((id, commit, word)) = s
                .spell_state
                .targeting
                .pending()
                .filter(|(_, _, w)| w & 0x4800 != 0)
            {
                let _ = word;
                s.spell_state.bind_record_target(
                    id,
                    commit,
                    benilla_protocol::messages::UseItemTarget::Object(guid),
                );
                true
            } else {
                false
            }
        };
        self.run_cast_stage(
            script,
            sent.then_some(CastStage::CursorSend {
                reread_word: false,
                now: Instant::now(),
            }),
            &mut mark,
            may_cast,
        );
    }
    pub(super) fn bind_location_cursor_here(
        &mut self,
        script: &mut UiScript,
        point: [f32; 3],
        may_cast: bool,
    ) {
        if !may_cast || !point.iter().all(|coord| coord.is_finite()) {
            return;
        }
        let mut mark = self.report_mark();
        let stage = self.shared.borrow_mut().spell_state.bind_location_cursor(point, Instant::now());
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }

    pub(super) fn bind_corpse_cursor_here(
        &mut self,
        script: &mut UiScript,
        corpse: super::selection::ObjectRef,
        may_cast: bool,
    ) {
        let target = {
            let shared = self.shared.borrow();
            let own = shared
                .spell_state
                .targeting
                .caster()
                .or_else(|| shared.objects.active_player())
                .and_then(|guid| shared.objects.object(guid));
            shared
                .objects
                .object(corpse.guid)
                .filter(|record| {
                    record.allocation == corpse.allocation
                        && record.fields.created_as()
                            == Some(benilla_protocol::messages::ObjectType::Corpse)
                })
                .and_then(|record| {
                    let (_, _, word) = shared.spell_state.targeting.pending()?;
                    let friendly = super::relations::corpse_friendly(
                        &record.fields,
                        Some(&self.catalogs.factions),
                        own.map(|player| &player.fields),
                    );
                    spells::targeting::corpse_bind(word, &record.fields, friendly)
                })
        };
        let Some(target) = target else { return };
        let mut mark = self.report_mark();
        let stage = self
            .with_cursor_context(may_cast, |state, ctx, _| {
                state.bind_corpse_cursor(corpse.guid, target, ctx, Instant::now())
            })
            .flatten();
        self.run_cast_stage(script, stage, &mut mark, may_cast);
    }

    pub(super) fn run_cast_stage(
        &mut self,
        script: &mut UiScript,
        mut stage: Option<CastStage>,
        mark: &mut <Self as SelectionVm>::ReportMark,
        permitted: bool,
    ) {
        loop {
            selection::host::point(self, script, mark);
            let Some(current) = stage else { break };
            let caster = current.caster(&self.shared.borrow().spell_state);
            match current {
                CastStage::AttackToggle => {
                    self.attack_at(script, None, true, permitted);
                    stage = None;
                }
                CastStage::AttackPick(attempt) => {
                    if let Some(caster) = caster {
                        let Some(guid) = self.pet_attack_pick(script, caster, attempt.attack_guid)
                        else {
                            return;
                        };
                        // The pick can run Lua. Repeat TryCast's pre-pick rungs against the live
                        // unit and slot, then continue at the target the validator settled.
                        stage = self
                            .with_cast_actor(permitted, Some(caster), |state, ctx, commands| {
                                state.start_pet_attempt(
                                    attempt.spell_id,
                                    caster,
                                    Some(guid),
                                    true,
                                    ctx,
                                    commands,
                                    Instant::now(),
                                )
                            })
                            .flatten();
                    } else {
                        let mut at = Signalled::capture(self);
                        let owed =
                            self.selection_step(permitted, |c, h, _, now, range, projection| {
                                c.pick_for_attack(
                                    attempt.attack_guid,
                                    true,
                                    now,
                                    h,
                                    range,
                                    projection,
                                )
                            });
                        selection::host::settle(self, script, &mut at, owed);
                        stage = self
                            .with_spell_context(permitted, |state, ctx, commands| {
                                state.attempt_after_pick(attempt, ctx, commands)
                            })
                            .flatten();
                    }
                }
                CastStage::AutoRepeatStop { .. } => {
                    self.stop_attack_here(script);
                    stage = self
                        .with_cast_actor(permitted, caster, |state, ctx, commands| {
                            state.resume(current, ctx, commands)
                        })
                        .flatten();
                }
                CastStage::AttackTail(attempt) => {
                    // TryCast 0x6e51b5 uses the attempt's guid as its pick left it,
                    // not a listener's later selection. Ordinary damage spells and
                    // self buffs do not acquire the on-next-swing/Ex auto-attack tail.
                    let target = {
                        let s = self.shared.borrow();
                        let initiates = self
                            .catalogs
                            .spells
                            .as_ref()
                            .and_then(|sp| sp.catalog.get(attempt.spell_id))
                            .is_some_and(|d| d.initiates_auto_attack());
                        let already = caster
                            .or_else(|| s.objects.active_player())
                            .is_none_or(|me| s.attack.engaged(me));
                        (initiates && !already)
                            .then_some(attempt.attack_guid)
                            .flatten()
                    };
                    if let Some((unit, guid)) = caster.zip(target) {
                        self.pet_cast_attack_tail(script, unit, guid);
                    } else if let Some(guid) = target {
                        let mut at = Signalled::capture(self);
                        let owed = self.selection_step(permitted, |c, _, _, _, _, _| {
                            c.owing(|c| c.start_cast_attack(guid, attempt.control_lost))
                        });
                        selection::host::settle(self, script, &mut at, owed);
                    }
                    stage = self
                        .with_cast_actor(permitted, caster, |state, ctx, commands| {
                            state.resume(CastStage::AttackTail(attempt), ctx, commands)
                        })
                        .flatten();
                }
                _ => {
                    stage = self
                        .with_cast_actor(permitted, caster, |state, ctx, commands| {
                            state.resume(current, ctx, commands)
                        })
                        .flatten()
                }
            }
        }
    }
    pub(super) fn finish_casts(&mut self, script: &mut UiScript) {
        loop {
            let stage = self.shared.borrow_mut().spell_stages.pop_front();
            // BindTarget's Changed effects precede CursorSend. The producer
            // captured this mark before binding, so nested listeners can cancel
            // or replace the record before SendCast reads it.
            let Some((mut mark, stage)) = stage else {
                break;
            };
            self.run_cast_stage(script, Some(stage), &mut mark, true);
        }
    }
    /// OnDied (0x6058c7–0x6058e0) checks the bound record before deselecting the
    /// dying unit. A cast targeting another unit keeps its server-owned result.
    pub(super) fn cancel_cast_bound_to_dead_unit(
        &mut self,
        guid: u64,
        script: Option<&mut UiScript>,
    ) {
        let mut mark = {
            let mut s = self.shared.borrow_mut();
            if s.spell_state.slot().is_none() || s.spell_state.pending.record_target() != Some(guid)
            {
                return;
            }
            let mark = s.spell_state.effect_mark();
            let me = s.objects.active_player();
            let commands = s.commands.clone();
            s.spell_state.cancel_reaping(
                true,
                true,
                0x65, // SPELL_FAILED_TARGETS_DEAD
                self.catalogs.spells.as_ref().map(|s| &s.catalog),
                me,
                &commands,
            );
            if script.is_none() {
                s.spell_state.take_effects_since(mark);
            }
            mark
        };
        if let Some(script) = script {
            self.flush_spell_since(script, &mut mark);
        }
    }
    pub(super) fn spell_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match *call {
            ScriptCall::CastSpell {
                spell_id,
                on_self,
                may_cast,
            } => {
                let toggle = {
                    let s = self.shared.borrow();
                    self.catalogs
                        .spells
                        .as_ref()
                        .and_then(|sp| {
                            Some((
                                sp,
                                s.objects.object(s.objects.active_player()?)?,
                                sp.catalog.get(spell_id)?,
                            ))
                        })
                        .map(|(sp, me, d)| {
                            if super::actions::toggle::active_action_toggle(spell_id, d, &me.fields)
                            {
                                Some(true)
                            } else if s.spell_state.targeting.spell() == Some(spell_id) {
                                None
                            } else {
                                super::actions::toggle::form_recast_disposition(
                                    d,
                                    me.fields.unit_shapeshift_form(),
                                    sp.forms.get(&u32::from(me.fields.unit_shapeshift_form())),
                                )
                            }
                        })
                        .flatten()
                };
                if let Some(cancel) = toggle {
                    if cancel {
                        self.send_cancel_aura(spell_id)
                    };
                    return true;
                }
                if self.shared.borrow().spell_state.targeting.spell() == Some(spell_id) {
                    let mut mark = self.report_mark();
                    {
                        let mut s = self.shared.borrow_mut();
                        let commands = s.commands.clone();
                        s.spell_state.stop_targeting(&commands);
                    }
                    selection::host::point(self, script, &mut mark);
                } else {
                    self.try_cast_here(script, spell_id, on_self, may_cast)
                }
            }
            ScriptCall::CastShapeshiftForm { spell_id, may_cast } => {
                let disposition = {
                    let s = self.shared.borrow();
                    self.catalogs
                        .spells
                        .as_ref()
                        .and_then(|sp| {
                            Some((
                                sp,
                                s.objects.object(s.objects.active_player()?)?,
                                sp.catalog.get(spell_id)?,
                            ))
                        })
                        .and_then(|(sp, me, d)| {
                            if d.shapeshift_form.unwrap_or(0) == 0 {
                                super::actions::toggle::active_action_toggle(
                                    spell_id, d, &me.fields,
                                )
                                .then_some(true)
                            } else {
                                super::actions::toggle::form_recast_disposition(
                                    d,
                                    me.fields.unit_shapeshift_form(),
                                    sp.forms.get(&u32::from(me.fields.unit_shapeshift_form())),
                                )
                            }
                        })
                };
                match disposition {
                    Some(true) => self.send_cancel_aura(spell_id),
                    Some(false) => {}
                    None => self.try_cast_here(script, spell_id, false, may_cast),
                }
            }
            ScriptCall::SpellStopCasting => self.cancel_cast_here(script, true, false),
            ScriptCall::SpellStopTargeting => {
                let mut mark = self.report_mark();
                {
                    let mut s = self.shared.borrow_mut();
                    let commands = s.commands.clone();
                    s.spell_state.stop_targeting(&commands);
                }
                selection::host::point(self, script, &mut mark);
            }
            ScriptCall::SpellTargetUnit(ref token) => {
                let mut mark = self.report_mark();
                let guid = self.token_guid(token);
                let stage = self
                    .with_cursor_context(true, |state, ctx, commands| {
                        if let Some(guid) = guid {
                            state.bind_cursor(guid, true, ctx, commands, Instant::now())
                        } else {
                            state.cursor_unit_missing(ctx, commands)
                        }
                    })
                    .flatten();
                self.run_cast_stage(script, stage, &mut mark, true);
            }
            _ => return false,
        }
        true
    }
    fn send_cancel_aura(&mut self, id: u32) {
        let mut s = self.shared.borrow_mut();
        if s.commands
            .send(menilla_session::ClientCommand::CancelAura { spell_id: id })
            .is_err()
        {
            s.errors.push("CancelAura owner closed".into())
        }
    }
    pub(super) fn cancel_cast_here(
        &mut self,
        script: &mut UiScript,
        esc: bool,
        mover_is_player: bool,
    ) {
        let mut mark = self.report_mark();
        {
            let mut s = self.shared.borrow_mut();
            let me = s.objects.active_player();
            let commands = s.commands.clone();
            s.spell_state.self_cancel(
                esc,
                me,
                self.catalogs.spells.as_ref().map(|s| &s.catalog),
                &commands,
            );
        }
        selection::host::point(self, script, &mut mark);
        if !esc {
            {
                let mut s = self.shared.borrow_mut();
                let commands = s.commands.clone();
                s.spell_state.cancel_channel_for_move(
                    mover_is_player,
                    self.catalogs.spells.as_ref().map(|s| &s.catalog),
                    &commands,
                    Instant::now(),
                );
            }
            selection::host::point(self, script, &mut mark);
        }
    }
    /// The caller captures this mark before its mutation. Never consume another
    /// synchronous call's earlier queued effects while settling a nested verb.
    pub(super) fn flush_spell_since(&mut self, script: &mut UiScript, mark: &mut u64) {
        self.signal_spell_since(script, mark);
        self.commit_cast_views(script);
        script.signal_point(self);
    }
    pub(super) fn commit_cast_views(&self, script: &mut UiScript) {
        let s = self.shared.borrow();
        let attacking = s
            .objects
            .active_player()
            .is_some_and(|g| s.attack.engaged(g));
        let view = s.spell_state.view(&s.objects, attacking);
        script.set_cast_view(view);
        script.set_spell_targeting(view.targeting.is_some());
        script.set_item_pick_armed(s.spell_state.targeting.wants_item());
        script.set_location_pick_armed(s.spell_state.targeting.wants_location());
        // The cursor UI admits exactly the held units which the live binder accepts.
        let units = super::spell_facts::ActualFacts::from_state(&s)
            .with_caster_context(
                &self.catalogs,
                true,
                s.spell_state.targeting.caster(),
                |ctx| {
                    s.objects
                        .objects()
                        .map(|(guid, _)| guid)
                        .filter(|&g| s.spell_state.can_target_cursor(g, ctx))
                        .collect::<Vec<_>>()
                },
            )
            .unwrap_or_default();
        script.set_spell_targetable_units(units);
    }
    pub(super) fn signal_spell_since(&mut self, script: &mut UiScript, mark: &mut u64) {
        let effects = {
            let mut s = self.shared.borrow_mut();
            let effects = s.spell_state.take_effects_since(*mark);
            *mark = s.spell_state.effect_mark();
            effects
        };
        for (stamp, effect) in effects {
            self.replay_cooldowns(script, Some(stamp));
            self.deliver_spell_effect(script, effect);
        }
        self.replay_cooldowns(script, None);
    }
    pub(super) fn replay_cooldowns(&mut self, script: &mut UiScript, until: Option<u64>) {
        use spells::{lanes::Until, Signal};
        loop {
            let signal = {
                let mut s = self.shared.borrow_mut();
                let lim = until.map_or_else(Until::all, Until::through);
                s.spell_state.next_cooldown_signal(lim)
            };
            let Some((_, signal)) = signal else { break };
            self.commit_cast_views(script);
            match signal {
                Signal::Pair => {
                    script.fire_event("ACTIONBAR_UPDATE_COOLDOWN", vec![]);
                    script.fire_event("SPELL_UPDATE_COOLDOWN", vec![])
                }
                Signal::Usable => self.refresh_action_usable(script, true),
                Signal::Bags => script.fire_event("BAG_UPDATE_COOLDOWN", vec![]),
                Signal::Pet => script.fire_event("PET_BAR_UPDATE_COOLDOWN", vec![]),
            }
            script.signal_point(self);
        }
        if until.is_none() {
            let mut s = self.shared.borrow_mut();
            s.spell_state.cooldowns.end_replay();
            s.spell_state.pet_cooldowns.end_replay();
        }
    }
    pub(super) fn deliver_spell_effect(&mut self, script: &mut UiScript, effect: SpellEffect) {
        self.commit_cast_views(script);
        if let SpellEffect::PrecastEnd {
            unit, tail: true, ..
        } = &effect
        {
            let moving = {
                let s = self.shared.borrow();
                (s.objects.active_player() == Some(*unit))
                    .then(|| s.controller.borrow().spell_move_flags(&s.objects) & 0x200f != 0)
            };
            if let Some(moving) = moving {
                self.loot_precast_end_here(script, moving);
            }
        }

        if matches!(
            effect,
            SpellEffect::PrecastStart { .. }
                | SpellEffect::Go { .. }
                | SpellEffect::AbortCasting { .. }
        ) {
            let mut s = self.shared.borrow_mut();
            let unit = match effect {
                SpellEffect::PrecastStart { unit, .. } | SpellEffect::AbortCasting { unit, .. } => {
                    unit
                }
                SpellEffect::Go { caster, .. } => caster,
                _ => unreachable!(),
            };
            let weapon = super::combat_presentation::ranged_weapon_visual(
                &s.objects,
                unit,
                self.catalogs.item_displays.as_ref(),
                |entry| {
                    s.casting_items
                        .template(entry, 0, super::query_cache::Ask::Read)
                },
            );
            let repeat = s.spell_state.auto_repeat.0;
            let super::host::SharedState {
                objects,
                combat_presentation,
                ..
            } = &mut *s;
            if combat_presentation.spell_effect(
                &effect,
                objects,
                self.catalogs.spells.as_ref(),
                self.catalogs.spell_visuals.as_ref(),
                weapon,
                repeat,
            ) {
                return;
            }
        }
        match effect {
            SpellEffect::Changed => {
                script.fire_event("ACTIONBAR_UPDATE_STATE", vec![]);
                script.fire_event("CURRENT_SPELL_CAST_CHANGED", vec![])
            }
            SpellEffect::AutoRepeat(on) => script.fire_event(
                if on {
                    "START_AUTOREPEAT_SPELL"
                } else {
                    "STOP_AUTOREPEAT_SPELL"
                },
                vec![],
            ),
            SpellEffect::Bar(edge) => {
                use ScriptValue::{Number, Str};
                let (event, args) = match edge {
                    CastBarEdge::Start {
                        spell_id,
                        cast_time_ms,
                    } => (
                        "SPELLCAST_START",
                        vec![
                            Str(self
                                .catalogs
                                .spells
                                .as_ref()
                                .and_then(|s| s.catalog.get(spell_id))
                                .filter(|d| !d.no_casting_bar_text())
                                .map_or_else(String::new, |d| d.name.clone())),
                            Number(cast_time_ms as f64),
                        ],
                    ),
                    CastBarEdge::Stop => ("SPELLCAST_STOP", vec![]),
                    CastBarEdge::Failed => ("SPELLCAST_FAILED", vec![]),
                    CastBarEdge::Interrupted => ("SPELLCAST_INTERRUPTED", vec![]),
                    CastBarEdge::Delayed { delay_ms } => {
                        ("SPELLCAST_DELAYED", vec![Number(delay_ms as f64)])
                    }
                    CastBarEdge::ChannelUpdate { remaining_ms } => (
                        "SPELLCAST_CHANNEL_UPDATE",
                        vec![Number(remaining_ms as f64)],
                    ),
                    CastBarEdge::ChannelStart {
                        spell_id,
                        duration_ms,
                    } => {
                        let Some(d) = self
                            .catalogs
                            .spells
                            .as_ref()
                            .and_then(|s| s.catalog.get(spell_id))
                            .filter(|d| duration_ms != 0 && !d.no_channel_bar())
                        else {
                            return;
                        };
                        let name = if d.channel_bar_own_name() {
                            d.name.clone()
                        } else {
                            script
                                .lua()
                                .globals()
                                .get::<String>("CHANNELING")
                                .unwrap_or_default()
                        };
                        (
                            "SPELLCAST_CHANNEL_START",
                            vec![Number(duration_ms as f64), Str(name)],
                        )
                    }
                };
                script.fire_event(event, args);
            }
            SpellEffect::Refused {
                spell_id,
                reason,
                arg,
            } => {
                self.show_cast_failure(script, spell_id, reason, arg, false);
                script.trade_skill_cast_failed(spell_id);
            }
            SpellEffect::ServerRefusalTail {
                spell_id,
                reason,
                arg,
            } => {
                script.signal_point(self);
                let mut tail_mark = self.report_mark();
                let reaches = {
                    let s = self.shared.borrow();
                    super::cast_fail::report_reaches_pop(
                        reason,
                        arg,
                        self.catalogs
                            .spells
                            .as_ref()
                            .and_then(|s| s.catalog.get(spell_id)),
                        self.catalogs.spells.as_ref().map(|s| &s.forms),
                        |entry| {
                            s.casting_items
                                .template(entry, 0, super::query_cache::Ask::Read)
                                .is_some()
                        },
                    )
                };
                {
                    let mut s = self.shared.borrow_mut();
                    let commands = s.commands.clone();
                    s.spell_state
                        .report_tail(spell_id, reason, true, reaches, &commands);
                }
                selection::host::point(self, script, &mut tail_mark);
                {
                    let mut s = self.shared.borrow_mut();
                    let commands = s.commands.clone();
                    s.spell_state.finish_result(
                        spell_id,
                        false,
                        Some(reason),
                        self.catalogs
                            .spells
                            .as_ref()
                            .and_then(|s| s.catalog.get(spell_id)),
                        &commands,
                    );
                }
                selection::host::point(self, script, &mut tail_mark);
            }
            SpellEffect::Tutorial(id) => host::trigger_tutorial(script, &self.shared, id),
            SpellEffect::Line(line) => {
                use spells::validator::RefusalLine;
                let (key, arg) = match line {
                    RefusalLine::AlreadyKnown(id) => {
                        ("ERR_SPELL_ALREADY_KNOWN_S", self.spell_name(id))
                    }
                    RefusalLine::PetAlreadyKnown(id) => {
                        ("ERR_PET_SPELL_ALREADY_KNOWN_S", self.spell_name(id))
                    }
                    RefusalLine::TooManyPets => (
                        "ERR_TAME_FAILED",
                        script
                            .lua()
                            .globals()
                            .get::<String>("PETTAME_TOOMANY")
                            .unwrap_or_default(),
                    ),
                };
                let template = script
                    .lua()
                    .globals()
                    .get::<String>(key)
                    .unwrap_or_default();
                self.display_cast_text(script, key, template.replacen("%s", &arg, 1));
            }
            SpellEffect::Chain(id) => self.try_cast_here(script, id, false, true),
            SpellEffect::RangedSheath { unit } => {
                self.shared.borrow_mut().actions.push(HostAction::Combat(
                    super::combat_presentation::PresentationDebt::Sheath { unit, state: 2 },
                ));
            }
            SpellEffect::ProfessionOpen(id) => {
                self.profession_opener(script, id);
            }
            SpellEffect::TradeSkillDisarm => script.trade_skill_disarm(),
            SpellEffect::TradeSkillGo { spell_id, at } => {
                if let Some(recast) = script.trade_skill_spell_go(spell_id) {
                    self.try_cast_here(script, recast, false, true);
                    script.trade_skill_recast_sent();
                    script.signal_point(self);
                }
                if let Some(spell) = self.catalogs.spells.as_ref().and_then(|s| s.catalog.get(spell_id)) {
                    let mut s = self.shared.borrow_mut();
                    let super::SharedState { objects, spell_state, .. } = &mut *s;
                    let fields = objects.active_player().and_then(|g| objects.object(g)).map(|o| &o.fields);
                    spell_state.finish_trade_skill_go(spell_id, spell, fields, at);
                }
            }
            SpellEffect::SendFailed(command) => self
                .shared
                .borrow_mut()
                .errors
                .push(format!("world command owner closed: {command}")),
            SpellEffect::PrecastEnd { .. } => {}
            SpellEffect::PrecastStart { .. }
            | SpellEffect::Go { .. }
            | SpellEffect::AbortCasting { .. } => {
                log::debug!("Spell presentation catalogs unavailable for {effect:?}");
            }
        }
        script.signal_point(self);
    }
    fn spell_name(&self, id: u32) -> String {
        self.catalogs
            .spells
            .as_ref()
            .and_then(|s| s.catalog.get(id))
            .map_or_else(|| "UNKNOWN".into(), |d| d.name.clone())
    }
    fn display_cast_text(&mut self, script: &mut UiScript, key: &'static str, text: String) {
        if let Some(record) = benilla_ui::messages::by_key(key) {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        if !text.is_empty() {
            let kind = benilla_ui::messages::by_key(key).map(|r| r.kind);
            let event = if matches!(kind, Some(benilla_ui::messages::MsgKind::Info)) {
                "UI_INFO_MESSAGE"
            } else {
                "UI_ERROR_MESSAGE"
            };
            script.fire_event(event, vec![ScriptValue::Str(text)]);
        }
    }
    pub(super) fn show_cast_failure(
        &mut self,
        script: &mut UiScript,
        id: u32,
        reason: u8,
        arg: Option<u32>,
        redisplay: bool,
    ) {
        let def = self
            .catalogs
            .spells
            .as_ref()
            .and_then(|s| s.catalog.get(id));
        let (found, power) = {
            let s = self.shared.borrow();
            let found = match reason {
                0x19..=0x1b => {
                    def.zip(self.catalogs.item_sub_classes.as_ref())
                        .and_then(|(d, sub)| {
                            (d.equipped_item_class >= 0)
                                .then(|| {
                                    sub.requirement_display_name(
                                        d.equipped_item_class as u32,
                                        d.equipped_item_subclass_mask,
                                    )
                                })
                                .flatten()
                        })
                }
                0x31 => arg
                    .zip(self.catalogs.item_sub_classes.as_ref())
                    .and_then(|(word, sub)| sub.requirement_display_name(6, 1u32 << (word & 31))),
                0x5c | 0x78 => {
                    let Some(entry) = arg.filter(|&e| e != 0) else {
                        return;
                    };
                    let ask = if redisplay {
                        super::query_cache::Ask::Read
                    } else {
                        super::query_cache::Ask::Event(&s.commands)
                    };
                    match s.casting_items.template(entry, 0, ask) {
                        Some(item) => Some(item.name.clone()),
                        None if redisplay => Some("UNKNOWN".to_owned()),
                        None => {
                            s.casting_items.wait_for(
                                entry,
                                super::casting_inventory::InventoryWait::CastFailure {
                                    spell: id,
                                    reason,
                                },
                            );
                            return;
                        }
                    }
                }
                _ => None,
            };
            (
                found,
                s.objects
                    .active_player()
                    .and_then(|g| s.objects.object(g))
                    .map(|o| o.fields.unit_power_type()),
            )
        };
        let args = super::cast_fail::FailArgs {
            arg,
            focus: self.catalogs.spell_focus.as_ref(),
            areas: Some(&self.catalogs.areas),
            mechanics: self.catalogs.spell_mechanics.as_ref(),
            forms: self.catalogs.spells.as_ref().map(|s| &s.forms),
            found: found.as_deref(),
            redisplay,
            power,
        };
        if let Some(line) = super::cast_fail::cast_fail_text(
            super::cast_fail::Caster::Player,
            reason,
            def,
            args,
            &|key| script.lua().globals().get::<String>(key).ok(),
        ) {
            let report = def
                .filter(|spell| !redisplay && spell.attributes & 0x180 == 0 && !spell.name.is_empty())
                .map(|spell| {
                    (spell.name.clone(), spell.attributes & 0x10 != 0, line.logged().to_owned())
                });
            self.display_cast_text(script, line.key, line.text);
            if let Some((name, ability, reason)) = report {
                self.fire_cast_failure_log(script, &name, ability, &reason);
            }
        }
    }
}

impl super::NativeSession {
    /// Transfer pending calls ClearCursor before CancelCast(1, 1, 0x1c).
    pub(super) fn drop_cast_and_cursor_for_transfer(&mut self) {
        if let Some(ui) = &mut self.world_ui {
            ui.script.hosted(&mut ui.host, UiScript::clear_cursor_payload);
        }
        let mut mark = {
            let mut shared = self.shared.borrow_mut();
            let mark = shared.spell_state.effect_mark();
            let player = shared.objects.active_player();
            let commands = shared.commands.clone();
            shared.spell_state.cancel_reaping(
                true,
                true,
                0x1c,
                self.catalogs.spells.as_ref().map(|spells| &spells.catalog),
                player,
                &commands,
            );
            mark
        };
        if let Some(ui) = &mut self.world_ui {
            ui.script.host_out(|script| ui.host.flush_spell_since(script, &mut mark));
        }
    }
}

#[cfg(test)]
mod movement_afk_tests {
    use crate::client::{
        casting_integration_tests::{lua, setup},
        gameobject_integration_tests::ClickMoveFloor,
        inventory_integration_tests::binding,
    };
    use menilla_session::{ChatKind, ClientCommand};

    #[test]
    #[ignore = "requires installed read-only WoW FrameXML/DBCs via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_afk_movement_clears_at_the_binding_with_live_cvar_and_held_bits() {
        let (mut session, harness, time) = setup();
        let mut floor = ClickMoveFloor::new(&session, time);
        floor.advance(&mut session, 3);
        lua::<()>(
            &mut session,
            r#"
            assert(CLEARED_AFK and strlen(CLEARED_AFK) > 0)
            SetCVar("autoClearAFK", "1")
            AFK_CLEAR_COUNT = 0
            local frame = CreateFrame("Frame")
            frame:RegisterEvent("CHAT_MSG_SYSTEM")
            frame:SetScript("OnEvent", function()
                if arg1 == CLEARED_AFK then
                    AFK_CLEAR_COUNT = AFK_CLEAR_COUNT + 1
                end
            end)
            SendChatMessage("movement fixture", "AFK")
            "#,
        );
        assert!(harness.commands.try_iter().any(|packet| matches!(
            packet,
            ClientCommand::Chat { kind: ChatKind::Afk, ref text, .. } if text == "movement fixture"
        )));

        let clear_packets = || {
            harness
                .commands
                .try_iter()
                .filter(|packet| {
                    matches!(packet, ClientCommand::Chat {
                        kind: ChatKind::Afk, text, target: None, language: None,
                    } if text.is_empty())
                })
                .count()
        };
        binding(
            &mut session,
            r#"
            MouselookStart() MouselookStop()
            assert(AFK_CLEAR_COUNT == 0)
            MoveForwardStart()
            assert(AFK_CLEAR_COUNT == 1)
            SendChatMessage("movement fixture", "AFK")
            MoveForwardStart() ToggleRun() MoveForwardStop()
            assert(AFK_CLEAR_COUNT == 1)
            Jump()
            assert(AFK_CLEAR_COUNT == 2)
            "#,
        );
        assert_eq!(clear_packets(), 2);
        binding(
            &mut session,
            r#"
            SendChatMessage("movement fixture", "AFK")
            SetCVar("autoClearAFK", "0")
            StrafeLeftStart() StrafeLeftStop()
            assert(AFK_CLEAR_COUNT == 2)
            "#,
        );
        assert_eq!(clear_packets(), 0);
        binding(
            &mut session,
            r#"
            SetCVar("autoClearAFK", "1")
            TurnLeftStart() TurnLeftStop()
            assert(AFK_CLEAR_COUNT == 3)
            "#,
        );
        assert_eq!(clear_packets(), 1);
    }
}
