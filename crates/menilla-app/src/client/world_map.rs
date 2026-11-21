//! Stock world-map views and getters over canonical Menilla state.
//! Pinned Benilla 63167449 ui_world_map.rs and map_proj.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::cell::Cell;

use benilla_protocol::{
    messages::{ObjectType, PLAYER_EXPLORED_ZONES_SLOTS},
    ObjectFields,
};
use benilla_ui::script::{
    live::LiveAsk,
    origin::{within, Origin},
    CorpseMapPointQuery, LiveReader, MapSetterQuery, MapSetterReads, UiScript, UnitMapPosition,
    UnitMapPositionQuery, WorldMapLandmarkSource,
};
use menilla_session::world::{ObjectNotice, ObjectWorld};

use super::{ClientCatalogs, ClientHost, SharedState};

mod catalog;
#[cfg(test)]
mod tests;

pub(in crate::client) use catalog::Catalog;
use catalog::Selection;

#[derive(Default)]
pub(super) struct MapState {
    synced: Cell<bool>,
    player: Cell<Selection>,
}

pub(super) fn current_map(s: &SharedState) -> Option<u32> {
    s.controller
        .borrow()
        .map_id()
        .or_else(|| s.world_states.scope().map(|(map, _)| map))
        .or_else(|| s.battlefield.active_map())
}

fn explored_of(fields: &ObjectFields) -> Vec<u32> {
    (0..PLAYER_EXPLORED_ZONES_SLOTS)
        .map(|slot| fields.player_explored_zone_slot(slot))
        .collect()
}

fn explored_now(s: &SharedState) -> Option<Vec<u32>> {
    let player = s.objects.object(s.objects.active_player()?)?;
    Some(explored_of(&player.fields))
}

pub(super) fn explored_notice(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
) -> Option<(u16, Vec<u32>)> {
    // PLAYER_EXPLORED_ZONES_1, 64 dwords. The source has one mirror handler for the range.
    const START: u16 = 1111;
    let range = START..START + PLAYER_EXPLORED_ZONES_SLOTS;
    let (guid, index, notify) = match notice {
        ObjectNotice::Field {
            guid,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            index,
            notify,
            ..
        } => (*guid, *index, notify),
        _ => return None,
    };
    if objects.active_player() != Some(guid)
        || !range.contains(&index)
        || notify.first_changed_visit(range) != Some(index)
    {
        return None;
    }
    Some((START, explored_of(&objects.object(guid)?.fields)))
}

fn unit_position(s: &SharedState, c: &ClientCatalogs, guid: u64) -> Option<UnitMapPosition> {
    if let Some(object) = s
        .objects
        .object(guid)
        .filter(|o| o.fields.object_type() == Some(ObjectType::Player))
    {
        let [x, y, _] = object.pose()?.position;
        return Some(UnitMapPosition {
            map: current_map(s)?,
            x,
            y,
        });
    }
    let roster = s
        .group_view
        .as_ref()
        .map_or_else(|| s.group.as_of_now(), |view| view.as_of());
    let record = roster.member_record(guid)?;
    if record.status.unwrap_or(0) & 0x20 != 0 {
        return None;
    }
    let map = c.areas.get(u32::from(record.zone?))?.map_id;
    let (x, y) = record.position?;
    Some(UnitMapPosition {
        map,
        x: f32::from(x),
        y: f32::from(y),
    })
}

fn sources(s: &SharedState, c: &ClientCatalogs, explored: &[u32]) -> Vec<WorldMapLandmarkSource> {
    let mut sources = Vec::new();
    if let Some(pois) = &c.world_map.pois {
        for (_, poi) in pois.rows() {
            if poi.world_state_id != 0 && s.world_states.get(poi.world_state_id) == 0 {
                continue;
            }
            if poi.area_id as i32 > 0
                && c.areas.get(poi.area_id).is_some_and(|area| {
                    let bit = area.explore_flag;
                    area.exploration_level >= 0
                        && !explored
                            .get((bit / 32) as usize)
                            .is_some_and(|word| word & (1 << (bit % 32)) != 0)
                })
            {
                continue;
            }
            let icons = [
                (poi.flags & 0x18 == 0x18).then_some(poi.icon),
                (poi.flags & 0x08 != 0).then_some(poi.icon),
                (poi.flags & 0x04 != 0).then_some(if poi.flags & 0x80 != 0 {
                    poi.icon
                } else {
                    15
                }),
            ];
            if icons.iter().any(Option::is_some) {
                sources.push(WorldMapLandmarkSource {
                    name: poi.name.clone(),
                    description: poi.description.clone(),
                    map: poi.continent_id,
                    pos: (poi.pos[0], poi.pos[1]),
                    icons,
                });
            }
        }
    }
    if let Some(marker) = current_map(s).and_then(|map| s.minimap.landmark(map)) {
        sources.push(marker.clone());
    }
    sources
}

impl ClientHost {
    pub(in crate::client) fn seed_world_map(&self, script: &mut UiScript) {
        let s = self.shared.borrow();
        s.world_map.synced.set(false);
        s.world_map.player.set(Selection::default());
        drop(s);
        let data = &self.catalogs.world_map;
        script.set_world_map_catalog(data.continents());
        script.set_world_map_direct_areas(data.direct_areas());
        let catalogs = self.catalogs.clone();
        script.set_world_loc_projector(Box::new(move |selection, map, x, y| {
            catalogs.world_map.project(selection, map, x, y)
        }));
    }

    pub(super) fn world_map_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &UnitMapPositionQuery| {
            Some(unit_position(&self.shared.borrow(), &self.catalogs, q.0))
        }) || ask.answer(|_: &CorpseMapPointQuery| Some(self.shared.borrow().death.map_point()))
            || ask.answer(|_: &MapSetterQuery| {
                let s = self.shared.borrow();
                let explored = explored_now(&s);
                let sources = sources(&s, &self.catalogs, explored.as_deref().unwrap_or_default());
                Some(MapSetterReads {
                    explored,
                    sources: Some(sources),
                })
            })
    }

    pub(in crate::client) fn world_map_feed(&self, script: &mut UiScript) {
        let has_map =
            script.frame_visible("WorldMapFrame") || script.frame_visible("BattlefieldMinimap");
        let (player, sync, position, facing) = {
            let s = self.shared.borrow();
            let Some(map) = current_map(&s) else { return };
            let leaf = s.service_area.or_else(|| {
                s.world_states
                    .scope()
                    .filter(|(on, _)| *on == map)
                    .map(|(_, area)| area)
            });
            let zone = leaf.and_then(|area| self.catalogs.areas.top_zone(area));
            let player = self.catalogs.world_map.selection(map, zone);
            let sync = s.objects.active_player().is_some()
                && zone.is_some()
                && !s.world_map.synced.replace(true);
            if !sync && !has_map && s.world_map.player.get() == player {
                return;
            }
            s.world_map.player.set(player);
            let position = if has_map {
                s.objects
                    .active_player()
                    .and_then(|guid| unit_position(&s, &self.catalogs, guid))
            } else {
                None
            };
            let facing = if has_map {
                s.camera_subject()
                    .and_then(|(guid, _)| s.objects.object(guid))
                    .and_then(|o| o.pose())
                    .map(|pose| pose.orientation)
            } else {
                None
            };
            (player, sync, position, facing)
        };
        if sync {
            let (continent, zone) = player.zone.unwrap_or_default();
            within(Origin::Allowed("ui_world_map::feed_world_map"), || {
                script.reading(&mut MapReader(self), |script| {
                    script.sync_world_map_to_player_zone(continent, zone, player.direct);
                });
            });
        }
        let uv = position.and_then(|p| {
            self.catalogs
                .world_map
                .project(script.world_map_selection(), p.map, p.x, p.y)
        });
        script.set_world_map_feed(player.zone, uv, facing);
        script.set_world_map_player_direct_area(player.direct);
    }

    pub(super) fn world_map_explored(&mut self, script: &mut UiScript, explored: Vec<u32>) {
        let landmarks = sources(&self.shared.borrow(), &self.catalogs, &explored);
        within(Origin::Allowed("field_watch::call"), || {
            script.world_map_explored_changed(explored, Some(landmarks));
            script.signal_point(self);
        });
    }

    pub(super) fn world_map_landmarks_changed(&mut self, script: &mut UiScript) {
        script.reading(&mut MapReader(self), |script| {
            script.world_map_landmarks_changed(None);
        });
        script.signal_point(self);
    }
    pub(in crate::client) fn rebuild_world_map_landmarks(&self, script: &mut UiScript) {
        // The setter rebuild asks its reads synchronously too. This reader need only
        // furnish the current exploration words because the sources are already built.
        let s = self.shared.borrow();
        let explored = explored_now(&s);
        let landmarks = sources(&s, &self.catalogs, explored.as_deref().unwrap_or_default());
        drop(s);
        script.reading(&mut ExploreReader(explored), |script| {
            script.rebuild_world_map_landmarks(landmarks);
        });
    }
}

struct MapReader<'a>(&'a ClientHost);

impl LiveReader for MapReader<'_> {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.0.world_map_live(ask)
    }
}

struct ExploreReader(Option<Vec<u32>>);
impl LiveReader for ExploreReader {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &MapSetterQuery| {
            Some(MapSetterReads {
                explored: self.0.take(),
                sources: None,
            })
        })
    }
}
