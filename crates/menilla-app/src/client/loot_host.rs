//! Native source loot turns. No canonical borrow crosses a Lua signal point.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    casting_inventory::InventoryLanded,
    host::{self, SharedState},
    selection::{
        self,
        host::{SelectionVm, Signalled},
    },
    ClientHost, HostAction,
};
use super::*;
use benilla_ui::script::{live::LiveAsk, CallTail, ScriptCall};

impl ClientHost {
    fn with_loot<R>(
        &mut self,
        script: &mut UiScript,
        run: impl FnOnce(&mut calls::LootSteps<'_>, &mut UiScript) -> R,
    ) -> R {
        let mut effects = Vec::new();
        let result = {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                loot,
                loot_latch,
                auto_loot,
                objects,
                casting_items,
                commands,
                group,
                names,
                cvars,
                ..
            } = &mut *s;
            run(
                &mut calls::LootSteps {
                    loot,
                    latch: loot_latch,
                    byte: auto_loot,
                    objects: LootObjects(objects),
                    items: casting_items,
                    net: commands,
                    group,
                    names: Some(names),
                    cfg: LootConfig::from_cvars(cvars),
                    effects: &mut effects,
                },
                script,
            )
        };
        self.pay_loot_effects(script, effects);
        result
    }
    fn pay_loot_effects(&mut self, script: &mut UiScript, effects: Vec<LootEffect>) {
        for effect in effects {
            match effect {
                LootEffect::Error(key) => host::display_key(script, &self.shared, key),
                LootEffect::Deselect(guid) => self.loot_deselect(script, guid),
                LootEffect::Money(text) => {
                    loot_chat(script, "CHAT_MSG_MONEY", text.clone());
                    self.shared.borrow_mut().actions.push(HostAction::Loot(
                        LootEffect::ChatFileTee {
                            event: "CHAT_MSG_MONEY",
                            text,
                        },
                    ));
                }
                other => self
                    .shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::Loot(other)),
            }
        }
    }
    fn loot_deselect(&mut self, script: &mut UiScript, guid: u64) {
        let mut at = Signalled::capture(self);
        let owed = self.selection_step(false, |c, _, _, _, _, _| c.owing(|c| c.tear_down(guid)));
        selection::host::settle(self, script, &mut at, owed);
    }
    pub(crate) fn loot_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        match call {
            ScriptCall::Loot(call) => {
                self.with_loot(script, |steps, script| steps.apply(script, *call))
            }
            ScriptCall::LootRoll(call) => {
                self.loot_roll_call(script, *call);
                None
            }
            ScriptCall::RecordAsk(benilla_ui::script::RecordAsk::MasterLootName(guid)) => {
                self.with_loot(script, |steps, _| steps.wait_for_name(*guid));
                None
            }
            _ => None,
        }
    }
    pub(crate) fn open_item_here(
        &mut self,
        script: &mut UiScript,
        guid: u64,
        bag_index: u8,
        slot: u8,
    ) -> Option<CallTail> {
        self.with_loot(script, |steps, script| {
            steps.open_item(
                script,
                OpenItem {
                    guid,
                    bag_index,
                    slot,
                },
            )
        })
    }
    pub(crate) fn set_loot_interaction_here(&mut self, script: &mut UiScript) {
        let byte = self.loot_interaction_byte(script);
        self.set_interaction_loot_byte(script, byte);
    }
    pub(super) fn loot_interaction_byte(&self, script: &UiScript) -> bool {
        interaction_byte(&LootConfig::from_cvars(&self.shared.borrow().cvars), script.shift_key_down())
    }
    pub(super) fn set_interaction_loot_byte(&mut self, script: &mut UiScript, byte: bool) {
        self.with_loot(script, |steps, script| steps.set_auto_loot(script, byte));
        self.finish_loot_then(script, 0);
    }
    pub(crate) fn loot_read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        if self.loot_roll_read_live(ask) {
            return true;
        }
        let s = self.shared.borrow();
        live::LootLive {
            loot: &s.loot,
            items: &s.casting_items,
            icons: self.catalogs.item_displays.as_ref(),
            rolls: RollCatalogs {
                props: self.catalogs.inventory.random.as_ref(),
                enchants: self.catalogs.inventory.enchants.as_ref(),
                suffix_template: s.inventory.suffix_template.as_deref(),
            },
            names: &s.names,
            objects: LootObjects(&s.objects),
        }
        .answer(ask)
    }
    pub(crate) fn loot_record_answer_here(
        &mut self,
        script: &mut UiScript,
        landed: InventoryLanded,
    ) {
        if matches!(landed.callback, InventoryWait::LootRoll(_)) {
            self.loot_roll_record(Some(script), landed);
            return;
        }
        self.with_loot(script, |steps, _| match landed.callback {
            InventoryWait::LootRow => steps.loot.row_answered(steps.items),
            InventoryWait::Push => steps.loot.push_answered(steps.items, landed.entry),
            _ => {}
        });
    }
    pub(crate) fn loot_move_here(&mut self, script: &mut UiScript) {
        let tail = self.with_loot(script, |steps, script| steps.close_for_move(script));
        if let Some(tail) = tail {
            tail(script);
            script.signal_point(self);
        }
    }
    pub(in crate::client) fn loot_stand_here(&mut self, script: &mut UiScript) {
        let depth = self.with_loot(script, |steps, script| steps.close_for_stand_here(script));
        while self.with_loot(script, |steps, script| steps.then_past(script, depth)) {
            self.loot_point(script);
        }
    }
    pub(crate) fn loot_move_without_vm(&mut self) {
        if loot_target_held(&self.shared.borrow().loot_latch) {
            self.loot_precast_end_without_vm(true);
        }
    }
    pub(crate) fn loot_precast_end_here(&mut self, script: &mut UiScript, moving: bool) {
        // Unlike OnMoveInput, a matched precast end tests the open window,
        // not IsLooting's latch. A releasing refusal may have cleared only it.
        self.with_loot(script, |steps, _| {
            let closed = if moving {
                close_on_move_start(steps.loot, steps.latch, steps.net, Some(steps.items))
            } else if steps.loot.disenchant_hold(&steps.objects) {
                steps.loot.owe_sweep();
                None
            } else {
                close_interaction(steps.loot, steps.latch, Some(steps.net), Some(steps.items))
            };
            steps.after_close(closed);
        });
    }
    pub(crate) fn loot_precast_end_without_vm(&mut self, moving: bool) {
        self.with_loot_absent(|steps| {
            let closed = if moving {
                close_on_move_start(steps.loot, steps.latch, steps.net, Some(steps.items))
            } else if steps.loot.disenchant_hold(&steps.objects) {
                steps.loot.owe_sweep();
                None
            } else {
                close_interaction(steps.loot, steps.latch, Some(steps.net), Some(steps.items))
            };
            steps.after_close(closed);
        });
        self.loot_drain_without_vm();
    }
    pub(crate) fn loot_leave_here(&mut self, script: &mut UiScript) {
        // The source leave sweep cannot announce a close ahead of a queued
        // copier/open. Mutate the real session now, leaving its signals behind
        // that earlier lane step; its snapshot then sees closed_since correctly.
        if self.shared.borrow().loot.peek_stamp().is_some() {
            self.with_loot(script, |steps, _| {
                if steps.loot.disenchant_hold(&steps.objects) {
                    steps.loot.owe_sweep();
                } else {
                    let closed = close_interaction(
                        steps.loot,
                        steps.latch,
                        Some(steps.net),
                        Some(steps.items),
                    );
                    steps.after_close(closed);
                }
            });
            self.signal_loot_until(script, None);
            return;
        }
        self.with_loot(script, |steps, script| steps.end_window(script, false));
        self.finish_loot_then(script, 0);
        self.signal_loot_until(script, None);
    }
    pub(crate) fn loot_leave_without_vm(&mut self) {
        self.with_loot_absent(|steps| {
            if steps.loot.disenchant_hold(&steps.objects) {
                steps.loot.owe_sweep();
            } else {
                let closed =
                    close_interaction(steps.loot, steps.latch, Some(steps.net), Some(steps.items));
                steps.after_close(closed);
            }
        });
        self.loot_drain_without_vm();
    }
    fn finish_loot_then(&mut self, script: &mut UiScript, depth: usize) {
        loop {
            self.loot_point(script);
            if !self.with_loot(script, |steps, script| steps.then_past(script, depth)) {
                break;
            }
        }
    }
    fn loot_point(&mut self, script: &mut UiScript) {
        let mut mark = self.report_mark();
        selection::host::point(self, script, &mut mark);
    }
    /// Run only at the actual packet's position after caches have filed their answers.
    pub(crate) fn loot_event_here(&mut self, script: &mut UiScript, event: &SessionEvent) -> bool {
        if !handles_event(event) {
            return false;
        }
        self.loot_roll_packet(Some(script), event);
        match event {
            SessionEvent::LootResponse {
                guid,
                loot_type,
                gold,
                items,
            } => {
                let before = self.with_loot(script, |s, _| {
                    if !admit_response(*guid, *loot_type, s.latch, s.loot, s.net) {
                        return None;
                    }
                    if s.objects.entity(*guid).is_none() {
                        s.effects.push(LootEffect::Error("ERR_LOOT_DIDNT_KILL"));
                        return None;
                    }
                    let before = s.latch.0;
                    s.latch.0 = Some(*guid);
                    Some(before)
                });
                if let Some(before) = before {
                    let mut at = Signalled::capture(self);
                    let owed = self.selection_step(true, |c, _, _, _, _, _| {
                        c.owing(|c| {
                            c.select(*guid);
                        })
                    });
                    self.finish_casts(script);
                    selection::host::settle(self, script, &mut at, owed);
                    let moving = {
                        let s = self.shared.borrow();
                        let player = s.objects.active_player();
                        s.objects.mover().is_none_or(|g| Some(g) == player)
                            && s.controller.borrow().spell_move_flags(&s.objects) & 0xff != 0
                    };
                    self.with_loot(script, |s, _| {
                        if s.loot.source().is_some() {
                            s.items.cancel_waits(InventoryWait::LootRow);
                        }
                        s.loot.open(*guid, *loot_type, *gold, items.clone());
                        s.loot.note_replaced_latch(before);
                        s.loot.ask_rows(s.items, s.net);
                        if moving {
                            if !s.loot.copier_waits() {
                                s.loot.close_after_the_copier();
                            } else {
                                let closed =
                                    close_on_move_start(s.loot, s.latch, s.net, Some(s.items));
                                s.after_close(closed);
                            }
                        }
                    });
                }
            }
            SessionEvent::LootError { guid, error } => self.with_loot(script, |s, _| {
                if s.latch.0 != Some(*guid) {
                    s.latch.0 = None;
                    s.loot.unlock_item_here(*guid);
                } else {
                    let r = loot_refusal(*error);
                    s.effects.push(LootEffect::Error(r.key));
                    if r.releases {
                        s.latch.0 = None;
                        s.loot.unlock_item_here(*guid);
                    }
                }
            }),
            SessionEvent::LootRemoved { slot } => self.with_loot(script, |s, _| {
                if s.latch.0.is_some_and(|g| s.objects.entity(g).is_some())
                    && s.loot.remove_slot(*slot)
                {
                    close_empty(s);
                }
            }),
            SessionEvent::LootClearMoney => self.with_loot(script, |s, _| {
                if s.loot.clear_money() {
                    close_empty(s);
                }
            }),
            SessionEvent::LootReleaseResponse { guid, result } => self.with_loot(script, |s, _| {
                if *result != 0 && s.latch.0 == Some(*guid) {
                    s.latch.0 = None;
                    if s.loot.disenchant_hold(&s.objects) {
                        s.loot.owe_sweep();
                    } else {
                        let closed = close_interaction(s.loot, s.latch, None, Some(s.items));
                        s.after_close(closed);
                    }
                }
            }),
            SessionEvent::LootMasterList { candidates } => self.with_loot(script, |s, _| {
                s.loot.set_master_candidates(candidates, s.group)
            }),
            SessionEvent::PlayerName { guid, name, .. } => {
                self.with_loot(script, |s, _| s.loot.name_answered(*guid, !name.is_empty()))
            }
            SessionEvent::FishNotHooked => {
                host::display_key(script, &self.shared, "ERR_FISH_NOT_HOOKED")
            }
            SessionEvent::FishEscaped => {
                host::display_key(script, &self.shared, "ERR_FISH_ESCAPED")
            }
            SessionEvent::LootMoneyNotify { amount } => {
                if let Some(line) = calls::share_line(script, *amount) {
                    loot_chat(script, "CHAT_MSG_MONEY", line);
                }
            }
            SessionEvent::LootAllPassed(p) => self.with_loot(script, |s, _| {
                resolve_roll_slot(s.loot, p.looted_target, p.item_slot)
            }),
            SessionEvent::LootRollWon(p) => self.with_loot(script, |s, _| {
                resolve_roll_slot(s.loot, p.looted_target, p.item_slot)
            }),
            SessionEvent::ItemPushResult(p) => {
                let ours = self.shared.borrow().objects.self_guid() == Some(p.player_guid);
                self.with_loot(script, |s, _| {
                    let held = s
                        .items
                        .template(p.item_entry, 0, Ask::Event(s.net))
                        .is_some();
                    if !held {
                        s.items.wait_for(p.item_entry, InventoryWait::Push);
                    }
                    if ours {
                        s.loot.push_receive(p, held)
                    } else if !(p.from_npc && !p.created) && p.show_in_chat {
                        s.loot.push_receive_other(p, held);
                    }
                });
            }
            _ => {}
        }
        true
    }
    fn with_loot_absent<R>(&mut self, run: impl FnOnce(&mut calls::LootSteps<'_>) -> R) -> R {
        let mut effects = Vec::new();
        let result = {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                loot,
                loot_latch,
                auto_loot,
                objects,
                casting_items,
                commands,
                group,
                names,
                cvars,
                ..
            } = &mut *s;
            run(&mut calls::LootSteps {
                loot,
                latch: loot_latch,
                byte: auto_loot,
                objects: LootObjects(objects),
                items: casting_items,
                net: commands,
                group,
                names: Some(names),
                cfg: LootConfig::from_cvars(cvars),
                effects: &mut effects,
            })
        };
        for effect in effects {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::Loot(effect));
        }
        result
    }
    pub(crate) fn loot_event_without_vm(&mut self, event: &SessionEvent) -> bool {
        if !handles_event(event) {
            return false;
        }
        self.loot_roll_packet(None, event);
        match event {
            SessionEvent::LootResponse {
                guid,
                loot_type,
                gold,
                items,
            } => {
                let before = self.with_loot_absent(|s| {
                    if !admit_response(*guid, *loot_type, s.latch, s.loot, s.net) {
                        return None;
                    }
                    if s.objects.entity(*guid).is_none() {
                        s.effects.push(LootEffect::Error("ERR_LOOT_DIDNT_KILL"));
                        return None;
                    }
                    let before = s.latch.0;
                    s.latch.0 = Some(*guid);
                    Some(before)
                });
                if let Some(before) = before {
                    self.select_without_vm(*guid);
                    let moving = {
                        let s = self.shared.borrow();
                        s.objects
                            .mover()
                            .is_none_or(|g| Some(g) == s.objects.active_player())
                            && s.controller.borrow().spell_move_flags(&s.objects) & 0xff != 0
                    };
                    self.with_loot_absent(|s| {
                        if s.loot.source().is_some() {
                            s.items.cancel_waits(InventoryWait::LootRow);
                        }
                        s.loot.open(*guid, *loot_type, *gold, items.clone());
                        s.loot.note_replaced_latch(before);
                        s.loot.ask_rows(s.items, s.net);
                        if moving {
                            let closed = close_on_move_start(s.loot, s.latch, s.net, Some(s.items));
                            s.after_close(closed);
                        }
                    });
                }
            }
            SessionEvent::LootError { guid, error } => self.with_loot_absent(|s| {
                if s.latch.0 != Some(*guid) {
                    s.latch.0 = None;
                    s.loot.unlock_item_here(*guid);
                } else {
                    let r = loot_refusal(*error);
                    s.effects.push(LootEffect::Error(r.key));
                    if r.releases {
                        s.latch.0 = None;
                        s.loot.unlock_item_here(*guid);
                    }
                }
            }),
            SessionEvent::LootRemoved { slot } => self.with_loot_absent(|s| {
                if s.latch.0.is_some_and(|g| s.objects.entity(g).is_some())
                    && s.loot.remove_slot(*slot)
                {
                    close_empty(s);
                }
            }),
            SessionEvent::LootClearMoney => self.with_loot_absent(|s| {
                if s.loot.clear_money() {
                    close_empty(s);
                }
            }),
            SessionEvent::LootReleaseResponse { guid, result } => self.with_loot_absent(|s| {
                if *result != 0 && s.latch.0 == Some(*guid) {
                    s.latch.0 = None;
                    if s.loot.disenchant_hold(&s.objects) {
                        s.loot.owe_sweep();
                    } else {
                        let closed = close_interaction(s.loot, s.latch, None, Some(s.items));
                        s.after_close(closed);
                    }
                }
            }),
            SessionEvent::LootMasterList { candidates } => {
                self.with_loot_absent(|s| s.loot.set_master_candidates(candidates, s.group))
            }
            SessionEvent::PlayerName { guid, name, .. } => {
                self.with_loot_absent(|s| s.loot.name_answered(*guid, !name.is_empty()))
            }
            SessionEvent::LootAllPassed(p) => {
                self.with_loot_absent(|s| resolve_roll_slot(s.loot, p.looted_target, p.item_slot))
            }
            SessionEvent::LootRollWon(p) => {
                self.with_loot_absent(|s| resolve_roll_slot(s.loot, p.looted_target, p.item_slot))
            }
            SessionEvent::ItemPushResult(p) => {
                let ours = self.shared.borrow().objects.self_guid() == Some(p.player_guid);
                self.with_loot_absent(|s| {
                    let held = s
                        .items
                        .template(p.item_entry, 0, Ask::Event(s.net))
                        .is_some();
                    if !held {
                        s.items.wait_for(p.item_entry, InventoryWait::Push);
                    }
                    if ours {
                        s.loot.push_receive(p, held)
                    } else if !(p.from_npc && !p.created) && p.show_in_chat {
                        s.loot.push_receive_other(p, held);
                    }
                });
            }
            // UI-only money/fish messages have no listener with no VM.
            _ => {}
        }
        self.loot_drain_without_vm();
        true
    }
    pub(crate) fn loot_record_without_vm(&mut self, landed: InventoryLanded) {
        if matches!(landed.callback, InventoryWait::LootRoll(_)) {
            self.loot_roll_record(None, landed);
            return;
        }
        self.with_loot_absent(|s| match landed.callback {
            InventoryWait::LootRow => s.loot.row_answered(s.items),
            InventoryWait::Push => s.loot.push_answered(s.items, landed.entry),
            _ => {}
        });
        self.loot_drain_without_vm();
    }
    fn loot_drain_without_vm(&mut self) {
        // Source drop_loot_steps keeps pushes, but a release is not a UI signal
        // and sends even behind a push waiting for the next mounted VM.
        let mut s = self.shared.borrow_mut();
        let deselects: Vec<_> = s
            .loot
            .steps
            .iter()
            .filter_map(|(_, step)| {
                if let Step::Deselect(guid) = step {
                    Some(*guid)
                } else {
                    None
                }
            })
            .collect();
        let commands = s.commands.clone();
        s.loot.steps.retain(|(_, step)| match step {
            Step::Push(..) => true,
            Step::Release(guid) => {
                let _ = commands.send(ClientCommand::LootRelease { guid: *guid });
                false
            }
            _ => false,
        });
        drop(s);
        for guid in deselects {
            self.deselect_without_vm(guid);
        }
    }
    /// Inclusive source lane bound, sharing the one packet/field/cast stamp clock.
    pub(crate) fn signal_loot_until(&mut self, script: &mut UiScript, through: Option<u64>) {
        loop {
            let step = {
                let mut s = self.shared.borrow_mut();
                s.loot.pop(through.map_or_else(Until::all, Until::through))
            };
            let Some((_, step)) = step else { break };
            self.loot_step(script, step);
        }
    }
    fn loot_step(&mut self, script: &mut UiScript, step: Step) {
        match step {
            Step::Deselect(g) => self.loot_deselect(script, g),
            Step::Release(guid) => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::LootRelease { guid });
            }
            Step::Cleared { row, left } => self.loot_on_window(script, left, |this, script| {
                script.fire_event("LOOT_SLOT_CLEARED", vec![ScriptValue::Int(i64::from(row))]);
                this.loot_point(script);
            }),
            Step::Closed(w) => self.loot_on_window(script, w, |this, script| {
                announce_loot_closed(script);
                this.loot_point(script);
            }),
            Step::CandidateNamed(w) => self.loot_on_window(script, w, |this, script| {
                script.fire_event("UPDATE_MASTER_LOOT_LIST", vec![]);
                this.loot_point(script);
            }),
            Step::Unlock(g, live, w) => self.loot_on_window(script, w, |this, script| {
                this.with_loot(script, |s, script| {
                    fire_unlock(script, (g, live), &s.objects)
                });
                this.loot_point(script);
            }),
            Step::Opened {
                ended,
                window,
                ends,
                prior,
                moving,
            } => {
                let replaced = self.shared.borrow().loot.replaced();
                let live = self.loot_swap(ended);
                self.shared.borrow_mut().loot.pending_bind_confirm = prior.stash;
                if prior.open {
                    announce_loot_closed(script);
                    self.loot_point(script);
                }
                self.shared.borrow_mut().loot.pending_bind_confirm = None;
                self.loot_restore(live, false);
                let ends = ends.unwrap_or_else(|| {
                    self.with_loot(script, |s, _| {
                        s.loot.ask_rows(s.items, s.net);
                        !s.loot.copier_due
                    })
                });
                if ends {
                    self.loot_open_end(script, window, replaced, moving);
                }
            }
            Step::CopierEnd(w) => {
                let replaced = self.shared.borrow().loot.replaced();
                self.loot_open_end(script, w, replaced, false);
            }
            Step::FailureTail(w) => {
                let open = w.source.is_some();
                self.loot_on_window(script, w, |this, script| {
                    if open
                        && this.shared.borrow().objects.active_player().is_some()
                        && this.shared.borrow().auto_loot.0
                    {
                        script.fire_event("LOOT_OPENED", vec![]);
                        this.loot_point(script);
                    }
                });
            }
            Step::Sweep => {
                if self.shared.borrow().loot.sweep_owed {
                    self.with_loot(script, |s, script| {
                        s.loot.sweep_owed = false;
                        if s.loot.source().is_some() {
                            s.sweep(script, false);
                        }
                    });
                    self.finish_loot_then(script, 0);
                    self.shared.borrow_mut().loot.sweep_source_live = false;
                }
            }
            Step::Push(r, w) => {
                self.loot_on_window(script, w, |this, script| this.loot_push(script, r))
            }
        }
    }
    fn loot_open_end(&mut self, script: &mut UiScript, w: Window, replaced: bool, moving: bool) {
        self.loot_on_window(script, w, |this, script| {
            this.with_loot(script, |s, script| s.copier_end(script));
            this.finish_loot_then(script, 0);
            if moving && !this.shared.borrow().loot.window_closed_since() {
                this.with_loot(script, |s, script| {
                    let closed =
                        move_start_close(s.loot, s.latch, s.net, Some(s.items), Unlocks::InPlace);
                    send_owed_release(s.loot, s.net);
                    if closed.is_some() {
                        s.after_close(closed);
                        s.loot.tear_down_here(script);
                    }
                });
                this.loot_point(script);
            }
        });
        if replaced {
            let mut s = self.shared.borrow_mut();
            s.loot.coin_line_shown = false;
            s.loot.sweep_owed = false;
            s.loot.sweep_source_live = false;
            s.loot.pending_bind_confirm = None;
        }
    }
    fn loot_swap(&mut self, window: Window) -> Live {
        let mut s = self.shared.borrow_mut();
        let source = window.source;
        let closed = source.filter(|_| !s.loot.session_open(&window));
        let closed_since = std::mem::replace(&mut s.loot.closed_since, closed);
        let window = std::mem::replace(&mut s.loot.window, window);
        let cells = exchange(&mut s);
        Live {
            window,
            closed_since,
            mark: super::super::group::stamp(),
            cells,
            source,
        }
    }
    fn loot_restore(&mut self, live: Live, own: bool) {
        let mut s = self.shared.borrow_mut();
        let open = s.loot.window.source.is_some();
        s.loot.window = live.window;
        s.loot.closed_since = live.closed_since;
        if !live.cells {
            if live.source.is_some() && s.loot.window.source != live.source {
                s.loot.coin_line_shown = false;
            }
            if live.source.is_some() && !open && s.loot.window.source == live.source {
                s.loot.window.source = None;
            }
            return;
        }
        if own && live.source.is_some() && !open {
            if let Some(prior) = s.loot.replaced_cells() {
                prior.open = false;
            }
        }
        exchange(&mut s);
        s.loot.steps.retain(|(stamp, _)| stamp.0 <= live.mark);
    }
    fn loot_on_window(
        &mut self,
        script: &mut UiScript,
        w: Window,
        run: impl FnOnce(&mut Self, &mut UiScript),
    ) {
        let live = self.loot_swap(w);
        run(self, script);
        self.loot_restore(live, true);
    }
    fn loot_push(&mut self, script: &mut UiScript, r: PendingReceive) {
        let delivery = {
            let s = self.shared.borrow();
            let template = s
                .casting_items
                .template(r.entry, 0, Ask::Event(&s.commands));
            if let Some(info) = template {
                let owner = if let Some(guid) = r.owner {
                    let Some(object) = s
                        .objects
                        .object(guid)
                        .filter(|r| r.fields.object_type_mask().unwrap_or(0) & 0x10 != 0)
                    else {
                        return;
                    };
                    Some(
                        s.names
                            .resolve_unit(guid, Some(&object.fields), Ask::Event(&s.commands))
                            .map(str::to_owned)
                            .unwrap_or_else(|| script.unknown_object_text()),
                    )
                } else {
                    None
                };
                let rolls = RollCatalogs {
                    props: self.catalogs.inventory.random.as_ref(),
                    enchants: self.catalogs.inventory.enchants.as_ref(),
                    suffix_template: s.inventory.suffix_template.as_deref(),
                };
                let name = rolls.name(&info.name, r.random_property_id);
                let line = if r.in_chat {
                    push::receive_line(&r, &name, info.quality, owner.as_deref(), &|key| {
                        benilla_ui::strings::global(script.lua(), key)
                    })
                } else {
                    None
                };
                let icon = if r.owner.is_none() {
                    self.catalogs
                        .item_displays
                        .as_ref()
                        .and_then(|d| d.get(info.display_info_id))
                        .and_then(|d| d.icon.clone())
                } else {
                    None
                };
                let class = s
                    .objects
                    .active_player()
                    .and_then(|g| s.objects.object(g))
                    .and_then(|r| r.fields.unit_class());
                let tutorials = if r.owner.is_none() {
                    push::item_tutorials(r.entry, r.container == KEYRING_CONTAINER, info, class)
                } else {
                    Vec::new()
                };
                Some((icon, line, tutorials))
            } else {
                s.casting_items.wait_for(r.entry, InventoryWait::Push);
                None
            }
        };
        let Some((icon, line, tutorials)) = delivery else {
            self.shared.borrow_mut().loot.waiting.push(r);
            return;
        };
        if let Some(icon) = icon {
            script.fire_event(
                "ITEM_PUSH",
                vec![ScriptValue::Int(r.container), ScriptValue::Str(icon)],
            );
        }
        if let Some(text) = line {
            loot_chat(script, "CHAT_MSG_LOOT", text.clone());
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::Loot(LootEffect::ChatFileTee {
                    event: "CHAT_MSG_LOOT",
                    text,
                }));
        }
        for id in tutorials {
            host::trigger_tutorial(script, &self.shared, id);
        }
        self.loot_point(script);
    }
}
fn close_empty(s: &mut calls::LootSteps<'_>) {
    if s.loot.source().is_some() && !s.loot.has_contents(&s.objects) {
        let closed = close_interaction(s.loot, s.latch, Some(s.net), Some(s.items));
        s.after_close(closed);
    }
}
struct Live {
    window: Window,
    closed_since: Option<u64>,
    mark: u64,
    cells: bool,
    source: Option<u64>,
}
fn exchange(s: &mut SharedState) -> bool {
    let Some(mut cells) = s.loot.replaced_cells().copied() else {
        return false;
    };
    std::mem::swap(&mut s.loot_latch.0, &mut cells.latch);
    std::mem::swap(&mut s.loot.pending_bind_confirm, &mut cells.stash);
    std::mem::swap(&mut s.loot.copier_due, &mut cells.copier_due);
    if let Some(prior) = s.loot.replaced_cells() {
        *prior = cells;
    }
    true
}
pub(super) fn loot_chat(script: &mut UiScript, event: &str, text: String) {
    script.fire_event(
        event,
        vec![
            ScriptValue::Str(text),
            ScriptValue::Str(String::new()),
            ScriptValue::Str(String::new()),
            ScriptValue::Str(String::new()),
            ScriptValue::Str(String::new()),
            ScriptValue::Str(String::new()),
            ScriptValue::Int(0),
            ScriptValue::Int(0),
            ScriptValue::Str(String::new()),
            ScriptValue::Int(0),
        ],
    );
}

fn resolve_roll_slot(loot: &mut LootState, target: u64, slot: u32) {
    if let Ok(slot) = u8::try_from(slot) {
        loot.roll_resolved(target, slot);
    }
}
