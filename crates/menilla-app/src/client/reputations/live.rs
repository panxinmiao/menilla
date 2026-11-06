//! Source ui_reputation live rows and standings, resolved at the call.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{PlayerFacts, Reputations};
use benilla_formats::{faction_flags as flag, reputation_rank, FactionCatalog, FactionInfo};
use benilla_ui::script::{
    Book, FactionEntry, FactionQuery, FactionRead, ReputationBook, ReputationState,
};

pub(crate) const RANK_BOUNDS: [i32; 9] = [-42000, -6000, -3000, 0, 3000, 9000, 21000, 42000, 43000];

pub(crate) fn reputation_row(
    faction_id: u32,
    info: &FactionInfo,
    catalog: &FactionCatalog,
    flags: u8,
    wire_standing: i32,
    race: u8,
    class: u8,
) -> Option<FactionEntry> {
    info.slot_for(race, class)?;
    let standing = info.base_for(race, class) + wire_standing;
    let rank = reputation_rank(standing);
    Some(FactionEntry {
        faction_id,
        rep_list_id: u32::try_from(info.rep_index).ok()?,
        parent_id: info.team,
        name: catalog.faction_name(faction_id)?.to_owned(),
        description: catalog
            .faction_description(faction_id)
            .unwrap_or_default()
            .to_owned(),
        standing,
        standing_id: rank + 1,
        bar_min: RANK_BOUNDS[rank as usize],
        bar_max: RANK_BOUNDS[rank as usize + 1],
        visible: flags & flag::VISIBLE != 0,
        is_header: flags & flag::HEADER != 0,
        at_war: flags & flag::AT_WAR != 0,
        can_toggle_at_war: flags & flag::PEACE_FORCED == 0 && standing >= -3000,
        inactive: flags & flag::INACTIVE != 0,
    })
}

pub(crate) fn faction_standing(
    catalog: &FactionCatalog,
    store: &Reputations,
    race: u8,
    class: u8,
    faction: u32,
) -> i32 {
    catalog
        .reputation_faction(faction)
        .and_then(|info| {
            let slot = usize::try_from(info.rep_index).ok().filter(|&i| i < 64)?;
            Some(info.base_for(race, class) + store.standing(slot))
        })
        .unwrap_or(0)
}

pub(crate) fn faction_standings(
    catalog: &FactionCatalog,
    store: &Reputations,
    race: u8,
    class: u8,
) -> std::collections::HashMap<u32, i32> {
    catalog
        .reputation_factions()
        .filter_map(|(id, info)| {
            let slot = usize::try_from(info.rep_index).ok().filter(|&i| i < 64)?;
            Some((id, info.base_for(race, class) + store.standing(slot)))
        })
        .collect()
}

pub(crate) fn faction(
    catalog: Option<&FactionCatalog>,
    store: &Reputations,
    player: Option<PlayerFacts>,
    query: FactionQuery,
) -> Option<FactionRead> {
    let (catalog, player) = (catalog?, player?);
    let (race, class) = (player.race.unwrap_or(0), player.class.unwrap_or(0));
    let watched = player.watched.and_then(|slot| u32::try_from(slot).ok());
    let row = |id, info: &FactionInfo| {
        let (flags, wire) = usize::try_from(info.rep_index).map_or((0, 0), |slot| store.slot(slot));
        reputation_row(id, info, catalog, flags, wire, race, class)
    };
    let entry = match query {
        FactionQuery::Of(id) => catalog
            .reputation_faction(id)
            .and_then(|info| row(id, info)),
        FactionQuery::Watched => watched.and_then(|slot| {
            catalog
                .reputation_factions()
                .filter(|(_, info)| u32::try_from(info.rep_index) == Ok(slot))
                .filter_map(|(id, info)| row(id, info))
                .min_by_key(|entry| entry.faction_id)
        }),
    };
    Some(FactionRead { entry, watched })
}

pub(crate) fn book(
    catalog: Option<&FactionCatalog>,
    store: &Reputations,
    player: Option<PlayerFacts>,
) -> Option<Book> {
    let (catalog, player) = (catalog?, player?);
    let (race, class) = (player.race.unwrap_or(0), player.class.unwrap_or(0));
    let watched = player.watched.and_then(|slot| u32::try_from(slot).ok());
    let mut entries: Vec<_> = catalog
        .reputation_factions()
        .filter_map(|(id, info)| {
            let (flags, wire) =
                usize::try_from(info.rep_index).map_or((0, 0), |slot| store.slot(slot));
            reputation_row(id, info, catalog, flags, wire, race, class)
        })
        .collect();
    entries.sort_by_key(|entry| entry.faction_id);
    Some(Book {
        state: ReputationState { entries, watched },
        standings: faction_standings(catalog, store, race, class),
    })
}

pub(crate) fn answer_live(
    ask: &mut benilla_ui::script::live::LiveAsk<'_>,
    catalog: Option<&FactionCatalog>,
    store: &Reputations,
    player: Option<PlayerFacts>,
) -> bool {
    ask.answer(|query: &FactionQuery| faction(catalog, store, player, *query))
        || ask.answer(|_: &ReputationBook| book(catalog, store, player))
}

pub(super) fn faction_of_slot(
    catalog: &FactionCatalog,
    list_id: u32,
    race: u8,
    class: u8,
) -> Option<(u32, &FactionInfo)> {
    let index = i32::try_from(list_id).ok()?;
    let (id, info) = catalog
        .reputation_factions()
        .find(|(_, info)| info.rep_index == index)?;
    info.slot_for(race, class)?;
    Some((id, info))
}

pub(crate) fn slot_rank(
    catalog: &FactionCatalog,
    store: &Reputations,
    race: u8,
    class: u8,
    slot: usize,
) -> u8 {
    let standing = catalog
        .reputation_factions()
        .find(|(_, info)| usize::try_from(info.rep_index) == Ok(slot))
        .map_or(0, |(_, info)| {
            info.base_for(race, class) + store.standing(slot)
        });
    reputation_rank(standing)
}

pub(super) fn delta_line(
    (list_id, standing): (u32, i32),
    flags: u8,
    old: i32,
    catalog: &FactionCatalog,
    race: u8,
    class: u8,
) -> Option<(u32, u8)> {
    let (id, info) = faction_of_slot(catalog, list_id, race, class)?;
    let base = info.base_for(race, class);
    let (old_rank, rank) = (
        reputation_rank(base + old),
        reputation_rank(base + standing),
    );
    let listed_now = flags & (flag::VISIBLE | flag::HIDDEN) == 0;
    let moved = rank != old_rank && flags & flag::HIDDEN == 0;
    (listed_now || moved).then_some((id, rank))
}

/// Source FACTION_STANDING_CHANGED template, resolved only by a real chat owner.
pub(crate) fn standing_text(
    strings: benilla_ui::strings::Strings<'_>,
    rank: u8,
    female: bool,
    faction_name: &str,
) -> Option<String> {
    let label = benilla_ui::strings::standing_label(strings, u32::from(rank.min(7)), female);
    let template = strings.global("FACTION_STANDING_CHANGED")?;
    Some(benilla_ui::strings::fill(
        &template,
        &[
            benilla_ui::strings::Arg::S(&label),
            benilla_ui::strings::Arg::S(faction_name),
        ],
    ))
}
