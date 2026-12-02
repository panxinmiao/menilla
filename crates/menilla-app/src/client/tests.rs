use super::*;
use crossbeam_channel::{Receiver, Sender};
use menilla_session::{
    io::{LoginRequest, PingClock},
    ClientCommand, ParkSender,
};
use std::sync::{atomic::AtomicU64, Mutex};

pub(crate) fn item_info(name: &str) -> benilla_protocol::ItemInfo {
    super::item_use::tests::info(name)
}

/// Run the calling test in two successive processes sharing only the on-disk profile.
pub(crate) fn run_cache_restarts(run: impl FnOnce(usize, &std::path::Path)) {
    use std::{env, fs, path::PathBuf, process::Command};

    const LAUNCH: &str = "MENILLA_TEST_CACHE_LAUNCH";
    const PROFILE: &str = "MENILLA_TEST_CACHE_PROFILE";
    if let (Ok(launch), Some(profile)) = (env::var(LAUNCH), env::var_os(PROFILE)) {
        run(launch.parse().unwrap(), &PathBuf::from(profile));
        return;
    }

    let profile =
        env::temp_dir().join(format!("menilla-cache-restart-{:016x}", rand::random::<u64>()));
    fs::create_dir(&profile).unwrap();
    let thread = std::thread::current();
    let test = thread.name().expect("libtest test name");
    for launch in ["0", "1"] {
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--include-ignored", "--nocapture"])
            .env(LAUNCH, launch)
            .env(PROFILE, &profile)
            .output()
            .expect("start fresh client test process");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test}, launch {launch}, profile {}:\n{stdout}\n{stderr}",
            profile.display()
        );
    }
    fs::remove_dir_all(profile).unwrap();
}

pub(crate) struct Harness {
    pub(crate) events: Sender<SessionEvent>,
    pub(crate) login: Receiver<LoginRequest>,
    pub(crate) park: Receiver<ParkRequest>,
    pub(crate) commands: Receiver<ClientCommand>,
}

pub(crate) const ACTIVE_PET: u64 = 0xf140_0000_0000_0042;

/// Queue the player and summoned unit descriptors, then the server's packed pet-bar slots.
pub(crate) fn send_active_pet(
    session: &NativeSession,
    h: &Harness,
    position: [f32; 3],
    bar: &[u32],
) -> u64 {
    use super::{casting_integration_tests::send, inventory_integration_tests::values};
    use benilla_protocol::{
        messages::{ObjectType, PetSpells},
        EntityKind, ObjectFields,
    };
    let me = session.objects().active_player().expect("active player");
    let faction = session
        .objects()
        .object(me)
        .unwrap()
        .fields
        .unit_faction_template()
        .unwrap();
    send(
        h,
        values(
            me,
            &[(8, ACTIVE_PET as u32), (9, (ACTIVE_PET >> 32) as u32)],
        ),
    );
    send(
        h,
        SessionEvent::ObjectCreate {
            guid: ACTIVE_PET,
            kind: EntityKind::Unit,
            display_id: Some(607),
            position,
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[
                (2, 9),
                (3, 113),
                (12, me as u32),
                (13, (me >> 32) as u32),
                (22, 100),
                (23, 1000),
                (28, 100),
                (29, 1000),
                (34, 10),
                (35, faction),
                (46, 0x30),
                (131, 607),
                (139, 57),
            ])
            .into_created(ObjectType::Unit),
        },
    );
    send(h, SessionEvent::ObjectUpdateEnd);
    if !bar.is_empty() {
        let mut spells = PetSpells {
            pet_guid: ACTIVE_PET,
            ..Default::default()
        };
        for (entry, &packed) in spells.bar.iter_mut().zip(bar) {
            *entry = packed.into();
        }
        send(h, SessionEvent::PetSpells(Box::new(spells)));
    }
    ACTIVE_PET
}

pub(crate) fn transport() -> (NetHandles, Harness) {
    let (events, event_rx) = crossbeam_channel::unbounded();
    let (login_tx, login) = crossbeam_channel::unbounded();
    let (park_tx, park) = crossbeam_channel::unbounded();
    let (command_tx, commands) = crossbeam_channel::unbounded();
    let handles = NetHandles {
        events: event_rx,
        commands: command_tx,
        pick: ParkSender::park(park_tx.clone()),
        realm: ParkSender::park(park_tx),
        login: login_tx,
        login_abandon: Arc::new(AtomicU64::new(0)),
        ping: Arc::new(Mutex::new(PingClock::default())),
    };
    (
        handles,
        Harness {
            events,
            login,
            park,
            commands,
        },
    )
}

pub(crate) fn character() -> Character {
    Character {
        guid: 0x42,
        name: "Nativeprobe".into(),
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

fn pump_clean(session: &mut NativeSession, elapsed: &mut Duration) -> SessionFrame {
    *elapsed += Duration::from_millis(10);
    let frame = session.pump(*elapsed, 0.01).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    if let Some(glue) = &session.glue {
        assert!(glue.errors.is_empty(), "{:?}", glue.errors);
        let script_errors = glue.script.errors();
        assert!(script_errors.is_empty(), "{script_errors:?}");
    }
    frame
}

/// The stock screen transition uses its own OnUpdate fade before CharSelect's
/// OnShow asks for the roster. Advance that real virtual clock, never sleep or
/// replace its callback with a direct GetCharacterListUpdate call.
fn park_after_source_frames(
    session: &mut NativeSession,
    harness: &Harness,
    elapsed: &mut Duration,
) -> ParkRequest {
    for _ in 0..300 {
        if let Ok(request) = harness.park.try_recv() {
            return request;
        }
        pump_clean(session, elapsed);
    }
    let script = &session.glue.as_ref().unwrap().script;
    panic!(
        "no screen request after 3s of source frames: manager {:?}, screen {:?}",
        session.manager.get().state,
        script.glue_screen()
    );
}

#[derive(Default)]
struct NoticeProbe {
    healths: Vec<u32>,
    exists: Vec<bool>,
    control: Vec<(&'static str, bool)>,
}
impl WorldHost for NoticeProbe {
    fn object_notice(
        &mut self,
        notice: &menilla_session::world::ObjectNotice,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        use menilla_session::world::ObjectNotice;
        let label = match notice {
            ObjectNotice::Field {
                guid: 0x43,
                index: 22,
                ..
            } => Some("earlier field"),
            ObjectNotice::CreateHook(0x42) => Some("self hook"),
            ObjectNotice::SelfArrival(0x42) => Some("self arrival"),
            _ => None,
        };
        if let Some(label) = label {
            self.control
                .push((label, ui.unwrap().host.shared.borrow().objects.control_lost));
        }
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &[menilla_session::world::ObjectNotice],
        end: bool,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        if matches!(event, SessionEvent::ObjectUpdateEnd) {
            assert!(end);
            let ui = ui.unwrap();
            let (health, exists) = ui
                .script
                .hosted(&mut ui.host, |s| {
                    s.run("NATIVE_LAST_PACKET_HEALTH=UnitHealth('player')")?;
                    s.eval::<(u32, bool)>("return UnitHealth('player'), UnitExists('player') == 1")
                })
                .unwrap();
            self.healths.push(health);
            self.exists.push(exists);
        }
    }
}

/// Stock MPQ GUI input and actual source event types through the app composition.
/// The transport is channels only: it has no socket, network worker or auto creds.
#[test]
#[ignore = "requires installed MPQ files (MYTH_WOW_DATA); opens no network connection"]
fn installed_glue_controls_drive_the_native_session_and_keep_logout_link() {
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let mut options = NativeSessionOptions::new(data, (1024, 768));
    options.state_home = Some(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../out/migration/native-client-glue-test")
            .join(std::process::id().to_string()),
    );
    for notice in GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    options.cvars.insert("realmName".into(), "Alpha".into());
    let (io, harness) = transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    super::world_time_tests::assert_cold(&session);
    let mut elapsed = Duration::ZERO;
    let glue = session.glue.as_mut().unwrap();
    assert!(glue.errors.is_empty(), "{:?}", glue.errors);
    assert_eq!(glue.script.cvar("realmName").as_deref(), Some("Alpha"));
    assert!(
        glue.script.glue_scene().is_some(),
        "the original login ModelFFX scene remains available to the application renderer"
    );
    glue.script
        .hosted(&mut glue.host, |script| {
            script.run(
                // Glue has ConsoleExec, while SetCVar belongs to the world VM.
                // Accept the actual source realmlist dialog so its ConsoleExec
                // reaches the synchronous CvarWritten host callback.
                "assert(SetCVar == nil and type(ConsoleExec) == 'function') \
         BenillaRealmlistButton:Click() \
         assert(GlueDialog:IsShown() == 1 and GlueDialog.which == 'BENILLA_REALMLIST') \
         GlueDialogEditBox:SetText('native.invalid:3725') GlueDialogButton1:Click() \
         AccountLoginAccountEdit:SetText('probe') AccountLoginPasswordEdit:SetText('synthetic') \
         AccountLoginLoginButton:Click()",
            )
        })
        .unwrap();
    pump_clean(&mut session, &mut elapsed);
    assert_eq!(
        session.manager.get().state,
        menilla_session::ScreenState::Logon,
        "the stock login leaves the manager in its logon arm"
    );
    assert_eq!(
        session
            .glue
            .as_ref()
            .unwrap()
            .script
            .cvar("realmName")
            .as_deref(),
        Some("Alpha")
    );
    let request = harness
        .login
        .try_recv()
        .expect("stock Login generated a real LoginRequest");
    assert_eq!(
        (
            request.user.as_str(),
            request.pass.as_str(),
            request.host.as_str(),
            request.generation
        ),
        ("probe", "synthetic", "native.invalid:3725", 0)
    );
    let realm = benilla_protocol::RealmInfo {
        name: "Alpha".into(),
        address: "127.0.0.1:8085".into(),
        realm_type: 0,
        flags: 0,
        population: 1.0,
        characters: 1,
        category: 1,
        id: 0,
    };
    harness
        .events
        .send(SessionEvent::RealmList {
            realms: vec![realm.clone()],
            failed: false,
            emptied: None,
        })
        .unwrap();
    pump_clean(&mut session, &mut elapsed);
    let park = harness.park.try_recv().unwrap_or_else(|error| {
        let script = &session.glue.as_ref().unwrap().script;
        panic!(
            "no realm dial ({error}): manager {:?}, realmName {:?}, UI {:?}",
            session.manager.get().state,
            script.cvar("realmName"),
            script.eval::<(String, String, bool, bool)>(
                "return GetCurrentScreen(), GlueDialog.which or '', \
                 RealmList:IsShown() == 1, RealmWizard:IsShown() == 1"
            )
        )
    });
    assert!(matches!(
        park,
        ParkRequest::Realm(menilla_session::RealmRequest::Enter { generation: 0, .. })
    ));
    session
        .glue
        .as_mut()
        .unwrap()
        .script
        .run(
            "local f = CreateFrame('Frame') f:SetScript('OnUpdate', function() \
             NATIVE_AUTH_TICK_SAW_CONNECTED = IsConnectedToServer() and true or false end)",
        )
        .unwrap();
    harness
        .events
        .send(SessionEvent::WorldAuthenticated {
            realm: realm.clone(),
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    pump_clean(&mut session, &mut elapsed);
    assert_eq!(session.state, ClientState::CharSelect);
    super::world_time_tests::assert_cold(&session);
    assert!(
        !session
            .glue
            .as_ref()
            .unwrap()
            .script
            .eval::<bool>("return NATIVE_AUTH_TICK_SAW_CONNECTED")
            .unwrap(),
        "source Glue OnUpdate precedes this frame's manager authentication news"
    );
    assert!(matches!(
        park_after_source_frames(&mut session, &harness, &mut elapsed),
        ParkRequest::Char(CharRequest::Enumerate)
    ));
    assert!(
        harness.park.is_empty(),
        "one source roster query after auth"
    );
    harness
        .events
        .send(SessionEvent::CharacterList {
            characters: vec![character()],
            realm: Some(realm),
            cause: benilla_protocol::RosterCause::Asked,
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    pump_clean(&mut session, &mut elapsed);
    let glue = session.glue.as_mut().unwrap();
    assert_eq!(
        glue.script
            .eval::<String>("return GetCharacterInfo(1)")
            .unwrap(),
        "Nativeprobe"
    );
    glue.script
        .hosted(&mut glue.host, |script| {
            script.run("CharSelectEnterWorldButton:Click()")
        })
        .unwrap();
    let entry = pump_clean(&mut session, &mut elapsed);
    assert_eq!(entry.entries[0].guid, 0x42);
    assert!(matches!(
        harness.park.try_recv().unwrap(),
        ParkRequest::Char(CharRequest::Enter(0x42))
    ));
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: 0x42,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    let connected = pump_clean(&mut session, &mut elapsed);
    assert!(session.glue.is_none());
    assert!(matches!(
        connected.world_events.as_slice(),
        [SessionEvent::Connected { .. }]
    ));
    assert!(session.entry_load_pending());
    assert!(session.world_ui.is_none());
    assert!(
        harness.commands.is_empty(),
        "the pre-create login edge does not request a friend or world-state refresh"
    );
    harness
        .events
        .send(SessionEvent::PlayedTime {
            total: 12,
            level: 3,
        })
        .unwrap();
    let held = pump_clean(&mut session, &mut elapsed);
    assert!(
        held.world_events.is_empty(),
        "the world burst waits behind the actual UI load"
    );
    session.entry_cover_presented();
    let loaded = pump_clean(&mut session, &mut elapsed);
    assert!(
        matches!(
            loaded.world_events.as_slice(),
            [SessionEvent::PlayedTime {
                total: 12,
                level: 3
            }]
        ),
        "the server reply reached the newly installed UI"
    );
    assert!(loaded.unbound_events.is_empty());
    assert!(!session.entry_load_pending());
    let ui = session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| s.run(
        "SetCVar('farclip',500); assert(GetCVar('farclip') == '500'); SetCVar('farclip','0e5000'); assert(GetCVar('farclip') == '0e5000'); SetCVar('farclip',350); assert(GetCVar('farclip') == '350')"
    )).unwrap();
    assert_eq!(
        ui.script
            .hosted(&mut ui.host, |s| s.eval::<(String, bool, u32, bool)>(
                "return UnitName('player'), UnitExists('player') == 1, UnitHealth('player'), GetRestState() == nil"
            ))
            .unwrap(),
        ("Nativeprobe".into(), false, 0, true),
        "roster identity does not create a player object or fire login"
    );
    ui.script.hosted(&mut ui.host,|s|s.run(
        "NATIVE_ENTRY_EVENTS = {} \
         local f = CreateFrame('Frame') f:RegisterEvent('PLAYER_LOGIN') f:RegisterEvent('PLAYER_ENTERING_WORLD') \
         f:RegisterEvent('PLAYER_LOGOUT') f:RegisterEvent('PLAYER_LEAVING_WORLD') \
         RegisterForSave('NATIVE_LOGOUT_HEALTH') RegisterForSave('NATIVE_LEAVE_HEALTH') \
         RegisterForSave('NATIVE_LAST_PACKET_HEALTH') RegisterForSave('NATIVE_LOGOUT_NAME') \
         f:SetScript('OnEvent', function() \
           if event == 'PLAYER_LOGOUT' then NATIVE_LOGOUT_HEALTH=UnitHealth('player') NATIVE_LOGOUT_NAME=UnitName('player') \
           elseif event == 'PLAYER_LEAVING_WORLD' then NATIVE_LEAVE_HEALTH=UnitHealth('player') \
           else table.insert(NATIVE_ENTRY_EVENTS,event..':'..UnitHealth('player')) end end)"
    )).unwrap();
    let create = SessionEvent::ObjectCreate {
        guid: 0x42,
        kind: benilla_protocol::EntityKind::Player,
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: benilla_protocol::ObjectFields::from_pairs(&[
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 1),
            (36, 0x0101),
            // A normal player create carries rest state 2 in PLAYER_BYTES_2.
            // Zero intentionally makes GetRestState return nil in the source;
            // it must not be papered over with a getter default.
            (194, 2 << 24),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Player),
    };
    let mut peer = create.clone();
    if let SessionEvent::ObjectCreate { guid, .. } = &mut peer {
        *guid = 0x43;
    }
    harness.events.send(peer).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    pump_clean(&mut session, &mut elapsed);
    session.shared.borrow_mut().objects.control_lost = true;
    for event in [
        SessionEvent::ObjectValues {
            guid: 0x43,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 90)]),
        },
        create,
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 75)]),
        },
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(22, 60), (46, 0x0200_0000)]),
        },
        SessionEvent::ObjectUpdateEnd,
    ] {
        harness.events.send(event).unwrap();
    }
    let mut probe = NoticeProbe::default();
    elapsed += Duration::from_millis(10);
    let world = session
        .pump_with_world_host(elapsed, 0.01, &mut probe)
        .unwrap();
    assert!(world.errors.is_empty(), "{:?}", world.errors);
    assert_eq!(
        probe.healths,
        vec![100, 75, 60],
        "each packet's synchronous listener reads that packet, before the next one"
    );
    assert_eq!(
        probe.exists,
        vec![true, true, true],
        "pinned source does not implement the NOT_SELECTABLE existence gate"
    );
    assert_eq!(
        probe.control,
        vec![
            ("earlier field", true),
            ("self hook", true),
            ("self arrival", false)
        ],
        "each notice callback runs before the next arrival's control restore"
    );
    assert_eq!(
        world.unbound_arrivals,
        vec![0x42],
        "the remaining cascade owners are explicitly unbound"
    );
    let ui = session.world_ui.as_mut().unwrap();
    assert_eq!(
        ui.script
            .hosted(&mut ui.host, |script| script
                .eval::<u8>("return GetRestState()"))
            .unwrap(),
        2,
        "the source rest getter reads the actual create byte and Exhaustion rows"
    );
    assert_eq!(
        ui.script
            .eval::<String>("return table.concat(NATIVE_ENTRY_EVENTS, ',')")
            .unwrap(),
        "PLAYER_LOGIN:100,PLAYER_ENTERING_WORLD:100"
    );
    let entry_commands: Vec<_> = harness.commands.try_iter().collect();
    let [
        ClientCommand::NameQuery { guid: 0x43 },
        ClientCommand::SetActiveMover { guid: 0x42 },
        ClientCommand::RequestRaidInfo,
        ClientCommand::GmTicketGet,
        ClientCommand::QueryTime,
        paper_commands @ ..,
        ClientCommand::QueryNextMailTime,
        ClientCommand::BattlefieldStatusRequest,
        ClientCommand::MeetingStoneStatusQuery,
    ] = entry_commands.as_slice() else {
        panic!("unexpected world-entry command sequence: {entry_commands:?}");
    };
    // The five items in build 5875's Stationery.dbc, in row order.
    let stationery = [8164, 9311, 18154, 21140, 22058];
    assert_eq!(paper_commands.len(), stationery.len());
    for (command, expected) in paper_commands.iter().zip(stationery) {
        assert!(
            matches!(command, ClientCommand::ItemQuery { entry, guid: 0 } if *entry == expected),
            "expected stationery item {expected}, got {command:?}"
        );
    }
    ui.script
        .hosted(&mut ui.host, |script| {
            script.run("DeleteGMTicket(); GetGMTicket(); GetGMStatus(); GetGMTicket()")
        })
        .unwrap();
    assert!(
        matches!(
            harness.commands.try_iter().collect::<Vec<_>>().as_slice(),
            [
                ClientCommand::GmTicketDelete,
                ClientCommand::GmTicketGet,
                ClientCommand::GmTicketSystemStatus,
                ClientCommand::GmTicketGet,
            ]
        ),
        "source ticket verbs send synchronously in call order without coalescing"
    );
    // The window releases the map-loading cover after entry. This fixture owns that edge.
    session.set_interface_covered(false);
    ui_reload::assert_installed_round_trip(&mut session, &harness, &mut elapsed);
    let before_logout =
        super::world_time_tests::assert_world_packets(&mut session, &harness, &mut elapsed);
    harness.events.send(SessionEvent::LoggedOut).unwrap();
    let logout = pump_clean(&mut session, &mut elapsed);
    assert_eq!(session.state, ClientState::CharSelect);
    assert!(
        session.glue.is_none(),
        "logout posts the replacement Glue VM for the next before-step clock"
    );
    assert!(session.manager.host().connected());
    assert!(matches!(
        logout.world_events.as_slice(),
        [SessionEvent::LoggedOut]
    ));
    pump_clean(&mut session, &mut elapsed);
    assert!(session.glue.is_some());
    assert!(matches!(
        park_after_source_frames(&mut session, &harness, &mut elapsed),
        ParkRequest::Char(CharRequest::Enumerate)
    ));
    assert!(
        harness.park.is_empty(),
        "one source roster query after logout"
    );
    assert!(
        harness.login.try_recv().is_err(),
        "logout did not start another account login"
    );
    assert!(session.world_ui.is_none());
    assert!(session.objects().active_player().is_none());
    let saved = session.store.clone();
    let mut readback = UiScript::new().unwrap();
    saved.read_saved_variables(&mut readback).unwrap();
    assert_eq!(
        readback.eval::<u32>("return NATIVE_LOGOUT_HEALTH").unwrap(),
        0,
        "pinned source clears the descriptor manager before PLAYER_LOGOUT"
    );
    assert_eq!(
        readback.eval::<u32>("return NATIVE_LEAVE_HEALTH").unwrap(),
        0,
        "pinned Rust defers the leave sweep until after its net teardown"
    );
    assert_eq!(
        readback
            .eval::<u32>("return NATIVE_LAST_PACKET_HEALTH")
            .unwrap(),
        60,
        "Lua session state retains the prior packet fact through shutdown/save"
    );
    assert_eq!(
        readback
            .eval::<String>("return NATIVE_LOGOUT_NAME")
            .unwrap(),
        "Nativeprobe",
        "immutable roster identity outlives the object manager"
    );
    super::world_time_tests::assert_logout_frozen(&mut session, &mut elapsed, before_logout);
}

/// An existing ancestor (junction included) is resolved before a state directory
/// or file is created. Parent traversal cannot hide an installation destination.
#[test]
fn local_state_rejects_the_installation_and_parent_traversal() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../out/migration/native-client-state-guard")
        .join(std::process::id().to_string());
    let data = base.join("installation/Data");
    let outside = base.join("state");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    assert!(StateStore::new(&data, Some(data.join("state"))).is_err());
    assert!(StateStore::new(&data, Some(data.parent().unwrap().join("state"))).is_err());
    assert!(StateStore::new(&data, Some(outside.join("../installation/state"))).is_err());
    assert!(StateStore::new(&data, Some(outside)).is_ok());
}

/// The entry cover holds the peer's first world burst. The selected map is
/// seated before its creates when LOGIN_VERIFY_WORLD is absent. An earlier
/// authoritative header can correct the anchor without starting two scenes.
#[test]
#[ignore = "requires MYTH_WOW_DATA; channels-only transport, no GPU"]
fn installed_entry_opens_the_selected_map_without_verify_and_honors_a_server_anchor() {
    use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
    use menilla_session::world::ObjectNotice;

    #[derive(Debug, PartialEq)]
    enum Edge {
        Load(u32, [f32; 3]),
        Allocate(u64),
        Arrive(u64),
    }
    #[derive(Default)]
    struct Entry(Vec<Edge>);
    impl WorldHost for Entry {
        fn world_loaded(&mut self, destination: &control::WorldDestination) {
            self.0
                .push(Edge::Load(destination.map_id, destination.position));
        }

        fn object_notice(&mut self, notice: &ObjectNotice, _: Option<&mut StockUi<ClientHost>>) {
            match notice {
                ObjectNotice::Allocated(guid) => self.0.push(Edge::Allocate(*guid)),
                ObjectNotice::SelfArrival(guid) => self.0.push(Edge::Arrive(*guid)),
                _ => {}
            }
        }
    }

    const PICK: [f32; 3] = [1814.99, -4419.23, -18.8151];
    const CORRECTED: [f32; 3] = [1819.99, -4417.23, -18.8151];
    const PLAYER: u64 = 0x42;
    const OTHER: u64 = 0x43;
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let create = |guid, position| SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position,
        orientation: 1.25,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (22, 100),
            (28, 100),
            (34, 1),
            (35, 1),
            (36, 0x0101),
            // The real self create carries rest state 2 in PLAYER_BYTES_2.
            // MainMenuBar's arrival reads its Exhaustion row via GetRestState().
            (194, 2 << 24),
        ])
        .into_created(ObjectType::Player),
    };
    let verify = || SessionEvent::Worldport {
        map_id: 1,
        position: CORRECTED,
        orientation: 1.25,
        needs_ack: false,
    };
    #[derive(Clone, Copy)]
    enum Verify {
        Missing,
        ReassignedGuid,
        BeforeCreate,
        AfterOtherCreate,
        AfterArrival,
    }
    for timing in [
        Verify::Missing,
        Verify::ReassignedGuid,
        Verify::BeforeCreate,
        Verify::AfterOtherCreate,
        Verify::AfterArrival,
    ] {
        let mut options = NativeSessionOptions::new(data.clone(), (512, 384));
        options.environment.capture = true;
        for notice in benilla_ui::script::GlueNotice::ALL {
            options.cvars.insert(notice.cvar().into(), "1".into());
        }
        let (io, harness) = transport();
        let mut session = NativeSession::with_io(options, io).unwrap();
        let mut row = character();
        row.map = 1;
        row.position = benilla_protocol::wire::Vector3d {
            x: PICK[0],
            y: PICK[1],
            z: PICK[2],
        };
        session.cache_identity.record_event(
            &SessionEvent::CharacterList {
                characters: vec![row],
                realm: None,
                cause: benilla_protocol::RosterCause::Unasked,
                epoch: 0,
                generation: 0,
            },
            false,
        );
        session.cache_identity.enter(PLAYER);

        let send = |event| harness.events.send(event).unwrap();
        send(SessionEvent::Connected {
            self_guid: PLAYER,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        });
        if matches!(timing, Verify::AfterOtherCreate) {
            send(create(OTHER, PICK));
            send(SessionEvent::ObjectUpdateEnd);
        }
        if matches!(timing, Verify::BeforeCreate | Verify::AfterOtherCreate) {
            send(verify());
        }
        let active = if matches!(timing, Verify::ReassignedGuid) {
            send(SessionEvent::ActivePlayerCreate(OTHER));
            OTHER
        } else {
            PLAYER
        };
        send(create(active, CORRECTED));
        send(SessionEvent::ObjectUpdateEnd);
        if matches!(timing, Verify::AfterArrival) {
            send(verify());
        }

        let mut entry = Entry::default();
        let connected = session
            .pump_with_world_host(Duration::from_millis(10), 0.01, &mut entry)
            .unwrap();
        assert!(connected.errors.is_empty(), "{:?}", connected.errors);
        assert!(session.entry_load_pending());
        assert!(!session.arrived());
        assert!(entry.0.is_empty());

        session.entry_cover_presented();
        let loaded = session
            .pump_with_world_host(Duration::from_millis(20), 0.01, &mut entry)
            .unwrap();
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        let mut expected = match timing {
            Verify::BeforeCreate => vec![Edge::Load(1, CORRECTED)],
            Verify::AfterOtherCreate => vec![Edge::Load(1, PICK), Edge::Allocate(OTHER)],
            Verify::Missing | Verify::AfterArrival | Verify::ReassignedGuid => {
                vec![Edge::Load(1, PICK)]
            }
        };
        expected.extend([Edge::Allocate(active), Edge::Arrive(active)]);
        assert_eq!(entry.0, expected);
        assert!(session.arrived());
        assert_eq!(session.objects().mover(), Some(active));
        assert_eq!(
            casting_integration_tests::lua::<u32>(&mut session, "return UnitHealth('player')"),
            100,
        );
        if matches!(timing, Verify::ReassignedGuid) {
            send(SessionEvent::PlayerName {
                guid: active,
                name: "Newbody".into(),
                race: 1,
                gender: 0,
                class: 1,
            });
            send(SessionEvent::ClientControl { mover: active, allow_move: false });
            let changed = session
                .pump_with_world_host(Duration::from_millis(30), 0.01, &mut entry)
                .unwrap();
            assert!(changed.errors.is_empty(), "{:?}", changed.errors);
            assert!(!session.controller().borrow().has_full_control());
            // The literal "player" name uses the selected roster record. The same
            // unit addressed by "target" reads its new GUID's network name cache.
            let names: (String, String) = casting_integration_tests::lua(&mut session,
                "TargetUnit('player'); assert(UnitIsUnit('player','target')); return UnitName('player'), (UnitName('target'))");
            assert_eq!(names, ("Nativeprobe".into(), "Newbody".into()));
        }
        if matches!(timing, Verify::AfterOtherCreate) {
            assert!(session.objects().object(OTHER).is_some());
        }
        if matches!(timing, Verify::AfterArrival) {
            let allocation = session.objects().object(PLAYER).unwrap().allocation;
            send(verify());
            let late = session
                .pump_with_world_host(Duration::from_millis(30), 0.01, &mut entry)
                .unwrap();
            assert!(late.errors.is_empty(), "{:?}", late.errors);
            assert!(late.world_loads.is_empty());
            assert_eq!(entry.0, expected);
            assert!(session.arrived());
            assert_eq!(
                session.objects().object(PLAYER).unwrap().allocation,
                allocation
            );
        }
        assert_eq!(
            session
                .objects()
                .object(active)
                .unwrap()
                .pose()
                .unwrap()
                .position,
            CORRECTED,
        );
        assert!(!harness
            .commands
            .try_iter()
            .any(|command| matches!(command, ClientCommand::WorldportAck)));
    }
}
