# Menilla

Menilla is the Myth backend fork of benilla, pinned at
[`03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`](https://github.com/samwhosung/benilla/commit/03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3).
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

## Source and runtime boundary

Format parsers, MPQ patch chain, Lua interpreter, FrameXML/UI core and protocol
sources remain in their original crates. The `menilla-*` crates contain the Myth implementation:

| Crate | Myth responsibility |
| --- | --- |
| `menilla-assets` | Textures, MCNK layer arrays, M2/WMO geometry, materials, skeletons, clips and resource leases |
| `menilla-world` | Residency, camera, rooms/portals, source lighting, sky/weather/liquids, shared source UI/preview/music hosts, model effects and ordered composition |
| `menilla-app` | Window/input composition and session bindings over the shared source UI, preview and sound modules |
| `menilla-ffx` | Shared FFX GPU/graph, scalar frame and LUT; also consumed by the game through Cargo |
| `menilla-audio` | Incubating audio device, mixer, bus and voice lifecycle, with menilla's vendored Kira |

`menilla-worldview` composes the Myth crates through `menilla-app`, with no server
or game.

Audio device/mixer/voice lifecycle is incubated in `crates/menilla-audio`, using
the licensed custom Kira under `third_party/kira`. It is outside Myth Engine's
core workspace until the module is mature. MPQ, SoundEntries, WoW sound variation
and Lua requests for the Myth viewer remain in `menilla-app`.

## Build and run

Rust 1.98.1, the sibling `../myth-engine`, and user-provided 1.12.1 MPQs are required.

```powershell
cargo build --release --locked -j 4 -p menilla-worldview --bin menilla-worldview
.\target\release\menilla-worldview.exe --data "[local path]"
```

Or use `scripts/Build-Menilla.ps1` and `scripts/Start-Menilla.ps1 -Data <path>`.
The data path can name a Data directory or one MPQ. `WOW_DATA` is the upstream
fallback. No automatic login and no writes to the installation occur.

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

## Upstream updates

Keep the fixed commit in `UPSTREAM.json`, and compare fork changes to that exact
commit, never to a moving branch. Fetching upstream and choosing a new baseline
are separate operations. Review source diffs, update only mechanisms affected by
that update, then change the pin and rerun the viewer. Do not rewrite adaptation
provenance to the new revision without actually porting its changed algorithm.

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
