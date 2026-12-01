//! Benilla 63167449 area.rs: the 1.12 body-area poll (0x5db900) and UI commit (0x494780).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{ClientState, NativeSession};
use benilla_formats::{AreaTableCatalog, FactionCatalog, WmoAreaCatalog};
use benilla_ui::script::{UiScript, ZonePvp, ZoneTexts};
use menilla_assets::source_wmo_portal::WmoInteriorKeys;

#[derive(Default)]
pub(crate) struct ZoneState {
    ticks: u8,
    realm_pvp: bool,
    // The real-name comparison at 0x4948b0 outlives the VM through a reload.
    pub(super) committed_real: String,
    cache: ZoneCache,
}

#[derive(Default)]
struct ZoneCache {
    zone: Option<u32>,
    text: String,
    subzone: String,
    group: Option<(u32, u32)>,
}

impl ZoneState {
    pub(crate) fn poll_due(&mut self) -> bool {
        self.ticks = (self.ticks + 1) % 10;
        self.ticks == 0
    }

    pub(super) fn install_vm(&mut self, script: &mut UiScript, realm: Option<bool>) {
        self.cache = ZoneCache::default();
        if let Some(pvp) = realm {
            self.realm_pvp = pvp;
        }
        script.set_realm_pvp(self.realm_pvp);
    }
}

struct ZoneCommit {
    zone: u32,
    event: Option<&'static str>,
    minimap_changed: bool,
}

impl ZoneCache {
    fn resolve(
        &mut self,
        script: &mut UiScript,
        areas: &AreaTableCatalog,
        factions: &FactionCatalog,
        leaf: u32,
        interior: Option<WmoInteriorKeys>,
        wmos: Option<&WmoAreaCatalog>,
    ) -> Option<ZoneCommit> {
        let row = areas.get(leaf)?;
        let zone = if row.zone_id == 0 { leaf } else { row.zone_id };
        let real = areas.name(zone).unwrap_or_default();
        let mut text = real;
        let mut subzone = if leaf == zone { "" } else { row.name.as_str() };
        // The zone-text down-ray uses exact group and -1 rows, unlike the music lookup.
        let group = interior.zip(wmos).map(|(k, _)| (k.wmo_id, k.group_area_id));
        if group.is_some_and(|(_, id)| id != 0) && group == self.group {
            return None;
        }
        self.group = group;
        if let Some((keys, wmos)) = interior.zip(wmos) {
            if let Some(whole) = wmos.default_row(keys.wmo_id, keys.name_set) {
                let name = if !whole.name.is_empty() {
                    &whole.name
                } else if whole.area_table_id == 0 {
                    &row.name
                } else {
                    areas.name(whole.area_table_id).unwrap_or_default()
                };
                if !name.is_empty() && !name.eq_ignore_ascii_case(subzone) {
                    text = name;
                    subzone = "";
                }
            }
            if let Some(group) = wmos.group_row(keys.wmo_id, keys.name_set, keys.group_area_id) {
                if !group.name.is_empty() {
                    subzone = &group.name;
                }
            }
        }
        let event = if self.zone != Some(zone) {
            Some("ZONE_CHANGED_NEW_AREA")
        } else if text != self.text || subzone != self.subzone {
            Some(if interior.is_some() {
                "ZONE_CHANGED_INDOORS"
            } else {
                "ZONE_CHANGED"
            })
        } else {
            None
        };
        let minimap = if subzone.is_empty() { text } else { subzone };
        let previous = if self.subzone.is_empty() {
            &self.text
        } else {
            &self.subzone
        };
        let minimap_changed = minimap != previous;
        if event.is_some() {
            script.set_zone_texts(ZoneTexts {
                zone: text.to_owned(),
                real_zone: real.to_owned(),
                subzone: subzone.to_owned(),
                minimap: minimap.to_owned(),
                pvp_zone: areas.get(zone).map(|row| ZonePvp {
                    capital: row.flags & 0x10 != 0,
                    faction_group_mask: row.faction_group_mask,
                    faction_name: factions
                        .faction_group_name(row.faction_group_mask)
                        .unwrap_or_default()
                        .to_owned(),
                }),
                is_arena: row.flags & 0x80 != 0,
            });
            self.zone = Some(zone);
            text.clone_into(&mut self.text);
            subzone.clone_into(&mut self.subzone);
        }
        Some(ZoneCommit {
            zone,
            event,
            minimap_changed,
        })
    }
}

impl NativeSession {
    pub(crate) fn commit_zone_text(
        &mut self,
        area: Option<u32>,
        interior: Option<WmoInteriorKeys>,
        wmos: Option<&WmoAreaCatalog>,
        allow_zone_walk: bool,
    ) {
        if self.state != ClientState::InWorld || self.objects().active_player().is_none() {
            return;
        }
        let (Some(ui), Some(leaf)) = (&mut self.world_ui, area) else {
            return;
        };
        let Some(commit) = self.zone_text.cache.resolve(
            &mut ui.script,
            &self.catalogs.areas,
            &self.catalogs.factions,
            leaf,
            interior,
            wmos,
        ) else {
            return;
        };
        let previous = self.shared.borrow_mut().committed_zone.replace(commit.zone);
        if previous != Some(commit.zone) {
            super::chat::seed_zone(&mut ui.script, &self.catalogs, Some(commit.zone));
        }
        // Host reads and the existing zone-channel walk precede both events (0x494931).
        let real = self.catalogs.areas.name(commit.zone).unwrap_or_default();
        let real_changed =
            !real.is_empty() && !self.zone_text.committed_real.eq_ignore_ascii_case(real);
        if real_changed {
            real.clone_into(&mut self.zone_text.committed_real);
        }
        if allow_zone_walk && (real_changed || !self.shared.borrow().chat_channels.walked) {
            self.walk_zone_channels_afoot();
        }
        let Some(ui) = &mut self.world_ui else { return };
        if commit.event.is_some() || commit.minimap_changed {
            ui.script.hosted(&mut ui.host, |s| {
                if let Some(event) = commit.event {
                    s.fire_event(event, vec![]);
                }
                if commit.minimap_changed {
                    s.fire_event("MINIMAP_ZONE_CHANGED", vec![]);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{AreaTableRow, WmoArea};

    fn area(parent: u32, name: &str) -> AreaTableRow {
        AreaTableRow {
            map_id: 0,
            zone_id: parent,
            explore_flag: 0,
            flags: 0,
            faction_group_mask: 0,
            exploration_level: -1,
            name: name.into(),
        }
    }

    fn wmo(name: &str, area_table_id: u32) -> WmoArea {
        WmoArea {
            id: 1,
            sound_provider: [0; 2],
            ambience: 0,
            zone_music: 0,
            intro_sound: 0,
            area_table_id,
            name: name.into(),
        }
    }

    #[test]
    fn zone_text_tenth_tick_and_indoor_naming_survive_vm_replacement() {
        let areas = AreaTableCatalog::from_rows(vec![
            (1, area(0, "Outer")),
            (2, area(1, "Zone")),
            (3, area(2, "Meadow")),
            (4, area(0, "Hall")),
        ]);
        let factions = FactionCatalog::from_rows(Default::default(), Default::default());
        let rooms = WmoAreaCatalog::from_rows([
            (5, 2, u32::MAX, wmo("", 4)),
            (5, 2, 8, wmo("Gallery", 0)),
            (5, 0, 8, wmo("Wrong name set", 0)),
        ]);
        let keys = WmoInteriorKeys {
            wmo_id: 5,
            name_set: 2,
            group_area_id: 8,
        };
        let mut state = ZoneState::default();
        let mut script = UiScript::new().unwrap();
        state.install_vm(&mut script, Some(true));
        for _ in 0..9 {
            assert!(!state.poll_due());
        }
        assert!(state.poll_due());
        let read = |s: &UiScript| {
            s.eval::<(String, String, String, String)>(
                "return GetRealZoneText(),GetZoneText(),GetSubZoneText(),GetMinimapZoneText()",
            )
            .unwrap()
        };
        let resolve = |cache: &mut ZoneCache, s: &mut UiScript, keys| {
            cache.resolve(s, &areas, &factions, 3, keys, Some(&rooms))
        };
        let first = resolve(&mut state.cache, &mut script, None).unwrap();
        assert_eq!(first.event, Some("ZONE_CHANGED_NEW_AREA"));
        assert!(first.minimap_changed);
        assert_eq!(
            read(&script),
            (
                "Zone".into(),
                "Zone".into(),
                "Meadow".into(),
                "Meadow".into()
            )
        );
        let inside = resolve(&mut state.cache, &mut script, Some(keys)).unwrap();
        assert_eq!(inside.event, Some("ZONE_CHANGED_INDOORS"));
        assert!(inside.minimap_changed);
        assert_eq!(
            read(&script),
            (
                "Zone".into(),
                "Hall".into(),
                "Gallery".into(),
                "Gallery".into()
            )
        );
        assert!(resolve(&mut state.cache, &mut script, Some(keys)).is_none());
        assert!(
            state
                .cache
                .resolve(&mut script, &areas, &factions, 999, None, Some(&rooms))
                .is_none()
        );
        let outside = resolve(&mut state.cache, &mut script, None).unwrap();
        assert_eq!(outside.event, Some("ZONE_CHANGED"));
        let unnamed = resolve(
            &mut state.cache,
            &mut script,
            Some(WmoInteriorKeys {
                name_set: 3,
                ..keys
            }),
        )
        .unwrap();
        assert!(unnamed.event.is_none());
        assert_eq!(
            read(&script).3,
            "Meadow",
            "zone naming never falls back to name set zero"
        );
        for _ in 0..4 {
            assert!(!state.poll_due());
        }
        let mut replacement = UiScript::new().unwrap();
        state.install_vm(&mut replacement, None);
        assert!(state.realm_pvp);
        for _ in 0..5 {
            assert!(!state.poll_due());
        }
        assert!(state.poll_due());
        let fresh = resolve(&mut state.cache, &mut replacement, Some(keys)).unwrap();
        assert_eq!(fresh.event, Some("ZONE_CHANGED_NEW_AREA"));
        assert_eq!(read(&replacement).3, "Gallery");
    }

    #[test]
    #[ignore = "requires installed WoW FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_zone_text_commits_before_stock_minimap_and_addon_events() {
        use super::super::casting_integration_tests::{lua, setup};
        let (mut session, _network, _time) = setup();
        let zone = session.catalogs.areas.name(12).unwrap().to_owned();
        let northshire = session.catalogs.areas.name(9).unwrap().to_owned();
        let goldshire = session.catalogs.areas.name(87).unwrap().to_owned();
        lua::<()>(
            &mut session,
            r#"
            ZoneTrace = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("ZONE_CHANGED_NEW_AREA")
            f:RegisterEvent("ZONE_CHANGED")
            f:RegisterEvent("MINIMAP_ZONE_CHANGED")
            f:SetScript("OnEvent", function()
                table.insert(ZoneTrace, event .. "|" .. GetRealZoneText() .. "|" .. GetMinimapZoneText())
            end)
        "#,
        );
        session.commit_zone_text(Some(9), None, None, true);
        session.commit_zone_text(Some(9), None, None, true);
        session.commit_zone_text(Some(u32::MAX), None, None, true);
        assert_eq!(
            lua::<String>(&mut session, "return MinimapZoneText:GetText()"),
            northshire
        );
        session.commit_zone_text(Some(87), None, None, true);
        assert_eq!(
            lua::<String>(&mut session, "return MinimapZoneText:GetText()"),
            goldshire
        );
        assert_eq!(
            lua::<Vec<String>>(&mut session, "return ZoneTrace"),
            [
                format!("ZONE_CHANGED_NEW_AREA|{zone}|{northshire}"),
                format!("MINIMAP_ZONE_CHANGED|{zone}|{northshire}"),
                format!("ZONE_CHANGED|{zone}|{goldshire}"),
                format!("MINIMAP_ZONE_CHANGED|{zone}|{goldshire}"),
            ]
        );
    }

    #[test]
    #[ignore = "requires installed WoW FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_zone_channels_follow_cache_cinematic_and_taxi_edges() {
        use super::super::casting_integration_tests::{ME, pump, send, setup_with_state};
        use benilla_protocol::{ObjectFields, SessionEvent, field::FIELD_UNIT_FLAGS};
        use menilla_session::ClientCommand;

        let profile =
            std::env::temp_dir().join(format!("menilla-zone-{:016x}", rand::random::<u64>()));
        let (mut session, network, mut clock) = setup_with_state(Some(profile.clone()));
        let joins = || {
            network
                .commands
                .try_iter()
                .filter_map(|cmd| match cmd {
                    ClientCommand::JoinChannel { name, .. } => Some(name),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let room = WmoInteriorKeys {
            wmo_id: 5,
            name_set: 0,
            group_area_id: 8,
        };
        let rows = WmoAreaCatalog::from_rows([(5, 0, 8, wmo("Gallery", 0))]);
        session.set_interface_covered(true);
        session.commit_zone_text(Some(9), Some(room), Some(&rows), true);
        assert!(joins().is_empty());
        assert_eq!(session.shared.borrow().committed_zone, Some(12));
        send(&network, SessionEvent::AccountDataMd5([[0; 16]; 8]));
        pump(&mut session, &mut clock);
        assert!(
            !joins().is_empty(),
            "the late chat cache walks the already-committed indoor zone under the cover"
        );
        session.commit_zone_text(Some(9), Some(room), Some(&rows), true);
        assert!(
            joins().is_empty(),
            "the same nonzero room group cannot send a second walk"
        );

        let deferred = |s: &mut NativeSession, name: &str| {
            s.shared
                .borrow_mut()
                .chat_channels
                .deferred_joins
                .push(name.to_owned());
        };
        deferred(&mut session, "CinematicProbe");
        session.commit_zone_text(Some(40), None, None, false);
        session.commit_zone_text(Some(40), None, None, true);
        assert!(
            joins().is_empty(),
            "a cinematic-gated zone change is not a later poll's walk"
        );
        session.walk_zone_channels_afoot();
        assert!(joins().iter().any(|name| name == "CinematicProbe"));
        deferred(&mut session, "SameZoneProbe");
        session.walk_zone_channels_afoot();
        assert_eq!(
            joins(),
            ["SameZoneProbe"],
            "EndCinematic also walks an unchanged zone"
        );

        let flags = session.objects().object(ME).unwrap().fields.unit_flags();
        let set_flags = |flags| {
            send(
                &network,
                SessionEvent::ObjectValues {
                    guid: ME,
                    fields: ObjectFields::from_pairs(&[(FIELD_UNIT_FLAGS, flags)]),
                },
            );
            send(&network, SessionEvent::ObjectUpdateEnd);
        };
        set_flags(flags | 0x0010_0000);
        pump(&mut session, &mut clock);
        deferred(&mut session, "LandingProbe");
        session.commit_zone_text(Some(12), None, None, true);
        session.walk_zone_channels_afoot();
        assert!(joins().is_empty());
        set_flags(flags);
        pump(&mut session, &mut clock);
        assert!(
            joins().iter().any(|name| name == "LandingProbe"),
            "the flags packet walks before any area poll"
        );
        session.commit_zone_text(Some(12), None, None, true);
        assert!(joins().is_empty());
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    #[ignore = "requires installed WoW FrameXML and DBCs via MYTH_WOW_DATA; MemoryNet only"]
    fn installed_zone_pvp_latches_raw_roster_realm_at_entry() {
        use super::super::{casting_integration_tests::setup, tests::character};
        use benilla_protocol::{RealmInfo, RosterCause, SessionEvent};

        let (mut session, _, _) = setup();
        let normal = RealmInfo {
            name: "Selected Realm".into(),
            address: String::new(),
            realm_type: 0,
            flags: 0,
            population: 0.0,
            characters: 1,
            category: 0,
            id: 0,
        };
        session
            .manager
            .get_mut()
            .on_world_authenticated(normal.clone(), 1);
        let raw = |realm| SessionEvent::CharacterList {
            characters: vec![character()],
            realm,
            cause: RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        };
        session.cache_identity.record_event(
            &raw(Some(RealmInfo {
                realm_type: 1,
                ..normal.clone()
            })),
            false,
        );
        session.install_world().unwrap();
        assert!(
            session.zone_text.realm_pvp,
            "the selected Normal realm cannot override the roster's PvP row"
        );
        session.cache_identity.record_event(&raw(None), false);
        session.install_world().unwrap();
        assert!(
            session.zone_text.realm_pvp,
            "a missing roster realm keeps the process latch"
        );
        session
            .cache_identity
            .record_event(&raw(Some(normal)), false);
        session.install_world().unwrap();
        assert!(!session.zone_text.realm_pvp);
    }
}
