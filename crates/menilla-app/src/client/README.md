# Native session composition

Enable `menilla-app/native-client` to use `NativeSession`. It combines the
source `SharedGlueMgr`, the real parked network IO and the existing
`StockUi<ClientHost>` renderer host. Construction loads original GlueXML from
read-only MPQs, seats the process agreement cells and original DBC catalogs
before OnLoad, and loads benilla's own realmlist control before FRAMES_LOADED.

`NativeSessionOptions::new` is explicit and safe for embedding: no process
credentials, no implicit local-state directory and an attended policy.
Supply `Environment::from_process`, an environment-pinned `Realmlist`,
`RunModeRealm::from_env` and `EnvPin::process` only when the actual application
chooses those startup inputs. The capture flag disables IO in `connect` and
persistence. `with_io` supports an existing transport or a channels-only test.

Forward actual OS input with `on_event` and run `pump` once per frame. Consume
its original `world_events` with the real client's world-entry load hold and
object/subsystem handlers. `entries` contains the server's selected roster
record; it does not create a replacement game state. The existing park drain
is sent before deferred login cancellation changes its captured generation.
Logout rebuilds the original character-select VM on the same link.

The CVar registry preserves source defaults, locale-dependent defaults,
validation callbacks, latch/reset slots and config composition. The session
applies its realmlist callback synchronously. Other `HostAction::Cvar` and
`HostAction::Glue` requests require their actual engine/application owners;
accepted values alone do not prove those controls work. World verbs without
a live world owner raise an unavailable-action error rather than completing
against fabricated units.

State writes require an explicit `state_home`. Config paths and every
character-rename source/destination resolve existing ancestors and junctions
and must stay outside the installation and within that home. A collision
keeps character files under their old name; a file move error never cancels
the server-confirmed VM/roster rename.

This module supplies a session bootstrap/pump, not a second native window or
a finished full client. Startup movie rendering, name-filter providers,
addon discovery/SavedVariables and world/account-data bindings remain separate
integration work. `PROVENANCE.json` records the source boundary.

The ignored installed test
`client::tests::installed_glue_controls_drive_the_native_session_and_keep_logout_link`
loads the real stock files, clicks their Login and EnterWorld buttons and
delivers real protocol event types. Its IO is in-memory channels only, with
no network workers or environment credentials. Run it explicitly with
`MYTH_WOW_DATA` and `--features native-client -- --ignored`; it does not prove
GPU presentation, native input or a live server session.
