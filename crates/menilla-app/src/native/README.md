# Native Myth client composition

The `menilla` executable composes the source session with Myth's one native
window and update/render loop. It reads the installed MPQs; local configuration
uses an explicit state directory outside that installation. The upstream
comparison crates remain in this workspace until the remaining gameplay owners
are ported. They are not the backend of this executable.

From the workspace root, build with `cargo build -p menilla`. For a bounded
native startup check, run `cargo run -p menilla -- --data D:/WoW/Data --check 2
--silent` on one command line. This mode disables network IO, saved credentials
and persistent client state, and requires at least three submitted frames.
An interactive session instead uses `--data D:/WoW/Data --state out/native-client`
with an optional `--host` login-server override. Supply the actual installation
path; never put the state directory inside that installation.

The integrated path is source GlueXML login, server roster/character creation,
an actual presented loading cover, source FrameXML entry, canonical live objects,
world rendering, self/remote movement and logout back to Glue on the retained
link. Glue models render to their original Model widget's ARTWORK slot. World
actors use their actual descriptor/model/equipment data; an unanswered item
query delays that actor instead of inventing equipment.

Player, pet and creature names now use the source query-cache states and real
command sender. Creates and entry/display changes initiate their original
lookups; answers commit before their callbacks, and unit-name/classification
signals flush at the same packet boundary through live hosted getters. Creature
type, class, race and family words come from the installed DBCs. Missing plate,
tooltip and auxiliary callback owners remain explicit `unbound_names` debts.
The creature template file retains original reply bodies and source build,
locale and realm headers in the guarded state directory. Player/pet names stay
session-only. The file format is upstream's `creaturecache.bin`, not a claim of
stock `.wdb` compatibility. See `client/NAMES-INTEGRATION-PROVENANCE.json`.

`Client::update` keeps real network time, unclamped interface time and source
virtual time separate. Input, animation and simulation use virtual time. The
native Myth app opts into the source 250 ms virtual-delta cap; other Myth
applications retain their default. Covered UI advances its clock and queued
events without OnUpdate, layout, hover or drawing; a replacement VM receives
the process clock before its XML OnLoad callbacks.
`WorldView::load_client_at` receives that virtual clock before attaching models;
subsequent packet hooks, animation and material phases share it without adding
the frame delta again. This is animation time, not a completed server time-of-day
binding; the world's current configured minute still needs its actual TimeSpeed
consumer.
Self movement writes the same `ObjectWorld` pose consumed by Lua, presentation
and the wire emitter. Resident ADT/WMO/M2 geometry supplies collision, body-room
liquid decisions, camera clipping and minimap ground queries.

`SMSG_NEW_WORLD` posts a load for the next tick. Leave listeners still read the
old player before the Objects leg clears it. Map readiness releases the worldport
ACK before the server's next self-create. The FrameXML VM survives this transfer.
Cross-map transport entry remains blocked without its real retained-deck and
timetable owner; deck-local positions must never become fabricated map poses.

The window forwards source key and mouse bindings. Button releases use the
binding selected on the press, even if Lua changes the live table meanwhile.
The controller owns primary mouse channels and hands facing/pitch to the source
camera only on actual look input or the both-button edge. Window focus and cursor
capture are distinct from controller intent. Native OS interaction still needs
its own acceptance run; channel/GPU fixtures do not establish that acceptance.

The installed GPU fixture uses a channels-only server harness and original MPQs.
It does not dial an external server or use saved credentials. PNG and JSON
captures are written only when `MENILLA_NATIVE_EVIDENCE` names a guarded output
directory. `MYTH_WOW_DATA` identifies its read-only Data directory.

## Remaining full-client work

The executable is not yet a complete gameplay replacement. The source spell,
action, aura and window arrival cascades, selection/picking/relations, inventory,
combat/quest/social handlers, complete query caches, channel ownership, all
macro/layout VM readers/writers and durable chat channel/write ownership
(`client/ACCOUNT-DATA-PROVENANCE.json`), addon discovery and per-addon persistence,
cinematics, portraits, transport timetables, saved cameras and full mouse modes
still need their actual owners. Per-actor presentation limitations are listed
in `menilla-world/src/presentation/actors/PROVENANCE.json`; Glue limitations are
in `client/GLUE-SCENE-PROVENANCE.json`.

`unbound_events`, `unbound_arrivals`, `unbound_departures`, `unbound_motion`,
`unbound_names` and `unbound_actions` remain visible in the session/audit. An unimplemented Lua
world action raises an explicit unavailable-action error. Passing the native
entry fixture does not mean those counters are zero or establish gameplay parity.
