//! The pinned Benilla quest-template WDB binding.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{super::query_cache::QueryCache, super::wdb, QuestLog};
use benilla_protocol::{
    messages::{opcode, QuestTemplate},
    SessionEvent,
};

pub(in crate::client) type QuestStoreFile = wdb::WdbFile<QuestLog>;

impl wdb::SavedCache for QuestLog {
    const FILE: &'static str = "questcache.bin";
    const TAG: u32 = 0x5751_5354;
    const ANSWER: u16 = opcode::SMSG_QUEST_QUERY_RESPONSE;
    type Record = QuestTemplate;

    fn store(&self) -> &QueryCache<u32, Self::Record> {
        self.template_store()
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, Self::Record> {
        self.template_store_mut()
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::QuestTemplate(template) = answer {
            self.insert_template(*template);
        }
    }
}
