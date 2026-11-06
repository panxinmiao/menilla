use super::*;
use benilla_protocol::SessionEnd;
use benilla_ui::script::{GlueNotice, NoticeState};
fn test_character(guid: u64, name: &str) -> Character {
    Character {
        guid,
        name: name.to_string(),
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
/// Run the steps the outbox holds past their signals and drop them, as the frame's flush does
/// where it reaches them: what a test of the manager alone sees once the frame has run.
fn settle(m: &mut GlueMgr) {
    m.settle();
}

/// A manager as the app starts it.
fn fresh() -> GlueMgr {
    GlueMgr::default()
}

fn open(which: &'static str, key: Option<&'static str>) -> Outgoing {
    Outgoing::Open {
        which,
        text: key.map(Text::Key),
        data: None,
    }
}

fn failed(refusal: Option<LoginRefusal>) -> LoginFailedMessage {
    LoginFailedMessage {
        refusal,
        reason: "test".into(),
    }
}

/// `0x5b2c90`'s arms, after the handlers' clamp past `0x0f`: 0x0E is a success (`0x5b2cd4`), and
/// a proof's 0x0A reports nothing (`0x5bada2`).
#[test]
fn a_realmd_refusal_maps_through_the_references_table() {
    use benilla_protocol::LogonReply::{Challenge, Proof};
    let cases = [
        (0x00, (4, 0x00)),
        (0x01, (5, 0x0b)),
        (0x02, (5, 0x0b)),
        (0x03, (5, 0x0d)),
        (0x04, (5, 0x07)),
        (0x05, (5, 0x07)),
        (0x06, (5, 0x0f)),
        (0x07, (5, 0x10)),
        (0x08, (5, 0x11)),
        (0x09, (5, 0x0e)),
        (0x0a, (6, 0x00)),
        (0x0b, (5, 0x0b)),
        (0x0c, (5, 0x12)),
        (0x0d, (5, 0x0b)),
        (0x0e, (4, 0x00)),
        (0x0f, (5, 0x13)),
        (0x10, (5, 0x14)),
        (0xff, (5, 0x14)),
    ];
    for (byte, want) in cases {
        assert_eq!(realmd_result(byte, Challenge), Some(want), "{byte:#04x}");
    }
    assert_eq!(
        realmd_result(0x0a, Proof),
        None,
        "a proof's 0x0A is swallowed"
    );
    assert_eq!(realmd_result(0x04, Proof), Some((5, 0x07)));
}

/// A proof's 0x0A leaves the logon's dialog as it stands.
#[test]
fn a_proof_0x0a_changes_no_dialog() {
    let mut m = fresh();
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    settle(&mut m);
    m.outbox.clear();
    m.on_failed(&failed(Some(LoginRefusal::LogonProof(0x0a))));
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "{:?}", m.outbox);
    assert_eq!(m.state, ScreenState::Logon);
}

/// `CGlueMgr::Login` past the agreements (the VM's): nothing outside state 0, an `OKAY` dialog for
/// an empty box, else the `CANCEL` dialog with no text and the attempt.
#[test]
fn login_guards_then_starts_the_logon() {
    let mut m = fresh();
    m.login(String::new(), "b".into());
    settle(&mut m);
    assert_eq!(m.outbox, [open("OKAY", Some("LOGIN_ENTER_NAME"))]);
    m.outbox.clear();
    m.login("a".into(), String::new());
    settle(&mut m);
    assert_eq!(m.outbox, [open("OKAY", Some("LOGIN_ENTER_PASSWORD"))]);
    assert!(m.login_out.is_empty());
    m.outbox.clear();

    m.login("a".into(), "b".into());
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Logon);
    assert_eq!(m.outbox, [open("CANCEL", None)]);
    assert!(matches!(
        m.login_out.as_slice(),
        [GlueLogin::Submit { account, password }] if account == "a" && password == "b"
    ));
    m.login("a".into(), "b".into());
    settle(&mut m);
    assert_eq!(m.login_out.len(), 1, "a second login waits for state 0");
}

/// The logon's dialogs come off its `(state, result)` pair once per change (`0x46b140`); the
/// authenticated state moves to the world connect on the same tick.
#[test]
fn the_logon_shows_each_state_once_then_connects() {
    let mut m = fresh();
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "the cleared cells show nothing");
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(m.outbox, [open("CANCEL", Some("LOGIN_STATE_CONNECTING"))]);
    m.outbox.clear();
    m.on_logon_done();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [open("CANCEL", Some("LOGIN_STATE_AUTHENTICATED"))]
    );
    assert_eq!(m.state, ScreenState::Connect);
}

/// A logon refusal raises its `LOGIN_*` text, `CONNECTION_HELP` for `LOGIN_FAILED`, and state 0;
/// a dial that never connected ends on the disconnect it reports last.
#[test]
fn a_logon_refusal_opens_its_result_and_ends_the_logon() {
    for (refusal, which, key) in [
        (
            Some(LoginRefusal::Logon(0x04)),
            "OKAY",
            "LOGIN_UNKNOWN_ACCOUNT",
        ),
        (
            Some(LoginRefusal::Logon(0x05)),
            "OKAY",
            "LOGIN_UNKNOWN_ACCOUNT",
        ),
        (
            Some(LoginRefusal::Logon(0x01)),
            "CONNECTION_HELP",
            "LOGIN_FAILED",
        ),
        (Some(LoginRefusal::Logon(0x03)), "OKAY", "LOGIN_BANNED"),
        (None, "OKAY", "DISCONNECTED"),
    ] {
        let mut m = fresh();
        m.login("a".into(), "b".into());
        settle(&mut m);
        m.outbox.clear();
        m.on_failed(&failed(refusal));
        m.tick();
        settle(&mut m);
        assert_eq!(m.outbox, [open(which, Some(key))], "{refusal:?}");
        assert_eq!(m.state, ScreenState::Idle);
    }
}

/// The grid seed `0x12345678` builds.
const GRID: [u8; 10] = [6, 3, 2, 1, 9, 8, 7, 0, 4, 5];
/// The number of the IO thread's PIN prompt in these tests.
const PROMPT: u64 = 41;

/// A logon whose challenge asked for a PIN, past the frame that showed the keypad.
fn at_the_keypad() -> GlueMgr {
    at_the_keypad_with(EnvPin::default())
}

/// [`at_the_keypad`] for a run whose environment holds `env`.
fn at_the_keypad_with(env: EnvPin) -> GlueMgr {
    let mut m = fresh();
    m.env_pin = env;
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    settle(&mut m);
    m.outbox.clear();
    m.on_stage(
        LoginStage::Pin {
            grid: GRID,
            prompt: PROMPT,
        },
        true,
    );
    m.tick();
    settle(&mut m);
    m
}

/// A PIN challenge reports logon state 7 (`0x5b1cd7`): its `CANCEL` dialog, then the arm
/// (`0x46bac3`) closes it, fires `PLAYER_ENTER_PIN` with the grid and stores state 8, which shows
/// nothing more (`0x46ba7c`).
#[test]
fn a_pin_challenge_shows_the_keypad_its_grid() {
    let mut m = fresh();
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    settle(&mut m);
    m.outbox.clear();
    m.on_stage(
        LoginStage::Pin {
            grid: GRID,
            prompt: PROMPT,
        },
        true,
    );
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            open("CANCEL", Some("LOGIN_STATE_PIN")),
            Outgoing::Close,
            Outgoing::EnterPin(GRID),
        ]
    );
    assert_eq!(m.cells.state, LOGIN_PIN_WAIT);
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "{:?}", m.outbox);
    assert_eq!(m.state, ScreenState::Logon);
}

/// `PINEntered`'s tail (`0x46b0c0`): the `CANCEL` dialog with no text, then the keys on to the
/// logon, which reports state 9 (`0x5b31cc`), shown on the next frame.
#[test]
fn pin_entered_sends_the_keys_on() {
    let mut m = at_the_keypad();
    m.outbox.clear();
    m.call(GlueCall::PinEntered(benilla_ui::script::GluePin {
        positions: vec![2, 9, 4, 7],
    }));
    settle(&mut m);
    assert_eq!(m.outbox, [open("CANCEL", None)]);
    assert!(
        matches!(
            m.park_out.as_slice(),
            [ParkRequest::Realm(RealmRequest::Pin { prompt: PROMPT, keys: Some(k) })]
                if k.positions == [2, 9, 4, 7]
        ),
        "{} park asks",
        m.park_out.len()
    );
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [open("CANCEL", Some("LOGIN_STATE_CHECKINGVERSIONS"))]
    );
}

/// The keys the digits sit at on [`GRID`].
fn keys_for(digits: &[u8]) -> Vec<u8> {
    benilla_protocol::auth::pin::positions(&GRID, digits).unwrap()
}

/// What the environment's answer leaves: the stock keypad's keys and Okay pressed, whose
/// `PINEntered` (run here as the stock Lua calls it) opens the `CANCEL` dialog and sends the keys
/// on to the prompt, and the report of state 9 on the next frame.
fn assert_answered_with(m: &mut GlueMgr, keys: &[u8]) {
    // The keypad opened first (`PLAYER_ENTER_PIN` with the grid), then its keys were pressed.
    assert_eq!(
        m.outbox,
        [
            open("CANCEL", Some("LOGIN_STATE_PIN")),
            Outgoing::Close,
            Outgoing::EnterPin(GRID),
            Outgoing::PressKeypad(keys.to_vec()),
        ],
        "{:?}",
        m.outbox
    );
    assert!(m.park_out.is_empty(), "the keys wait for the keypad's Okay");
    m.outbox.clear();
    m.call(GlueCall::PinEntered(benilla_ui::script::GluePin {
        positions: keys.to_vec(),
    }));
    settle(m);
    assert_eq!(m.outbox, [open("CANCEL", None)]);
    assert!(
        matches!(
            m.park_out.as_slice(),
            [ParkRequest::Realm(RealmRequest::Pin { prompt: PROMPT, keys: Some(k) })]
                if k.positions == keys
        ),
        "{} park asks",
        m.park_out.len()
    );
    m.outbox.clear();
    m.tick();
    settle(m);
    assert_eq!(
        m.outbox,
        [open("CANCEL", Some("LOGIN_STATE_CHECKINGVERSIONS"))]
    );
}

/// `WOW_PIN` answers the prompt the keypad opened, as a press of the keys its digits sit at.
#[test]
fn wow_pin_answers_the_keypad() {
    let mut m = at_the_keypad_with(EnvPin::new(Some("4821"), None, || 0));
    assert_eq!(keys_for(&[4, 8, 2, 1]), [8, 5, 2, 3]);
    assert_answered_with(&mut m, &[8, 5, 2, 3]);
}

thread_local! {
    /// The mocked clock of [`TOTP_CLOCK`]'s tests, in unix seconds.
    static NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn mocked_now() -> u64 {
    NOW.with(std::cell::Cell::get)
}

/// `WOW_PIN_TOTP` answers each prompt with the code of the clock at that prompt: two prompts more
/// than a step apart get different steps' codes, never the first one kept. The codes are read as
/// vmangos reads a number (RFC 6238 at 59 is 287082; at 1111111109, 081804, which is 81804).
#[test]
fn wow_pin_totp_answers_each_prompt_from_the_clock() {
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    let mut m = fresh();
    m.env_pin = EnvPin::new(None, Some(secret), mocked_now);
    let mut answers = Vec::new();
    for (now, digits) in [
        (59, vec![2, 8, 7, 0, 8, 2]),
        (89, vec![]),
        (1_111_111_109, vec![8, 1, 8, 0, 4]),
    ] {
        NOW.with(|n| n.set(now));
        m.park_out.clear();
        m.on_stage(LoginStage::Connecting, false);
        m.on_stage(
            LoginStage::Pin {
                grid: GRID,
                prompt: PROMPT,
            },
            false,
        );
        let keys = match m.park_out.as_slice() {
            [ParkRequest::Realm(RealmRequest::Pin { keys: Some(k), .. })] => k.positions.clone(),
            other => panic!("{} park asks", other.len()),
        };
        answers.push((keys, digits));
    }
    // 59 s and 89 s are steps 1 and 2.
    assert_eq!(answers[0].0, keys_for(&answers[0].1), "t=59");
    assert_eq!(answers[2].0, keys_for(&answers[2].1), "t=1111111109");
    assert_ne!(
        answers[0].0, answers[2].0,
        "a later prompt is not the first's code"
    );
    assert_ne!(
        answers[0].0, answers[1].0,
        "a prompt a step later is not the first's code"
    );
}

/// A keypad prompt answered from the clock is also the full keypad tail.
#[test]
fn wow_pin_totp_answers_the_keypad() {
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    NOW.with(|n| n.set(59));
    let mut m = at_the_keypad_with(EnvPin::new(None, Some(secret), mocked_now));
    assert_answered_with(&mut m, &keys_for(&[2, 8, 7, 0, 8, 2]));
}

/// Both variables set is an error the log names: the prompt gets no keys, and no keypad is left to
/// wait on a person who is not there.
#[test]
fn both_pin_variables_set_refuse_the_prompt() {
    let m = at_the_keypad_with(EnvPin::new(Some("4821"), Some("GEZDGNBV"), || 0));
    assert!(
        matches!(
            m.park_out.as_slice(),
            [ParkRequest::Realm(RealmRequest::Pin {
                prompt: PROMPT,
                keys: None
            })]
        ),
        "{} park asks",
        m.park_out.len()
    );
}

/// With no keypad on the screen the environment still answers, past the dialog the keypad's tail
/// would open.
#[test]
fn wow_pin_answers_a_prompt_with_no_keypad() {
    let mut m = fresh();
    m.env_pin = EnvPin::new(Some("4821"), None, || 0);
    m.on_stage(LoginStage::Connecting, false);
    m.on_stage(
        LoginStage::Pin {
            grid: GRID,
            prompt: PROMPT,
        },
        false,
    );
    settle(&mut m);
    assert!(
        matches!(
            m.park_out.as_slice(),
            [ParkRequest::Realm(RealmRequest::Pin { prompt: PROMPT, keys: Some(k) })]
                if k.positions == [8, 5, 2, 3]
        ),
        "{} park asks",
        m.park_out.len()
    );
    assert!(m.outbox.is_empty(), "{:?}", m.outbox);
}

/// A prompt with no logon on the screen to show it (a run with no glue screen, or one in another
/// state) is answered at once with no keys, so the logon fails rather than wait for good.
#[test]
fn a_prompt_with_no_keypad_is_declined() {
    let mut m = fresh();
    m.on_stage(LoginStage::Connecting, false);
    m.on_stage(
        LoginStage::Pin {
            grid: GRID,
            prompt: PROMPT,
        },
        false,
    );
    settle(&mut m);
    assert!(
        matches!(
            m.park_out.as_slice(),
            [ParkRequest::Realm(RealmRequest::Pin {
                prompt: PROMPT,
                keys: None
            })]
        ),
        "{} park asks",
        m.park_out.len()
    );
    assert!(m.outbox.is_empty(), "{:?}", m.outbox);
}

/// The keys never print: with the grid `PLAYER_ENTER_PIN` showed, they spell the PIN.
#[test]
fn a_pin_request_prints_no_keys() {
    let shown = format!(
        "{:?}",
        RealmRequest::Pin {
            prompt: 1,
            keys: Some(benilla_ui::script::GluePin {
                positions: vec![2, 9, 5, 7],
            }),
        }
    );
    assert!(!shown.contains(['2', '9', '5', '7']), "{shown}");
}

/// The proof's refusal of a logon with a PIN counts in the logon object (`0x5b2d0d`): the PIN text
/// twice, then the call text from the third (`0x5b2d19`-`0x5b2d23`); a refusal with no PIN is the
/// plain text and counts nothing (`0x5b2d00`); a success zeroes the count (`0x5b2e1f`).
#[test]
fn refused_pins_count_to_the_call_text() {
    let mut m = fresh();
    let attempt = |m: &mut GlueMgr, pin: bool, refusal: Option<LoginRefusal>| {
        m.state = ScreenState::Idle;
        m.login("a".into(), "b".into());
        settle(m);
        m.on_stage(LoginStage::Connecting, true);
        if pin {
            m.on_stage(
                LoginStage::Pin {
                    grid: GRID,
                    prompt: PROMPT,
                },
                true,
            );
        }
        m.outbox.clear();
        match refusal {
            Some(r) => m.on_failed(&failed(Some(r))),
            None => m.on_logon_done(),
        }
        m.tick();
        settle(m);
        std::mem::take(&mut m.outbox)
    };
    let proof = || Some(LoginRefusal::LogonProof(0x04));
    for key in [
        "LOGIN_UNKNOWN_ACCOUNT_PIN",
        "LOGIN_UNKNOWN_ACCOUNT_PIN",
        "LOGIN_UNKNOWN_ACCOUNT_CALL",
        "LOGIN_UNKNOWN_ACCOUNT_CALL",
    ] {
        assert_eq!(attempt(&mut m, true, proof()), [open("OKAY", Some(key))]);
    }
    assert_eq!(
        attempt(&mut m, false, proof()),
        [open("OKAY", Some("LOGIN_UNKNOWN_ACCOUNT"))],
        "no PIN this attempt"
    );
    assert_eq!(
        attempt(&mut m, true, Some(LoginRefusal::LogonProof(0x05))),
        [open("OKAY", Some("LOGIN_UNKNOWN_ACCOUNT_CALL"))],
        "5 shares 4's arm"
    );
    attempt(&mut m, true, None);
    assert_eq!(
        attempt(&mut m, true, proof()),
        [open("OKAY", Some("LOGIN_UNKNOWN_ACCOUNT_PIN"))],
        "a success zeroed the count"
    );
}

/// One realm, `name`, as realmd lists it.
fn realm(name: &str) -> RealmInfo {
    RealmInfo {
        name: name.into(),
        address: "127.0.0.1:8085".into(),
        population: 1.0,
        characters: 0,
        realm_type: 0,
        flags: 0,
        category: 1,
        id: 1,
    }
}

/// A connect waiting on its list, nothing selected this process.
fn connecting() -> GlueMgr {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
    m
}

/// The realm the connect dialled, if any.
fn dialled(m: &GlueMgr) -> Option<&str> {
    m.park_out.iter().find_map(|r| match r {
        ParkRequest::Realm(RealmRequest::Enter { realm, .. }) => Some(realm.name.as_str()),
        _ => None,
    })
}

/// The `realmName` the manager wrote, if any.
fn realm_name_set(m: &GlueMgr) -> Option<&str> {
    m.outbox.iter().find_map(|o| match o {
        Outgoing::Cvar { name, value } if *name == crate::realm::CVAR_REALM_NAME => {
            Some(value.as_str())
        }
        _ => None,
    })
}

/// The run's own realm choice on the stock connect (#1433): `WOW_REALM` names a listed realm
/// that is up, ahead of `realmName`; an unattended run with nothing named takes the first realm
/// up with the most characters. Either is a selection: `realmName` is written and a realm is
/// chosen this session. A player's run with no `realmName` fails `REALM_LIST_REALM_NOT_FOUND`
/// into the list, and `realmName`'s own match writes nothing.
#[test]
fn the_runs_realm_choice_answers_the_stock_connect() {
    let mut down = realm("Down");
    down.flags = 0x02;
    let mut played = realm("Played");
    played.characters = 3;
    let list = || vec![down.clone(), realm("Alpha"), realm("Bravo"), played.clone()];
    let connect = |realm_name: &str, run: RunModeRealm| {
        let mut m = connecting();
        m.on_realm_list(list(), false, realm_name, &run);
        m
    };

    let m = connect("alpha", RunModeRealm::new(Some("bravo"), false));
    assert_eq!(dialled(&m), Some("Bravo"), "WOW_REALM outranks realmName");
    assert_eq!(realm_name_set(&m), Some("Bravo"));
    assert_eq!(m.realm_cells.chosen, Some(0));
    assert!(m.cells_moved, "the chosen cell reaches the VM");

    let m = connect("alpha", RunModeRealm::new(Some("Down"), true));
    assert_eq!(
        dialled(&m),
        Some("Alpha"),
        "a WOW_REALM that is down falls through to realmName"
    );
    assert_eq!(
        realm_name_set(&m),
        None,
        "realmName's own match writes nothing"
    );
    assert_eq!(m.realm_cells.chosen, None);

    let m = connect("", RunModeRealm::new(None, true));
    assert_eq!(dialled(&m), Some("Played"), "the unattended pick");
    assert_eq!(realm_name_set(&m), Some("Played"));
    assert_eq!(m.realm_cells.chosen, Some(0));

    let m = connect("Gone", RunModeRealm::default());
    assert_eq!(dialled(&m), None, "a player's run dials nothing");
    assert_eq!(realm_name_set(&m), None);
    assert!(m.op.done && !m.op.ok);
    assert_eq!(m.op.status, STATUS_REALM_LIST_REALM_NOT_FOUND);
    assert_eq!(m.realm_cells.chosen, None);

    let mut m = connecting();
    m.selected = Some(realm("Alpha"));
    m.on_realm_list(list(), false, "", &RunModeRealm::new(Some("Bravo"), true));
    assert_eq!(
        dialled(&m),
        Some("Alpha"),
        "the realm selected this process outranks the run's choice"
    );
    assert_eq!(realm_name_set(&m), None);
}

/// The world connect's failure arm: the status text, `OKAY_WITH_URL` with the URL key for the
/// five codes of `0x803740`, then the realm list over it (`CLOSE_STATUS_DIALOG` and the rebuild);
/// `AUTH_FAILED` instead goes from the character screen back to login.
#[test]
fn a_world_refusal_opens_its_status_and_url() {
    let connected = || {
        let mut m = fresh();
        m.state = ScreenState::Connect;
        m.holder = vec![realm("Fake")];
        m
    };
    let update = |key| Outgoing::Update {
        text: Text::Key(key),
        button: None,
    };
    let mut m = connected();
    m.on_failed(&failed(Some(LoginRefusal::World(0x1c))));
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            update("AUTH_BANNED"),
            Outgoing::Open {
                which: "OKAY_WITH_URL",
                text: Some(Text::Key("AUTH_BANNED")),
                data: Some("AUTH_BANNED_URL".into()),
            },
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild,
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = connected();
    m.on_failed(&failed(Some(LoginRefusal::World(0x0d))));
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            update("AUTH_FAILED"),
            open("OKAY", Some("AUTH_FAILED")),
            Outgoing::ScreenFrom {
                current: "charselect",
                name: "login"
            }
        ]
    );

    let mut m = connected();
    m.on_failed(&failed(None));
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            update("RESPONSE_FAILED_TO_CONNECT"),
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild,
        ]
    );
    assert!(
        m.park_out.is_empty(),
        "the held list is raised, not asked for"
    );

    // With no realm held the arm asks for the list (`0x46c06e` → `0x46b8d0` with 1).
    let mut m = connected();
    m.holder.clear();
    m.on_failed(&failed(None));
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            update("RESPONSE_FAILED_TO_CONNECT"),
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
            Outgoing::Teardown,
            open("CANCEL", Some("REALM_LIST_IN_PROGRESS")),
        ]
    );
    assert_eq!(m.state, ScreenState::RealmList);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// The world connect re-texts the dialog from its operation each frame: nothing while the connect
/// runs, `RESPONSE_CONNECTED` when it completes (`0x5aaa90`), nothing while the authentication runs,
/// then `AUTH_OK` and the character screen.
#[test]
fn the_world_connect_shows_each_completion() {
    let mut m = fresh();
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.on_logon_done();
    m.tick();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Connect);
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "the running connect's text is empty");
    m.on_stage(LoginStage::WorldConnected, true);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [Outgoing::Update {
            text: Text::Key("RESPONSE_CONNECTED"),
            button: None
        }]
    );
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(
        m.outbox.is_empty(),
        "the running authentication's text is empty"
    );
    m.on_world_authenticated(realm("Fake"), 0);
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("AUTH_OK"),
                button: None
            },
            Outgoing::Teardown,
            Outgoing::Screen("charselect")
        ]
    );
}

/// The authentication response ends the world connect (`0x5ab2b8` → `0x5aab80`): the status text,
/// state 0, the roster torn down (`0x46c014`) and the character screen up. A roster is no part of
/// it, and neither is one a request did not ask for.
#[test]
fn the_authentication_puts_the_character_screen_up() {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    let alpha = || vec![test_character(7, "Alpha")];
    m.on_roster(alpha(), RosterCause::Asked, 0);
    m.on_roster(alpha(), RosterCause::Unasked, 0);
    m.tick();
    settle(&mut m);
    assert!(
        m.outbox.is_empty() && m.state == ScreenState::Connect,
        "a roster does not complete the connect: {:?}",
        m.outbox
    );
    m.on_world_authenticated(realm("Fake"), 0);
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("AUTH_OK"),
                button: None,
            },
            Outgoing::Teardown,
            Outgoing::Screen("charselect"),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.connected);
    assert_eq!(m.selected.as_ref().map(|r| r.name.as_str()), Some("Fake"));
    assert!(m.roster.is_empty() && m.park_out.is_empty());
}

/// `GetCharacterListUpdate`'s host half (`0x46b880`): state 3, the `CHAR_LIST_RETRIEVING` dialog
/// and a `CMSG_CHAR_ENUM` on every call; the reply that was asked for completes the query and the
/// next tick closes the dialog and loads the roster (`0x46c084`-`0x46c094`).
#[test]
fn the_character_list_query_loads_the_roster_on_its_reply() {
    let done = [
        Outgoing::Update {
            text: Text::Key("CHAR_LIST_RETRIEVED"),
            button: None,
        },
        Outgoing::Close,
        Outgoing::Roster,
    ];
    let mut m = fresh();
    m.connected = true;
    for (id, name) in [(7, "Alpha"), (8, "Bravo")] {
        m.get_character_list();
        settle(&mut m);
        assert_eq!(m.state, ScreenState::CharList);
        assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_LIST_RETRIEVING"))]);
        assert!(matches!(
            m.park_out.as_slice(),
            [ParkRequest::Char(CharRequest::Enumerate)]
        ));
        m.park_out.clear();
        m.outbox.clear();
        m.tick();
        settle(&mut m);
        assert!(m.outbox.is_empty(), "a running query shows no text");
        // A roster nothing asked for is not this screen's.
        m.on_roster(vec![test_character(1, "Stray")], RosterCause::Unasked, 0);
        m.tick();
        settle(&mut m);
        assert!(m.outbox.is_empty());
        assert!(m.roster.iter().all(|c| c.name != "Stray"));
        m.on_roster(vec![test_character(id, name)], RosterCause::Asked, 0);
        m.tick();
        settle(&mut m);
        assert_eq!(m.outbox, done);
        assert_eq!(m.state, ScreenState::Idle);
        assert_eq!((m.roster[0].name.as_str(), m.characters), (name, 1));
        m.outbox.clear();
    }
}

/// A reply completes the character list query as `SetStatus` does (`0x5aa920`): a reply that
/// lands between the Cancel and the tick that takes it turns the cancel into a load, as the
/// reference's does. One that comes once the query is over (the realm list the cancel raised), or
/// to an operation that is not the query's (a realm change's connect), or from another link,
/// completes nothing.
#[test]
fn a_late_roster_reply_is_dropped_unless_it_lands_before_the_tick() {
    let late = || vec![test_character(9, "Late")];
    let mut m = fresh();
    m.connected = true;
    m.get_character_list();
    settle(&mut m);
    m.park_out.clear();
    m.status_dialog_click();
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::RealmList);
    m.outbox.clear();
    m.on_roster(late(), RosterCause::Asked, 0);
    m.tick();
    settle(&mut m);
    assert!(
        m.roster.is_empty(),
        "no roster after the tick took the cancel"
    );
    assert!(
        !m.outbox.iter().any(|o| matches!(o, Outgoing::Roster)),
        "{:?}",
        m.outbox
    );

    // A reply in the frame of the Cancel, before the tick takes it: `SetStatus` overwrites the
    // cancelled status, so the query succeeds and the roster loads (after the teardown the click
    // made).
    let mut m = fresh();
    m.connected = true;
    m.get_character_list();
    settle(&mut m);
    m.status_dialog_click();
    settle(&mut m);
    m.on_roster(late(), RosterCause::Asked, 0);
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.outbox.iter().any(|o| matches!(o, Outgoing::Roster)));
    assert_eq!(m.roster[0].name, "Late");

    // Deviation: the reference's handler completes whichever operation is current; a reply while
    // a realm change's connect is the operation completes nothing here.
    let mut m = fresh();
    m.connected = true;
    m.holder = vec![realm("Fake")];
    m.get_character_list();
    settle(&mut m);
    m.connect_to_realm("fake");
    settle(&mut m);
    m.reconnect();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Connect);
    m.on_roster(late(), RosterCause::Asked, 0);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.state,
        ScreenState::Connect,
        "the roster is not the connect's"
    );
    assert!(m.roster.is_empty());
    assert!(
        !m.op.done,
        "the connect is still waiting on its own answer: {:?}",
        m.op
    );

    // Another link's reply (the world session before a realm change) is not this link's.
    let mut m = fresh();
    m.connected = true;
    m.on_world_authenticated(realm("Fake"), 5);
    settle(&mut m);
    m.get_character_list();
    settle(&mut m);
    m.on_roster(late(), RosterCause::Asked, 4);
    m.tick();
    settle(&mut m);
    assert!(m.roster.is_empty() && !m.op.done);
    m.on_roster(late(), RosterCause::Asked, 5);
    assert!(m.op.done && m.op.ok);
}

/// A roster ask that failed on the stream completes the query `CHAR_LIST_FAILED`
/// (`0x5ab300`'s failure leg), which the tick opens as `OKAY`, instead of leaving the retrieving
/// dialog up; one of another link changes nothing.
#[test]
fn a_failed_roster_ask_opens_okay_with_char_list_failed() {
    let mut m = fresh();
    m.connected = true;
    m.on_world_authenticated(realm("Fake"), 3);
    settle(&mut m);
    m.get_character_list();
    settle(&mut m);
    m.outbox.clear();
    m.on_roster_failed(2, false);
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty() && !m.op.done, "another link's failure");
    m.on_roster_failed(3, false);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_LIST_FAILED"),
                button: None,
            },
            open("OKAY", Some("CHAR_LIST_FAILED")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// A reply that failed the list empties it (`0x5b4539`-`0x5b455d`) and completes the query
/// `CHAR_LIST_FAILED`; a failure on the stream reaches no such reply and leaves the last list.
#[test]
fn a_failed_character_list_empties_the_roster_and_opens_okay() {
    let asked = |emptied| {
        let mut m = fresh();
        m.connected = true;
        m.on_world_authenticated(realm("Fake"), 3);
        settle(&mut m);
        m.get_character_list();
        settle(&mut m);
        m.characters = 1;
        m.roster = vec![test_character(7, "Alpha")];
        m.on_roster_failed(3, emptied);
        m
    };
    let m = asked(false);
    assert_eq!((m.characters, m.roster.len()), (1, 1));
    let mut m = asked(true);
    assert_eq!((m.characters, m.roster.len()), (0, 0));
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_LIST_FAILED"),
                button: None,
            },
            open("OKAY", Some("CHAR_LIST_FAILED")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// With no world link `0x5aabb0` fails the query `RESPONSE_FAILED_TO_CONNECT` at once, and the
/// arm opens `OKAY` with that text (`0x46c173`) and goes to state 0.
#[test]
fn a_character_list_query_with_no_link_fails_okay() {
    let mut m = fresh();
    m.get_character_list();
    settle(&mut m);
    assert!(m.park_out.is_empty());
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("RESPONSE_FAILED_TO_CONNECT"),
                button: None,
            },
            open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// The dialog's Cancel in state 3 completes the query cancelled and tears the roster down
/// (`0x46b754`); the next tick tears it down again and raises the realm list
/// (`RequestRealmList(1)`, `0x46c069`-`0x46c073`).
#[test]
fn cancelling_the_character_list_raises_the_realm_list() {
    let mut m = fresh();
    m.connected = true;
    m.get_character_list();
    settle(&mut m);
    m.park_out.clear();
    m.outbox.clear();
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.outbox, [Outgoing::Teardown]);
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("RESPONSE_CANCELLED"),
                button: None,
            },
            Outgoing::Teardown,
            open("CANCEL", Some("REALM_LIST_IN_PROGRESS")),
        ]
    );
    assert_eq!(m.state, ScreenState::RealmList);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// Change Realm with the world up drops the session in the call, its flag down at once, and
/// leaves the screen state and the dialog to the drop's handler (`0x46b22b`-`0x46b241`), whose
/// connect then asks realmd behind the drop (`0x46c585`-`0x46c5bf`).
#[test]
fn change_realm_with_the_world_up_leaves_it_first() {
    let mut m = fresh();
    m.holder = vec![realm("Fake")];
    m.connected = true;
    m.connect_to_realm("fake");
    settle(&mut m);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Leave)]
    ));
    assert_eq!(m.state, ScreenState::Idle, "the call changes no state");
    assert!(m.outbox.is_empty(), "and opens no dialog");
    assert!(!m.connected);
    assert_eq!(m.selected.as_ref().map(|r| r.name.as_str()), Some("Fake"));
    m.reconnect();
    settle(&mut m);
    assert!(matches!(
        m.park_out.as_slice(),
        [
            ParkRequest::Realm(RealmRequest::Leave),
            ParkRequest::Realm(RealmRequest::Refresh)
        ]
    ));
    assert_eq!(m.state, ScreenState::Connect);
    assert_eq!(m.outbox, [open("CANCEL", Some("GAME_SERVER_LOGIN"))]);
    m.outbox.clear();
    m.reconnect();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "the handler's reconnect runs once");

    let mut m = fresh();
    m.holder = vec![realm("Fake")];
    m.connect_to_realm("Fake");
    settle(&mut m);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Refresh)]
    ));
}

/// The queue re-texts the dialog every frame while the world connect waits.
#[test]
fn the_queue_retexts_every_frame() {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.on_queued(Some(40), Some("Realm".into()), 1000);
    m.tick();
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(m.outbox, [Outgoing::Queue, Outgoing::Queue]);
}

/// The estimate is stored by the packets (`0x46aeda`, `0xb41df0`), counts down between them, and
/// the next connect clears it with the samples (`0x5aab45`).
#[test]
fn the_queue_estimate_stands_between_packets_and_a_connect_clears_it() {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    for (i, place) in (93..=100).rev().enumerate() {
        m.on_queued(Some(place), Some("Realm".into()), 1_000 + 10_000 * i as u32);
    }
    let last = 1_000 + 70_000;
    let shown = |m: &GlueMgr, now| {
        m.queue.text_by(now, Some("Realm"), |key| match key {
            "QUEUE_NAME_TIME_LEFT" => "%s %d %d".to_string(),
            other => other.to_string(),
        })
    };
    assert_eq!(shown(&m, last), "\nRealm 93 15", "after the blank line");
    assert_eq!(shown(&m, last + 300_000), "\nRealm 93 10");
    assert_eq!(
        shown(&m, last + 1_000_000),
        "\nQUEUE_NAME_TIME_LEFT_SECONDS",
        "past zero"
    );
    m.begin_connect();
    settle(&mut m);
    assert_eq!(
        shown(&m, last + 300_000),
        "QUEUE_NAME_TIME_LEFT_UNKNOWN",
        "a connect starts the queue over"
    );
}

/// `StatusDialogClick` by state (`0x46b7a8`): the logon is cancelled; the world connect completes
/// `RESPONSE_CANCELLED`, whose failure arm shows no dialog, drops the world attempt alone and
/// raises the realm list; a query is cancelled to state 0; idle does nothing.
#[test]
fn status_dialog_click_cancels_by_state() {
    let mut m = fresh();
    m.status_dialog_click();
    settle(&mut m);
    assert!(m.login_out.is_empty());
    m.state = ScreenState::Logon;
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::Abandon]));

    let mut m = fresh();
    m.holder = vec![realm("Fake")];
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
    m.status_dialog_click();
    settle(&mut m);
    assert!(m.login_out.is_empty(), "the logon stays up");
    assert_eq!(m.state, ScreenState::Connect, "the next tick takes it");
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Teardown,
            Outgoing::Update {
                text: Text::Key("RESPONSE_CANCELLED"),
                button: None
            },
            Outgoing::Teardown,
            Outgoing::Close,
            Outgoing::Rebuild
        ],
        "the click and the failure arm tear the roster down; no failure dialog for a cancel"
    );
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::CancelWorld]));
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = fresh();
    m.request_realm_list(false);
    settle(&mut m);
    assert_eq!(m.state, ScreenState::RealmList);
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "a cancelled query reports nothing");
}

/// `0x46b2e0` and state 6: the dialog and the `CMSG_CHAR_DELETE`, the dialog re-texted while the
/// reply is out; a success (`0x39`) fires `SELECT_FIRST_CHARACTER` and asks for the list
/// (`0x46c19d`-`0x46c1a7`), a failure opens `OKAY` with its status's text and goes to state 0
/// (`0x46c173`).
#[test]
fn a_delete_runs_state_6_to_the_list_or_to_okay() {
    let mut m = fresh();
    m.connected = true;
    m.delete_character(0x12);
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Delete);
    assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_DELETE_IN_PROGRESS"))]);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Delete(0x12))]
    ));
    m.park_out.clear();
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "no text while the reply is out");
    m.on_char_deleted(0x39);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_DELETE_SUCCESS"),
                button: None,
            },
            Outgoing::SelectFirst,
            open("CANCEL", Some("CHAR_LIST_RETRIEVING")),
        ]
    );
    assert_eq!(m.state, ScreenState::CharList);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Enumerate)]
    ));

    // vmangos refuses a guild master's delete with `CHAR_DELETE_FAILED` (0x3a).
    let mut m = fresh();
    m.connected = true;
    m.delete_character(0x12);
    settle(&mut m);
    m.outbox.clear();
    m.on_char_deleted(0x3a);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_DELETE_FAILED"),
                button: None,
            },
            open("OKAY", Some("CHAR_DELETE_FAILED")),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
}

/// With no link the delete fails `RESPONSE_FAILED_TO_CONNECT` at once (`0x5ab11e`) and sends
/// nothing; the dialog's button in state 6 cancels it to state 0 (`0x46b776`), and a reply that
/// lands after shows nothing.
#[test]
fn a_delete_with_no_link_fails_and_a_cancelled_one_shows_nothing() {
    let mut m = fresh();
    m.delete_character(0x12);
    settle(&mut m);
    assert!(m.park_out.is_empty());
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox.last(),
        Some(&open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")))
    );
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = fresh();
    m.connected = true;
    m.delete_character(0x12);
    settle(&mut m);
    m.outbox.clear();
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    m.on_char_deleted(0x39);
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty());
}

/// A create request with the name and the bytes as `CreateCharacter` reads them.
fn create_request(name: &str) -> benilla_ui::script::GlueCreateRequest {
    benilla_ui::script::GlueCreateRequest {
        name: name.into(),
        race: 2,
        class: 3,
        sex: 1,
        skin: 4,
        face: 5,
        hair_style: 6,
        hair_color: 7,
        facial_hair: 0,
    }
}

/// `0x46b290` and state 5: the dialog and the `CMSG_CHAR_CREATE`, the dialog re-texted once the
/// reply is in; a success (`0x2e`) goes to state 0, closes the dialog, fires
/// `SELECT_LAST_CHARACTER` and puts `charselect` up (`0x46c11e`-`0x46c13d`), a failure opens
/// `OKAY` with its status's text and goes to state 0 (`0x46c118` → `0x46c177`).
#[test]
fn a_create_runs_state_5_to_the_select_screen_or_to_okay() {
    let mut m = fresh();
    m.connected = true;
    m.create_character(create_request("Newbie"));
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Create);
    assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_CREATE_IN_PROGRESS"))]);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Create(r))]
            if r.name == "Newbie"
                && (r.race, r.class, r.gender, r.skin, r.face) == (2, 3, 1, 4, 5)
                && (r.hair_style, r.hair_color, r.facial_hair) == (6, 7, 0)
    ));
    m.park_out.clear();
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "no text while the reply is out");
    // Another operation's reply is not the create's.
    m.on_char_deleted(0x39);
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty());
    m.on_char_created(0x2e);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            Outgoing::Update {
                text: Text::Key("CHAR_CREATE_SUCCESS"),
                button: None,
            },
            Outgoing::Close,
            Outgoing::SelectLast,
            Outgoing::Screen("charselect"),
        ]
    );
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.park_out.is_empty(), "the screen asks for the list itself");

    // vmangos's taken name, `CHAR_CREATE_NAME_IN_USE` (0x31), and a name it refuses, by its
    // own `CHAR_NAME_*` code.
    for (code, key) in [
        (0x31, "CHAR_CREATE_NAME_IN_USE"),
        (0x30, "CHAR_CREATE_FAILED"),
        (0x4e, "CHAR_NAME_THREE_CONSECUTIVE"),
    ] {
        let mut m = fresh();
        m.connected = true;
        m.create_character(create_request("Newbie"));
        settle(&mut m);
        m.outbox.clear();
        m.on_char_created(code);
        m.tick();
        settle(&mut m);
        assert_eq!(
            m.outbox,
            [
                Outgoing::Update {
                    text: Text::Key(key),
                    button: None,
                },
                open("OKAY", Some(key)),
            ],
            "{code:#x}"
        );
        assert_eq!(m.state, ScreenState::Idle);
    }
}

/// With no link the create fails `RESPONSE_FAILED_TO_CONNECT` at once (`0x5aac72`) and sends
/// nothing; the dialog's button in state 5 cancels it to state 0 (`0x46b776`), and a reply that
/// lands after shows nothing.
#[test]
fn a_create_with_no_link_fails_and_a_cancelled_one_shows_nothing() {
    let mut m = fresh();
    m.create_character(create_request("Newbie"));
    settle(&mut m);
    assert!(m.park_out.is_empty());
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox.last(),
        Some(&open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT")))
    );
    assert_eq!(m.state, ScreenState::Idle);

    let mut m = fresh();
    m.connected = true;
    m.create_character(create_request("Newbie"));
    settle(&mut m);
    m.outbox.clear();
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    m.on_char_created(0x2e);
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty());
}

/// State 7: the dialog and the `CMSG_CHAR_RENAME` (`0x46b39b`), sent only on a live link; no
/// frame arm; the button goes to state 0 and sends nothing (`0x46b79d`).
#[test]
fn a_rename_takes_state_7_which_only_its_button_leaves() {
    let mut m = fresh();
    m.connected = true;
    m.rename_character(0x12, "Newname".into());
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Rename);
    assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_RENAME_IN_PROGRESS"))]);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Rename { guid: 0x12, name })] if name == "Newname"
    ));
    m.outbox.clear();
    m.park_out.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty() && m.park_out.is_empty());
    assert_eq!(m.state, ScreenState::Rename);
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.outbox.is_empty() && m.park_out.is_empty());

    let mut m = fresh();
    m.rename_character(0x12, "Newname".into());
    settle(&mut m);
    assert!(m.park_out.is_empty(), "no link, nothing sent");
}

/// `0x46b440`: `CLOSE_STATUS_DIALOG` first, then 0 renames by the reply's guid, `0x31` is
/// `CHAR_CREATE_NAME_IN_USE`, anything else `CHAR_RENAME_FAILED`; the state stays.
#[test]
fn the_rename_reply_closes_the_dialog_then_renames_or_asks_again() {
    let mut m = fresh();
    m.state = ScreenState::Rename;
    for (result, renamed, then) in [
        (
            0,
            Some((0x12, "Newname".to_string())),
            Outgoing::Renamed {
                guid: 0x12,
                name: "Newname".into(),
            },
        ),
        (
            0,
            None,
            Outgoing::Renamed {
                guid: 0,
                name: String::new(),
            },
        ),
        (0x31, None, Outgoing::ForceRename("CHAR_CREATE_NAME_IN_USE")),
        (0x2f, None, Outgoing::ForceRename("CHAR_RENAME_FAILED")),
        (0x4b, None, Outgoing::ForceRename("CHAR_RENAME_FAILED")),
    ] {
        m.outbox.clear();
        m.on_char_renamed(result, renamed);
        assert_eq!(m.outbox, [Outgoing::Close, then], "{result:#x}");
        assert_eq!(m.state, ScreenState::Rename);
    }
}

/// A session that is over fires `DISCONNECTED_FROM_SERVER`; an unattended reconnect does not; in
/// the world connect, a completed failed operation opens `OKAY` with its text instead
/// (`0x46c671`-`0x46c68f`), and a running one still fires the event.
#[test]
fn a_lost_session_fires_disconnected() {
    let mut m = fresh();
    m.on_disconnected(SessionEnd::Lost, false);
    assert!(m.outbox.is_empty());
    m.on_disconnected(SessionEnd::Lost, true);
    assert_eq!(m.outbox, [Outgoing::Disconnected]);

    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
    m.on_disconnected(SessionEnd::Lost, true);
    assert_eq!(m.outbox, [Outgoing::Disconnected]);

    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.op.complete(false, STATUS_FAILED_TO_CONNECT);
    m.on_disconnected(SessionEnd::Lost, true);
    assert_eq!(m.outbox, [open("OKAY", Some("RESPONSE_FAILED_TO_CONNECT"))]);
    assert_eq!(m.state, ScreenState::Idle);
}

/// A logout or a refused login keeps the world link (`0x5aaeb0`, `0x5aad70`), so the character
/// screen that comes back up finds it connected (`0x46d380`) and its `GetCharacterListUpdate`
/// sends the roster ask on it (`0x46b880` → `0x5aabb0`), with no dialog of a disconnect.
#[test]
fn a_logout_keeps_the_link_for_the_screens_roster_ask() {
    let mut m = fresh();
    m.connected = true;
    m.on_disconnected(SessionEnd::LoggedOut, false);
    assert!(m.connected, "the link is kept");
    assert!(m.outbox.is_empty());
    m.get_character_list();
    settle(&mut m);
    let (_, park) = m.take_asks();
    assert!(
        matches!(park[..], [ParkRequest::Char(CharRequest::Enumerate)]),
        "the ask goes out on the link"
    );
    assert!(!m.op.done, "and waits for its reply");
}

/// The manager on the character screen: a realm selected this process and the world link up.
fn on_select() -> GlueMgr {
    let mut m = fresh();
    m.selected = Some(realm("Alpha"));
    m.connected = true;
    m
}

/// Nothing `EnterWorld` does: no state, no dialog, no event, no ask, no `lastCharacterIndex`.
fn nothing_done(m: &GlueMgr) -> bool {
    m.state == ScreenState::Idle
        && m.outbox.is_empty()
        && m.park_out.is_empty()
        && m.last_character.is_none()
}

/// `EnterWorld` returns having done nothing with no realm selected this process (`0x5ab9a0` at
/// `0x46b506`) or no world link (`[svc+0x1b00]`, `0x46b56c`), whatever the record's flags.
#[test]
fn enter_world_without_a_realm_or_a_link_does_nothing() {
    for (realm, link) in [(false, true), (true, false), (false, false)] {
        for flags in [0, 0x4, 0x4000] {
            let mut m = on_select();
            if !realm {
                m.selected = None;
            }
            m.connected = link;
            m.enter_world(1, 0x12, flags);
            settle(&mut m);
            assert!(
                nothing_done(&m),
                "realm {realm}, link {link}, flags {flags:#x}"
            );
        }
    }
}

/// A record locked for a transfer (`+0xfc` bit `0x4`, `0x46b57e`) opens `OKAY` with status
/// `0x44`'s text and goes no further: nothing sent, no `lastCharacterIndex`, the state as it was.
/// The test comes before the rename flag's.
#[test]
fn enter_world_on_a_character_locked_for_transfer_opens_okay() {
    for flags in [0x4, 0x4004] {
        let mut m = on_select();
        m.enter_world(1, 0x12, flags);
        settle(&mut m);
        assert_eq!(
            m.outbox,
            [open("OKAY", Some("CHAR_LOGIN_LOCKED_FOR_TRANSFER"))],
            "{flags:#x}"
        );
        assert_eq!(m.state, ScreenState::Idle);
        assert!(m.park_out.is_empty() && m.last_character.is_none());
    }
}

/// A record flagged for a rename (`0x4000`, `0x46b5b1`) fires `FORCE_RENAME_CHARACTER` with
/// `CHAR_RENAME_DESCRIPTION` (`0x46b5c2`) and goes no further.
#[test]
fn enter_world_on_a_character_flagged_for_rename_asks_for_a_name() {
    let mut m = on_select();
    m.enter_world(1, 0x12, 0x4000 | 0x2000);
    settle(&mut m);
    assert_eq!(m.outbox, [Outgoing::ForceRename("CHAR_RENAME_DESCRIPTION")]);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.park_out.is_empty() && m.last_character.is_none());
}

/// Past the guards: `lastCharacterIndex` takes the index (`0x46b5fa`), the state goes to 8
/// (`0x46b711`) and the pick goes out behind the asks made before it. Every call repoints the
/// record the first frame of state 8 stashes the login's guid from (`0x46c1d6`-`0x46c1e6`), so the
/// last call of the frame wins both the index and the pick; once the pick has left, a call writes
/// the index and picks nothing (`0x46c272` sends once). The dialog's button in state 8 cancels
/// to state 0 (`0x46b776`).
#[test]
fn enter_world_writes_the_index_and_picks_in_state_8() {
    let mut m = on_select();
    m.get_character_list();
    settle(&mut m);
    m.outbox.clear();
    m.state = ScreenState::Idle;
    m.enter_world(2, 0x13, 0x2000);
    settle(&mut m);
    assert_eq!(m.state, ScreenState::EnterWorld);
    assert_eq!(m.last_character, Some(2));
    assert_eq!(
        m.outbox,
        [Outgoing::Cvar {
            name: "lastCharacterIndex",
            value: "2".into()
        }],
        "the CVar in the call (`0x46b5fa`), and no dialog of its own"
    );
    m.outbox.clear();
    assert!(matches!(
        m.park_out.as_slice(),
        [
            ParkRequest::Char(CharRequest::Enumerate),
            ParkRequest::Char(CharRequest::Enter(0x13))
        ]
    ));
    // A second call in the same frame: the last record wins both.
    m.enter_world(1, 0x12, 0);
    settle(&mut m);
    assert_eq!(m.last_character, Some(1));
    assert!(matches!(
        m.park_out.as_slice(),
        [
            ParkRequest::Char(CharRequest::Enumerate),
            ParkRequest::Char(CharRequest::Enter(0x12))
        ]
    ));
    // The frame's asks leave.
    m.park_out.clear();
    m.last_character = None;
    m.enter_world(0, 0x11, 0);
    settle(&mut m);
    assert_eq!(m.last_character, Some(0));
    assert!(m.park_out.is_empty(), "one login per entry");
    m.outbox.clear();
    m.tick();
    settle(&mut m);
    assert!(m.outbox.is_empty(), "no frame arm for state 8 here");
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(m.park_out.is_empty());
}

/// `GetStatus` (`0x5aa960`) formats a status past the 83-row table (`0x5aa99d`) as `"(%i)"`
/// (`0x85d5b0`), where the last row, 0x52, still reads its key.
#[test]
fn a_world_status_past_the_table_reads_its_number() {
    let refused = |code| {
        let mut m = fresh();
        m.state = ScreenState::Connect;
        m.holder = vec![realm("Fake")];
        m.on_failed(&failed(Some(LoginRefusal::World(code))));
        m.tick();
        settle(&mut m);
        m.outbox
    };
    for (code, text) in [(0xc8u8, "(200)"), (0x53, "(83)"), (0xff, "(255)")] {
        assert_eq!(
            refused(code),
            [
                Outgoing::Update {
                    text: Text::Raw(text.into()),
                    button: None,
                },
                Outgoing::Open {
                    which: "OKAY",
                    text: Some(Text::Raw(text.into())),
                    data: None,
                },
                Outgoing::Teardown,
                Outgoing::Close,
                Outgoing::Rebuild,
            ],
            "status {code:#x}"
        );
    }
    assert_eq!(
        status_text(0x52).0,
        Text::Key(GLUE_STATUS_KEYS[0x52]),
        "the last row is still a key"
    );
}

/// `SMSG_CHARACTER_LOGIN_FAILED`'s byte through `0x5aad70`'s table (`0x5aae08`): 1 to 6 onto
/// `0x3e 0x3f 0x40 0x42 0x43 0x44`, everything else `CHAR_LOGIN_FAILED`.
#[test]
fn a_refused_login_maps_its_byte_through_the_references_table() {
    let got: Vec<&str> = [0u8, 1, 2, 3, 4, 5, 6, 7, 0x41, 0xff]
        .into_iter()
        .map(|b| GLUE_STATUS_KEYS[usize::from(char_login_status(b))])
        .collect();
    assert_eq!(
        got,
        [
            "CHAR_LOGIN_FAILED",
            "CHAR_LOGIN_NO_WORLD",
            "CHAR_LOGIN_DUPLICATE_CHARACTER",
            "CHAR_LOGIN_NO_INSTANCES",
            "CHAR_LOGIN_DISABLED",
            "CHAR_LOGIN_NO_CHARACTER",
            "CHAR_LOGIN_LOCKED_FOR_TRANSFER",
            "CHAR_LOGIN_FAILED",
            "CHAR_LOGIN_FAILED",
            "CHAR_LOGIN_FAILED",
        ]
    );
}

/// The rebuild a refusal comes back to is in state 9 (`0x402075`), where the screen's list ask
/// returns before anything (`0x46b880`); every frame of state 9 opens `OKAY` with the refusal's
/// text (`0x46c283`); the button goes to state 0 and asks for the list on the link (`0x46b767`).
#[test]
fn a_refused_login_takes_state_9_until_its_dialogs_button() {
    let mut m = on_select();
    m.enter_world(1, 0x12, 0);
    settle(&mut m);
    m.park_out.clear();
    m.outbox.clear();
    m.on_char_login_failed(1);
    assert_eq!(m.state, ScreenState::EnterWorld, "the rebuild sets it");
    m.state = ScreenState::Idle;
    m.take_refusal();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::LoginRefused);
    m.get_character_list();
    settle(&mut m);
    assert!(
        m.outbox.is_empty() && m.park_out.is_empty(),
        "no ask in state 9"
    );
    m.tick();
    settle(&mut m);
    m.tick();
    settle(&mut m);
    assert_eq!(
        m.outbox,
        [
            open("OKAY", Some("CHAR_LOGIN_NO_WORLD")),
            open("OKAY", Some("CHAR_LOGIN_NO_WORLD"))
        ]
    );
    m.outbox.clear();
    m.status_dialog_click();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::CharList);
    assert_eq!(m.outbox, [open("CANCEL", Some("CHAR_LIST_RETRIEVING"))]);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Enumerate)]
    ));
    m.take_refusal();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::CharList, "a refusal is taken once");

    // A session lost before the rebuild leaves no refusal for the next glue.
    let mut m = on_select();
    m.on_char_login_failed(6);
    m.on_disconnected(SessionEnd::Lost, true);
    m.take_refusal();
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
}

// ── The verbs run inside their call ─────────────────────────────────────────────────────────────

/// A bare glue VM seated with `shared` as its host, with the strings the manager's dialogs name
/// and a listener that logs each event the verbs raise as `"EVENT arg1 arg2"` into `HEARD`.
fn seated(shared: &SharedGlueMgr) -> UiScript {
    let mut s = UiScript::new_glue().unwrap();
    s.set_glue_host(shared.host());
    s.run(
        "LOGIN_ENTER_NAME = 'Enter your account name' \
         CHAR_LIST_RETRIEVING = 'Retrieving character list' \
         CHAR_DELETE_IN_PROGRESS = 'Deleting character' \
         CHAR_RENAME_IN_PROGRESS = 'Renaming character' \
         REALM_LIST_IN_PROGRESS = 'Retrieving realm list' \
         GAME_SERVER_LOGIN = 'Connecting' \
         CHAR_LOGIN_LOCKED_FOR_TRANSFER = 'Locked' \
         HEARD = {} local f = CreateFrame('Frame') \
         for _, e in ipairs({'OPEN_STATUS_DIALOG', 'UPDATE_SELECTED_CHARACTER', \
             'CHARACTER_LIST_UPDATE', 'FORCE_RENAME_CHARACTER'}) do f:RegisterEvent(e) end \
         f:SetScript('OnEvent', function() \
           table.insert(HEARD, event .. ' ' .. tostring(arg1) .. ' ' .. tostring(arg2)) end)",
    )
    .unwrap();
    s
}

/// What `chunk` raised, read by the chunk's own last line: inside the verb's call, before any
/// frame of the manager.
fn heard_in(s: &UiScript, chunk: &str) -> Vec<String> {
    s.eval(&format!("HEARD = {{}} {chunk} return HEARD"))
        .unwrap()
}

/// One roster record with `guid` and `flags`.
fn record(guid: u64, flags: u32) -> GlueCharacter {
    GlueCharacter {
        guid,
        name: "Alpha".into(),
        race: String::new(),
        class: String::new(),
        level: 1,
        zone: None,
        file_string: String::new(),
        gender: 0,
        flags,
        model: false,
    }
}

/// `DefaultServerLogin` (`0x46d160` → `0x46afb0`): an empty box's `OKAY`, or state 1 and the
/// `CANCEL` dialog with no text (`0x46b028`-`0x46b04d`), before the call returns; the logon is the
/// frame's to send.
#[test]
fn default_server_login_opens_its_dialog_in_the_call() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    s.set_glue_notice(GlueNotice::Tos, NoticeState::from_cvar("1"));
    s.set_glue_notice(GlueNotice::Eula, NoticeState::from_cvar("1"));
    assert_eq!(
        heard_in(&s, "DefaultServerLogin('', 'b')"),
        ["OPEN_STATUS_DIALOG OKAY Enter your account name"]
    );
    assert_eq!(
        heard_in(&s, "DefaultServerLogin('a', 'b')"),
        ["OPEN_STATUS_DIALOG CANCEL nil"]
    );
    let m = shared.get();
    assert_eq!(m.state, ScreenState::Logon);
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::Submit { .. }]));
}

/// `StatusDialogClick` (`0x46d270` → `0x46b720`): in state 9 the list is asked again
/// (`0x46b767` → `0x46b880`), state 3 and its dialog in the call; in state 2 the operation is
/// cancelled and the roster torn down (`0x46b754` → `0x472580`), its two events in the call.
#[test]
fn status_dialog_click_runs_its_state_arm_in_the_call() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    {
        let mut m = shared.get_mut();
        m.connected = true;
        m.state = ScreenState::LoginRefused;
    }
    assert_eq!(
        heard_in(&s, "StatusDialogClick()"),
        ["OPEN_STATUS_DIALOG CANCEL Retrieving character list"]
    );
    {
        let mut m = shared.get_mut();
        assert_eq!(m.state, ScreenState::CharList);
        assert!(matches!(
            m.park_out.as_slice(),
            [ParkRequest::Char(CharRequest::Enumerate)]
        ));
        m.park_out.clear();
        m.state = ScreenState::Connect;
        m.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
    }
    assert_eq!(
        heard_in(&s, "StatusDialogClick()"),
        [
            "UPDATE_SELECTED_CHARACTER 1 nil",
            "CHARACTER_LIST_UPDATE nil nil"
        ]
    );
    assert_eq!(shared.get().op.status, STATUS_CANCELLED);
}

/// `GetCharacterListUpdate` (`0x473270` → `0x4723d0` → `0x46b880`): state 3 and the
/// `CHAR_LIST_RETRIEVING` dialog in the call; in state 9 nothing (`0x46b887`).
#[test]
fn get_character_list_update_opens_its_dialog_in_the_call() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    shared.get_mut().connected = true;
    assert_eq!(
        heard_in(&s, "GetCharacterListUpdate()"),
        ["OPEN_STATUS_DIALOG CANCEL Retrieving character list"]
    );
    assert_eq!(shared.get().state, ScreenState::CharList);
    shared.get_mut().state = ScreenState::LoginRefused;
    assert!(heard_in(&s, "GetCharacterListUpdate()").is_empty());
    assert_eq!(shared.get().state, ScreenState::LoginRefused);
}

/// `DeleteCharacter` (`0x4734c0` → `0x46b2e0`): state 6 and the `CHAR_DELETE_IN_PROGRESS`
/// dialog in the call, the `CMSG_CHAR_DELETE` the frame's to send.
#[test]
fn delete_character_opens_its_dialog_in_the_call() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    shared.get_mut().connected = true;
    s.load_glue_roster(vec![record(2, 0)]);
    assert_eq!(
        heard_in(&s, "DeleteCharacter(1)"),
        ["OPEN_STATUS_DIALOG CANCEL Deleting character"]
    );
    let m = shared.get();
    assert_eq!(m.state, ScreenState::Delete);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Delete(2))]
    ));
}

/// `RenameCharacter` (`0x473520` → `0x46b340`): a passing name's state 7 and
/// `CHAR_RENAME_IN_PROGRESS` dialog in the call (`0x46b39b`-`0x46b3c0`), before the verb answers 1.
#[test]
fn rename_character_opens_its_dialog_in_the_call() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    shared.get_mut().connected = true;
    s.load_glue_roster(vec![record(2, benilla_protocol::CHARACTER_FLAG_RENAME)]);
    assert_eq!(
        heard_in(
            &s,
            "local answer = RenameCharacter(1, 'Newname') \
             table.insert(HEARD, 'answer ' .. tostring(answer))"
        ),
        ["OPEN_STATUS_DIALOG CANCEL Renaming character", "answer 1"]
    );
    assert_eq!(shared.get().state, ScreenState::Rename);
}

/// `RequestRealmList(1)` (`0x46ecf0` → `0x46b8d0`): state 4 and its dialog in the call;
/// `CancelRealmListQuery` (`0x46b7e0`) takes state 4 to 0 in its.
#[test]
fn the_realm_list_query_and_its_cancel_run_in_the_call() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    assert_eq!(
        heard_in(&s, "RequestRealmList(1)"),
        ["OPEN_STATUS_DIALOG CANCEL Retrieving realm list"]
    );
    assert_eq!(shared.get().state, ScreenState::RealmList);
    assert!(
        heard_in(&s, "RequestRealmList()").is_empty(),
        "no flag, no dialog"
    );
    s.run("CancelRealmListQuery()").unwrap();
    assert_eq!(shared.get().state, ScreenState::Idle);
}

/// `ChangeRealm` (`0x46f0e0` → `0x46b210`): with no world link, state 2 and `GAME_SERVER_LOGIN`
/// in the call (`0x46b250`-`0x46b26c`); with one, the call drops it, so `IsConnectedToServer`
/// straight after reads nil, and changes no state and opens no dialog (`0x46b22b`-`0x46b241`).
#[test]
fn change_realm_runs_its_half_in_the_call() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    s.register_cvars([(crate::realm::CVAR_REALM_NAME, "")]);
    let (categories, types) = crate::realm::RealmTables::us_client().glue_setup();
    s.set_glue_realm_setup(categories, types);
    s.set_glue_realms(vec![glue_realm(&realm("Fake"))]);
    shared.get_mut().holder = vec![realm("Fake")];
    s.rebuild_glue_realms();
    assert_eq!(
        heard_in(&s, "ChangeRealm(1, 1)"),
        ["OPEN_STATUS_DIALOG CANCEL Connecting"]
    );
    assert_eq!(shared.get().state, ScreenState::Connect);

    {
        let mut m = shared.get_mut();
        m.state = ScreenState::Idle;
        m.connected = true;
        m.park_out.clear();
    }
    assert_eq!(
        heard_in(
            &s,
            "ChangeRealm(1, 1) table.insert(HEARD, 'link ' .. tostring(IsConnectedToServer()))"
        ),
        ["link nil"]
    );
    let m = shared.get();
    assert_eq!(m.state, ScreenState::Idle);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Realm(RealmRequest::Leave)]
    ));
}

/// `EnterWorld` (`0x46d3c0` → `0x46b500`): a locked record's `OKAY` (`0x46b5a5`) and a rename's
/// `FORCE_RENAME_CHARACTER` (`0x46b5c2`) fire in the call; a clean one takes state 8 in it.
#[test]
fn enter_world_runs_its_arms_in_the_call() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    {
        let mut m = shared.get_mut();
        m.connected = true;
        m.selected = Some(realm("Fake"));
    }
    for (flags, want) in [
        (0x4, "OPEN_STATUS_DIALOG OKAY Locked"),
        (
            benilla_protocol::CHARACTER_FLAG_RENAME,
            "FORCE_RENAME_CHARACTER CHAR_RENAME_DESCRIPTION nil",
        ),
    ] {
        s.load_glue_roster(vec![record(2, flags)]);
        assert_eq!(heard_in(&s, "EnterWorld()"), [want]);
        assert_eq!(shared.get().state, ScreenState::Idle);
    }
    // `lastCharacterIndex` is written in the call (`0x46b5fa`): the selection's 0-based index.
    s.register_cvars([(crate::CVAR_LAST_CHARACTER, "0")]);
    s.load_glue_roster(vec![record(2, 0), record(3, 0)]);
    s.run("SelectCharacter(2)").unwrap();
    assert!(heard_in(&s, "EnterWorld()").is_empty());
    assert_eq!(
        s.cvar(crate::CVAR_LAST_CHARACTER).as_deref(),
        Some("1"),
        "no frame has run"
    );
    assert_eq!(shared.get().state, ScreenState::EnterWorld);
}

/// `DisconnectFromServer` (`0x46d340`): the link's flag is down in the call (`0x5ab1a8`), so
/// `IsConnectedToServer` straight after reads nil; `QuitGame` and `RealmListDialogCancelled` leave
/// their asks in theirs.
#[test]
fn the_link_verbs_run_in_the_call() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    shared.get_mut().connected = true;
    assert_eq!(
        s.eval::<(Option<i64>, Option<i64>)>(
            "local before = IsConnectedToServer() DisconnectFromServer() \
             return before, IsConnectedToServer()"
        )
        .unwrap(),
        (Some(1), None)
    );
    s.run("QuitGame() SetCurrentScreen('login') RealmListDialogCancelled()")
        .unwrap();
    assert!(matches!(
        shared.get().login_out.as_slice(),
        [GlueLogin::Disconnect, GlueLogin::Quit, GlueLogin::Abandon]
    ));
}

/// `PatchDownloadCancel` with no download (`0x474710`): the logon cancelled, the screen state 0
/// and the `login` screen up, with no dialog. `PatchDownloadApply` with no `wow-patch.mpq`
/// (`0x4749f0` → `FailPatch(4, 0)`, `0x474ab0`) does the same and opens the `OKAY` dialog with
/// `PATCH_FAILED_MESSAGE`.
#[test]
fn the_patch_verbs_return_to_the_login_screen_and_apply_fails_with_the_message() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    s.run(
        "PATCH_FAILED_MESSAGE = 'Patch failed' SCREENS = {} \
         local g = CreateFrame('Frame') g:RegisterEvent('SET_GLUE_SCREEN') \
         g:SetScript('OnEvent', function() table.insert(SCREENS, arg1) end)",
    )
    .unwrap();
    shared.get_mut().state = ScreenState::Connect;
    let seen = heard_in(&s, "PatchDownloadCancel()");
    assert!(seen.is_empty(), "no dialog: {seen:?}");
    assert_eq!(s.eval::<Vec<String>>("return SCREENS").unwrap(), ["login"]);
    assert_eq!(shared.get().state, ScreenState::Idle);
    assert!(matches!(
        shared.get().login_out.as_slice(),
        [GlueLogin::Abandon]
    ));

    shared.get_mut().state = ScreenState::Logon;
    let seen = heard_in(&s, "PatchDownloadApply()");
    assert_eq!(seen, ["OPEN_STATUS_DIALOG OKAY Patch failed"]);
    assert_eq!(
        s.eval::<Vec<String>>("return SCREENS").unwrap(),
        ["login", "login"]
    );
    assert_eq!(shared.get().state, ScreenState::Idle);
    assert!(matches!(
        shared.get().login_out.as_slice(),
        [GlueLogin::Abandon, GlueLogin::Abandon]
    ));
}

/// `SurveyNotificationDone` (`0x46ddd0` → EndSurvey `0x473e30`) reports the login authenticated
/// (`0x473ef5`): with a logon on the screen the cells move to `LOGIN_AUTHENTICATED` and the final
/// latch arms; at the idle login screen nothing moves.
#[test]
fn the_survey_verb_authenticates_a_logon_on_the_screen_only() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    s.run("SurveyNotificationDone(1)").unwrap();
    assert!(!shared.get().auth_final);
    assert_ne!(shared.get().cells.state, LOGIN_AUTHENTICATED);
    shared.get_mut().state = ScreenState::Logon;
    s.run("SurveyNotificationDone()").unwrap();
    assert!(shared.get().auth_final);
    assert_eq!(shared.get().cells.state, LOGIN_AUTHENTICATED);
}

/// A handler inside a verb's fan-out that calls another verb runs that verb's call there, and the
/// first verb's operation begins only after its dialog's handlers have run (`0x46b8b7` after the
/// signal at `0x46b8af`): the `CANCEL` dialog's button pressed from its own `OPEN_STATUS_DIALOG`
/// handler cancels the operation before it and tears the roster down (`0x46b754`), and the list
/// query then begins and is asked, not cancelled.
#[test]
fn a_verb_called_inside_another_verbs_fan_out_acts_before_its_operation_begins() {
    let shared = SharedGlueMgr::default();
    let s = seated(&shared);
    {
        let mut m = shared.get_mut();
        m.connected = true;
        m.op = Operation::begin(OpKind::Delete, STATUS_CHAR_DELETE_IN_PROGRESS);
    }
    s.run(
        "local pressed = false local f = CreateFrame('Frame') \
         f:RegisterEvent('OPEN_STATUS_DIALOG') \
         f:SetScript('OnEvent', function() \
           if arg1 == 'CANCEL' and not pressed then pressed = true StatusDialogClick() end end)",
    )
    .unwrap();
    // The nested events run inside `OPEN_STATUS_DIALOG`'s dispatch, whose `arg1` and `arg2` stand
    // where a nested event has fewer: `0x704f10` sets only the arguments it is given
    // (`0x705045`-`0x70508d`) and restores them after the call (`0x7051fc`-).
    assert_eq!(
        heard_in(&s, "GetCharacterListUpdate()"),
        [
            "OPEN_STATUS_DIALOG CANCEL Retrieving character list",
            "UPDATE_SELECTED_CHARACTER 1 Retrieving character list",
            "CHARACTER_LIST_UPDATE CANCEL Retrieving character list"
        ]
    );
    let m = shared.get();
    assert_eq!(m.state, ScreenState::CharList);
    assert_eq!(m.op.kind, OpKind::CharList);
    assert!(!m.op.done, "the query began after the press: {:?}", m.op);
    assert!(matches!(
        m.park_out.as_slice(),
        [ParkRequest::Char(CharRequest::Enumerate)]
    ));
    assert!(m.resumes.is_empty(), "every step ran once");
}

/// `GetServerName` (`0x46d280`) through the seated manager: the `realmName` CVar's text as it
/// stands, and the PvP and RP of the realm selected this process, link or no link
/// (`0x5ab9a0`, the `Cfg_Configs` walk at `0x46d2a5`-`0x46d30d`).
#[test]
fn get_server_name_reads_the_cvar_and_the_selected_realm_with_no_link() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    s.register_cvars([(crate::realm::CVAR_REALM_NAME, "aLPHA")]);
    let (categories, types) = crate::realm::RealmTables::us_client().glue_setup();
    s.set_glue_realm_setup(categories, types);
    let read = |s: &UiScript| {
        s.eval::<(String, Option<i64>, Option<i64>)>("return GetServerName()")
            .unwrap()
    };
    assert_eq!(
        read(&s),
        ("aLPHA".to_string(), None, None),
        "nothing selected"
    );
    let mut pvp = realm("Alpha");
    pvp.realm_type = 1;
    shared.get_mut().selected = Some(pvp);
    assert!(!shared.get().connected);
    assert_eq!(read(&s), ("aLPHA".to_string(), Some(1), None));
    // With the link up the name is still the CVar's, in its own case, not the realm record's.
    shared.get_mut().connected = true;
    assert_eq!(read(&s), ("aLPHA".to_string(), Some(1), None));
    s.set_cvar_host(crate::realm::CVAR_REALM_NAME, "Bravo");
    assert_eq!(read(&s).0, "Bravo", "read as it stands, no frame between");
}

/// `DisconnectFromServer` with no world link only cancels the logon (`0x46d34d` past the drop):
/// a connect in flight keeps its state and its operation.
#[test]
fn disconnect_with_no_link_leaves_the_connect_in_flight() {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
    m.disconnect_from_server();
    assert_eq!(m.state, ScreenState::Connect);
    assert_eq!(m.op.kind, OpKind::Connect);
    assert!(!m.op.done);
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::Disconnect]));
}

/// The frame's arm through the seated VM: its signals fired and its steps run in order.
fn frame(shared: &SharedGlueMgr, s: &mut UiScript) {
    shared.get_mut().tick();
    let names = RosterNames {
        areas: None,
        create: None,
        classes: None,
        creatures: None,
    };
    shared.flush_with(s, 0, &names, &mut |_, _, _, _| {});
}

/// State 2's failure arm with no realm held: the failure's `OKAY` is pressed by its own `OnShow`
/// while the arm is still in state 2 (`0x46b754`: the operation cancelled, the roster torn
/// down); only then come state 0 (`0x46bef5`) and `RequestRealmList(1)` (`0x46bf86` →
/// `0x46c06e`), whose query is not cancelled, so its reply closes its dialog and raises the list.
#[test]
fn a_world_failure_with_no_realm_held_asks_for_the_list_and_its_reply_closes_it() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    // The stock `OKAY` type's `OnShow` press (`GlueDialog.lua:72`), and the dialog's close.
    s.run(
        "REALM_LIST_FAILED = 'Realm list failed' local f = CreateFrame('Frame') \
         f:RegisterEvent('OPEN_STATUS_DIALOG') f:RegisterEvent('CLOSE_STATUS_DIALOG') \
         f:SetScript('OnEvent', function() \
           if event == 'CLOSE_STATUS_DIALOG' then table.insert(HEARD, 'CLOSE') \
           elseif arg1 == 'OKAY' then StatusDialogClick() end end)",
    )
    .unwrap();
    {
        let mut m = shared.get_mut();
        m.state = ScreenState::Connect;
        m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
        m.op.complete(false, STATUS_REALM_LIST_FAILED);
    }
    s.run("HEARD = {}").unwrap();
    frame(&shared, &mut s);
    let events = |s: &UiScript| -> Vec<String> {
        s.eval::<Vec<String>>("local h = HEARD HEARD = {} return h")
            .unwrap()
            .iter()
            .map(|h| h.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect()
    };
    assert_eq!(
        events(&s),
        [
            "OPEN_STATUS_DIALOG OKAY",
            // The press in state 2, inside the dialog's dispatch: the teardown (`0x472580`).
            "UPDATE_SELECTED_CHARACTER 1",
            "CHARACTER_LIST_UPDATE OKAY",
            // The arm's own teardown (`0x46bf1f`), then `RequestRealmList(1)`. Inside the
            // dispatch the outer `arg1` stood for the argument-less event; here it is nil again
            // (`0x704f10` sets only the arguments it has and restores them after).
            "UPDATE_SELECTED_CHARACTER 1",
            "CHARACTER_LIST_UPDATE nil",
            "OPEN_STATUS_DIALOG CANCEL",
        ]
    );
    {
        let m = shared.get();
        assert_eq!(m.state, ScreenState::RealmList, "the query stands");
        assert_eq!(m.op.kind, OpKind::GetRealms);
        assert!(!m.op.done, "and was not cancelled: {:?}", m.op);
        assert!(m.outbox.is_empty() && m.resumes.is_empty());
    }
    shared
        .get_mut()
        .on_realm_list(vec![realm("Fake")], false, "Fake", &RunModeRealm::default());
    frame(&shared, &mut s);
    assert!(
        events(&s).contains(&"CLOSE".to_string()),
        "the query's success closes its dialog (`0x46c0d7`)"
    );
    assert_eq!(shared.get().state, ScreenState::Idle);
}

/// The logon arm's failure: its `OKAY` is pressed by its own `OnShow` while the arm is still in
/// state 1, which cancels the logon (`0x46b73d`); then the arm cancels it and goes to state 0
/// (`0x46bbbf`-`0x46bbcb`). A failed logon has no link left (`0x5b3320` tests `[login+5]`), so
/// both close only what may stand and leave the credentials and the resubmit alone.
#[test]
fn a_failed_logons_dialog_is_pressed_in_state_1() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    s.run(
        "local f = CreateFrame('Frame') f:RegisterEvent('OPEN_STATUS_DIALOG') \
         f:SetScript('OnEvent', function() if arg1 == 'OKAY' then StatusDialogClick() end end)",
    )
    .unwrap();
    {
        let mut m = shared.get_mut();
        m.login("a".into(), "b".into());
        m.settle();
        m.outbox.clear();
        m.login_out.clear();
        m.on_failed(&failed(Some(LoginRefusal::Logon(0x04))));
    }
    frame(&shared, &mut s);
    let m = shared.get();
    assert_eq!(m.state, ScreenState::Idle);
    assert!(
        matches!(
            m.login_out.as_slice(),
            [GlueLogin::CloseLink, GlueLogin::CloseLink]
        ),
        "the press's cancel, then the arm's: {:?}",
        m.login_out.len()
    );
}

/// The logon arm reads the latch and the login state after its dialog's handlers (`0x46ba85`,
/// `0x46baaa`), not off what it read before: a failure that lands after the dialog was raised is
/// the one the arm acts on.
#[test]
fn the_logon_arm_reads_its_login_state_after_the_dialog() {
    let mut m = fresh();
    m.login("a".into(), "b".into());
    settle(&mut m);
    m.outbox.clear();
    m.login_out.clear();
    m.on_stage(LoginStage::Connecting, true);
    m.tick();
    // What a handler of the dialog's dispatch would have seen land.
    m.cells.state = LOGIN_FAILED_STATE;
    m.cells.result = RESULT_DISCONNECTED;
    settle(&mut m);
    assert_eq!(m.state, ScreenState::Idle);
    assert!(matches!(m.login_out.as_slice(), [GlueLogin::CloseLink]));
}

/// The world link's flag goes up with the socket's connect (`0x5aaa9c`), so `DisconnectFromServer`
/// between the connect and the authentication takes state 2 down as the drop's handler does
/// (`0x46c55d`).
#[test]
fn a_disconnect_after_the_world_socket_connects_ends_the_connect() {
    let mut m = fresh();
    m.state = ScreenState::Connect;
    m.op = Operation::begin(OpKind::Connect, STATUS_CONNECTING);
    m.on_stage(LoginStage::WorldConnected, true);
    assert!(m.connected, "up with the socket");
    m.disconnect_from_server();
    assert_eq!(m.state, ScreenState::Idle);
    assert_eq!(m.op, Operation::default());
}

/// `AUTH_FAILED` reads the current screen as it stands after the failure's dialog (`0x46bfa7`):
/// a handler of that dialog that puts the character screen's name up sends it back to login.
#[test]
fn an_auth_failure_reads_the_screen_live() {
    let shared = SharedGlueMgr::default();
    let mut s = seated(&shared);
    s.run(
        "SetCurrentScreen('login') SCREENS = {} local f = CreateFrame('Frame') \
         f:RegisterEvent('OPEN_STATUS_DIALOG') f:RegisterEvent('SET_GLUE_SCREEN') \
         f:SetScript('OnEvent', function() \
           if event == 'SET_GLUE_SCREEN' then table.insert(SCREENS, arg1) \
           elseif arg1 == 'OKAY' then SetCurrentScreen('charselect') end end)",
    )
    .unwrap();
    {
        let mut m = shared.get_mut();
        m.state = ScreenState::Connect;
        m.holder = vec![realm("Fake")];
        m.op = Operation::begin(OpKind::Auth, STATUS_AUTHENTICATING);
        m.op.complete(false, STATUS_AUTH_FAILED);
    }
    frame(&shared, &mut s);
    assert_eq!(s.eval::<Vec<String>>("return SCREENS").unwrap(), ["login"]);
}
