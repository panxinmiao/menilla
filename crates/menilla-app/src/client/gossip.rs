//! Pinned631 gossip cells, greeting cache and live menu derivation.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{query_cache::QueryCache, wdb::SavedCache};
use benilla_protocol::{
    messages::{opcode, select_greeting, GossipOption, NpcTextBlock},
    SessionEvent,
};
use benilla_ui::script::{GossipMenu, GossipOptionView, GossipQuestRow};
/// The open gossip menu, plus the NPC-text records by id, which outlive it. The cache holds whole
/// records: the reference draws the greeting afresh at each open, from the NPC's gender and a roll.
#[derive(Default)]
pub(crate) struct GossipState {
    pub(crate) npc: Option<u64>,
    pub(crate) text_id: u32,
    /// This open's drawn greeting, unexpanded; `None` while its text query is out.
    pub(crate) greeting: Option<String>,
    /// The text buffer `0xbbb678`: the last drawn greeting, expanded at its draw (`0x4e2274`,
    /// `0x4e229a`), which `GetGossipText` returns (`0x4e28c0`). No close or message clears it.
    pub(crate) text: String,
    pub(crate) options: Vec<GossipOption>,
    /// The packet's quest rows, `(quest_id, dialog-status icon, level, title)`. The level is kept
    /// because `GetGossipAvailableQuests` and `GetGossipActiveQuests` return `(title, level)`
    /// pairs, walked in twos by stock `GossipFrame.lua` (lines 66 and 90).
    pub(crate) quests: Vec<(u32, u32, u32, String)>,
    /// The NPC-text store (`0xc0e264`); the menu sends its own query.
    records: QueryCache<u32, Vec<NpcTextBlock>>,
    /// The drawn record had no line for the NPC's gender: the close core is owed.
    missing_text: bool,
    /// The reference's text-pending latch `[0xbbb670]`: set on the text's cache miss
    /// (`0x4e2050`), cleared once the record is found (`0x4e206e`); no close touches it.
    pending: bool,
    /// A greeting was drawn: the caller owes its expansion into [`Self::text`] and `GOSSIP_SHOW`.
    drawn: bool,
}

impl GossipState {
    pub(crate) fn cached_record(&self, text_id: u32) -> Option<&[NpcTextBlock]> {
        self.records.get(text_id).map(Vec::as_slice)
    }

    fn remember_record(&mut self, text_id: u32, blocks: Vec<NpcTextBlock>) {
        self.records.insert(text_id, blocks);
    }

    /// `None` when the record has not arrived or has no line in the NPC's gender column.
    pub(crate) fn draw_greeting(&self, text_id: u32, npc_gender: u8) -> Option<String> {
        let blocks = self.cached_record(text_id)?;
        select_greeting(blocks, npc_gender, greeting_roll()).map(str::to_string)
    }

    /// The reference's text-pending latch (`[0xbbb670]`): a menu whose text query is out, or was
    /// never sent (`text_id` 0). While it holds, nothing fires and the option select is refused.
    pub(crate) fn text_pending(&self) -> bool {
        self.pending
    }

    /// Latch a `SMSG_GOSSIP_MESSAGE` menu; `true` when the caller owes the `CMSG_NPC_TEXT_QUERY`.
    /// A `text_id` of 0 stays pending: the reference's `DBCache::Get` never queries id 0.
    pub(crate) fn open_menu(
        &mut self,
        npc: u64,
        text_id: u32,
        options: Vec<GossipOption>,
        quests: Vec<(u32, u32, u32, String)>,
        npc_gender: u8,
    ) -> bool {
        self.npc = Some(npc);
        self.text_id = text_id;
        self.options = options;
        self.quests = quests;
        self.greeting = None;
        // A miss, id 0 included (`0x55d530`), holds the latch until the record lands.
        self.pending = true;
        if text_id == 0 {
            return false;
        }
        match self.cached_record(text_id).is_some() {
            true => {
                self.resolve_greeting(npc_gender);
                false
            }
            false => true,
        }
    }

    /// Cache a `SMSG_NPC_TEXT_UPDATE` record and resolve the menu waiting on it, if any. An open
    /// menu's greeting is not re-drawn: the reference's cache callback re-enters only for the
    /// query it was registered for.
    pub(crate) fn text_arrived(&mut self, text_id: u32, blocks: Vec<NpcTextBlock>, npc_gender: u8) {
        self.remember_record(text_id, blocks);
        if self.pending && self.text_id == text_id && text_id != 0 {
            self.resolve_greeting(npc_gender);
        }
    }

    /// Draw the open menu's greeting, or owe the close when the record has no line for the NPC's
    /// gender: the reference's missing-text path (`0x4e216e`) logs "Missing gossip text!" and
    /// runs the close core (`0x4e2197`), which [`Self::take_missing_text`] hands the caller.
    fn resolve_greeting(&mut self, npc_gender: u8) {
        self.pending = false;
        match self.draw_greeting(self.text_id, npc_gender) {
            Some(line) => {
                self.greeting = Some(line);
                self.drawn = true;
            }
            None => {
                log::debug!(
                    "ui_gossip: missing gossip text (id {}) — ending the interaction",
                    self.text_id
                );
                self.missing_text = true;
            }
        }
    }

    /// The missing-text path's close, owed to the caller, which holds the world the core needs.
    pub(crate) fn take_missing_text(&mut self) -> bool {
        std::mem::take(&mut self.missing_text)
    }

    /// The greeting drawn since the last take, unexpanded: its expansion and `GOSSIP_SHOW` are
    /// owed to the caller, which holds the world the expansion reads.
    pub(crate) fn take_drawn(&mut self) -> Option<String> {
        std::mem::take(&mut self.drawn)
            .then(|| self.greeting.clone())
            .flatten()
    }
}

impl SavedCache for GossipState {
    const FILE: &'static str = "npccache.bin";
    const TAG: u32 = 0x574e_5043;
    const ANSWER: u16 = opcode::SMSG_NPC_TEXT_UPDATE;
    type Record = Vec<NpcTextBlock>;

    fn store(&self) -> &QueryCache<u32, Self::Record> {
        &self.records
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, Self::Record> {
        &mut self.records
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::NpcGreeting { text_id, blocks } = answer {
            self.remember_record(text_id, blocks);
        }
    }
}

/// The greeting draw's roll in `[1.0, 2.0)`, built as the reference builds it: random bits in the
/// mantissa of 1.0 (`(rand & 0x7fffff) | 0x3f800000`), from our own random source.
fn greeting_roll() -> f32 {
    f32::from_bits((rand::random::<u32>() & 0x7f_ffff) | 0x3f80_0000)
}

impl GossipState {
    /// Forget the menu, its slots and its latches; the records stay.
    pub(crate) fn clear(&mut self) {
        self.npc = None;
        self.text_id = 0;
        self.greeting = None;
        self.options.clear();
        self.quests.clear();
        self.missing_text = false;
        self.pending = false;
        self.drawn = false;
        self.text.clear();
    }

    /// `ResetGossipOptions` (`0x4e26a0`): every option slot's index to -1 and every quest id to 0,
    /// so no getter or select finds a row; the text, the NPC cell and the latches stay.
    pub(crate) fn reset_slots(&mut self) {
        self.options.clear();
        self.quests.clear();
    }

    /// The disconnect clear; NPC text is static per id, so the records stay.
    pub(crate) fn clear_session(&mut self) {
        self.clear();
    }
}

/// The `GetGossipOptions()` type string for a wire `GOSSIP_ICON` byte, which the reference's
/// `0x4e28d0` uses as a bare index into the 14-entry table at `0x84b7ac`.
///
/// Deviation: 14 (a NULL, pushed as `nil`) and 15 up (a read past the table's end) give
/// `"gossip"`, because the reference's behaviour there is a missing bounds check.
fn gossip_icon_type(icon: u8) -> &'static str {
    GOSSIP_ICON_TYPES
        .get(icon as usize)
        .copied()
        .unwrap_or("gossip")
}

/// The reference's icon-type table at `0x84b7ac`, verbatim; 11-13 are real `gossip` aliases.
/// `auctioneer` names art 1.12 never shipped, so its row has no icon, in the reference too.
const GOSSIP_ICON_TYPES: [&str; 14] = [
    "gossip",
    "vendor",
    "taxi",
    "trainer",
    "healer",
    "binder",
    "banker",
    "petition",
    "tabard",
    "battlemaster",
    "auctioneer",
    "gossip",
    "gossip",
    "gossip",
];

/// The store as the getters read it at the call, which a close leaves: the text buffer, the used
/// option slots in slot order, an index with its top bit set skipped as unused (`0x4e28ec`), and
/// the quest rows, active or available by the wire icon (the `{3,4}` test of `0x4e2430` and
/// `0x4e2580`).
pub(crate) fn menu(state: &GossipState) -> GossipMenu {
    GossipMenu {
        greeting: state.text.clone(),
        quests: state
            .quests
            .iter()
            .map(|(_id, icon, level, title)| GossipQuestRow {
                title: title.clone(),
                level: *level,
                active: row_is_active(*icon),
            })
            .collect(),
        options: state
            .options
            .iter()
            .filter(|o| (o.index as i32) >= 0)
            .map(|o| GossipOptionView {
                label: o.message.clone(),
                icon_type: gossip_icon_type(o.icon).into(),
            })
            .collect(),
    }
}

pub(crate) fn row_is_active(icon: u32) -> bool {
    matches!(icon, 3 | 4)
}
pub(crate) fn row_is_one_click(icon: u32) -> bool {
    icon == 0
}
