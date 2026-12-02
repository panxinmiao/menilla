# Menilla

Menilla is the Myth backend fork of benilla, pinned at
[`010f9e49b96c96a4612bd456380e38f2f2074656`](https://github.com/samwhosung/benilla/commit/010f9e49b96c96a4612bd456380e38f2f2074656).
`UPSTREAM.json` records the baseline. Retain upstream copyright and licenses.

```text
benilla (fixed upstream)
  -> menilla (WoW resource/world/client bindings for Myth)
    -> myth_survivors (combat, content, cards, waves, progression)
```

The existing `myth_survivors` remains runnable while this backend becomes usable.
Menilla does not import any crate from that game. Its initial reusable material,
shader, animation and audio implementations were extracted with file hashes in
`crates/menilla-assets/src/PROVENANCE.json` and the incubating audio
crate's `crates/menilla-audio/UPSTREAM.json`. Old adapted algorithms retain their original revision;
updating the workspace baseline does not imply those ports gained new upstream fixes.

The full-client migration retains this shared-source pin while adapting the complete
application. Synchronous Lua calls, live reads and per-packet callbacks keep their
source order.

## Source and runtime boundary

Format parsers, MPQ patch chain, Lua interpreter, FrameXML/UI core and protocol
sources remain in their original crates. The `menilla-*` crates contain the Myth implementation:

| Crate | Myth responsibility |
| --- | --- |
| `menilla-assets` | Textures, MCNK layer arrays, M2/WMO geometry, materials, skeletons, clips and resource leases |
| `menilla-world` | Residency, camera, rooms/portals, source lighting, sky/weather/liquids, shared source UI/preview/music hosts, model effects and ordered composition |
| `menilla-app` | Window/input composition and session bindings over the shared source UI, preview and sound modules |
| `menilla-session` | Engine-independent source Glue manager, ordered requests, native auth/realm/character/world socket cycle and command encoding |
| `menilla-ffx` | Shared FFX GPU/graph, scalar frame and LUT; also consumed by the game through Cargo |
| `menilla-audio` | Incubating audio device, mixer, bus and voice lifecycle, with menilla's vendored Kira |

Menilla's window update uses the shared FrameXML VM's `UiScript::extract_interaction`
to read portrait demand, clickable text and model file requests before the world render.
This host entry uses the same clipping, texture batch ordering and extraction code as
`UiScript::extract`. The paint step still extracts the complete UI after late widget edits.

`menilla-worldview` composes the Myth crates through `menilla-app`, with no server
or game.

Audio device/mixer/voice lifecycle is incubated in `crates/menilla-audio`, using
the licensed custom Kira under `third_party/kira`. It is outside Myth Engine's
core workspace until the module is mature. MPQ, SoundEntries, WoW sound variation
and Lua requests for the Myth viewer remain in `menilla-app`.

## Build and run

Rust 1.98.1, the sibling `../myth-engine-game-support` on branch `game-support`,
and user-provided 1.12.1 MPQs are required. `UPSTREAM.json` records the validated
engine commit. In this workspace the sibling is a junction to
`[local path]`; on another machine clone that branch into the same relative
slot and check out the recorded revision for reproduction. The former
`../myth-engine` migration worktree is preserved as a reference.

```powershell
cargo build --release --locked -j 4 -p menilla-worldview --bin menilla-worldview
.\target\release\menilla-worldview.exe --data "[local path]"
```

Or use `scripts/Build-Menilla.ps1` and `scripts/Start-Menilla.ps1 -Data <path>`.
The data path can name a Data directory or one MPQ. `WOW_DATA` is the upstream
fallback. No automatic login and no writes to the installation occur.

The native network client's optional [local test documents](MENILLA-TEST-CLIENT.md)
use an isolated Data reference and configuration for testing first-run agreement
panels. They are Menilla-authored placeholders and retain manual confirmation.

Controls: WASD movement, Q/E down/up, Shift faster, right mouse look, mouse wheel
speed, Home reset, Tab next animation, Space pause, F1 hide controls. Escape uses
stock panel handling; with the HUD hidden it exits. The window close button exits.
Stock EditBoxes own typing while focused; stock panel bindings such as C remain
in the original VM. The viewer tool window starts collapsed.
The default Human appearance uses the upstream CharSections body composition and
geoset selection, with no class equipment presets. `--display ID` previews a DBC
creature; `--model PATH` previews a raw M2. `--map DIRECTORY --at X,Y,Z` selects a
map and raw WoW position. `--radius 0..2` controls resident tile radius.
The stock player UI uses an explicit standalone level-1 preview identity.
`--preview-class ID` reads its localized name/file token from ChrClasses.dbc
(default 1). This supplies the original PaperDoll string contract; it adds no
combat attributes, class skills, account state or survivor rules.
`--eye X,Y,Z --look YAW,PITCH` gives an exact camera independent of the inspected
actor, with angles in degrees. `--minute 0..1439` selects source day/night bands.
`--weather '1,1'` feeds the original rain packet; `2,1` selects snow, and
`1,1,smooth@3` retargets at source time 3. `--hide-ui` hides the stock HUD.

```powershell
target\release\menilla-worldview.exe --data DATA --verify-assets out\assets.json
target\release\menilla-worldview.exe --data DATA --capture out\world.png --seconds 1
target\release\menilla-worldview.exe --data DATA --check 10 --silent
```

The CPU report and PNG's adjacent JSON include the actual MPQ source, source/world
positions, resident counts, errors, clip clock and actor joint transforms. Capture
uses the same world, FFX, stock UI and preview backend without a window; it does
not prove OS input. `--ui-probe` explicitly injects source Lua operations on
existing stock character/autocast/cooldown widgets and labels that coverage.
Native `--check` uses a real window and exits after a bounded interval; it
does not inject keyboard or mouse input.

## Bounded delivery

1. Independently run MPQ terrain/WMO, a textured animated character, free camera,
   basic sound preview and real FrameXML/Lua controls. Check decoding, joint motion,
   GPU pixels and native interaction; keep runnable output with these checks.
2. Port the remaining relevant source world mechanisms in coherent subsystems:
   portal/group culling and interior classification; sky/weather/liquids; particles,
   ribbons and complete sound/event lifetimes; stock UI drawing. Preserve source
   state/order, and validate the real viewer after each subsystem.
3. Let the working game consume the same APIs a subsystem at a time. Remove its
   duplicate implementation only after the new runtime path works. Keep combat,
   selection, waves and account rules in `survivors_core` and the game client.

The second batch connects the environment/effects/stock UI lanes to that same
viewer. Its world graph is sky -> far effects -> native liquid/scene transparency
-> near effects -> weather -> underwater drift -> glare -> FFX -> stock gamma UI
-> final decode. All room, fog, liquid and light consumers use one camera verdict.
The frame's one Engine update samples normal animation before globals, material
clocks, facing and model effects. Animation pause and free-running environment/UI
clocks remain separate source inputs.

The game now consumes `menilla-ffx` and the incubating `menilla-audio`; its native/Web transport schemas and gameplay
are unchanged. Remaining game-owned WoW adapters still require later subsystem
cutovers.

`menilla-session` exposes the source session and native IO independently of the
viewer; its [integration contract](../crates/menilla-session/README.md) preserves
in-call Glue callbacks, ordered park requests, cancellation generations and
same-link logout/re-entry. The optional `menilla-app/native-client` feature adds
`client::NativeSession`, which composes that transport with the stock Glue UI,
source login policy, CVar table, localized catalogs and explicit account-state
storage. Its [host contract](../crates/menilla-app/src/client/README.md) distinguishes
world events and pending application actions from completed engine work.
The session now consumes the source entry hold, loads FrameXML after an explicit
cover acknowledgement, borrows canonical live/released descriptors for Lua reads,
and performs the core lifecycle at real self-create notification. Per-notice and
packet callbacks preserve the places for remaining field-watch/arrival owners.
The `menilla` executable now consumes those outputs through one native Myth
window, source self/remote movement, real resident collision, live actor
presentation and posted world transfer. Its [composition contract](../crates/menilla-app/src/native/README.md)
lists the remaining gameplay/packet-to-UI families. The viewer does not connect
to a realm by depending on this workspace.

`StockUi::load_glue_with_external_scene` transfers ownership of the login,
selection and creation `ModelFFX` scenes before the first stock UI draw batch.
The caller must render the retained `UiScript::glue_scene` request with the source
scene backend; other UI model panes retain their existing rendering path. The
session integration checks exercise original controls and same-link logout using
explicit test channels. The installed native GPU fixture additionally renders
login/select/create, actual map entry, movement and ordinary worldport. These
checks do not prove an external server login or full gameplay acceptance.

The shared parsers and UI use the current source pin. Source texture-stage UV1
coordinates and independent transforms are adapted in the world and model-pane
backends (`menilla-assets/src/texture_stage.PROVENANCE.json`); one-sided movement
overlap uses its separately recorded update. Vertex lighting and source ground-shade
chasing now follow `menilla-assets/src/lighting.PROVENANCE.json`. Scene M2 composite
ordering and depth-prime ownership follow
`menilla-world/src/runtime/SOURCE-ORDER-PROVENANCE.json` and require the Myth revision
in `UPSTREAM.json`. Exact M2/particle/ribbon cross-kind interleaving and the separate
geometry-child FX UV1 schema remain incomplete. Each source-kernel provenance stays
authoritative rather than inheriting the workspace pin.

## Upstream updates

Keep the fixed commit in `UPSTREAM.json`, and compare fork changes to that exact
commit, never to a moving branch. Fetching upstream and choosing a new baseline
are separate operations. Review source diffs, update only mechanisms affected by
that update, then change the pin and rerun the viewer. Do not rewrite adaptation
provenance to the new revision without actually porting its changed algorithm.

### Benilla 0.3.1 on Myth

The update from `63167449` through `010f9e49` brings in 40 upstream commits.
The shared format, protocol, Lua and FrameXML crates supply palettized BLP mip
decoding, short group loot tails, the active-player create flag, the GC fix for
`ipairs`, and EditBox font justification.

| Upstream change | Native client path |
| --- | --- |
| World entry and object identity | The existing entry cover starts from character selection and waits for the player's create. A self-flagged create carrying an unknown GUID also transfers the player identity used by FrameXML and movement control. A live or released GUID keeps its existing identity. |
| Movement and streamed geometry | Idle units fall from their received position after arrival or the end of a walking path. Their fall pauses while the swept box lacks collision data. Older collision snapshots observe incoming WMO bounds and MCRF doodad references. Transport M2s can hold their current chunk until the model attaches. Swimming uses the camera and water surface to level pitch. The overhanging-riser fix was already present. |
| Animation, picking and names | The native unit, doodad, game-object and carrier selectors follow the M2 variation chain. Recasting an active channel retains its looping animation. Overhead names pick up the login's `UNIT_NAME_FONT`. An old world pick clears under a mouse-enabled UI window. Flag-0x08 hit filtering was already present in native model picking. |
| Script host and chat | Field notices follow linked unit tokens, and live reads dispatch by query family. Held chat lines keep their original order when a subset is released. Chat language labels come from the client's locale. Released object reuse already uses an indexed table. |

The native renderer uses Myth and its own headless Metal path.

The native character, inspect, dressing-room, stable and tabard panes play
FrameXML's requested animation on their own model copy. Addon-created character
panes use the same path. Each request resolves against the model's playable
animation table and AnimationData fallback, then uses its authored variations,
replay count and blend time. At the end of that window the next UI update returns
the current copy to Stand. Replacing or hiding a copy invalidates its outstanding
completion. Lua `OnAnimFinished` belongs to the separate file-model path.
Full-body unit copies take the source's current weapon sockets and visibility
when built. A manual sheath swap updates the copy. An ordinary combat draw
leaves it at its captured pose until refresh. Each occupied hand blends its
own M2 `HandsClosed` finger rotations over the current animation. A forearm
shield leaves the corresponding hand open. The dressing room and the character
select/create screens use the equipment on their own assembled character.
Setting a file on the paper doll releases its character preview. The native
file renderer currently draws unlit orthographic panes and reports unsupported
custom lighting, fog or perspective.

## Unified native/Web consumer

The game now resolves the canonical formats/Lua/UI family and Myth backend crates from this checkout. Browser runtime and the reusable per-file host are owned here; see [Web ownership](WEB.md). Native parser/UI semantics retain the fixed baseline, with separately documented browser/transport metadata extensions. This supersedes older statements that all engine-free source files remain byte-identical.

The reusable stock UI host and music controller are optional `menilla-world`
`ui`/`audio` library features. Game consumers do not depend on the window App.
ActorPreview, camera and FX preparation/chain kernels likewise have one shared
backend implementation; Game snapshot, catalog and event policies remain outside.

## Final source-behavior host APIs

- `ui::StockUi` consumes original nameplate verbs/widgets through `UiHost::source_state`,
  `sync_nameplates(NameplateView, &[NameplateUnit])` and GUID click output. The host
  ports source projection, visibility gates, SmartRect and sharp border sampling;
  applications supply real unit facts and selection commands.
- `sound::contact::Contacts` binds confirmed results to actual AH/CAH instances;
  `sound::bark` owns unit voice-slot and death-edge law. Audio availability never
  decides whether a contact receipt exists.
- `effects::blood` resolves prepared source blood from real contact/body facts.
  `runtime::source_surface_feedback` owns foam and footprint lifetimes over
  resident wet-grid/decal geometry and independent authored foot crossings.
- `effects::host::{EffectHost, ParentFrame}` separates actual parent existence,
  alpha and structural visibility from each effect's independent room admission.
  Same-slot replacement retains source record/tag/owner and decay exclusions.
- `StockUi::source_environment_config` reads CVars without draining their writes.
  `Atmosphere::set_source_config`, `SourceSceneState::view_distance` and the viewer
  consume one weather/FFX/detail-distance policy. `waterParticulates` and
  `waterRipples` retain source console-command semantics.

Missing NPC level, summon health, armor Item.Material or stealth/ghost/mounted-model
facts stay absent; a renderer cannot reconstruct them from art. Source omissions
and the retained broader audio missing-file set do not imply full coverage.
Consumers keep combat, skill timing, owner creation/destruction, content and
platform authority. Use one scoped `menilla-world --no-default-features --features
ui,audio --lib` check after composition; Native pixels and actual Web readiness
remain separate acceptance steps.

## Current P8/P9 service scope

The Myth client now adapts ordinary GameObject use/locks, NPC interaction,
gossip and merchant buy/sell/buyback/repair owners.
The client also provides questgiver/log/progress/sharing/status and original M2 marker bindings.
The ignored real socket case requires an explicit `MENILLA_LIVE_IDENTITY` opt-in.
Ordinary app `--include-ignored` gates must add
`--skip installed_live_local_service_workflow` and
`--skip installed_live_expanded_service_workflow`, alongside the existing
`--skip installed_native_glue_cover_world_and_logout_use_one_presentation_loop`
full-map GPU exclusion.
CPU gates also skip
`installed_quest_marker_m2s_follow_actual_actor_anchors_and_reach_gpu_pixels`;
run that bounded original-M2 GPU fixture separately with `MYTH_WOW_DATA`.
