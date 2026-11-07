//! Pinned631 quest-template cache and ordered quest-log obligations.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    names::NameCache,
    query_cache::{Ask, QueryCache},
};
use benilla_protocol::messages::QuestTemplate;
use benilla_ui::script::{QuestLogCarry, UiScript};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;
use std::collections::{HashSet, VecDeque};

pub(crate) mod clock;
pub(crate) mod live;
pub(crate) mod net;
pub(crate) mod records;
pub(crate) mod store;
#[cfg(test)]
mod tests;
pub(crate) mod watch;

#[derive(Default)]
pub(crate) struct Tables {
    pub(crate) tags: Option<benilla_formats::QuestTagNames>,
}
impl Tables {
    pub(crate) fn load(chain: &mut benilla_formats::Chain) -> Self {
        Self {
            tags: benilla_formats::load_quest_tag_names(chain)
                .map_err(|e| log::warn!("quest log: QuestInfo unavailable: {e:#}"))
                .ok(),
        }
    }
}

/// One real template store; UI rows remain the shared VM's owner, slots the ObjectWorld's.
#[derive(Default)]
pub(crate) struct QuestLog {
    templates: QueryCache<u32, QuestTemplate>,
    events: VecDeque<(u64, QuestEvent)>,
    folds: QuestLogCarry,
    deferred_item_adds: Vec<(u32, u32, u32)>,
    pub(crate) giver_failed_reason: u32,
    pub(crate) giver_failures: Vec<u32>,
    creature_waits: HashSet<u32>,
    pub(crate) clock: clock::ServerClock,
}
impl QuestLog {
    pub(crate) fn template(&self, quest: u32, ask: Ask<'_>) -> Option<&QuestTemplate> {
        self.templates.read(quest, ask, |commands| {
            let _ = commands.send(ClientCommand::QuestQuery { quest });
        })
    }
    pub(crate) fn template_answered_unknown(&self, id: u32) -> bool {
        self.templates.answered_unknown(id)
    }
    pub(crate) fn insert_template(&mut self, template: QuestTemplate) {
        let id = template.quest_id;
        if template.title.is_empty() {
            self.templates.refuse(id);
        } else {
            self.templates.insert(id, template);
        }
    }
    pub(crate) fn template_store(&self) -> &QueryCache<u32, QuestTemplate> {
        &self.templates
    }
    pub(crate) fn template_store_mut(&mut self) -> &mut QueryCache<u32, QuestTemplate> {
        &mut self.templates
    }
    pub(crate) fn ask_record(&mut self, commands: &Sender<ClientCommand>, id: u32) {
        if self.template(id, Ask::Event(commands)).is_none() {
            return;
        }
        if !self.events.iter().any(|(_, event)| matches!(event, QuestEvent::Landed(q) | QuestEvent::Refused(q) if *q == id)) {
            self.ready(QuestEvent::Landed(id));
        }
    }
    pub(crate) fn ask_creature(
        &mut self,
        names: &NameCache,
        commands: &Sender<ClientCommand>,
        entry: u32,
    ) {
        if names
            .resolve_creature(entry, 0, Ask::Event(commands))
            .is_none()
        {
            self.creature_waits.insert(entry);
        }
    }
    pub(crate) fn creature_answered(&mut self, entry: u32, found: bool) {
        if self.creature_waits.remove(&entry) && found {
            self.ready(QuestEvent::Named);
        }
    }
    pub(crate) fn ready(&mut self, event: QuestEvent) {
        let stamp = super::group::stamp();
        let at = self.events.partition_point(|(s, _)| *s < stamp);
        self.events.insert(at, (stamp, event));
    }
    pub(crate) fn peek_stamp(&self) -> Option<u64> {
        self.events.front().map(|(s, _)| *s)
    }
    pub(crate) fn pop_until(&mut self, until: Option<u64>) -> Option<(u64, QuestEvent)> {
        self.events
            .front()
            .filter(|(s, _)| until.is_none_or(|end| *s < end))?;
        self.events.pop_front()
    }
    pub(crate) fn note_faction_rank_move(&mut self) {
        self.ready(QuestEvent::RankMoved);
    }
    pub(crate) fn note_clock_synced(&mut self) {
        self.ready(QuestEvent::ClockSynced);
    }
    pub(crate) fn fold_vm(&mut self, script: &UiScript) {
        self.folds = script.quest_log_carry();
    }
    pub(crate) fn seed_vm(&self, script: &mut UiScript, tables: &records::RecordTables<'_>) {
        script.seed_quest_log_carry(self.folds.clone());
        for (&id, t) in self.templates.iter() {
            script.seed_quest_record(id, records::record_view(t, tables));
        }
    }
    pub(crate) fn free_store_callbacks(&mut self) {
        self.creature_waits.clear();
        self.giver_failures.clear();
        self.deferred_item_adds.clear();
    }
    pub(crate) fn forget_folds(&mut self) {
        self.folds = Default::default();
    }
    pub(crate) fn clear_session(&mut self) {
        let mut templates = std::mem::take(&mut self.templates);
        // Source wdb::clear_saved_asks on Disconnected; saved records survive, but a query
        // lost with the socket must be allowed to run again on the next connection.
        templates.clear_pending();
        // The source wall clock is a separate lifetime from QuestLog; disconnect drops its
        // seating gate but retains the last sample until a fresh response replaces it.
        let mut clock = std::mem::take(&mut self.clock);
        clock.disconnected();
        *self = Self {
            templates,
            clock,
            ..Self::default()
        };
    }
    pub(crate) fn drop_events(&mut self) {
        self.events.clear();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Toast {
    pub(crate) quest_id: u32,
    pub(crate) line: ToastLine,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ToastLine {
    Count {
        key: &'static str,
        name: String,
        cur: u32,
        need: u32,
    },
    Complete(String),
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum QuestEvent {
    Landed(u32),
    Refused(u32),
    Toast(Toast),
    RankMoved,
    ClockSynced,
    Named,
}
