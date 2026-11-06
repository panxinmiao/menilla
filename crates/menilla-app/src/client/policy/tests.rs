use super::*;
use crossbeam_channel::{unbounded, Receiver};
use menilla_session::{io::PingClock, ParkRequest, ParkSender};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

struct Harness {
    handles: NetHandles,
    login: Receiver<LoginRequest>,
    park: Receiver<ParkRequest>,
}

impl Harness {
    fn new() -> Self {
        let (_events_tx, events) = unbounded();
        let (commands, _commands_rx) = unbounded();
        let (login_tx, login) = unbounded();
        let (park_tx, park) = unbounded();
        Self {
            handles: NetHandles {
                events,
                commands,
                login: login_tx,
                pick: ParkSender::park(park_tx.clone()),
                realm: ParkSender::park(park_tx),
                login_abandon: Arc::new(AtomicU64::new(0)),
                ping: Arc::new(Mutex::new(PingClock::default())),
            },
            login,
            park,
        }
    }
}

fn credentials() -> Credentials {
    Credentials {
        account: "probe".into(),
        password: "synthetic-secret".into(),
    }
}
fn automatic(unattended: bool) -> LoginPolicy {
    LoginPolicy::new(Environment {
        credentials: Some(credentials()),
        unattended,
        ..Environment::default()
    })
}
fn failure(refusal: Option<benilla_protocol::LoginRefusal>) -> SessionEvent {
    SessionEvent::LoginFailed {
        refusal,
        reason: "synthetic refusal".into(),
        dial: None,
    }
}
fn realm() -> benilla_protocol::RealmInfo {
    benilla_protocol::RealmInfo {
        name: "Synthetic".into(),
        address: "127.0.0.1:8085".into(),
        realm_type: 0,
        flags: 0,
        population: 0.0,
        characters: 0,
        category: 1,
        id: 1,
    }
}

/// An automatic submit remains in flight during a queue. A transport failure
/// retries on its three-second boundary, using the address current at that send.
#[test]
fn queues_do_not_resubmit_and_silent_transport_failures_are_paced() {
    let harness = Harness::new();
    let mut policy = automatic(true);
    let mut address = Realmlist::unpinned("first.example.org");
    policy.tick(
        &[],
        &harness.handles,
        &address,
        123,
        ClientState::Login,
        10.0,
    );
    assert_eq!(harness.login.try_recv().unwrap().host, "first.example.org");
    policy.tick(
        &[SessionEvent::LoginQueued {
            position: Some(1),
            realm: Some("Synthetic".into()),
        }],
        &harness.handles,
        &address,
        123,
        ClientState::Login,
        50.0,
    );
    assert!(harness.login.try_recv().is_err());
    assert!(policy.in_flight());
    policy.tick(
        &[failure(None)],
        &harness.handles,
        &address,
        123,
        ClientState::Login,
        60.0,
    );
    policy.tick(
        &[],
        &harness.handles,
        &address,
        123,
        ClientState::Login,
        62.99,
    );
    assert!(harness.login.try_recv().is_err());
    address.set("second.example.org:3725");
    policy.tick(
        &[],
        &harness.handles,
        &address,
        123,
        ClientState::Login,
        63.0,
    );
    assert_eq!(
        harness.login.try_recv().unwrap().host,
        "second.example.org:3725"
    );
}

/// A typed transport failure stays on the dialog; any server refusal forgets
/// credentials and only an untyped unattended refusal ends the process.
#[test]
fn typed_failures_wait_and_refusals_never_retry() {
    let harness = Harness::new();
    let address = Realmlist::unpinned("loopback.invalid");
    let mut typed = LoginPolicy::new(Environment {
        unattended: true,
        ..Environment::default()
    });
    typed.answer(
        GlueLogin::Submit {
            account: "typed".into(),
            password: "synthetic".into(),
        },
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        0.0,
    );
    harness.login.try_recv().unwrap();
    typed.tick(
        &[failure(None)],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        1.0,
    );
    typed.tick(
        &[],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        100.0,
    );
    assert!(harness.login.try_recv().is_err());
    let effects = typed.tick(
        &[failure(Some(benilla_protocol::LoginRefusal::Logon(5)))],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        101.0,
    );
    assert_eq!(effects.quit, None);
    assert_eq!(typed.account(), None);
    let mut automatic = automatic(true);
    automatic.tick(
        &[],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        200.0,
    );
    harness.login.try_recv().unwrap();
    let effects = automatic.tick(
        &[failure(Some(benilla_protocol::LoginRefusal::Logon(5)))],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        201.0,
    );
    assert_eq!(effects.quit, Some(PolicyExit::Failure));
    automatic.tick(
        &[],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        500.0,
    );
    assert!(harness.login.try_recv().is_err());
}

/// The lost-session verdict prevents a person's displaced client from taking
/// its account back; an explicitly unattended client alone reconnects silently.
#[test]
fn attended_loss_clears_credentials_and_unattended_loss_retries() {
    for unattended in [false, true] {
        let harness = Harness::new();
        let mut policy = automatic(unattended);
        let address = Realmlist::unpinned("synthetic.invalid");
        policy.tick(&[], &harness.handles, &address, 1, ClientState::Login, 0.0);
        harness.login.try_recv().unwrap();
        let auth = SessionEvent::WorldAuthenticated {
            realm: realm(),
            epoch: 1,
            generation: 0,
        };
        let effects = policy.tick(
            &[auth],
            &harness.handles,
            &address,
            1,
            ClientState::Login,
            1.0,
        );
        assert_eq!(effects.next_state, Some(ClientState::CharSelect));
        policy.tick(
            &[SessionEvent::Disconnected {
                reason: "synthetic closed link".into(),
                end: SessionEnd::Lost,
            }],
            &harness.handles,
            &address,
            1,
            ClientState::InWorld,
            2.0,
        );
        policy.tick(
            &[],
            &harness.handles,
            &address,
            1,
            ClientState::InWorld,
            4.99,
        );
        assert!(harness.login.try_recv().is_err());
        policy.tick(
            &[],
            &harness.handles,
            &address,
            1,
            ClientState::InWorld,
            5.0,
        );
        assert_eq!(harness.login.try_recv().is_ok(), unattended);
        assert_eq!(policy.account().is_some(), unattended);
    }
}

/// Existing parks keep their captured generation. A later cancel moves the
/// generation and appends Close; it never upgrades the older realm attempt.
#[test]
fn cancel_invalidates_existing_parks_and_close_link_preserves_a_retry() {
    let harness = Harness::new();
    let mut policy = automatic(true);
    let address = Realmlist::unpinned("synthetic.invalid");
    policy.tick(&[], &harness.handles, &address, 1, ClientState::Login, 0.0);
    harness.login.try_recv().unwrap();
    policy.tick(
        &[failure(None)],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        1.0,
    );
    policy.answer(
        GlueLogin::CloseLink,
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        1.0,
    );
    assert!(matches!(
        harness.park.try_recv(),
        Ok(ParkRequest::Realm(RealmRequest::Close))
    ));
    policy.tick(&[], &harness.handles, &address, 1, ClientState::Login, 4.0);
    assert!(harness.login.try_recv().is_ok());
    harness
        .handles
        .realm
        .send(RealmRequest::Enter {
            realm: realm(),
            generation: 0,
        })
        .unwrap();
    policy.answer(
        GlueLogin::Abandon,
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        4.0,
    );
    assert_eq!(harness.handles.login_abandon.load(Ordering::SeqCst), 1);
    assert!(matches!(
        harness.park.try_recv(),
        Ok(ParkRequest::Realm(RealmRequest::Enter {
            generation: 0,
            ..
        }))
    ));
    assert!(matches!(
        harness.park.try_recv(),
        Ok(ParkRequest::Realm(RealmRequest::Close))
    ));
    policy.tick(
        &[],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        100.0,
    );
    assert!(harness.login.try_recv().is_err());
    assert_eq!(policy.account(), None);
}

/// An obsolete auth cannot leave login: it abandons the parked character session;
/// a current auth is the success edge, independent of a character-list reply.
#[test]
fn stale_authentication_abandons_the_parked_session() {
    let harness = Harness::new();
    harness.handles.login_abandon.store(1, Ordering::SeqCst);
    let mut policy = LoginPolicy::new(Environment::default());
    let address = Realmlist::unpinned("synthetic.invalid");
    let stale = SessionEvent::WorldAuthenticated {
        realm: realm(),
        epoch: 1,
        generation: 0,
    };
    let effects = policy.tick(
        &[stale],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        0.0,
    );
    assert_eq!(effects.next_state, None);
    assert!(matches!(
        harness.park.try_recv(),
        Ok(ParkRequest::Char(CharRequest::Abandon))
    ));
    let current = SessionEvent::WorldAuthenticated {
        realm: realm(),
        epoch: 2,
        generation: 1,
    };
    let effects = policy.tick(
        &[current],
        &harness.handles,
        &address,
        1,
        ClientState::Login,
        1.0,
    );
    assert_eq!(effects.next_state, Some(ClientState::CharSelect));
    assert!(harness.park.try_recv().is_err());
}

/// The declaration gate applies to the environment path once, not a typed login.
#[test]
fn the_environment_fast_path_obeys_the_checkout_identity() {
    let declaration =
        DeclaredIdentity::parse("WOW_USER=another\nWOW_PASS=never-read\nWOW_CHAR=Another\n")
            .unwrap();
    for allow in [false, true] {
        let harness = Harness::new();
        let mut policy = LoginPolicy::new(Environment {
            credentials: Some(credentials()),
            unattended: true,
            allow_account: allow,
            declared: Some(declaration.clone()),
            ..Environment::default()
        });
        let address = Realmlist::unpinned("synthetic.invalid");
        let effects = policy.tick(&[], &harness.handles, &address, 1, ClientState::Login, 0.0);
        assert_eq!(harness.login.try_recv().is_ok(), allow);
        assert_eq!(effects.guard_refusals.is_empty(), allow);
        assert_eq!(
            effects.quit,
            if allow {
                None
            } else {
                Some(PolicyExit::Failure)
            }
        );
        if !allow {
            let effects = policy.tick(&[], &harness.handles, &address, 1, ClientState::Login, 1.0);
            assert!(
                effects.guard_refusals.is_empty(),
                "the environment is read once"
            );
            policy.answer(
                GlueLogin::Submit {
                    account: "typed".into(),
                    password: "synthetic".into(),
                },
                &harness.handles,
                &address,
                1,
                ClientState::Login,
                2.0,
            );
            assert_eq!(harness.login.try_recv().unwrap().user, "typed");
        }
    }
    assert!(!format!("{:?}", credentials()).contains("synthetic-secret"));
}
