//! Stock minimap pings, terrain casts, player facing and landmark/group blips.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

mod landmarks;

use std::{sync::Arc, time::Duration};

use benilla_protocol::{SessionEvent, messages::GossipPoi};
use benilla_ui::script::{MinimapCall, UiScript, WorldMapLandmarkSource};
use menilla_assets::{source_wmo_portal::SourceGroundQuery, wow_to_myth};
use menilla_session::ClientCommand;

use super::{ClientHost, NativeSession, SharedState};

const GUIDE_TTL: Duration = Duration::from_secs(480);

#[derive(Default)]
pub(super) struct MinimapState {
    ping: (f32, f32),
    pub(super) ground: Option<Arc<SourceGroundQuery>>,
    marker: Option<Guide>,
    seen: Option<([f32; 2], u32)>,
    expires: Option<Duration>,
    rim_keys: Vec<landmarks::ArrowKey>,
    rim_vm: u64,
}

impl MinimapState {
    pub(super) fn landmark(&self, map: u32) -> Option<&WorldMapLandmarkSource> {
        self.marker
            .as_ref()
            .map(|guide| &guide.marker)
            .filter(|marker| marker.map == map)
    }
}

struct Guide {
    marker: WorldMapLandmarkSource,
    icon: u32,
    flags: u32,
    rank: u32,
}

impl Guide {
    fn from_packet(poi: GossipPoi, map: u32) -> Self {
        Self {
            marker: WorldMapLandmarkSource {
                name: poi.name,
                description: String::new(),
                map,
                pos: (poi.pos[0], poi.pos[1]),
                icons: [Some(poi.icon); 3],
            },
            icon: poi.icon,
            flags: poi.flags,
            rank: poi.data,
        }
    }

    fn offset(&self, pos: [f32; 2]) -> [f32; 2] {
        [self.marker.pos.0 - pos[0], self.marker.pos.1 - pos[1]]
    }
}

fn player(shared: &SharedState) -> Option<(u64, [f32; 2])> {
    let guid = shared.objects.active_player()?;
    let pose = shared.objects.object(guid)?.pose()?;
    Some((guid, [pose.position[0], pose.position[1]]))
}

/// The first four engine children follow party slots, the fifth follows our charm or summon.
fn group_arrow_records(
    shared: &SharedState,
    position: [f32; 3],
    radius: f32,
    ui: &mut super::StockUi<ClientHost>,
) -> [Option<f32>; benilla_ui::widget::MINIMAP_GROUP_ARROWS] {
    let streamed = |guid| {
        let [x, y, _] = shared.objects.object(guid)?.pose()?.position;
        Some([x, y])
    };
    let mut points = [None; benilla_ui::widget::MINIMAP_GROUP_ARROWS];
    for (slot, member) in points[..4].iter_mut().zip(shared.group.party_slots()) {
        *slot = streamed(member.guid).or_else(|| {
            let (x, y) = shared.group.stats.get(&member.guid)?.position?;
            Some([f32::from(x), f32::from(y)])
        });
    }
    points[4] = shared
        .objects
        .active_player()
        .and_then(|guid| shared.objects.object(guid))
        .and_then(|me| me.fields.unit_pet_guid())
        .and_then(streamed);
    ui.minimap_group_points = points;
    points.map(|point| {
        let [x, y] = point?;
        let (dx, dy) = (x - position[0], y - position[1]);
        ((dx * dx + dy * dy).sqrt() / radius > 0.8).then(|| dy.atan2(dx))
    })
}

pub(super) fn seed_vm(script: &mut UiScript, shared: &SharedState) {
    script.set_minimap_ping_point(shared.minimap.ping);
    script.set_minimap_player(player(shared).map(|(_, [x, y])| (x, y)));
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::MinimapPing { .. } | SessionEvent::GossipPoi(_)
    )
}

impl ClientHost {
    pub(super) fn minimap_call(&mut self, script: &mut UiScript, call: MinimapCall) {
        match call {
            MinimapCall::Ping { x, y } => {
                let mut shared = self.shared.borrow_mut();
                shared.minimap.ping = (x, y);
                if shared.group.in_group {
                    let _ = shared.commands.send(ClientCommand::MinimapPing { x, y });
                }
                // The VM fires our own ping before PingLocation returns.
            }
            MinimapCall::Ground { x, y } => {
                let z = self
                    .shared
                    .borrow()
                    .minimap
                    .ground
                    .as_ref()
                    .and_then(|ground| ground.terrain_z(x, y));
                if let Some(z) = z {
                    self.bind_location_cursor_here(script, [x, y, z + 8.], true);
                }
            }
        }
    }

    fn minimap_packet(&mut self, script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::MinimapPing { guid, x, y } => {
                let mut shared = self.shared.borrow_mut();
                let Some((me, [px, py])) = player(&shared) else {
                    return;
                };
                let group = &shared.group;
                let token = if guid == me {
                    "player".to_string()
                } else if let Some(i) = group.party_slots().position(|m| m.guid == guid) {
                    format!("party{}", i + 1)
                } else if let Some(i) = group.raid_rows().position(|m| m == guid) {
                    format!("raid{}", i + 1)
                } else {
                    "player".to_string()
                };
                shared.minimap.ping = (x, y);
                drop(shared);
                if let Some(script) = script {
                    script.set_minimap_player(Some((px, py)));
                    script.apply_minimap_ping((x, y), &token);
                    script.signal_point(self);
                }
            }
            SessionEvent::GossipPoi(poi) => {
                let mut shared = self.shared.borrow_mut();
                let Some(map) = super::world_map::current_map(&shared) else {
                    return;
                };
                let now = shared.ui_clock.borrow().frame().elapsed;
                let guide = Guide::from_packet(poi, map);
                shared.minimap.marker = Some(guide);
                shared.minimap.expires = Some(now + GUIDE_TTL);
                drop(shared);
                if let Some(script) = script {
                    self.world_map_landmarks_changed(script);
                }
            }
            _ => {}
        }
    }

    pub(super) fn minimap_feed(&mut self, script: &mut UiScript) {
        script.centre_minimap_player_arrows();
        let cleared = {
            let mut shared = self.shared.borrow_mut();
            if let Some(facing) = shared.map_object_facing() {
                script.set_minimap_player_facing(facing);
            }
            let pos = player(&shared).map(|(_, pos)| pos);
            script.set_minimap_player(pos.map(|[x, y]| (x, y)));
            let map = super::world_map::current_map(&shared);
            let now = shared.ui_clock.borrow().frame().elapsed;
            let s = &mut shared.minimap;
            let at = pos.zip(map);
            let moved = s.seen != at;
            s.seen = at;
            let expired = s.expires.is_some_and(|at| now >= at);
            let reached = moved
                && s.marker.as_ref().zip(at).is_some_and(|(m, (pos, map))| {
                    let [dx, dy] = m.offset(pos);
                    m.marker.map == map && dx.mul_add(dx, dy * dy) < 100.
                });
            if expired || reached {
                s.expires = None;
                s.marker = None;
            }
            expired || reached
        };
        if cleared {
            self.world_map_landmarks_changed(script);
        }
    }

    pub(super) fn minimap_world_enter(&mut self, script: &mut UiScript) {
        let cleared = {
            let mut shared = self.shared.borrow_mut();
            shared.minimap.seen = None;
            shared.minimap.expires = None;
            shared.minimap.rim_vm = 0;
            shared.minimap.marker.take().is_some()
        };
        script.clear_quest_blip();
        if cleared {
            self.world_map_landmarks_changed(script);
        }
    }
}

impl NativeSession {
    pub(crate) fn seat_minimap_ground(&mut self, ground: Option<Arc<SourceGroundQuery>>) {
        self.shared.borrow_mut().minimap.ground = ground;
    }

    pub(super) fn deliver_minimap(&mut self, event: SessionEvent) {
        if let Some(ui) = &mut self.world_ui {
            ui.script
                .host_out(|script| ui.host.minimap_packet(Some(script), event));
        } else {
            ClientHost::new(self.shared.clone(), self.catalogs.clone()).minimap_packet(None, event);
        }
    }

    pub(crate) fn update_minimap_blips(&mut self, position: [f32; 3], origin: [f32; 3]) {
        let Some(ui) = &mut self.world_ui else { return };
        let mut shared = self.shared.borrow_mut();
        let Some(map) = super::world_map::current_map(&shared) else {
            return;
        };
        if matches!(
            ui.script
                .minimap_art(benilla_ui::widget::MinimapArtSlot::Mask),
            Some((_, benilla_ui::widget::MinimapArt::Null))
        ) {
            return;
        }
        let radius = ui.script.minimap_radius_yd();
        let group = group_arrow_records(&shared, position, radius, ui);
        let quest = ui.script.quest_blip();
        let corpse = shared.death.map_point().filter(|c| c.map == map);
        let corpse_name = corpse.as_ref().map(|_| ui.script.global_text("CORPSE_RED"));
        let state = &mut shared.minimap;
        let candidates = self
            .catalogs
            .world_map
            .pois
            .iter()
            .flat_map(|catalog| catalog.rows())
            .map(|(_, poi)| poi)
            .filter(|poi| poi.continent_id == map && poi.flags & 1 != 0)
            .map(landmarks::Landmark::dbc)
            .chain(quest.as_ref().map(landmarks::Landmark::quest))
            .chain(
                state
                    .marker
                    .as_ref()
                    .filter(|g| g.marker.map == map)
                    .map(landmarks::Landmark::guard),
            )
            .chain(
                corpse
                    .zip(corpse_name.as_deref())
                    .map(|(p, name)| landmarks::Landmark::corpse(p, name)),
            );
        let selected = landmarks::select(candidates, position, radius);
        let rim = selected.records(position);
        let changed = selected.update_keys(&mut state.rim_keys);
        let vm = ui.script.session();
        let rebuilt = changed || state.rim_vm != vm;
        state.rim_vm = vm;
        let origin = wow_to_myth(origin);
        ui.map_markers.clear();
        ui.map_markers
            .extend(selected.icons.into_iter().map(|([x, y], icon)| {
                let p = wow_to_myth([x, y, 0.]) - origin;
                (myth::prelude::Vec2::new(p.x, p.z), icon, [1.; 4])
            }));
        drop(shared);
        ui.script
            .set_minimap_arrows(&rim, rebuilt, ui.minimap_interior.inside(), &group);
    }
}

#[cfg(test)]
mod tests;
