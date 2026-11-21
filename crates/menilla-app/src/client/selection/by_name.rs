//! Source by-name candidate facts and canonical feed to benilla-ui's resolver.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{ObjectRef, SelectAudience};
use crate::client::{names::NameCache, query_cache::Ask};
use benilla_protocol::guid;
use benilla_ui::script::by_name::{
    self, Filter, Held, Kinds, LiveCandidate, LiveCandidates, Match, RosterEntry, Search,
};
/// Which guid families a search accepts, the reference's typemask argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameSearch {
    /// Typemask 8, creatures and players (a player carries the UNIT bit): `/target`.
    AnyUnit,
    /// Typemask 0x10, players only: `/assist <name>` and `/follow <name>`.
    PlayerOnly,
}

/// What a by-name search makes of one unit, [`NameSearch::candidacy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Candidacy<'a> {
    /// Its guid family is outside the search's typemask.
    Outside,
    /// In the typemask, but its name is not cached; a sweep sends no query, so it cannot match.
    Nameless,
    /// A candidate under its cached name.
    Named(&'a str),
}

impl NameSearch {
    /// The resolver's typemask argument.
    fn kinds(self) -> Kinds {
        match self {
            Self::AnyUnit => Kinds::AnyUnit,
            Self::PlayerOnly => Kinds::PlayerOnly,
        }
    }

    fn accepts(self, guid_val: u64) -> bool {
        match self {
            Self::AnyUnit => guid::is_player(guid_val) || guid::is_creature_or_pet(guid_val),
            Self::PlayerOnly => guid::is_player(guid_val),
        }
    }

    /// Whether `guid_val` is a candidate of this search: the typemask, then a name already in the
    /// cache. The one test both [`resolve`] and the VM's walk ([`crate::ui_unit::live`]) apply,
    /// so the two offer the same units.
    pub(crate) fn candidacy<'a>(self, names: &'a NameCache, guid_val: u64) -> Candidacy<'a> {
        if !self.accepts(guid_val) {
            return Candidacy::Outside;
        }
        names
            .resolve_unit(guid_val, None, Ask::Read)
            .map_or(Candidacy::Nameless, Candidacy::Named)
    }
}

pub(crate) struct NamePick {
    pub(crate) object: Option<ObjectRef>,
    pub(crate) guid: u64,
    pub(crate) name: String,
}
/// A lookup uses cached names only, the same held and roster passes as source.
pub(crate) fn resolve(
    audience: &SelectAudience<'_>,
    query: &str,
    search: NameSearch,
    filter: Filter,
    mode: Match,
) -> Option<NamePick> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let me = audience.objects().active_player()?;
    let origin = audience.position(me)?;
    let held = held_units(audience, origin, search, filter);
    let mut party = Vec::new();
    let mut raid = Vec::new();
    if let Some(group) = audience.group {
        for member in group.cells.party_slots() {
            party.push(RosterEntry {
                name: &member.name,
                guid: member.guid,
                held: audience.objects().object(member.guid).is_some(),
            });
        }
        for row in group.cells.raid {
            raid.push(RosterEntry {
                name: &row.name,
                guid: row.guid,
                held: audience.objects().object(row.guid).is_some(),
            });
        }
    }
    let pick = by_name::resolve(
        Search {
            query,
            kinds: search.kinds(),
            filter,
            exact: mode,
            active_player: true,
        },
        party,
        raid,
        held,
    )?;
    Some(NamePick {
        object: pick.object,
        guid: pick.guid,
        name: pick.name.to_string(),
    })
}
/// The held object pass shared by native target commands and Lua's by-name bindings.
fn held_units<'a>(
    audience: &'a SelectAudience<'_>,
    origin: [f32; 3],
    search: NameSearch,
    filter: Filter,
) -> impl Iterator<Item = Held<'a, ObjectRef>> + 'a {
    audience
        .objects()
        .objects()
        .filter_map(move |(guid, record)| {
            if !record.is_unit() {
                return None;
            }
            let Candidacy::Named(name) = search.candidacy(audience.relations.names, guid) else {
                return None;
            };
            let position = record.pose()?.position;
            let dist2 = position
                .into_iter()
                .zip(origin)
                .map(|(a, b)| (a - b) * (a - b))
                .sum();
            let assistable = filter == Filter::AssistableAlive
                && audience.relations.unit(guid).is_some_and(|unit| {
                    audience
                        .relations
                        .me()
                        .is_some_and(|me| audience.relations.get().can_assist(&me, &unit))
                        && record.fields.unit_health().unwrap_or(0) > 0
                });
            Some(Held {
                id: ObjectRef::of(guid, record),
                name,
                guid,
                dist2,
                is_player: guid::is_player(guid),
                assistable_alive: assistable,
            })
        })
}

/// The synchronous HeldCandidatesQuery used by raid leader and master-looter verbs.
pub(crate) fn live_candidates(audience: &SelectAudience<'_>) -> LiveCandidates {
    let Some(me) = audience.objects().active_player() else {
        return LiveCandidates::default();
    };
    let held = audience
        .position(me)
        .into_iter()
        .flat_map(|origin| {
            held_units(
                audience,
                origin,
                NameSearch::AnyUnit,
                Filter::AssistableAlive,
            )
        })
        .map(|unit| LiveCandidate {
            guid: unit.guid,
            name: unit.name.to_owned(),
            dist2: unit.dist2,
            is_player: unit.is_player,
            assistable_alive: unit.assistable_alive,
        })
        .collect();
    LiveCandidates {
        active_player: true,
        held,
    }
}

pub(crate) fn missing_line(name: &str) -> &'static str {
    if name.is_empty() {
        "ERR_GENERIC_NO_TARGET"
    } else {
        "ERR_UNIT_NOT_FOUND"
    }
}
