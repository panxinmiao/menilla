//! Source quest-log getters read the canonical owners at each synchronous Lua call.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    host::SharedState,
    inventory::{count_of, InventoryScope},
    npc_text,
    query_cache::Ask,
    ClientCatalogs,
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{
    live::LiveAsk, QuestClock, QuestCoinage, QuestCreatureName, QuestHeld, QuestObjectName,
    QuestPlayer, QuestSlots, QuestStanding, QuestText,
};
pub(crate) struct QuestLogLive<'a> {
    pub(crate) state: &'a SharedState,
    pub(crate) catalogs: &'a ClientCatalogs,
}
impl QuestLogLive<'_> {
    fn player(&self) -> Option<&ObjectFields> {
        self.state
            .objects
            .object(self.state.objects.active_player()?)
            .map(|o| &o.fields)
    }
    pub(crate) fn answer(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &QuestSlots| self.player().map(super::records::slot_views))
            || ask.answer(|q: &QuestHeld| {
                self.player()
                    .map(|p| count_of(p, &self.state.objects, q.0, InventoryScope::QUEST_ITEMS))
            })
            || ask.answer(|q: &QuestStanding| {
                let p = self.player()?;
                Some(super::super::reputations::live::faction_standing(
                    &self.catalogs.factions,
                    &self.state.reputations,
                    p.unit_race().unwrap_or(0),
                    p.unit_class().unwrap_or(0),
                    q.0,
                ))
            })
            || ask.answer(|_: &QuestCoinage| {
                self.player()
                    .map(|p| u64::from(p.player_money().unwrap_or(0)))
            })
            || ask.answer(|_: &QuestClock| Some(self.state.quest_log.clock.read()))
            || ask.answer(|q: &QuestObjectName| self.state.gameobjects.name(q.0).map(str::to_owned))
            || ask.answer(|q: &QuestCreatureName| {
                self.state
                    .names
                    .resolve_creature(q.0, 0, Ask::Read)
                    .map(str::to_owned)
            })
            || ask.answer(|_: &QuestPlayer| self.player().map(|_| true))
            || ask.answer(|q: &QuestText| Some(self.text(q)))
    }
    fn text(&self, q: &QuestText) -> (String, String) {
        let subject = self
            .state
            .objects
            .active_player()
            .zip(self.player())
            .and_then(|(guid, p)| {
                Some(npc_text::Subject {
                    name: self.state.names.resolve_player(guid, Ask::Read)?.to_owned(),
                    race: self
                        .catalogs
                        .races
                        .as_ref()
                        .and_then(|r| r.names(u32::from(p.unit_race().unwrap_or(0))))
                        .map_or_else(String::new, |(n, _)| n.to_owned()),
                    class: self
                        .catalogs
                        .classes
                        .name(u32::from(p.unit_class().unwrap_or(0)))
                        .unwrap_or_default()
                        .to_owned(),
                    gender: p.unit_gender().unwrap_or(0),
                    player: true,
                })
            });
        let context = npc_text::MacroContext {
            subject: subject.as_ref(),
            states: &self.state.world_states,
        };
        (
            npc_text::substitute(&q.details, &context),
            npc_text::substitute(&q.objectives, &context),
        )
    }
}
