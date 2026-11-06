use super::*;
use crossbeam_channel::{Receiver, Sender};
use menilla_session::{
    io::{LoginRequest, PingClock},
    ClientCommand, ParkSender,
};
use std::sync::{atomic::AtomicU64, Mutex};

struct Harness {
    events: Sender<SessionEvent>,
    login: Receiver<LoginRequest>,
    park: Receiver<ParkRequest>,
    _commands: Receiver<ClientCommand>,
}

fn transport() -> (NetHandles, Harness) {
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
            _commands: commands,
        },
    )
}

fn character() -> Character {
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
    harness.events.send(SessionEvent::LoggedOut).unwrap();
    let logout = pump_clean(&mut session, &mut elapsed);
    assert_eq!(session.state, ClientState::CharSelect);
    assert!(session.glue.is_some());
    assert!(session.manager.host().connected());
    assert!(matches!(
        logout.world_events.as_slice(),
        [SessionEvent::LoggedOut]
    ));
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
