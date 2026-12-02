//! Pinned631 quest-log VM calls, packet places, live reads and carry transfer.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::{InventoryLanded, InventoryWait},
    host::SharedState,
    query_cache::Ask,
    quest_log::{self, QuestEvent, Toast, ToastLine},
    ClientCatalogs, ClientHost, HostAction,
};
use benilla_protocol::SessionEvent;
use benilla_ui::script::{
    live::LiveAsk, CallTail, ItemCallback, RecordAsk, ScriptCall, ScriptValue, UiScript,
};

fn tables(c: &ClientCatalogs) -> quest_log::records::RecordTables<'_> {
    quest_log::records::RecordTables {
        headers: c.inventory.areas.as_ref(),
        tags: c.quest_log.tags.as_ref(),
        spells: c.spells.as_ref(),
        factions: Some(&c.factions),
    }
}
impl ClientHost {
    pub(super) fn quest_log_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        quest_log::live::QuestLogLive {
            state: &self.shared.borrow(),
            catalogs: &self.catalogs,
        }
        .answer(ask)
    }
    pub(super) fn seed_quest_log_vm(&self, script: &mut UiScript) {
        self.shared
            .borrow()
            .quest_log
            .seed_vm(script, &tables(&self.catalogs));
    }
    pub(super) fn fold_quest_log_vm(&self, script: &UiScript) {
        self.shared.borrow_mut().quest_log.fold_vm(script);
    }
    pub(super) fn quest_log_call(
        &mut self,
        _script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        let ScriptCall::RecordAsk(ask) = call else {
            return None;
        };
        match ask {
            RecordAsk::QuestRecord(id) => {
                let mut s = self.shared.borrow_mut();
                let commands = s.commands.clone();
                s.quest_log.ask_record(&commands, *id);
            }
            RecordAsk::QuestCreature(entry) => {
                let mut s = self.shared.borrow_mut();
                let SharedState {
                    quest_log,
                    names,
                    commands,
                    ..
                } = &mut *s;
                quest_log.ask_creature(names, commands, *entry);
            }
            RecordAsk::QuestObject(entry) => {
                let s = self.shared.borrow();
                s.gameobjects.ask_for_quest(*entry, &s.commands);
            }
            RecordAsk::Item {
                entry,
                owner,
                callback: ItemCallback::QuestLog,
            } => {
                let s = self.shared.borrow();
                if s.casting_items
                    .template(*entry, *owner, Ask::Event(&s.commands))
                    .is_none()
                {
                    s.casting_items.wait_once(*entry, InventoryWait::QuestLog);
                }
            }
            _ => return None,
        }
        Some(Box::new(|_| {}))
    }
    /// Cache writes occur before this call: Names and GameObject template answers must already
    /// be filed. QuestTemplate lands here before the giver's own record callback/lines handler.
    pub(super) fn quest_log_net_event(
        &mut self,
        event: &SessionEvent,
        script: Option<&UiScript>,
    ) -> bool {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            quest_log,
            objects,
            casting_items,
            names,
            gameobjects,
            commands,
            ..
        } = &mut *s;
        let book = quest_log::net::ItemBook {
            objects,
            items: casting_items,
            commands,
        };
        quest_log.event(event, &book, names, gameobjects, script)
    }
    /// The merchant's real bought tuple is consumed at its packet place, before MERCHANT_UPDATE.
    pub(super) fn quest_item_bought_here(&mut self, script: &mut UiScript, entry: u32, count: u32) {
        {
            let mut s = self.shared.borrow_mut();
            let SharedState {
                quest_log,
                objects,
                casting_items,
                commands,
                ..
            } = &mut *s;
            quest_log.on_item_bought(
                &quest_log::net::ItemBook {
                    objects,
                    items: casting_items,
                    commands,
                },
                Some(script),
                entry,
                count,
            );
        }
        self.sign_quest_log_until(script, None);
    }
    pub(super) fn quest_item_bought_without_vm(&mut self, entry: u32, count: u32) {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            quest_log,
            objects,
            casting_items,
            commands,
            ..
        } = &mut *s;
        quest_log.on_item_bought(
            &quest_log::net::ItemBook {
                objects,
                items: casting_items,
                commands,
            },
            None,
            entry,
            count,
        );
    }
    pub(super) fn quest_log_answer(
        &mut self,
        script: &mut UiScript,
        answer: InventoryLanded,
    ) -> bool {
        if answer.callback != InventoryWait::QuestLog {
            return false;
        }
        if answer.known {
            script.hosted(self, |s| s.flush_quest_log_refires());
            script.signal_point(self);
        }
        true
    }
    pub(super) fn sign_quest_log_until(&mut self, script: &mut UiScript, until: Option<u64>) {
        loop {
            let next = {
                let mut s = self.shared.borrow_mut();
                s.quest_log.pop_until(until).map(|(_, event)| {
                    let record = match &event {
                        QuestEvent::Landed(id) => s.quest_log.template(*id, Ask::Read).map(|t| {
                            (
                                *id,
                                quest_log::records::record_view(t, &tables(&self.catalogs)),
                            )
                        }),
                        _ => None,
                    };
                    (event, record)
                })
            };
            let Some((event, record)) = next else {
                return;
            };
            match event {
                QuestEvent::Landed(_) => {
                    script.hosted(self, |s| s.land_quest_records(record.into_iter().collect()))
                }
                QuestEvent::Refused(id) => script.hosted(self, |s| s.refuse_quest_record(id)),
                QuestEvent::Toast(toast) => self.show_quest_toast(script, toast),
                QuestEvent::RankMoved => {
                    script.hosted(self, |s| s.quest_log_faction_rank_changed())
                }
                QuestEvent::ClockSynced => script.hosted(self, |s| s.quest_log_clock_synced()),
                QuestEvent::Named => script.fire_event("QUEST_LOG_UPDATE", vec![]),
            }
            script.signal_point(self);
        }
    }
    pub(super) fn quest_log_field_here(
        &mut self,
        script: &mut UiScript,
        notice: quest_log::watch::Notice,
    ) {
        match notice {
            quest_log::watch::Notice::Bridge(guid) => {
                script.hosted(self, |s| {
                    if s.unit_has_field_watchers(guid) {
                        for unit in s.unit_tokens_of(guid) {
                            s.fire_event("UNIT_QUEST_LOG_CHANGED", vec![ScriptValue::Str(unit)]);
                        }
                    }
                });
            }
            quest_log::watch::Notice::Accepted(id) => self.quest_accepted_here(script, id),
            quest_log::watch::Notice::LfgTypes => script.fire_event("UPDATE_LFG_TYPES", vec![]),
            quest_log::watch::Notice::Log => script.hosted(self, |s| s.quest_log_changed()),
        }
        script.signal_point(self);
    }
    pub(super) fn quest_log_world_enter(&mut self, script: &mut UiScript) {
        {
            let mut s = self.shared.borrow_mut();
            let commands = s.commands.clone();
            s.quest_log.clock.world_enter(&commands);
        }
        script.hosted(self, |s| s.fire_world_enter_quest_log());
        script.signal_point(self);
    }
    pub(super) fn quest_log_world_enter_without_vm(&mut self) {
        let mut s = self.shared.borrow_mut();
        let commands = s.commands.clone();
        s.quest_log.clock.world_enter(&commands);
    }
    pub(super) fn quest_log_clock_tick(&mut self, connected: bool) {
        let mut s = self.shared.borrow_mut();
        let commands = s.commands.clone();
        s.quest_log.clock.tick(connected, &commands);
    }
    fn show_quest_toast(&mut self, script: &mut UiScript, toast: Toast) {
        use benilla_ui::strings::Arg;
        let (key, text, watch) = match toast.line {
            ToastLine::Count {
                key,
                name,
                cur,
                need,
            } => {
                let fmt = script
                    .lua()
                    .globals()
                    .get::<String>(key)
                    .unwrap_or_default();
                (
                    key,
                    benilla_ui::strings::fill(
                        &fmt,
                        &[
                            Arg::S(&name),
                            Arg::D(i64::from(cur)),
                            Arg::D(i64::from(need)),
                        ],
                    ),
                    true,
                )
            }
            ToastLine::Complete(text) if !text.is_empty() => {
                let key = "ERR_QUEST_OBJECTIVE_COMPLETE_S";
                let fmt = script
                    .lua()
                    .globals()
                    .get::<String>(key)
                    .unwrap_or_default();
                (key, benilla_ui::strings::fill(&fmt, &[Arg::S(&text)]), true)
            }
            ToastLine::Complete(_) => {
                let key = "ERR_QUEST_UNKNOWN_COMPLETE";
                (
                    key,
                    script
                        .lua()
                        .globals()
                        .get::<String>(key)
                        .unwrap_or_default(),
                    false,
                )
            }
        };
        if let Some(record) = benilla_ui::messages::by_key(key) {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::MessageSound(record));
        }
        if !text.is_empty() {
            script.fire_event("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)]);
            script.signal_point(self);
        }
        if watch {
            let row = script.quest_log_index(toast.quest_id);
            script.fire_event("QUEST_WATCH_UPDATE", vec![ScriptValue::Int(i64::from(row))]);
        }
    }
}
