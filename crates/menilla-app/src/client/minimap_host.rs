//! Stock minimap ping, terrain cast and guard direction marker.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use std::{sync::Arc, time::Duration};

use benilla_protocol::{messages::GossipPoi, SessionEvent};
use benilla_ui::script::{MinimapCall, MinimapRimArrow, UiScript, WorldMapLandmarkSource};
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
    rim_active: bool,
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
        let cleared = {
            let mut shared = self.shared.borrow_mut();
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
        let (cleared, rim) = {
            let mut shared = self.shared.borrow_mut();
            shared.minimap.seen = None;
            (
                shared.minimap.marker.take().is_some(),
                std::mem::take(&mut shared.minimap.rim_active),
            )
        };
        if rim {
            script.set_minimap_arrows(&[], true, false, &[None; 5]);
        }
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

    pub(crate) fn minimap_guide_frame(&mut self, position: [f32; 3], origin: [f32; 3]) {
        let Some(ui) = &mut self.world_ui else { return };
        let mut shared = self.shared.borrow_mut();
        let map = super::world_map::current_map(&shared);
        let state = &mut shared.minimap;
        let guide = state
            .marker
            .as_ref()
            .filter(|guide| Some(guide.marker.map) == map);
        ui.map_markers.clear();
        let indoors = ui.minimap_interior.inside();
        let rim = guide.and_then(|guide| {
            let [dx, dy] = guide.offset([position[0], position[1]]);
            let distance = dx.hypot(dy);
            if distance <= ui.script.minimap_radius_yd() * 0.8 {
                if !indoors && guide.flags & 2 != 0 && guide.icon < 64 {
                    let p = wow_to_myth([guide.marker.pos.0, guide.marker.pos.1, 0.])
                        - wow_to_myth(origin);
                    ui.map_markers
                        .push((myth::prelude::Vec2::new(p.x, p.z), guide.icon, [1.; 4]));
                }
                None
            } else {
                (distance <= 694.444).then(|| MinimapRimArrow {
                    bearing: dy.atan2(dx),
                    slot: 1,
                    indoors: true,
                })
            }
        });
        let rebuilt = state.rim_active != rim.is_some();
        state.rim_active = rim.is_some();
        drop(shared);
        if rebuilt || rim.is_some() {
            ui.script
                .set_minimap_arrows(rim.as_slice(), rebuilt, indoors, &[None; 5]);
        }
    }
}

#[cfg(test)]
mod tests;
