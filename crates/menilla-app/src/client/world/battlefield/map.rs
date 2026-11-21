//! The battleground world-map points and stock WorldStateFrame readout.
//! Pinned Benilla 63167449. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::BattlefieldPosition;
use benilla_ui::script::{
    live::LiveAsk, BattlefieldFlagQuery, BattlefieldFlagView, BattlefieldIconScaleQuery,
    BattlefieldPositionCountQuery, BattlefieldPositionQuery, BattlefieldPositionView,
    WorldStateUiQuery, WorldStateUiView,
};

use crate::client::{host::SharedState, npc_text::WorldStates, query_cache::Ask, ClientCatalogs};

use super::side;

fn teammates(s: &SharedState) -> impl Iterator<Item = &BattlefieldPosition> {
    let me = s.objects.active_player();
    s.battlefield
        .positions
        .teammates()
        .iter()
        .filter(move |p| me != Some(p.guid) && !s.group.party_or_raid_member(p.guid))
}

fn uv(
    s: &SharedState,
    catalogs: &ClientCatalogs,
    selection: (u32, u32, Option<u32>),
    p: &BattlefieldPosition,
) -> (f32, f32) {
    let (x, y) = s
        .objects
        .object(p.guid)
        .and_then(|o| o.pose())
        .map_or((p.x, p.y), |pose| (pose.position[0], pose.position[1]));
    catalogs
        .world_map
        .project(selection, s.battlefield.active_map().unwrap_or(0), x, y)
        .unwrap_or((0.0, 0.0))
}

pub(super) fn live(ask: &mut LiveAsk<'_>, s: &SharedState, catalogs: &ClientCatalogs) -> bool {
    ask.answer(|_: &BattlefieldPositionCountQuery| Some(teammates(s).count()))
        || ask.answer(|q: &BattlefieldPositionQuery| {
            Some(
                usize::try_from(q.index)
                    .ok()
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| teammates(s).nth(i))
                    .map(|p| BattlefieldPositionView {
                        uv: uv(s, catalogs, q.selection, p),
                        name: s.names.resolve_player(p.guid, Ask::Read).map(str::to_owned),
                        guid: p.guid,
                    }),
            )
        })
        || ask.answer(|q: &BattlefieldFlagQuery| {
            Some(
                s.battlefield
                    .positions
                    .carrier()
                    .filter(|p| p.guid != 0)
                    .map(|p| BattlefieldFlagView {
                        uv: uv(s, catalogs, q.selection, p),
                        token: match side(s, catalogs) {
                            0 => Some("AllianceFlag".to_owned()),
                            1 => Some("HordeFlag".to_owned()),
                            _ => None,
                        },
                    }),
            )
        })
        || ask.answer(|_: &BattlefieldIconScaleQuery| {
            Some(
                catalogs
                    .inventory
                    .maps
                    .as_ref()
                    .and_then(|maps| maps.battleground(s.battlefield.active_map().unwrap_or(0)))
                    .map_or(1.0, |row| row.minimap_icon_scale),
            )
        })
        || ask.answer(|_: &WorldStateUiQuery| Some(readout(s, catalogs)))
}

fn readout(s: &SharedState, catalogs: &ClientCatalogs) -> Vec<WorldStateUiView> {
    let Some(((map, area), table)) = s.world_states.scope().zip(catalogs.world_state_ui.as_ref())
    else {
        return Vec::new();
    };
    table
        .rows()
        .filter(|(_, row)| {
            (row.map_id == u32::MAX || row.map_id == map)
                && (row.area_id == 0 || row.area_id == area)
                && (row.ui_type == 0 || row.ui_type == 1 && s.chat_channels.defense_channel)
        })
        .map(|(_, row)| WorldStateUiView {
            ui_state: if row.state_variable == 0 {
                1
            } else {
                s.world_states.get(row.state_variable)
            },
            text: expand(&row.text, &s.world_states),
            icon: row.icon.clone(),
            dynamic_icon: row.dynamic_icon.clone(),
            tooltip: row.tooltip.clone(),
            dynamic_tooltip: row.dynamic_tooltip.clone(),
            extended_ui: row.extended_ui.clone(),
            extended_ui_state: row.extended_ui_state.map(|id| s.world_states.get(id)),
        })
        .collect()
}

/// The world-state label's macro grammar is %<digits>W|w; the original buffer is 256 bytes.
fn expand(text: &str, states: &WorldStates) -> String {
    let mut out = String::new();
    let mut input = text.chars().peekable();
    while let Some(ch) = input.next() {
        if ch != '%' {
            out.push(ch);
        } else {
            let mut index = String::new();
            while input.peek().is_some_and(char::is_ascii_digit) {
                index.push(input.next().expect("peeked digit"));
            }
            if matches!(input.peek(), Some('w' | 'W')) {
                input.next();
                out.push_str(&states.get(index.parse().unwrap_or(0)).to_string());
            } else {
                out.push('%');
            }
        }
        if out.len() >= 255 {
            let mut len = 255;
            while !out.is_char_boundary(len) {
                len -= 1;
            }
            out.truncate(len);
            break;
        }
    }
    out
}
