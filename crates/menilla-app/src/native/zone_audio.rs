//! Source world-point inputs for the native zone/server music owner.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    client::{ClientState, NativeSession},
    sound::zone::ZoneFrame,
};
use benilla_formats::{self as bf, Chain, MapCatalog, WmoAreaCatalog};
use benilla_protocol::SessionEvent;
use menilla_assets::source_wmo_portal::WmoInteriorKeys;
use menilla_world::{sound::rooms::AudioLocation, WorldView};

/// CurrentArea's retained answer, independent of the music scheduler's entry cache.
#[derive(Default)]
struct AreaHold {
    map: Option<u32>,
    area: Option<u32>,
}
impl AreaHold {
    fn map_loaded(&mut self, map: u32) -> bool {
        if self.map.replace(map).is_some_and(|old| old != map) {
            self.area = None;
            return true;
        }
        false
    }
    fn sample(&mut self, map: u32, body: bool, settled: bool, found: Option<u32>) -> Option<u32> {
        // terrain_stream/queries.rs::update_current_area: no body clears; a
        // different map clears before the settle gate; zero/miss retains.
        self.map_loaded(map);
        if !body {
            self.area = None;
        } else if settled {
            if let Some(area) = found.filter(|id| *id != 0) {
                self.area = Some(area);
            }
        }
        self.area
    }
}

pub(super) struct ZoneAudioFacts {
    rooms: Option<WmoAreaCatalog>,
    area: AreaHold,
    weather_bed: u32,
    failures: Vec<String>,
}
impl ZoneAudioFacts {
    pub fn new(chain: &mut Chain) -> Self {
        // Source missing WmoAreas leaves CurrentInterior empty; it does not
        // prevent the client or the terrain AreaTable chain from running.
        let rooms = bf::load_wmo_area_catalog(chain);
        let (rooms, failures) = match rooms {
            Ok(rooms) => (Some(rooms), vec![]),
            Err(error) => {
                let error = format!("WMOAreaTable unavailable for zone audio: {error:#}");
                log::warn!("{error}");
                (None, vec![error])
            }
        };
        Self {
            rooms,
            // CurrentMap starts on Azeroth unless a capture selects another map.
            area: AreaHold {
                map: Some(
                    std::env::var("WOW_MAP")
                        .ok()
                        .and_then(|value| value.trim().parse().ok())
                        .unwrap_or(0),
                ),
                area: None,
            },
            weather_bed: 0,
            failures,
        }
    }
    pub fn weather(&mut self, event: &SessionEvent) {
        if let SessionEvent::Weather { sound_id, .. } = event {
            // The wire soundId, never a reconstructed grade/type selection.
            self.weather_bed = *sound_id;
        }
    }
    pub fn world_loaded(&mut self, map: u32) -> bool {
        // WeatherAmbience has no leave-world reset in pinned sound/weather.rs.
        self.area.map_loaded(map)
    }
    pub fn leave_world(&mut self) {
        // update_current_area's no-body arm clears only the answer, before
        // reading/replacing AreaMap; WeatherAmbience also remains untouched.
        self.area.area = None;
    }
    pub fn frame(
        &mut self,
        world: &WorldView,
        session: &NativeSession,
        maps: &MapCatalog,
        now: f64,
        cover: bool,
        cinematic: bool,
    ) -> (ZoneFrame, Option<WmoInteriorKeys>) {
        let objects = session.objects();
        let own = objects
            .active_player()
            .and_then(|guid| objects.object(guid));
        let ghost = own.is_some_and(|record| record.fields.player_is_ghost());
        // Player.pos/ViewFocus follows the embodied mover, including possession.
        // Only the screen-wide ghost flag above belongs to SelfPlayer.
        let body = objects
            .mover()
            .filter(|_| !objects.control_lost)
            .and_then(|guid| objects.object(guid))
            .and_then(|record| record.pose())
            .or_else(|| own.and_then(|record| record.pose()));
        let in_world = session.state == ClientState::InWorld && body.is_some();
        let feet = body.map(|pose| menilla_assets::wow_to_myth(pose.position));
        let environment = feet.and_then(|feet| world.client_zone_audio_environment(feet));
        let area_interior = environment.and_then(|frame| frame.area_interior);
        let room = |keys: Option<WmoInteriorKeys>| {
            let keys = keys?;
            self.rooms
                .as_ref()?
                .resolve(keys.wmo_id, keys.name_set, keys.group_area_id)
        };
        let area_room = room(area_interior);
        let listener_room = room(environment.and_then(|frame| frame.listener_interior));
        let map = world.client_map_id();
        let found = if world.is_one_object_map() {
            // CWorld::GetAreaID one-object arm uses Map.dbc field19 directly.
            maps.area_table_id(map)
        } else {
            area_room
                .as_ref()
                .map(|row| row.area_table_id)
                .filter(|id| *id != 0)
                .or_else(|| feet.and_then(|feet| world.client_area_id_at(feet)))
        };
        let settled = session.controller().borrow().world_settled();
        let area = self.area.sample(map, in_world, settled, found);
        (
            ZoneFrame {
                now,
                // Source zone_audio reads lighting::GameClock after resolve,
                // including the cold noon fallback, rather than the raw clock.
                minute: world.consumed_world_time().unwrap_or_default().minute as u16,
                location: AudioLocation {
                    area,
                    interior: listener_room.as_ref().map(Into::into),
                },
                ghost,
                submerged: world.camera_submerged(),
                body_wow: body.map(|pose| pose.position),
                weather_bed: self.weather_bed,
                area_indoors: area_interior.is_some(),
                world_hold: cover,
                music_suppressed: cinematic,
                in_world,
            },
            area_interior,
        )
    }
    pub fn wmo_areas(&self) -> Option<&WmoAreaCatalog> {
        self.rooms.as_ref()
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({
            "area": self.area.area,
            "map": self.area.map,
            "weather_bed": self.weather_bed,
            "wmo_catalog": self.rooms.is_some(),
            "failures": self.failures
        })
    }
}

#[cfg(test)]
mod tests {
    use super::AreaHold;

    #[test]
    fn resident_misses_and_unsettled_same_map_keep_area_but_new_map_or_no_body_clear_it() {
        let mut held = AreaHold::default();
        assert_eq!(held.sample(0, true, true, Some(12)), Some(12));
        assert_eq!(held.sample(0, true, true, Some(0)), Some(12));
        assert_eq!(held.sample(0, true, true, None), Some(12));
        held.map_loaded(0);
        assert_eq!(held.sample(0, true, false, Some(1519)), Some(12));
        assert_eq!(held.sample(1, true, false, Some(14)), None);
        assert_eq!(held.sample(1, true, true, Some(14)), Some(14));
        assert_eq!(held.sample(1, false, true, Some(14)), None);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) mod installed_world;
