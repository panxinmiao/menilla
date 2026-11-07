//! Source quest record and canonical descriptor-slot projections.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::actions::Spells;
use benilla_protocol::{
    messages::{quest_flags, QuestTemplate},
    ObjectFields,
};
use benilla_ui::script::{QuestObjectiveView, QuestRecordView, QuestSlotView, QUEST_LOG_SLOTS};
const MISSING_HEADER: &str = "Missing header! (quest designers)";
fn money_split(money: i32) -> (u32, u32) {
    if money < 0 {
        (money.unsigned_abs(), 0)
    } else {
        (0, money as u32)
    }
}
/// What a record resolves through besides its template: static tables alone.
pub(crate) struct RecordTables<'a> {
    pub(crate) headers: Option<&'a benilla_formats::QuestHeaderNames>,
    pub(crate) tags: Option<&'a benilla_formats::QuestTagNames>,
    pub(crate) spells: Option<&'a Spells>,
    pub(crate) factions: Option<&'a benilla_formats::FactionCatalog>,
}

/// A template as the engine's record: the group's name (`AreaTable` above 0, `QuestSort` below),
/// the tag (`QuestInfo.dbc`) and the reward spell; its text as the wire sent it, whose macros
/// `GetQuestLogQuestText` expands at the call (`0x4dff89`).
pub(crate) fn record_view(t: &QuestTemplate, tables: &RecordTables) -> QuestRecordView {
    let (required_money, reward_money) = money_split(t.money);
    let header = if t.zone_or_sort == 0 {
        MISSING_HEADER.to_string()
    } else {
        tables
            .headers
            .and_then(|h| h.resolve(t.zone_or_sort))
            .unwrap_or_default()
            .to_string()
    };
    QuestRecordView {
        title: t.title.clone(),
        level: t.level,
        zone_or_sort: t.zone_or_sort,
        header,
        // `Type` is a `QuestInfo.dbc` id, 0 naming none; no table gives `None`, never `""`.
        tag: tables
            .tags
            .and_then(|tags| tags.resolve(t.quest_type))
            .map(str::to_string),
        // `QUEST_FLAGS_SHARABLE` (vmangos `QuestDef.h:153`) is the client's test alone: vmangos
        // pushes without it (`QuestHandler.cpp:403-459`) and checks it only at the accept
        // (`QuestHandler.cpp:114`).
        pushable: t.flags & quest_flags::SHARABLE != 0,
        objectives: std::array::from_fn(|i| {
            let o = &t.objectives[i];
            QuestObjectiveView {
                creature_or_go: o.creature_or_go,
                required_count: o.required_count,
                item_id: o.item_id,
                item_count: o.item_count,
                text: o.text.clone(),
            }
        }),
        src_item_id: t.src_item_id,
        // `QUEST_FLAGS_PARTY_ACCEPT` (2) or `_EXPLORATION` (4), vmangos `QuestDef.h:151-152`: the
        // server's complete bit decides.
        needs_complete_bit: t.flags & 6 != 0,
        rep_min: (t.rep_objective_faction, t.rep_objective_value as i32),
        rep_faction_name: tables
            .factions
            .and_then(|f| f.faction_name(t.rep_objective_faction))
            .map(str::to_string),
        rep_max: (t.opposite_rep_faction, t.opposite_rep_value as i32),
        // The leaderboard pushes the cached string itself (`0x4e0289`): no macro is expanded.
        end_text: t.end_text.clone(),
        required_money,
        reward_money,
        reward_money_max_level: t.money_max_level as i32,
        // The raw slots, an unset one 0: the log's counts stop at the first and its getters index
        // the array (`0x4e0a34`, `0x4e0b98`).
        rewards: t.rewards.to_vec(),
        choices: t.choices.to_vec(),
        // Quest text arrives with its `$N`, `$B`, `$G` and `$<n>w` macros unexpanded.
        description: t.details.clone(),
        objectives_text: t.objectives_text.clone(),
        reward_spell: super::super::quest_giver::reward_spell_view(t.reward_spell, tables.spells),
        point: (t.point_x, t.point_y),
        point_opt: t.point_opt,
    }
}

/// The descriptor's twenty slots, as the engine reads them.
pub(crate) fn slot_views(store: &ObjectFields) -> [QuestSlotView; QUEST_LOG_SLOTS] {
    std::array::from_fn(|slot| {
        store
            .player_quest_log(slot as u8)
            .map_or_else(QuestSlotView::default, |s| QuestSlotView {
                quest_id: s.quest_id,
                counters: s.counters,
                state: s.state,
                timer: s.timer,
            })
    })
}
