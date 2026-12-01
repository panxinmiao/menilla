//! Pinned631 independent item-name store, never an item-template substitute.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    query_cache::{Ask, QueryCache},
    wdb::SavedCache,
};
use benilla_protocol::{messages::opcode, SessionEvent};
use menilla_session::ClientCommand;
/// Item names by entry, asked once while in flight.
#[derive(Default)]
pub(crate) struct ItemNames {
    names: QueryCache<u32, String>,
}

impl ItemNames {
    /// The name of `entry`, read as `ask` says. The set tooltip's lookup passes a zero owner
    /// (`0x52df41`-`0x52df44`), so the query's guid is 0.
    pub(crate) fn name(&self, entry: u32, ask: Ask<'_>) -> Option<&str> {
        self.names
            .read(entry, ask, |commands| {
                log::debug!("item names: asking item {entry}");
                let _ = commands.send(ClientCommand::ItemNameQuery { entry, guid: 0 });
            })
            .map(String::as_str)
    }

    /// Files an answer; `None` is the store's refusal (`0x556e67`).
    pub(crate) fn file(&mut self, entry: u32, name: Option<String>) {
        match name {
            Some(name) => self.names.insert(entry, name),
            None => {
                self.names.refuse(entry);
            }
        }
    }

    pub(crate) fn clear_pending(&mut self) {
        self.names.clear_pending();
    }
}

// DBCache at 0xc0e2dc stores item names separately from full item templates.
impl SavedCache for ItemNames {
    const FILE: &'static str = "itemnamecache.bin";
    const TAG: u32 = 0x574e_4442;
    const ANSWER: u16 = opcode::SMSG_ITEM_NAME_QUERY_RESPONSE;
    type Record = String;

    fn store(&self) -> &QueryCache<u32, String> {
        &self.names
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, String> {
        &mut self.names
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::ItemName {
            entry,
            name: Some(name),
        } = answer
        {
            self.file(entry, Some(name));
        }
    }
}
