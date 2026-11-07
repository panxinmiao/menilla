//! Pinned631 questgiver packet and synchronous Lua settlement.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    host::SharedState,
    npc_text,
    query_cache::Ask,
    quest_giver::{self, QuestEvent, QuestLine, QuestMessage, QuestView},
    ClientHost, HostAction,
};
use benilla_protocol::{
    messages::{quest_slot_state, QuestShareMsg, PLAYER_QUEST_LOG_SLOTS},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, ItemCallback, QuestCall, QuestGiverQuery, QuestState, RecordAsk, ScriptCall,
    ScriptValue, UiScript,
};
use menilla_session::ClientCommand;

pub(super) fn handles(e: &SessionEvent) -> bool {
    matches!(
        e,
        SessionEvent::QuestGreeting(_)
            | SessionEvent::QuestDetail(_)
            | SessionEvent::QuestProgress(_)
            | SessionEvent::QuestOffer(_)
            | SessionEvent::QuestComplete(_)
            | SessionEvent::QuestFailed { .. }
            | SessionEvent::QuestLogFull
            | SessionEvent::QuestGiverInvalid { .. }
            | SessionEvent::QuestGiverFailed { .. }
            | SessionEvent::QuestTemplate(_)
            | SessionEvent::QuestPushResult { .. }
            | SessionEvent::QuestConfirmAccept(_)
            | SessionEvent::PlayerName { .. }
            | SessionEvent::QuestObjectiveKill { .. }
            | SessionEvent::QuestObjectiveItem { .. }
            | SessionEvent::QuestObjectivesComplete { .. }
    )
}
fn held(s: &SharedState, guid: u64) -> bool {
    s.objects
        .object(guid)
        .and_then(|r| r.fields.object_type_mask())
        .is_some_and(|m| m & (8 | 0x20 | 2) != 0)
}
impl ClientHost {
    pub(super) fn quest_giver_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &QuestGiverQuery| Some(self.quest_giver_state()))
    }
    fn quest_giver_state(&self) -> QuestState {
        use super::casting_inventory::{count_of, InventoryScope};
        let s = self.shared.borrow();
        let cells = &s.quest_giver.cells;
        let player = s.objects.active_player().and_then(|g| s.objects.object(g));
        let completable = cells.state.completable
            && player.is_some_and(|p| {
                cells
                    .required
                    .iter()
                    .take_while(|r| r.item_id != 0)
                    .all(|r| {
                        count_of(
                            &p.fields,
                            &s.objects,
                            r.item_id,
                            InventoryScope::QUEST_ITEMS,
                        ) as i32
                            >= r.count as i32
                    })
            });
        let material = s.quest_giver.npc.and_then(|guid| {
            let f = &s.objects.object(guid)?.fields;
            let id = if f.is_item() {
                s.casting_items
                    .template(f.object_entry()?, guid, Ask::Read)?
                    .page_material
            } else if f.object_type_mask().unwrap_or(0) & 0x20 != 0 {
                s.gameobjects.of(f)?.page_material(f)
            } else {
                return None;
            };
            self.catalogs
                .page_materials
                .as_ref()?
                .name(id)
                .map(str::to_owned)
        });
        QuestState {
            choices: quest_giver::resolve_items(
                &cells.choices,
                &s.casting_items,
                self.catalogs.item_displays.as_ref(),
                Ask::Read,
            ),
            rewards: quest_giver::resolve_items(
                &cells.rewards,
                &s.casting_items,
                self.catalogs.item_displays.as_ref(),
                Ask::Read,
            ),
            required: quest_giver::resolve_items(
                &cells.required,
                &s.casting_items,
                self.catalogs.item_displays.as_ref(),
                Ask::Read,
            ),
            reward_spell: quest_giver::reward_spell_view(
                cells.reward_spell,
                self.catalogs.spells.as_ref(),
            ),
            completable,
            background_material: material,
            ..cells.state.clone()
        }
    }
    /// Cell zero precedes release, so the release cannot recursively close this window twice.
    pub(super) fn quest_close_here(&mut self, script: &mut UiScript, report: bool) {
        let source = self.quest_close_cell(report);
        if let Some(source) = source {
            self.quest_finish_teardown(script, source);
        }
    }
    fn quest_finish_teardown(&mut self, script: &mut UiScript, source: u64) {
        self.release_interaction_here(script, source, true);
        script.fire_event("QUEST_FINISHED", vec![]);
        script.signal_point(self);
    }
    pub(super) fn quest_close_without_vm(&mut self, report: bool) {
        let source = self.quest_close_cell(report);
        if let Some(source) = source {
            self.release_interaction_without_vm(source, true);
        }
    }
    /// Packet/latch close_core uses the source GUID partition; Lua teardown's actual
    /// held-player lookup remains in QuestVerbs, exactly as the two source paths do.
    fn quest_close_cell(&mut self, report: bool) -> Option<u64> {
        let mut s = self.shared.borrow_mut();
        let source = s.quest_giver.npc?;
        if report && benilla_protocol::guid::is_player(source) {
            let _ = s.commands.send(ClientCommand::QuestPushResult {
                sharer: source,
                msg: QuestShareMsg::DECLINE_QUEST,
            });
        }
        s.quest_giver.clear();
        Some(source)
    }
    pub(super) fn quest_giver_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::RecordAsk(RecordAsk::QuestGiverStatuses) => {
                self.shared.borrow_mut().quest_giver.refresh_latch();
                true
            }
            ScriptCall::RecordAsk(RecordAsk::Item {
                entry,
                callback: ItemCallback::Quest,
                ..
            }) => {
                let s = self.shared.borrow();
                if s.casting_items
                    .template(
                        *entry,
                        s.quest_giver.npc.unwrap_or(0),
                        Ask::Event(&s.commands),
                    )
                    .is_none()
                {
                    s.casting_items
                        .wait_for(*entry, super::casting_inventory::InventoryWait::Quest);
                }
                true
            }
            ScriptCall::Quest(call) => {
                let source = {
                    let mut s = self.shared.borrow_mut();
                    let SharedState {
                        quest_giver,
                        commands,
                        objects,
                        ..
                    } = &mut *s;
                    quest_giver::verbs::QuestVerbs {
                        giver: Some(quest_giver),
                        net: commands,
                        objects,
                    }
                    .apply(script, *call)
                };
                if let Some(source) = source {
                    self.quest_finish_teardown(script, source);
                }
                true
            }
            _ => false,
        }
    }
    /// Canonical quest-slot watcher calls this when a real slot acquires an id.
    pub(super) fn quest_accepted_here(&mut self, script: &mut UiScript, id: u32) {
        let events = self.quest_raise(QuestLine::Accepted(id));
        self.quest_show_events(script, events);
    }
    /// The raw quest-slot watcher still asks/holds the line before an interface is up.
    pub(super) fn quest_accepted_without_vm(&mut self, id: u32) {
        self.quest_raise(QuestLine::Accepted(id));
    }
    fn quest_raise(&mut self, line: QuestLine) -> Vec<QuestEvent> {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            quest_lines,
            quest_log,
            casting_items,
            commands,
            ..
        } = &mut *s;
        quest_lines.raise(line, quest_log, casting_items, commands)
    }
    pub(super) fn quest_item_answered_here(
        &mut self,
        script: &mut UiScript,
        entry: u32,
        reward: bool,
    ) {
        let events = if reward {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                quest_lines,
                casting_items,
                ..
            } = &mut *s;
            quest_lines.item_answered(entry, casting_items)
        } else {
            vec![QuestEvent::ItemUpdate]
        };
        self.quest_show_events(script, events);
    }
    /// A callback is spent even without a VM; only its immediate display is absent.
    pub(super) fn quest_item_answered_without_vm(&mut self, entry: u32, reward: bool) {
        if reward {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                quest_lines,
                casting_items,
                ..
            } = &mut *s;
            quest_lines.item_answered(entry, casting_items);
        }
    }
    /// Register first, then expand against the real player and world-state cells, then publish.
    fn quest_open_here(&mut self, script: &mut UiScript, npc: u64, view: QuestView) {
        if !held(&self.shared.borrow(), npc) {
            return;
        }
        self.register_interaction_here(script, npc);
        let event = self.quest_publish(npc, view);
        self.quest_show_events(script, vec![event]);
    }
    fn quest_publish(&mut self, npc: u64, view: QuestView) -> QuestEvent {
        let mut s = self.shared.borrow_mut();
        let subject = s.objects.active_player().and_then(|guid| {
            let f = &s.objects.object(guid)?.fields;
            Some(npc_text::Subject {
                name: s.names.resolve_player(guid, Ask::Read)?.to_owned(),
                race: self
                    .catalogs
                    .races
                    .as_ref()
                    .and_then(|r| r.names(u32::from(f.unit_race().unwrap_or(0))))
                    .map_or_else(String::new, |(n, _)| n.to_owned()),
                class: self
                    .catalogs
                    .classes
                    .name(u32::from(f.unit_class().unwrap_or(0)))
                    .unwrap_or_default()
                    .to_owned(),
                gender: f.unit_gender().unwrap_or(0),
                player: true,
            })
        });
        let SharedState {
            quest_giver,
            world_states,
            ..
        } = &mut *s;
        let chime = quest_giver.open_expanded(npc, view, &|text| {
            npc_text::substitute(
                text,
                &npc_text::MacroContext {
                    subject: subject.as_ref(),
                    states: world_states,
                },
            )
        });
        let panel = quest_giver.cells.state.panel;
        if chime {
            s.actions
                .push(HostAction::SoundCue("igQuestListComplete".into()));
        }
        if let Some(object) = s.objects.object(npc) {
            let _ = s
                .names
                .resolve_unit(npc, Some(&object.fields), Ask::Event(&s.commands));
        }
        QuestEvent::Panel(panel, npc)
    }
    pub(super) fn quest_giver_event_here(
        &mut self,
        script: &mut UiScript,
        event: &SessionEvent,
    ) -> bool {
        match event {
            SessionEvent::QuestGreeting(l) => {
                self.quest_open_here(script, l.npc, QuestView::Greeting(l.clone()))
            }
            SessionEvent::QuestDetail(d) => {
                if benilla_protocol::guid::is_player(d.npc)
                    && self.shared.borrow().quest_giver.is_open()
                {
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::QuestPushResult {
                            sharer: d.npc,
                            msg: QuestShareMsg::BUSY,
                        });
                    return true;
                }
                if held(&self.shared.borrow(), d.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = d.auto_finish;
                }
                self.quest_open_here(script, d.npc, QuestView::Detail(d.clone()));
            }
            SessionEvent::QuestProgress(p) => {
                if held(&self.shared.borrow(), p.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = p.close_on_cancel;
                }
                self.quest_open_here(script, p.npc, QuestView::Progress(p.clone()));
            }
            SessionEvent::QuestOffer(o) => {
                if held(&self.shared.borrow(), o.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = o.auto_finish;
                }
                self.quest_open_here(script, o.npc, QuestView::Reward(o.clone()));
            }
            SessionEvent::QuestComplete(c) => {
                let chained = {
                    let s = self.shared.borrow();
                    s.quest_log
                        .template(c.quest_id, Ask::Event(&s.commands))
                        .is_some_and(|t| t.next_quest_in_chain != 0)
                };
                let mut lines = vec![QuestLine::Completed(c.quest_id)];
                if c.xp != 0 {
                    lines.push(QuestLine::Experience(c.xp));
                }
                if c.money as i32 > 0 {
                    lines.push(QuestLine::Money(c.money));
                }
                for &(item, _) in &c.items {
                    lines.push(QuestLine::Item(item));
                }
                let chosen = {
                    let mut s = self.shared.borrow_mut();
                    s.quest_statuses.bump_reask();
                    std::mem::take(&mut s.quest_giver.chosen_reward)
                };
                if chosen != 0 {
                    lines.push(QuestLine::Item(chosen));
                }
                let mut events = vec![];
                for line in lines {
                    events.extend(self.quest_raise(line));
                }
                events.push(QuestEvent::Fanfare);
                self.quest_show_events(script, events);
                if !chained {
                    self.quest_close_here(script, false);
                }
            }
            SessionEvent::QuestObjectiveKill { .. }
            | SessionEvent::QuestObjectiveItem { .. }
            | SessionEvent::QuestObjectivesComplete { .. } => {
                self.shared.borrow_mut().quest_statuses.bump_reask()
            }
            SessionEvent::QuestFailed { quest_id, timed } => {
                let latched = script.quest_log_latched(*quest_id);
                let failed = {
                    let s = self.shared.borrow();
                    s.objects
                        .active_player()
                        .and_then(|g| s.objects.object(g))
                        .is_some_and(|p| {
                            (0..PLAYER_QUEST_LOG_SLOTS)
                                .filter_map(|slot| p.fields.player_quest_log(slot))
                                .any(|q| {
                                    q.quest_id == *quest_id && q.state & quest_slot_state::FAIL != 0
                                })
                        })
                };
                if *timed {
                    // The timer arm's predicate and its giver-refresh ask read the
                    // actual player/slots through the lent host, just as with_hosted_vm.
                    script.hosted(self, |script| script.quest_log_latch_quest(*quest_id));
                    script.signal_point(self);
                }
                let title = self
                    .shared
                    .borrow()
                    .quest_log
                    .template(*quest_id, Ask::Read)
                    .map(|t| t.title.clone());
                if !latched && !failed {
                    if let Some(title) = title {
                        self.quest_show_events(
                            script,
                            vec![QuestEvent::Line(QuestMessage::s(
                                "ERR_QUEST_FAILED_S",
                                title,
                            ))],
                        );
                    }
                }
            }
            SessionEvent::QuestLogFull => self.quest_show_events(
                script,
                vec![QuestEvent::Line(QuestMessage::key("ERR_QUEST_LOG_FULL"))],
            ),
            SessionEvent::QuestGiverInvalid { reason } => {
                self.quest_show_events(
                    script,
                    vec![QuestEvent::Line(QuestMessage::key(
                        quest_giver::questgiver_invalid_key(*reason),
                    ))],
                );
                self.quest_close_here(script, false);
            }
            SessionEvent::QuestGiverFailed { quest_id, reason } => {
                let title = {
                    let mut s = self.shared.borrow_mut();
                    s.quest_log.giver_failed_reason = *reason;
                    let title = s
                        .quest_log
                        .template(*quest_id, Ask::Event(&s.commands))
                        .map(|t| t.title.clone());
                    if title.is_none() {
                        s.quest_log.giver_failures.push(*quest_id);
                    }
                    title
                };
                if let Some(title) = title {
                    self.quest_show_events(
                        script,
                        failed_lines(&title, *reason, script.quest_log_latched(*quest_id)),
                    );
                }
                self.quest_close_here(script, false);
            }
            SessionEvent::QuestTemplate(t) => {
                // Source giver-failure callback is registered before generic quest-line callbacks.
                let (count, reason) = {
                    let mut s = self.shared.borrow_mut();
                    let count = s
                        .quest_log
                        .giver_failures
                        .iter()
                        .filter(|&&id| id == t.quest_id)
                        .count();
                    s.quest_log.giver_failures.retain(|&id| id != t.quest_id);
                    (count, s.quest_log.giver_failed_reason)
                };
                let mut events = vec![];
                if !t.title.is_empty() {
                    for _ in 0..count {
                        events.extend(failed_lines(
                            &t.title,
                            reason,
                            script.quest_log_latched(t.quest_id),
                        ));
                    }
                }
                events.extend(self.shared.borrow_mut().quest_lines.template_answered(t));
                self.quest_show_events(script, events);
            }
            SessionEvent::QuestPushResult { member, msg } => {
                let events = {
                    let mut s = self.shared.borrow_mut();
                    let SharedState {
                        quest_share,
                        names,
                        commands,
                        ui_frame,
                        ..
                    } = &mut *s;
                    quest_share.push_result(*member, *msg, *ui_frame, names, commands)
                };
                self.quest_show_events(script, events);
            }
            SessionEvent::QuestConfirmAccept(c) => {
                let events = {
                    let mut s = self.shared.borrow_mut();
                    s.quest_giver.confirm = c.quest_id;
                    let SharedState {
                        quest_share,
                        names,
                        commands,
                        ..
                    } = &mut *s;
                    quest_share.confirm(c.clone(), names, commands)
                };
                self.quest_show_events(script, events);
            }
            SessionEvent::PlayerName { guid, name, .. } => {
                let events = {
                    let mut s = self.shared.borrow_mut();
                    let now = s.ui_frame;
                    s.quest_share.name_answered(*guid, name, now)
                };
                self.quest_show_events(script, events);
            }
            _ => return false,
        }
        true
    }
    pub(super) fn quest_show_events(&mut self, script: &mut UiScript, events: Vec<QuestEvent>) {
        for event in events {
            match event {
                QuestEvent::Panel(panel, _) => {
                    script.fire_event(quest_giver::panel_event(panel), vec![])
                }
                QuestEvent::ItemUpdate => script.fire_event("QUEST_ITEM_UPDATE", vec![]),
                QuestEvent::Line(msg) => self.quest_show_message(script, msg),
                QuestEvent::RewardMoney(n) => {
                    let coins = quest_giver::coin_text(n, &|key| {
                        script
                            .lua()
                            .globals()
                            .get::<String>(key)
                            .unwrap_or_default()
                    });
                    self.quest_show_message(
                        script,
                        QuestMessage::s("ERR_QUEST_REWARD_MONEY_S", coins),
                    );
                }
                QuestEvent::AcceptConfirm { name, title } => script.fire_event(
                    "QUEST_ACCEPT_CONFIRM",
                    vec![ScriptValue::Str(name), ScriptValue::Str(title)],
                ),
                QuestEvent::Fanfare => script.queue_sound_kit("QUESTCOMPLETED"),
                QuestEvent::Tutorial(id) => super::host::trigger_tutorial(script, &self.shared, id),
            }
            script.signal_point(self);
        }
    }
    fn quest_show_message(&mut self, script: &mut UiScript, msg: QuestMessage) {
        let text = msg.text(|key| {
            script
                .lua()
                .globals()
                .get::<String>(key)
                .unwrap_or_default()
        });
        let record = benilla_ui::messages::by_key(msg.key);
        if let Some(record) = record {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        if text.is_empty() {
            return;
        }
        let kind = record.map_or(benilla_ui::messages::MsgKind::Error, |r| r.kind);
        let (event, args) = match kind {
            benilla_ui::messages::MsgKind::Chat => (
                "CHAT_MSG_SYSTEM",
                benilla_ui::script::system_chat_args(text),
            ),
            benilla_ui::messages::MsgKind::Info => {
                ("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)])
            }
            benilla_ui::messages::MsgKind::Error => {
                ("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)])
            }
        };
        // Packet DisplayError runs with no input, verb refusals retain their current input.
        let input = script.input_events();
        script.with_input_events(input, |script| script.fire_event(event, args));
    }
    pub(super) fn quest_giver_event_without_vm(&mut self, event: &SessionEvent) -> bool {
        // No interface listens: panel/cell state still mutates, transient signals are dropped.
        let view = match event {
            SessionEvent::QuestGreeting(l) => Some((l.npc, QuestView::Greeting(l.clone()))),
            SessionEvent::QuestDetail(d) => {
                if benilla_protocol::guid::is_player(d.npc)
                    && self.shared.borrow().quest_giver.is_open()
                {
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::QuestPushResult {
                            sharer: d.npc,
                            msg: QuestShareMsg::BUSY,
                        });
                    return true;
                }
                if held(&self.shared.borrow(), d.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = d.auto_finish;
                }
                Some((d.npc, QuestView::Detail(d.clone())))
            }
            SessionEvent::QuestProgress(p) => {
                if held(&self.shared.borrow(), p.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = p.close_on_cancel;
                }
                Some((p.npc, QuestView::Progress(p.clone())))
            }
            SessionEvent::QuestOffer(o) => {
                if held(&self.shared.borrow(), o.npc) {
                    self.shared.borrow_mut().quest_giver.close_on_cancel = o.auto_finish;
                }
                Some((o.npc, QuestView::Reward(o.clone())))
            }
            _ => None,
        };
        if let Some((npc, view)) = view {
            if held(&self.shared.borrow(), npc) {
                self.register_interaction_without_vm(npc);
                self.quest_publish(npc, view);
            }
            return true;
        }
        match event {
            SessionEvent::QuestComplete(c) => {
                let chained = {
                    let s = self.shared.borrow();
                    s.quest_log
                        .template(c.quest_id, Ask::Event(&s.commands))
                        .is_some_and(|t| t.next_quest_in_chain != 0)
                };
                self.shared.borrow_mut().quest_statuses.bump_reask();
                let chosen =
                    std::mem::take(&mut self.shared.borrow_mut().quest_giver.chosen_reward);
                let mut lines = vec![QuestLine::Completed(c.quest_id)];
                if c.xp != 0 {
                    lines.push(QuestLine::Experience(c.xp));
                }
                if c.money as i32 > 0 {
                    lines.push(QuestLine::Money(c.money));
                }
                for &(entry, _) in &c.items {
                    lines.push(QuestLine::Item(entry));
                }
                if chosen != 0 {
                    lines.push(QuestLine::Item(chosen));
                }
                for line in lines {
                    self.quest_raise(line);
                }
                if !chained {
                    self.quest_close_without_vm(false);
                }
            }
            SessionEvent::QuestObjectiveKill { .. }
            | SessionEvent::QuestObjectiveItem { .. }
            | SessionEvent::QuestObjectivesComplete { .. } => {
                self.shared.borrow_mut().quest_statuses.bump_reask()
            }
            SessionEvent::QuestGiverInvalid { .. } => self.quest_close_without_vm(false),
            SessionEvent::QuestGiverFailed { quest_id, reason } => {
                {
                    let mut s = self.shared.borrow_mut();
                    s.quest_log.giver_failed_reason = *reason;
                    if s.quest_log
                        .template(*quest_id, Ask::Event(&s.commands))
                        .is_none()
                    {
                        s.quest_log.giver_failures.push(*quest_id);
                    }
                }
                self.quest_close_without_vm(false);
            }
            SessionEvent::QuestTemplate(t) => {
                let mut s = self.shared.borrow_mut();
                s.quest_log.giver_failures.retain(|&id| id != t.quest_id);
                s.quest_lines.template_answered(t);
            }
            SessionEvent::QuestPushResult { member, msg } => {
                let mut s = self.shared.borrow_mut();
                let SharedState {
                    quest_share,
                    names,
                    commands,
                    ui_frame,
                    ..
                } = &mut *s;
                quest_share.push_result(*member, *msg, *ui_frame, names, commands);
            }
            SessionEvent::QuestConfirmAccept(c) => {
                let mut s = self.shared.borrow_mut();
                s.quest_giver.confirm = c.quest_id;
                let SharedState {
                    quest_share,
                    names,
                    commands,
                    ..
                } = &mut *s;
                quest_share.confirm(c.clone(), names, commands);
            }
            SessionEvent::PlayerName { guid, name, .. } => {
                let mut s = self.shared.borrow_mut();
                let now = s.ui_frame;
                s.quest_share.name_answered(*guid, name, now);
            }
            _ => return handles(event),
        }
        true
    }
}
fn failed_lines(title: &str, reason: u32, latched: bool) -> Vec<QuestEvent> {
    let key = quest_giver::questgiver_failed_key(reason);
    if key == "ERR_QUEST_FAILED_S" && latched {
        return vec![];
    }
    let mut events = vec![QuestEvent::Line(QuestMessage::s(key, title))];
    if matches!(reason, 4 | 50) {
        events.push(QuestEvent::Line(QuestMessage::key("ERR_INV_FULL")));
    }
    events
}
