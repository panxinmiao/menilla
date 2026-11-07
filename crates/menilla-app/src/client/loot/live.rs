//! Source loot getters borrow session cells and actual caches at the call.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::names::NameCache;
use super::*;
use benilla_ui::script::{
    live::LiveAsk, LootSlotQuery, LootWindow, LootWindowQuery, MasterLootCandidate,
    MasterLootCandidateQuery,
};
pub(super) struct LootLive<'a> {
    pub loot: &'a LootState,
    pub items: &'a Items,
    pub icons: Option<&'a ItemDisplays>,
    pub rolls: RollCatalogs<'a>,
    pub names: &'a NameCache,
    pub objects: LootObjects<'a>,
}
impl LootLive<'_> {
    pub fn answer(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &LootWindowQuery| {
            Some(LootWindow {
                open: self.loot.window.source.is_some(),
                count: self.loot.window.count(),
                loot_type: self.loot.window.loot_type,
                source_unit: self
                    .loot
                    .window
                    .source
                    .is_some_and(|g| self.objects.is_unit(g)),
            })
        }) || ask.answer(|q: &LootSlotQuery| {
            Some(
                self.loot
                    .window
                    .row(q.slot, self.items, self.icons, self.rolls),
            )
        }) || ask.answer(|q: &MasterLootCandidateQuery| {
            Some(match self.loot.master_candidate(q.index) {
                None => MasterLootCandidate::Nobody,
                Some(g) => match self
                    .names
                    .resolve_player(g, Ask::Read)
                    .filter(|s| !s.is_empty())
                {
                    Some(n) => MasterLootCandidate::Named(n.to_owned()),
                    None => MasterLootCandidate::Unnamed(g),
                },
            })
        })
    }
}
