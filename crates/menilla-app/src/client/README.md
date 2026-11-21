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

Forward actual OS input with `on_event` and run `pump` once per frame. `Connected`
parks the Glue VM and holds subsequent inbound world events. Present the real
loading cover, then call `entry_cover_presented`; a headless owner explicitly
acknowledges its no-cover path. The next pump folds the dying Glue CVars and
loads original FrameXML onto a fresh VM. Roster data supplies identity only:
the player does not exist and health remains zero until the real create.
The load fires `VARIABLES_LOADED` and arms login. The actual self-create notify
claims the mover and fires the core login/world-enter event segment.

The source object manager keeps live and released descriptor stores, retained
out-of-range data, type-specific FIFO reuse, pending play holds, create versus
values merging, first/second-pass notify placement and last-write copies. Each
event is applied before the next. `pump_with` exposes that synchronous event
and packet-end boundary, with the source VM and original object notices;
dispatching a returned frame's entire event vector afterward cannot replace
that callback. Live Lua object/token/identity/player reads borrow the canonical
stores at the getter's place, rather than a frame snapshot. `world_events`
retains the original event stream for consumers; avoid applying the core
object events again. `unbound_events` and `unbound_arrivals` explicitly report
the gameplay and arrival-cascade owners this core does not implement.
`pump_with_world_host` also supplies source-positioned `before_arrival` and
`after_world_enter_events` legs around the core login events; the latter runs
inside the source sound-suppression bracket. Full subsystem owners use those
legs to preserve ordering rather than applying missing work after login.
Its `object_notice` callback runs each notice in order, so a preceding field
callback finishes before self-arrival commits control/mover restoration.

`entries` contains the server's selected roster record. The park drain is sent
before deferred cancellation changes its captured generation. Logout clears
canonical descriptors before the loaded VM's leave/logout events, then saves
retained Lua state and rebuilds original character select on the same link.
This follows the pinned Rust's net teardown before its deferred `OnExit` sweep;
the separate worldport lifecycle retains the VM and runs its posted leave/load
timer before admitting the new world's objects. An entry that
ends before its UI loaded writes no saved variables.

The battlefield owner applies list, status and score packets at their packet
positions. Stock FrameXML reads its three queue slots, wait/port clocks, and
server PvP log. It waits for names before rebuilding the scoreboard. Score and
position requests keep the source five-second throttle. The battlefield
minimap uses the installed direct-area map rows and packet positions, with
current objects preferred where held. The general world-map continent and
zone catalog has its own migration boundary.

The original `RaidFrame` and `HelpFrame` entry listeners now send their real
`RequestRaidInfo` and `GetGMTicket` packets synchronously. Ticket get, status
and delete verbs preserve call order without coalescing; ticket writes, Stuck,
raid/ticket reply presentation and the other group owners remain unbound.
Each world VM also receives the real `Exhaustion.dbc` rows, retaining the
source shipped-table fallback on load failure. `GetRestState` still returns
nil before a real player/rest byte arrives; the integration fixture supplies
the server's normal-rest-state byte rather than changing that getter law.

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

This module supplies an integrated session and world-entry core, not a second
native window or a finished full client. The full field-watch/lane inventory,
spell/action/aura/window arrival legs, remaining cache query families,
macro/layout readers, durable chat channel/write ownership, addon discovery and
per-addon saves remain separate owners. The native launcher composes the source
self/remote controller, world loading, camera and Myth actor presentation; their
specific remaining edges are recorded beside those modules. The descriptor-only combat
derivation is the source's generic-unit path; active-player equipment/skills
are not claimed implemented. `PROVENANCE.json` and the session world's source
record identify these boundaries.

Remote movement now shares the canonical `ObjectWorld`: `apply_at` performs the
source packet-time relay work; `advance_motion` runs the real-time Net frame
ladder after ingress. Sender cadence, the 32-entry replay buffer, skipped time,
queued deadlines, catch-up, jump arcs, create-progress splines, root/mode/speed
updates, stop behavior and deck-local rider composition preserve their source
laws. `ObjectRecord::pose()` is the same live position the next handler reads.
The original create event is retained as provenance, never as a current pose.
`WorldHost::motion_world` supplies actual resident collision/liquid ownership;
`BodyMotionWorld` reuses the source controller math and independent body-room
queries. Its cache must observe object lifetime notices and reset on a real
geometry revision. Boats/lifts still require their actual timetable owner to
publish an evaluated transport pose; an anchor alone does not arm a deck tick.
The self controller/ACK emitter shares that canonical pose and binds to the native
host. Raw-versus-display facing and several emitted animation/control effects
still need their consumers. See `menilla-session/MOTION-PROVENANCE.json` and
`world/motion/CONTROL-PROVENANCE.json`.

Account-data preserves the source eight-section digest arbitration, original
files, deferred readers and upload deadlines. Bindings restore only at their
section's actual settlement and save the snapshot copied by the Lua verb in the
same frame's drain. Chat restores after VARIABLES_LOADED (or its pending reader
settles); its durable channel/write owner is still absent. See
`ACCOUNT-DATA-PROVENANCE.json` and `CHAT-PROVENANCE.json`.

The ignored installed test
`client::tests::installed_glue_controls_drive_the_native_session_and_keep_logout_link`
loads the real stock files, clicks Realmlist/Login/EnterWorld, acknowledges the
entry cover, loads FrameXML and delivers actual self-create/value/end events.
It checks per-packet live health, self-create login timing, a single mover claim
and descriptor teardown before shutdown events and saved-state publication. Its IO is in-memory channels only, with
no network workers or environment credentials. Run it explicitly with
`MYTH_WOW_DATA` and `--features native-client -- --ignored`; it does not prove
GPU presentation, native input or a live server session.

The next node binds live relations, reputation/group data, source selection
continuations and native press-time picking. See `RELATIONS-SELECTION-PROVENANCE.json`
for its contracts and the
still-unbound spell, interaction and presentation owners. It supersedes older
phase-3/4 statements that all selection/relations/group reads are unbound.

P8 adds ordinary GameObject/lock use, shared NPC interaction, gossip and merchant
buy/sell/buyback/repair ownership. The ignored socket workflow
requires explicit `MENILLA_LIVE_IDENTITY` opt-in. Normal app `--include-ignored`
gates must skip `installed_live_local_service_workflow` and
`installed_live_expanded_service_workflow` as well as the existing
`installed_native_glue_cover_world_and_logout_use_one_presentation_loop` full-map
GPU case; neither historical tests nor a prepared server imply live acceptance.
