//! Pinned631 Roster metadata used by ui_macro::identity, independent of the
//! GlueMgr's accepted/displayed roster and the current world player snapshot.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

use benilla_protocol::{Character, RealmInfo, SessionEvent};

/// Only the source roster identity: neither world state nor another GlueMgr.
#[derive(Default)]
pub(crate) struct CacheIdentity {
    pending_pick: Option<u64>,
    chars: Vec<Character>,
    realm: Option<RealmInfo>,
}

impl CacheIdentity {
    /// Every raw CharacterList reaches the independent source Roster, including
    /// lists the GlueMgr's epoch/cause/generation gate does not display. A None
    /// realm replaces the old realm rather than preserving a CVar or selection.
    ///
    /// `session_over` is the source DisconnectedMessage fact: Lost outside an
    /// unattended run. Connected does not set pending_pick. Clearing the pick
    /// and replacing raw roster metadata commute; for these three fields this
    /// preserves SessionEdges' logout -> connected -> refusal -> rosters ->
    /// disconnect result without moving the actual Enter/send owner here.
    pub(crate) fn record_event(&mut self, event: &SessionEvent, session_over: bool) {
        match event {
            SessionEvent::CharacterList {
                characters, realm, ..
            } => {
                self.chars.clone_from(characters);
                self.realm.clone_from(realm);
            }
            SessionEvent::LoggedOut | SessionEvent::CharacterLoginFailed { .. } => {
                self.pending_pick = None;
            }
            SessionEvent::Disconnected { .. } if session_over => self.pending_pick = None,
            _ => {}
        }
    }

    /// The source send_pick writes this immediately before CharRequest::Enter.
    /// Remember even a guid absent from this roster; identity requires a match.
    pub(crate) fn enter(&mut self, guid: u64) {
        self.pending_pick = Some(guid);
    }

    /// The source Roster::pending_row: only the matching latest raw roster row.
    pub(crate) fn pending_row(&self) -> Option<&Character> {
        let guid = self.pending_pick?;
        self.chars.iter().find(|row| row.guid == guid)
    }

    pub(super) fn character_names(&self) -> Vec<String> {
        self.chars.iter().map(|row| row.name.clone()).collect()
    }

    /// The source roster realm metadata, before identity's explicit fallback.
    pub(crate) fn realm_name(&self) -> Option<&str> {
        self.realm.as_ref().map(|realm| realm.name.as_str())
    }

    pub(super) fn realm_type(&self) -> Option<u32> {
        self.realm.as_ref().map(|realm| realm.realm_type)
    }

    /// At the successful Outgoing::Renamed applier's existing roster mutation,
    /// after its old-row/files check. Raw CharRenamed alone does not apply this.
    pub(crate) fn rename(&mut self, guid: u64, name: &str) {
        if let Some(character) = self.chars.iter_mut().find(|row| row.guid == guid) {
            character.name = name.to_owned();
            character.flags &= !benilla_protocol::CHARACTER_FLAG_RENAME;
        }
    }

    /// Source ui_macro::identity: roster pending guid + matching latest raw row;
    /// the source's explicit fallback is Realm only when its realm is absent.
    pub(crate) fn identity(&self) -> Option<(String, String)> {
        let character = self.pending_row()?;
        Some((
            self.realm_name().unwrap_or("Realm").to_owned(),
            character.name.clone(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{messages::Billing, RosterCause, SessionEnd};

    fn character(guid: u64, name: &str) -> Character {
        Character {
            guid,
            name: name.into(),
            race: 1,
            class: 1,
            gender: 0,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            level: 1,
            new_character: false,
            zone: 0,
            map: 0,
            position: benilla_protocol::wire::Vector3d {
                x: 0.,
                y: 0.,
                z: 0.,
            },
            guild_id: 0,
            flags: 0,
            equipment: [benilla_protocol::CharEnumItem::default(); 19],
            pet_display_id: 0,
            pet_level: 0,
            pet_family: 0,
        }
    }

    fn roster(characters: Vec<Character>, realm: Option<&str>, epoch: u64) -> SessionEvent {
        SessionEvent::CharacterList {
            characters,
            realm: realm.map(|name| RealmInfo {
                name: name.into(),
                address: "localhost:8085".into(),
                population: 0.,
                characters: 1,
                realm_type: 0,
                flags: 0,
                category: 1,
                id: 1,
            }),
            cause: RosterCause::Unasked,
            epoch,
            generation: 0,
        }
    }

    #[test]
    fn every_raw_roster_replaces_metadata_even_when_epoch_is_older_and_realm_is_none() {
        let mut state = CacheIdentity::default();
        state.record_event(
            &roster(vec![character(7, "Seven")], Some("Actual Realm"), 9),
            false,
        );
        assert!(
            state.identity().is_none(),
            "a selected roster is not an entry request"
        );
        state.enter(7);
        assert_eq!(
            state.identity(),
            Some(("Actual Realm".into(), "Seven".into()))
        );
        state.record_event(&roster(vec![character(7, "RawLatest")], None, 0), false);
        assert_eq!(state.identity(), Some(("Realm".into(), "RawLatest".into())));
        state.record_event(
            &roster(vec![character(8, "Eight")], Some("Other"), 0),
            false,
        );
        assert!(
            state.identity().is_none(),
            "missing pending guid cannot use a displayed row"
        );
        state.enter(8);
        assert_eq!(state.identity(), Some(("Other".into(), "Eight".into())));
    }

    #[test]
    fn only_actual_enter_sets_the_pick_and_world_connected_does_not_replace_it() {
        let mut state = CacheIdentity::default();
        state.record_event(
            &roster(
                vec![character(7, "Seven"), character(8, "Eight")],
                Some("R"),
                1,
            ),
            false,
        );
        let connected = SessionEvent::Connected {
            self_guid: 8,
            name: "WireSnapshot".into(),
            billing: Billing::default(),
            tutorial_flags: None,
            addon_info: None,
        };
        state.record_event(&connected, false);
        assert!(state.identity().is_none());
        state.enter(7);
        state.record_event(&connected, false);
        state.record_event(
            &SessionEvent::LogoutResponse {
                reason: 0,
                instant: false,
            },
            false,
        );
        assert_eq!(state.identity(), Some(("R".into(), "Seven".into())));
        state.enter(99);
        assert!(
            state.identity().is_none(),
            "send_pick does not invent an absent roster row"
        );
    }

    #[test]
    fn logout_and_refusal_clear_before_a_same_drain_roster_and_unattended_loss_keeps_pick() {
        for edge in [
            SessionEvent::LoggedOut,
            SessionEvent::CharacterLoginFailed { result: 1 },
        ] {
            let mut state = CacheIdentity::default();
            state.record_event(&roster(vec![character(7, "Seven")], Some("R"), 1), false);
            state.enter(7);
            state.record_event(&edge, false);
            state.record_event(&roster(vec![character(7, "Fresh")], Some("R"), 2), false);
            assert!(state.identity().is_none());
            state.enter(7);
            let lost = SessionEvent::Disconnected {
                reason: "lost".into(),
                end: SessionEnd::Lost,
            };
            state.record_event(&lost, false); // source unattended: session_over=false
            assert_eq!(state.identity(), Some(("R".into(), "Fresh".into())));
            state.record_event(&lost, true); // source attended: session_over=true
            assert!(state.identity().is_none());
        }
    }

    #[test]
    fn successful_rename_applier_updates_only_its_held_roster_row() {
        let mut state = CacheIdentity::default();
        let mut row = character(7, "Old");
        row.flags = benilla_protocol::CHARACTER_FLAG_RENAME | 1;
        state.record_event(&roster(vec![row], Some("R"), 1), false);
        state.enter(7);
        state.record_event(
            &SessionEvent::CharRenamed {
                result: 0,
                renamed: Some((7, "NotApplied".into())),
            },
            false,
        );
        assert_eq!(state.identity(), Some(("R".into(), "Old".into())));
        state.rename(99, "Absent");
        state.rename(7, "Accepted");
        assert_eq!(state.identity(), Some(("R".into(), "Accepted".into())));
        assert_eq!(state.chars[0].flags, 1);
        state.record_event(&roster(vec![character(7, "NewRaw")], Some("R"), 2), false);
        assert_eq!(state.identity(), Some(("R".into(), "NewRaw".into())));
    }

    #[test]
    fn accepted_rename_runs_after_every_raw_roster_in_the_same_drain() {
        let mut state = CacheIdentity::default();
        state.record_event(
            &roster(vec![character(7, "Before")], Some("Actual Realm"), 3),
            false,
        );
        state.enter(7);
        let mut latest = character(7, "RawBeforeRename");
        latest.flags = benilla_protocol::CHARACTER_FLAG_RENAME;
        let drain = [
            SessionEvent::CharRenamed {
                result: 0,
                renamed: Some((7, "Accepted".into())),
            },
            roster(vec![latest], Some("Raw Realm"), 0),
        ];
        // Source SessionEdges drains every raw CharListMessage before UiDrain's
        // accepted rename applier. The manager's epoch filter is independent.
        for event in &drain {
            state.record_event(event, false);
        }
        assert_eq!(state.pending_row().unwrap().name, "RawBeforeRename");
        assert_eq!(state.realm_name(), Some("Raw Realm"));
        state.rename(7, "Accepted");
        assert_eq!(state.pending_row().unwrap().name, "Accepted");
        assert_eq!(state.pending_row().unwrap().flags, 0);
        assert_eq!(
            state.identity(),
            Some(("Raw Realm".into(), "Accepted".into()))
        );
        state.record_event(&roster(vec![character(7, "Bare")], None, 0), false);
        assert_eq!(state.realm_name(), None, "metadata does not invent a realm");
        assert_eq!(state.identity(), Some(("Realm".into(), "Bare".into())));
        state.enter(99);
        assert!(state.pending_row().is_none());
    }
}
