//! Installed, headless checks of the real session/host/name-lane composition.
use super::*;
use benilla_protocol::{guid, messages::ObjectType, EntityKind, ObjectFields, RealmInfo};
use menilla_session::ClientCommand;

const ME: u64 = 0x42;
const PEER: u64 = 0x43;
const PET: u64 = (guid::HIGH_PET as u64) << 48 | 17 << 24 | 1;
const ENTRY: u32 = 9_200_001;
const NEXT_ENTRY: u32 = ENTRY + 1;
const SAVED_ENTRY: u32 = ENTRY + 2;

#[derive(Default)]
struct NamesProbe {
    peer_direct: Vec<String>,
    pet_handlers: Vec<(String, Option<String>, usize)>,
}

impl WorldHost for NamesProbe {
    fn name_debt(&mut self, debt: NameDebt, ui: Option<&mut StockUi<ClientHost>>) -> bool {
        if debt == (NameDebt::BattlefieldAnswered { guid: PEER }) {
            let ui = ui.expect("the reply reaches the loaded world host");
            let cached = ui
                .host
                .shared
                .borrow()
                .names
                .resolve_player(PEER, query_cache::Ask::Read)
                .map(str::to_owned);
            let live = ui
                .script
                .hosted(&mut ui.host, |s| {
                    s.eval::<Option<String>>("return UnitName('playertarget')")
                })
                .unwrap();
            assert_eq!(live, cached, "cache commits before direct callbacks");
            self.peer_direct
                .push(live.expect("the actual answer is live"));
        }
        // This fixture observes but does not implement these auxiliary owners.
        false
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        _: &[ObjectNotice],
        packet_end: bool,
        ui: Option<&mut StockUi<ClientHost>>,
    ) {
        if let SessionEvent::PetName { name, .. } = event {
            assert!(packet_end);
            let ui = ui.unwrap();
            let (live, signals) = ui
                .script
                .hosted(&mut ui.host, |s| {
                    s.eval::<(Option<String>, usize)>(
                        "return UnitName('pet'), table.getn(NAMES_INTEGRATION_SIGNALS)",
                    )
                })
                .unwrap();
            self.pet_handlers.push((name.clone(), live, signals));
        }
    }
}

fn pump(
    session: &mut NativeSession,
    elapsed: &mut Duration,
    dt: f32,
    probe: &mut NamesProbe,
) -> SessionFrame {
    *elapsed += Duration::from_secs_f32(dt);
    let frame = session.pump_with_world_host(*elapsed, dt, probe).unwrap();
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    for ui in [session.glue.as_ref(), session.world_ui.as_ref()]
        .into_iter()
        .flatten()
    {
        assert!(ui.errors.is_empty(), "{:?}", ui.errors);
        assert!(ui.script.errors().is_empty(), "{:?}", ui.script.errors());
    }
    frame
}

fn realm(name: &str) -> RealmInfo {
    RealmInfo {
        name: name.into(),
        address: "127.0.0.1:8085".into(),
        realm_type: 0,
        flags: 0,
        population: 1.,
        characters: 1,
        category: 1,
        id: 1,
    }
}

fn enter_world(
    session: &mut NativeSession,
    harness: &tests::Harness,
    elapsed: &mut Duration,
    probe: &mut NamesProbe,
) {
    let ui = session.glue.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run(
                "AccountLoginAccountEdit:SetText('namesprobe') \
                 AccountLoginPasswordEdit:SetText('synthetic') AccountLoginLoginButton:Click()",
            )
        })
        .unwrap();
    pump(session, elapsed, 0.01, probe);
    assert_eq!(harness.login.try_recv().unwrap().user, "namesprobe");
    let display_realm = realm("Displayed Realm");
    harness
        .events
        .send(SessionEvent::RealmList {
            realms: vec![display_realm.clone()],
            failed: false,
            emptied: None,
        })
        .unwrap();
    pump(session, elapsed, 0.01, probe);
    assert!(matches!(
        harness.park.try_recv().unwrap(),
        ParkRequest::Realm(_)
    ));
    harness
        .events
        .send(SessionEvent::WorldAuthenticated {
            realm: display_realm.clone(),
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    let mut enumerated = false;
    for _ in 0..300 {
        pump(session, elapsed, 0.01, probe);
        if let Ok(request) = harness.park.try_recv() {
            assert!(matches!(request, ParkRequest::Char(CharRequest::Enumerate)));
            enumerated = true;
            break;
        }
    }
    assert!(enumerated, "stock OnShow/OnUpdate must ask for the roster");
    harness
        .events
        .send(SessionEvent::CharacterList {
            characters: vec![tests::character()],
            realm: Some(display_realm),
            cause: benilla_protocol::RosterCause::Asked,
            epoch: 9,
            generation: 0,
        })
        .unwrap();
    pump(session, elapsed, 0.01, probe);
    let ui = session.glue.as_mut().unwrap();
    ui.script
        .hosted(&mut ui.host, |s| {
            s.run("CharSelectEnterWorldButton:Click()")
        })
        .unwrap();
    let frame = pump(session, elapsed, 0.01, probe);
    assert_eq!(frame.entries.first().map(|row| row.guid), Some(ME));
    assert!(matches!(
        harness.park.try_recv().unwrap(),
        ParkRequest::Char(CharRequest::Enter(ME))
    ));
    harness
        .events
        .send(SessionEvent::Connected {
            self_guid: ME,
            name: "Nativeprobe".into(),
            billing: Default::default(),
            tutorial_flags: None,
            addon_info: None,
        })
        .unwrap();
    pump(session, elapsed, 0.01, probe);
    assert!(session.entry_load_pending());
    session.entry_cover_presented();
    pump(session, elapsed, 0.01, probe);
    assert!(session.world_ui.is_some());
}

fn create(guid: u64, kind: EntityKind, fields: &[(u16, u32)]) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: Some(49),
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(fields).into_created(match kind {
            EntityKind::Player => ObjectType::Player,
            EntityKind::Unit => ObjectType::Unit,
            _ => panic!("the fixture only creates real unit descriptors"),
        }),
    }
}

fn send_creature(harness: &tests::Harness, entry: u32, name: Option<&str>) -> Vec<u8> {
    use benilla_protocol::messages::{opcode::SMSG_CREATURE_QUERY_RESPONSE, parse_server};
    let mut body = (entry | if name.is_none() { 0x8000_0000 } else { 0 })
        .to_le_bytes()
        .to_vec();
    if let Some(name) = name {
        for text in [name, "", "", "", "Source title"] {
            body.extend_from_slice(text.as_bytes());
            body.push(0);
        }
        for word in [0x10u32, 7, 3, 1, 0, 5796, 533] {
            body.extend_from_slice(&word.to_le_bytes());
        }
        body.extend_from_slice(&[1, 0]);
    }
    // Match the IO owner: the raw persisted body precedes decoded name events.
    harness
        .events
        .send(SessionEvent::SavedAnswer {
            opcode: SMSG_CREATURE_QUERY_RESPONSE,
            body: body.clone(),
        })
        .unwrap();
    for event in
        benilla_protocol::decode(parse_server(SMSG_CREATURE_QUERY_RESPONSE, &body).unwrap())
    {
        harness.events.send(event).unwrap();
    }
    body
}

fn assert_one_creature(harness: &tests::Harness, entry: u32) {
    let queries: Vec<_> = harness
        .commands
        .try_iter()
        .filter_map(|command| match command {
            ClientCommand::CreatureQuery { entry, guid } => Some((entry, guid)),
            _ => None,
        })
        .collect();
    assert_eq!(queries, [(entry, PET)]);
}

/// Uses the normal constructor, stock GlueXML/FrameXML and the actual pump.
/// Channels replace the socket owner only; no cache/watcher/lane call is mocked.
#[test]
#[ignore = "requires installed MPQ files (MYTH_WOW_DATA); no network, GPU or account"]
fn installed_native_names_commit_at_packet_places_and_use_raw_roster_cache_identity() {
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA"));
    let home = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../out/migration/native-names")
        .join(format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    let mut options = NativeSessionOptions::new(data, (1024, 768));
    options.state_home = Some(home.clone());
    options
        .cvars
        .insert("realmName".into(), "Displayed Realm".into());
    for notice in GlueNotice::ALL {
        options.cvars.insert(notice.cvar().into(), "1".into());
    }
    let (io, harness) = tests::transport();
    let mut session = NativeSession::with_io(options, io).unwrap();
    let mut elapsed = Duration::ZERO;
    let mut probe = NamesProbe::default();
    enter_world(&mut session, &harness, &mut elapsed, &mut probe);

    // The source Roster accepts raw metadata independently of displayed epoch.
    let mut raw_row = tests::character();
    raw_row.name = "Raw Metadata".into();
    harness
        .events
        .send(SessionEvent::CharacterList {
            characters: vec![raw_row],
            realm: Some(realm("Independent Raw Realm")),
            cause: benilla_protocol::RosterCause::Unasked,
            epoch: 0,
            generation: 0,
        })
        .unwrap();
    pump(&mut session, &mut elapsed, 0.01, &mut probe);
    assert_eq!(
        session.cache_identity.identity(),
        Some(("Independent Raw Realm".into(), "Raw Metadata".into()))
    );
    assert_eq!(session.selected_character().unwrap().name, "Nativeprobe");
    assert_ne!(
        session.cvar("realmName").as_deref(),
        Some("Independent Raw Realm")
    );
    pump(&mut session, &mut elapsed, 0.01, &mut probe); // actual next PreUpdate realm load
    harness.commands.try_iter().for_each(drop);

    for event in [
        create(
            PET,
            EntityKind::Unit,
            &[
                (2, 9),
                (3, ENTRY),
                (22, 100),
                (28, 100),
                (131, 49),
                (139, 17),
            ],
        ),
        create(
            PEER,
            EntityKind::Player,
            &[
                (2, 0x19),
                (22, 100),
                (28, 100),
                (34, 1),
                (36, 0x0101),
                (131, 49),
                (194, 2 << 24),
            ],
        ),
        create(
            ME,
            EntityKind::Player,
            &[
                (2, 0x19),
                (8, PET as u32),
                (9, (PET >> 32) as u32),
                (16, PEER as u32),
                (22, 100),
                (28, 100),
                (34, 1),
                (36, 0x0101),
                (131, 49),
                (194, 2 << 24),
            ],
        ),
        SessionEvent::ObjectUpdateEnd,
    ] {
        harness.events.send(event).unwrap();
    }
    pump(&mut session, &mut elapsed, 0.01, &mut probe);
    let queries: Vec<_> = harness.commands.try_iter().collect();
    let pet = queries
        .iter()
        .position(
            |c| matches!(c, ClientCommand::PetNameQuery { pet_number: 17, guid } if *guid == PET),
        )
        .unwrap();
    let creature = queries
        .iter()
        .position(
            |c| matches!(c, ClientCommand::CreatureQuery { entry: ENTRY, guid } if *guid == PET),
        )
        .unwrap();
    assert!(
        pet < creature,
        "the real create hook asks pet name before creature record"
    );

    let ui = session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| s.run(
        "NAMES_INTEGRATION_SIGNALS={} local f=CreateFrame('Frame') \
         f:RegisterEvent('UNIT_NAME_UPDATE') f:SetScript('OnEvent',function() \
         if arg1=='pet' then table.insert(NAMES_INTEGRATION_SIGNALS,UnitName('pet') or '<nil>') end end)"
    )).unwrap();
    for event in [
        SessionEvent::PetName {
            pet_number: 17,
            name: "FirstPet".into(),
        },
        SessionEvent::ObjectValues {
            guid: PET,
            fields: ObjectFields::from_pairs(&[(139, 18)]),
        },
        SessionEvent::ObjectUpdateEnd,
        SessionEvent::PetName {
            pet_number: 18,
            name: "SecondPet".into(),
        },
        SessionEvent::PlayerName {
            guid: PEER,
            name: "PeerFirst".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
        SessionEvent::InvalidatePlayer { guid: PEER },
        SessionEvent::PlayerName {
            guid: PEER,
            name: "PeerSecond".into(),
            race: 1,
            class: 1,
            gender: 0,
        },
    ] {
        harness.events.send(event).unwrap();
    }
    let frame = pump(&mut session, &mut elapsed, 0.01, &mut probe);
    assert_eq!(
        probe.pet_handlers,
        [
            ("FirstPet".into(), Some("FirstPet".into()), 0),
            ("SecondPet".into(), Some("SecondPet".into()), 1),
        ],
        "handler reads the committed cache, then this packet's lane flushes before the next packet"
    );
    assert_eq!(probe.peer_direct, ["PeerFirst", "PeerSecond"]);
    assert!(frame
        .unbound_names
        .contains(&NameDebt::BattlefieldAnswered { guid: PEER }));
    assert!(!frame
        .unbound_names
        .contains(&NameDebt::TooltipUnit { guid: PET }));
    let ui = session.world_ui.as_mut().unwrap();
    assert_eq!(
        ui.script
            .hosted(&mut ui.host, |s| s
                .eval::<Vec<String>>("return NAMES_INTEGRATION_SIGNALS"))
            .unwrap(),
        ["FirstPet", "SecondPet"]
    );

    send_creature(&harness, ENTRY, None);
    pump(&mut session, &mut elapsed, 0.01, &mut probe);
    assert!(session
        .shared
        .borrow()
        .names
        .creature_store()
        .answered_unknown(ENTRY));
    harness.commands.try_iter().for_each(drop);
    pump(&mut session, &mut elapsed, 0.01, &mut probe);
    assert!(
        harness
            .commands
            .try_iter()
            .all(|c| !matches!(c, ClientCommand::CreatureQuery { .. })),
        "a frame is not an entry event retry"
    );
    for entry in [NEXT_ENTRY, ENTRY] {
        harness
            .events
            .send(SessionEvent::ObjectValues {
                guid: PET,
                fields: ObjectFields::from_pairs(&[(3, entry)]),
            })
            .unwrap();
        harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
        pump(&mut session, &mut elapsed, 0.01, &mut probe);
        assert_one_creature(&harness, entry);
        send_creature(&harness, entry, None);
        pump(&mut session, &mut elapsed, 0.01, &mut probe);
    }

    let body = send_creature(&harness, SAVED_ENTRY, Some("Persisted source record"));
    pump(&mut session, &mut elapsed, 0.01, &mut probe);
    for _ in 0..41 {
        pump(&mut session, &mut elapsed, 0.25, &mut probe);
    }
    let path = home.join("cache/Independent_Raw_Realm/creaturecache.bin");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let len = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
    assert_eq!(&bytes[20..20 + len], b"Independent Raw Realm");
    assert!(
        bytes.windows(body.len()).any(|window| window == body),
        "the actual wire body survives the session's periodic save"
    );
    assert!(!home.join("cache/Realm/creaturecache.bin").exists());
    session.shutdown().unwrap();
}
