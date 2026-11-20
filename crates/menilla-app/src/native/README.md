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

Client residency derives its wanted, inner and keep bands from the canonical
live `farclip` CVar before the initial worker starts. Chunk movement and CVar
changes retarget that same source window; the standalone viewer retains its
explicit tile-radius option. Request, attachment and eviction pacing still use
the Myth loader's existing budgets; see the source-window provenance for the
remaining scheduling differences.

Initial room and static movement/camera queries share an immutable worker
snapshot. The host validates scene, static epoch, source and body-hull owners
before publishing either result, then advances atmosphere and first-light
readiness. First consumers reuse those prepared caches and append the current
game-object overlay through the ordinary query path.

`SMSG_NEW_WORLD` posts a load for the next tick. Leave listeners still read the
old player before the Objects leg clears it, and the FrameXML VM survives the
transfer. An ordinary worldport releases its ACK after map readiness. A carried
worldport retains only the live ridden ship whose timetable touches the new map
and ACKs before the destination Create. The new scene already accepts object
notices, while terrain demand waits for that ship's fresh clock to sample the
destination map. The resulting rider position, composed through the real deck,
sets the initial terrain focus. The loading cover stays up through readiness.
An unresolved deck stops the cut before the old world is torn down.

Same-map transport GameObjects use the source arrival stamp and cycle progress.
Type 11 reads TransportAnimation and its create-block lift seed. Type 15 reads
TaxiPathNode and arms once the existing GameObject template query supplies the
path tuple. The post-ingress deck pass publishes the canonical pose, model
orientation, and current collision before rider composition and input. Ground
contact on an armed deck boards it. The rider stays attached in the air and
while its feet remain in the authored ship convex volume or lift bounds.
Swimming and landing outside detach it. Movement samples and wire tails use the
same deck frame. A matching transfer announcement displays the source route
while the destination loads.

On the current map, a loaded ship WMO plays the timetable's phase on its
authored animated children. Its default-set MODDs carry authored models,
deck-relative collision and interior or exterior light. A leg change after that first phase shows the old
leg's route for the actual local rider. Cross-map samples leave the last model
pose alone. Grounded remote passenger splines trace against the current hull
after deck composition and keep their path in deck coordinates.

The stock taxi map consumes the server's known nodes and live flight master.
Its Lua getters expose the installed route art, slots and fares, and the take
verb sends the direct or express command. A discovery sends the original line
and sound before closing gossip.

The stock trainer add-on loads from the installation on demand. Training
requests use the live NPC, skills and spellbook. Innkeeper confirmations use
the actual interaction distance and the server commits the binding.
Character error messages use the installed race and gender voice table.
Talent and pet resets share the source interaction range and use separate
stock confirmation frames. The current purse gates outgoing commands. Spell
and money changes land through the ordinary server streams.

Follow and click-to-move use the canonical world mover and the current target
allocation. Far sight takes its own camera focus and collision origin. World
cinematics use the installed shot paths, black transition, source narration and
the same present/stream loop. Their camera owns the focus while a shot plays.
The saved-view keys and Lua verbs use the same world camera, with five
CVar-backed slots, zoom, keyboard axes and yaw flip. The roster identity
selects the guarded per-character distance and pitch file. The local
spyglass aura changes that camera's projection and selects first person.

Native Glue plays the installation's pre-rendered AVI through stock MovieFrame.
Decoded frames and captions use the native UI compositor, while the movie
clock receives playback progress from the audio owner. The startup policy and
manual replay both use the Glue lifecycle.

On Windows, `WOW_AUDIO_STEREO=1` requests a 44.1 kHz stereo WASAPI shared
stream on the current output endpoint. The installed intro has a 44.1 kHz
stereo track, so Kira can play it at its original sample rate and Windows
converts the shared stream to the endpoint format. If the stream cannot be
opened, Native retries the endpoint's default format.

For intermittent movie audio faults, set `WOW_MOVE_TRACE` to a new local
file and `WOW_MOVE_TRACE_TAGS=movie_audio`. The trace pairs the movie playhead
with the Windows output frame, underrun and error counters once per second.
It records timing and status only.

The stock V and Shift-V health bars read the last submitted view's actual
body, then resolve current descriptors and the posed model name point. The
existing FrameXML bindings, selection and targeting owners consume their input.
Mounted actors render a separate M2 and retain the existing rider at the
mount's animated attachment 0. The geometry and current model anchors feed
picking, nameplates, combat text and quest markers.

AreaTrigger.dbc entry checks follow the controlled input commit. The live
movement heartbeat precedes CMSG_AREATRIGGER; dungeon admission and any resulting
teleport remain server decisions. The current-volume latch prevents repeated
claims while standing inside a portal.

`MENILLA_TRANSFER_TRACE=1` enables typed transfer-stage diagnostics: destination
header, scene creation, ACK, self arrival, allocation/entity/body attachment and
residency changes. It never logs account inputs or chat packet bodies. Native
fatal errors include the current map/body/residency context even without this
switch. The transfer fixture extends the existing channels-only installed loop
after its performance probes; it does not establish live-server acceptance.

`WOW_MOVE_TRACE=<private-path>` optionally records actual world packets using
the original trace sink and the existing IO formatter. Set
`WOW_MOVE_TRACE_TAGS=in,out,skip,wire` and `WOW_MOVE_TRACE_CHAT=0` for a transfer
investigation. Credentials and dot/bang chat commands remain redacted; chat and
bulk player lists remain withheld. The host rejects paths inside the installation.
Keep raw traces private and do not use an enabled unbuffered trace as FPS evidence.
The installed transfer probe uses the deployed GM handbook's real Deadmines and
Stockade exterior map0 points, Ragefire exterior map1 point, and the reported
character's read-only homebind. `MENILLA_TRANSFER_GLOBAL_WMO=1` appends the
separate Stockade interior path; the handbook itself only teleports outside.

Set `WOW_MOVE_TRACE_TAGS=combat` alone to investigate lingering combat or a
Hearthstone interruption. The trace records the player's server combat-bit
edges, incoming melee and spell sources, Hearthstone cast verdicts, and
client socket writes for movement and Hearthstone cancellation. NPC sources
carry the template ID, cached creature name, display and model attachment
state. The player's attack messages are paired with the animation driver's
accepted clip. The trace also identifies whether an in-progress refusal
came from the client or the server. It omits player identities, coordinates
for player movement and chat.

Far same-map reloads now retain the last presented frame and defer source input
records until release. While resident collision publication is in flight, hover
keeps its last shown facts and world presses wait for a usable snapshot. The
picker's strict stale-publication check remains active. The transfer fixture
includes a real cursor, partial-publication reads and the first revealed frame.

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
floating-name chat-bubble suppression and the optimistic local AFK mirror, and full mouse modes
still need their actual owners. Per-actor presentation limitations are listed
in `menilla-world/src/presentation/actors/PROVENANCE.json`; Glue limitations are
in `client/GLUE-SCENE-PROVENANCE.json`.

`unbound_events`, `unbound_arrivals`, `unbound_departures`, `unbound_motion`,
`unbound_names` and `unbound_actions` remain visible in the session/audit. An unimplemented Lua
world action raises an explicit unavailable-action error. Passing the native
entry fixture does not mean those counters are zero or establish gameplay parity.
