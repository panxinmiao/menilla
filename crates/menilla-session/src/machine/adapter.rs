//! Explicit application inputs around the retained source manager.
use super::*;
use benilla_protocol::{SessionEnd, SessionEvent};
use benilla_ui::script::origin::{within, Origin};
use benilla_ui::script::{GlueNotice, GlueNotices, NoticeState, VmKind};

/// Catalogs used to name character records. Missing DBC rows keep the source's
/// empty-string/nil answers. No race, class or appearance is invented here.
#[derive(Default)]
pub struct RosterNames<'a> {
    pub areas: Option<&'a benilla_formats::AreaTableCatalog>,
    pub create: Option<&'a benilla_formats::CharCreateCatalog>,
    pub classes: Option<&'a benilla_formats::ChrClasses>,
    pub creatures: Option<&'a benilla_formats::CreatureCatalog>,
}

impl RosterNames<'_> {
    pub fn character(&self, c: &Character) -> GlueCharacter {
        let text = |s: Option<&str>| s.unwrap_or_default().to_string();
        GlueCharacter {
            guid: c.guid,
            name: c.name.clone(),
            race: text(self.create.and_then(|r| r.race_name(c.race))),
            class: text(self.classes.and_then(|k| k.name(u32::from(c.class)))),
            level: c.level,
            zone: self.areas.and_then(|a| a.name(c.zone)).map(str::to_string),
            file_string: text(self.create.and_then(|r| r.race_file(c.race))),
            gender: c.gender,
            flags: c.flags,
            model: self
                .create
                .and_then(|r| r.body_display(c.race, c.gender))
                .is_some_and(|display| self.creatures.and_then(|k| k.model(display)).is_some()),
        }
    }
}

/// Facts belonging to the application/IO cycle, supplied at each packet or frame.
pub struct FrameContext<'a> {
    pub now_ms: u32,
    pub generation: u64,
    pub unattended: bool,
    pub run: &'a RunModeRealm,
}

impl SharedGlueMgr {
    /// Seat the source host and persistent cells before the first GlueXML OnLoad.
    /// The application owns addon discovery, the create catalog, build/locale and
    /// the realmlist control's globals and installs them in the same prepare hook.
    pub fn seat(&self, script: &mut UiScript, tables: Option<&RealmTables>) {
        script.set_glue_host(self.host());
        let mut mgr = self.get_mut();
        mgr.vm = Some(script.session());
        mgr.state = ScreenState::Idle;
        mgr.cells = LoginCells::default();
        mgr.auth_final = false;
        script.set_glue_realm_cells(mgr.realm_cells);
        script.set_glue_select_cells(mgr.select_cells);
        if let Some(notices) = &mgr.notices {
            script.set_glue_notices(notices.clone());
        }
        mgr.holder_moved = true;
        if let Some(tables) = tables {
            let (categories, types) = tables.glue_setup();
            script.set_glue_realm_setup(categories, types);
        }
        mgr.take_refusal();
        seed(&mut mgr, script);
    }

    /// Seed the four process-owned agreement cells once from the CVar registry.
    pub fn set_notices(&self, states: [NoticeState; 4]) {
        self.get_mut().notices = Some(GlueNotices::new(states));
    }

    /// The live agreement cells outlive each GlueXML VM.
    pub fn notice(&self, notice: GlueNotice) -> Option<NoticeState> {
        self.get()
            .notices
            .as_ref()
            .map(|notices| notices.get(notice))
    }

    pub fn set_pin(&self, pin: EnvPin) {
        self.get_mut().env_pin = pin;
    }

    /// Deliver one original IO event. Returns false for world-owned events, which
    /// the application must pass to its other subsystems. No socket is opened here.
    /// A stale authentication is consumed without changing the current link.
    pub fn apply_event(
        &self,
        event: &SessionEvent,
        mut script: Option<&mut UiScript>,
        frame: &FrameContext<'_>,
        names: &RosterNames<'_>,
        rename_state: &mut dyn FnMut(u64, &str, &str, &str),
    ) -> bool {
        script = script.filter(|script| script.vm_kind() == VmKind::Glue);
        let glue_up = script.is_some();
        match event {
            SessionEvent::LoginStage { stage } => self.get_mut().on_stage(*stage, glue_up),
            SessionEvent::RealmList {
                realms,
                failed,
                emptied,
            } => {
                // The source manager reads its realmName before the logon arm's
                // synchronous status-dialog callbacks, which may write CVars.
                let realm_name = script
                    .as_deref()
                    .and_then(|s| s.cvar(crate::realm::CVAR_REALM_NAME))
                    .unwrap_or_default();
                // A logon's list ends its logon arm before answering the connect
                // that arm starts. Its dialog listeners run between those steps.
                self.get_mut().on_logon_done();
                if self.get().auth_final {
                    self.get_mut().tick();
                    self.pump(script.as_deref_mut(), frame.now_ms, names, rename_state);
                }
                let mut mgr = self.get_mut();
                match emptied {
                    Some(end) => mgr.on_realm_list_emptied(*end),
                    None => mgr.on_realm_list(realms.clone(), *failed, &realm_name, frame.run),
                }
            }
            SessionEvent::WorldAuthenticated {
                realm,
                epoch,
                generation,
            } => {
                if *generation == frame.generation {
                    self.get_mut().on_world_authenticated(realm.clone(), *epoch);
                    if self.get().auth_waits {
                        self.pump(script.as_deref_mut(), frame.now_ms, names, rename_state);
                        self.get_mut().finish_auth();
                    }
                }
            }
            SessionEvent::LoginFailed {
                refusal, reason, ..
            } => {
                self.get_mut().on_failed(&LoginFailedMessage {
                    refusal: *refusal,
                    reason: reason.clone(),
                });
            }
            SessionEvent::LoginQueued { position, realm } => {
                self.get_mut()
                    .on_queued(*position, realm.clone(), frame.now_ms);
            }
            SessionEvent::CharacterList {
                characters,
                cause,
                epoch,
                ..
            } => {
                self.get_mut().on_roster(characters.clone(), *cause, *epoch);
            }
            SessionEvent::RosterFailed { epoch, emptied } => {
                self.get_mut().on_roster_failed(*epoch, *emptied)
            }
            SessionEvent::CharActionResult { action, code } => match action {
                benilla_protocol::CharAction::Create => self.get_mut().on_char_created(*code),
                benilla_protocol::CharAction::Delete => self.get_mut().on_char_deleted(*code),
            },
            SessionEvent::CharRenamed { result, renamed } => {
                self.get_mut().on_char_renamed(*result, renamed.clone())
            }
            SessionEvent::CharacterLoginFailed { result } => {
                self.get_mut().on_char_login_failed(*result);
                if glue_up {
                    self.get_mut().take_refusal();
                }
            }
            SessionEvent::Disconnected { end, .. } => {
                self.get_mut()
                    .on_disconnected(*end, *end == SessionEnd::Lost && !frame.unattended);
            }
            SessionEvent::LoggedOut => self.get_mut().on_disconnected(SessionEnd::LoggedOut, false),
            // The application owns addon discovery and the registry. It must apply
            // AddonInfo before raising ADDON_LIST_UPDATE, including on a later VM.
            _ => return false,
        }
        self.pump(script, frame.now_ms, names, rename_state);
        true
    }

    /// Run CGlueMgr::Update after the frame's ordered packet dispatch. The callback
    /// moves the application's character state and independent roster identity
    /// synchronously before the VM's record is renamed. Its GUID is the actual
    /// accepted Outgoing::Renamed key, preserving what a rename listener reads.
    pub fn frame(
        &self,
        mut script: Option<&mut UiScript>,
        frame: &FrameContext<'_>,
        names: &RosterNames<'_>,
        rename_state: &mut dyn FnMut(u64, &str, &str, &str),
    ) {
        script = script.filter(|script| script.vm_kind() == VmKind::Glue);
        {
            let mut mgr = self.get_mut();
            mgr.poll_alert();
            if script.is_some() {
                mgr.show_alert();
            }
            mgr.reconnect();
            if let Some(script) = script.as_deref_mut() {
                for call in script.take_glue_calls() {
                    mgr.call(call);
                }
                mgr.realm_cells = script.glue_realm_cells();
                mgr.take_refusal();
            } else {
                // The entry's second phase leaves the torn-down glue in state 0.
                // Applications call world_entered() at that lifecycle edge.
            }
        }
        self.pump(script.as_deref_mut(), frame.now_ms, names, rename_state);
        self.get_mut().tick();
        self.pump(script.as_deref_mut(), frame.now_ms, names, rename_state);
        if let Some(script) = script {
            self.get_mut().select_cells = script.glue_select_cells();
        }
    }

    /// The actual world-entry lifecycle edge; a missing VM alone is not entry.
    pub fn world_entered(&self) {
        self.get_mut().state = ScreenState::Idle;
    }

    /// Capture the current generation for this drain's ordered park requests.
    /// Send those parks before applying the returned deferred login-policy actions;
    /// a cancellation then invalidates them. Never restamp after that cancellation.
    pub fn take_requests(&self, generation: u64) -> (Vec<GlueLogin>, Vec<ParkRequest>) {
        let (logins, mut requests) = self.get_mut().take_asks();
        for request in &mut requests {
            if let ParkRequest::Realm(RealmRequest::Enter {
                generation: stamp, ..
            }) = request
            {
                *stamp = generation;
            }
        }
        (logins, requests)
    }

    /// The CVar registry must persist this write before sending its Enter request.
    pub fn take_last_character_index(&self) -> Option<i32> {
        self.get_mut().last_character.take()
    }

    fn pump(
        &self,
        script: Option<&mut UiScript>,
        now_ms: u32,
        names: &RosterNames<'_>,
        rename_state: &mut dyn FnMut(u64, &str, &str, &str),
    ) {
        match script {
            Some(script) => self.flush_with(script, now_ms, names, rename_state),
            None => self.get_mut().settle(),
        }
    }

    /// Drain the frame's real signals without holding a manager borrow across Lua.
    pub fn flush_with(
        &self,
        script: &mut UiScript,
        now_ms: u32,
        names: &RosterNames<'_>,
        rename_state: &mut dyn FnMut(u64, &str, &str, &str),
    ) {
        within(
            Origin::Allowed("ui_script::glue_mgr::drive_glue_mgr"),
            || {
                seed(&mut self.get_mut(), script);
                loop {
                    let Some(out) = self.get_mut().next_out() else {
                        return;
                    };
                    let out = match out.into_signal() {
                        Ok(signal) => {
                            script.fire_glue_signal(signal);
                            continue;
                        }
                        Err(out) => out,
                    };
                    match out {
                        Outgoing::Queue => {
                            let body = {
                                let mgr = self.get();
                                mgr.queue
                                    .text_by(now_ms, mgr.queue_realm.as_deref(), |key| {
                                        script.global_text(key)
                                    })
                            };
                            let button = script.global_text("CHANGE_REALM");
                            script.fire_event(
                                "UPDATE_STATUS_DIALOG",
                                vec![ScriptValue::Str(body), ScriptValue::Str(button)],
                            );
                        }
                        Outgoing::Rebuild => {
                            script.rebuild_glue_realms();
                            self.get_mut().realm_cells = script.glue_realm_cells();
                        }
                        Outgoing::Renamed { guid, name } => {
                            let Some(old) = script.glue_character_name(guid) else {
                                continue;
                            };
                            let realm = script
                                .cvar(crate::realm::CVAR_REALM_NAME)
                                .unwrap_or_default();
                            rename_state(guid, &realm, &old, &name);
                            if let Some(character) =
                                self.get_mut().roster.iter_mut().find(|c| c.guid == guid)
                            {
                                character.name.clone_from(&name);
                                character.flags &= !benilla_protocol::CHARACTER_FLAG_RENAME;
                            }
                            script.apply_glue_rename(guid, &name);
                        }
                        Outgoing::Roster => {
                            let records = self
                                .get()
                                .roster
                                .iter()
                                .map(|c| names.character(c))
                                .collect();
                            let ask = script.load_glue_roster(records);
                            let mut mgr = self.get_mut();
                            if ask {
                                mgr.at_front(|m| m.request_realm_list(true));
                            }
                            mgr.realm_cells = script.glue_realm_cells();
                        }
                        _ => unreachable!("all other outgoing entries are source signals"),
                    }
                }
            },
        );
    }
}

fn seed(mgr: &mut GlueMgr, script: &mut UiScript) {
    if std::mem::take(&mut mgr.cells_moved) {
        script.set_glue_realm_cells(mgr.realm_cells);
    }
    if std::mem::take(&mut mgr.holder_moved) {
        script.set_glue_realms(mgr.holder.iter().map(glue_realm).collect());
    }
    script.set_glue_realm_characters(mgr.characters);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn realm() -> RealmInfo {
        RealmInfo {
            name: "Alpha".into(),
            address: "127.0.0.1:8085".into(),
            realm_type: 0,
            flags: 0,
            population: 1.0,
            characters: 1,
            category: 1,
            id: 0,
        }
    }

    fn character() -> Character {
        Character {
            guid: 0x42,
            name: "Before".into(),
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
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            guild_id: 0,
            flags: 0,
            equipment: [benilla_protocol::CharEnumItem::default(); 19],
            pet_display_id: 0,
            pet_level: 0,
            pet_family: 0,
        }
    }

    fn script(shared: &SharedGlueMgr) -> UiScript {
        let mut script = UiScript::new_glue().unwrap();
        script.register_cvars([
            (crate::realm::CVAR_REALM_NAME, "Alpha"),
            (crate::CVAR_LAST_CHARACTER, "0"),
        ]);
        shared.seat(&mut script, None);
        script.run("local f = CreateFrame('Frame') f:RegisterEvent('SET_GLUE_SCREEN') \
            f:SetScript('OnEvent', function() if arg1 == 'charselect' then GetCharacterListUpdate() end end)").unwrap();
        script
    }

    /// Deliver real protocol event types through the public host. The screen's own
    /// listener asks for its roster, and a VM rebuilt after logout uses the kept link.
    #[test]
    fn the_public_host_logs_in_enters_and_rebuilds_on_the_same_link() {
        let shared = SharedGlueMgr::default();
        shared.set_notices(
            [NoticeState {
                accepted: true,
                show_notice: false,
            }; 4],
        );
        let mut script = script(&shared);
        let run = RunModeRealm::default();
        let frame = FrameContext {
            now_ms: 1_000,
            generation: 7,
            unattended: false,
            run: &run,
        };
        let names = RosterNames::default();
        let mut no_rename = |_: u64, _: &str, _: &str, _: &str| {};
        script
            .run("DefaultServerLogin('probe', 'never-log-this')")
            .unwrap();
        let (login, park) = shared.take_requests(7);
        assert!(
            matches!(login.as_slice(), [GlueLogin::Submit { account, password }] if account == "probe" && password == "never-log-this")
        );
        assert!(park.is_empty());

        shared.apply_event(
            &SessionEvent::RealmList {
                realms: vec![realm()],
                failed: false,
                emptied: None,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        let (_, park) = shared.take_requests(7);
        assert!(matches!(
            park.as_slice(),
            [ParkRequest::Realm(RealmRequest::Enter {
                generation: 7,
                ..
            })]
        ));
        shared.apply_event(
            &SessionEvent::WorldAuthenticated {
                realm: realm(),
                epoch: 3,
                generation: 7,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        shared.frame(Some(&mut script), &frame, &names, &mut no_rename);
        let (_, park) = shared.take_requests(7);
        assert!(matches!(
            park.as_slice(),
            [ParkRequest::Char(CharRequest::Enumerate)]
        ));

        shared.apply_event(
            &SessionEvent::CharacterList {
                characters: vec![character()],
                realm: Some(realm()),
                cause: RosterCause::Asked,
                epoch: 3,
                generation: 7,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        shared.frame(Some(&mut script), &frame, &names, &mut no_rename);
        assert_eq!(script.eval::<i64>("return GetNumCharacters()").unwrap(), 1);
        assert_eq!(
            script.eval::<String>("return GetCharacterInfo(1)").unwrap(),
            "Before"
        );
        script.run("EnterWorld()").unwrap();
        assert_eq!(shared.take_last_character_index(), Some(0));
        let (_, park) = shared.take_requests(7);
        assert!(matches!(
            park.as_slice(),
            [ParkRequest::Char(CharRequest::Enter(0x42))]
        ));
        shared.world_entered();
        assert!(shared.apply_event(
            &SessionEvent::LoggedOut,
            None,
            &frame,
            &names,
            &mut no_rename
        ));
        assert!(shared.host().connected());

        let mut rebuilt = super::tests::script(&shared);
        assert!(shared.notice(GlueNotice::Tos).unwrap().accepted);
        rebuilt.run("GetCharacterListUpdate()").unwrap();
        let (_, park) = shared.take_requests(7);
        assert!(matches!(
            park.as_slice(),
            [ParkRequest::Char(CharRequest::Enumerate)]
        ));
        assert!(
            !shared.apply_event(
                &SessionEvent::Pong { sequence: 1 },
                Some(&mut rebuilt),
                &frame,
                &names,
                &mut no_rename
            ),
            "world-owned events are left for their real handlers"
        );
    }

    /// The authenticated status dialog is synchronous and may change realmName.
    /// Its handler cannot replace the realm name already read by this reply arm.
    #[test]
    fn a_reentrant_logon_dialog_does_not_repoint_the_current_realm_reply() {
        let shared = SharedGlueMgr::default();
        shared.set_notices(
            [NoticeState {
                accepted: true,
                show_notice: false,
            }; 4],
        );
        let mut script = script(&shared);
        script
            .run(
                "local f = CreateFrame('Frame') f:RegisterEvent('OPEN_STATUS_DIALOG') \
            f:SetScript('OnEvent', function() \
                if REPICK then ConsoleExec('realmName Bravo') end end) \
            DefaultServerLogin('probe', 'synthetic') REPICK = true",
            )
            .unwrap();
        let mut bravo = realm();
        bravo.name = "Bravo".into();
        let run = RunModeRealm::default();
        let frame = FrameContext {
            now_ms: 1_000,
            generation: 7,
            unattended: false,
            run: &run,
        };
        shared.apply_event(
            &SessionEvent::RealmList {
                realms: vec![realm(), bravo],
                failed: false,
                emptied: None,
            },
            Some(&mut script),
            &frame,
            &RosterNames::default(),
            &mut |_, _, _, _| {},
        );
        assert_eq!(
            script.cvar(crate::realm::CVAR_REALM_NAME).as_deref(),
            Some("Bravo")
        );
        assert!(matches!(
            shared.take_requests(7).1.as_slice(),
            [ParkRequest::Realm(RealmRequest::Enter { realm, .. })] if realm.name == "Alpha"
        ));
        assert!(script.errors().is_empty(), "{:?}", script.errors());
    }

    /// New bridge behavior: stale authentication never claims the current link;
    /// a rename moves host state before changing either source roster record.
    #[test]
    fn stale_authentication_is_ignored_and_rename_preserves_host_order() {
        let shared = SharedGlueMgr::default();
        let run = RunModeRealm::default();
        let frame = FrameContext {
            now_ms: 1_000,
            generation: 4,
            unattended: false,
            run: &run,
        };
        let names = RosterNames::default();
        let mut no_rename = |_: u64, _: &str, _: &str, _: &str| {};
        let mut script = script(&shared);
        shared.apply_event(
            &SessionEvent::WorldAuthenticated {
                realm: realm(),
                epoch: 3,
                generation: 3,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        assert!(!shared.host().connected());
        shared.apply_event(
            &SessionEvent::WorldAuthenticated {
                realm: realm(),
                epoch: 3,
                generation: 4,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        script.run("GetCharacterListUpdate()").unwrap();
        shared.apply_event(
            &SessionEvent::CharacterList {
                characters: vec![character()],
                realm: Some(realm()),
                cause: RosterCause::Asked,
                epoch: 3,
                generation: 4,
            },
            Some(&mut script),
            &frame,
            &names,
            &mut no_rename,
        );
        shared.frame(Some(&mut script), &frame, &names, &mut no_rename);
        let mut moved = Vec::new();
        shared.apply_event(
            &SessionEvent::CharRenamed {
                result: 0,
                renamed: Some((0x42, "After".into())),
            },
            Some(&mut script),
            &frame,
            &names,
            &mut |guid, realm, old, new| {
                assert_eq!(guid, 0x42, "the actual accepted rename key reaches the app");
                assert_eq!(shared.get().roster_character(0x42).unwrap().name, "Before");
                moved.push((guid, realm.to_owned(), old.to_owned(), new.to_owned()));
            },
        );
        assert_eq!(
            moved,
            [(0x42, "Alpha".into(), "Before".into(), "After".into())]
        );
        assert_eq!(shared.get().roster_character(0x42).unwrap().name, "After");
        assert_eq!(
            script.eval::<String>("return GetCharacterInfo(1)").unwrap(),
            "After"
        );
    }
}
