# Source environment on Myth

The baseline is benilla `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`.
Sky, clouds, celestial, WDL, liquid and FFX reuse the existing Myth ports recorded
with source SHA-256 values in `provenance.json`. Weather state, wind, packet pools,
mist and geometry come directly from this fixed upstream. The bounded upstream
delta check found no arithmetic change in these reused subsystems.

The host supplies the actual camera, map origin, lighting sample, portal
classification, world clock and ground collision query. These modules own no
game rule, network connection, second clock or room election.

## Publication order

1. Apply UI/script weather writes, then `WeatherTimeline::tick`.
2. Resolve room/liquid classification and light with that frame's sky density.
3. Sync sky (dome, cloud coverage, skybox, WDL and celestial state), liquid,
   model effects, and precipitation from the same camera and clocks.
4. Complete source transparent ordering, including far effects before liquid
   and near effects after liquid. Call `configure_source_view` before reading
   camera matrices: the source default view uses HighFidelity, no post AA and
   single-sample unjittered HDR. Higher multisampling modes need an explicit
   source resolve before FFX. `HookStage::AfterTransparentDepth(-57_000)` places far effects
   after native sky transparency and before native liquid/world transparency.
   Propagate both color and depth from `wire_gamma_hdr_with_depth` between stages.
5. Draw precipitation `pass`, `snow_pass`, `mist_pass` in that order. Snow keeps
   source camera-relative vertex precision through a view matrix with no eye
   translation. Rain retains grey Mod2x and its forced 70–75 yard fog window.
6. Draw underwater `drift.pass` (source bias 1.4e4), then
   `sky.celestial.glare_pass` (2e4). The scene glare nodes stay hidden; the
   explicit pass retains the source post-weather glare rung. Hardware sRGB
   texture filtering precedes linear tint multiplication and gamma output.
7. `SourceFfxGraph::gamma_ui_ground` consumes a checked complete authored-gamma
   `Rgba16Float` world texture and produces source `Rgba8Unorm` gamma bytes.
   Its GPU/graph implementation and frame/LUT utilities live in the shared
   `menilla-ffx` crate; the paths in this module are compatibility facades.
8. Stock UI consumes those gamma bytes and performs the final linear decode
   before the sRGB presentation target. Without UI, a final decode consumer is
   still required.

## Preserved limitations

Upstream's documented precipitation deviations (ground cells, packet guards,
30 FPS density calibration, 800-pixel snow sizing, random stream and whole-pool
indoor freeze) remain. The host ground callback must include resident WMO and
doodad roofs; a terrain-only callback has narrower collision coverage. Celestial
procedural missing-art fallbacks are retained from the prior source port and
reported in `fallback_assets`. Missing liquid frame sets are reported and never
replaced by invented water. This module's presence does not itself establish
unified native viewer acceptance.

## Native and Web host bindings

`menilla_assets::environment::atmosphere_assets::load_environment_assets` runs
on the loading thread/Worker. Its canonical `EnvironmentAssets` carries the
decoded sky/WDL, liquid frame arrays and fixed weather/drift texture slots;
missing source art keeps the same recorded, withheld-draw policy.

`atmosphere::Atmosphere::from_assets` publishes that data into the host's scene.
The viewer's `load` calls the same constructor. `SourceSceneState::sync_environment`
accepts the host minute and this frame's weather sky density. Tick `weather`
before that sample, publish the shared light owner, then pass
`SourceSceneState::atmosphere_sample` to `Atmosphere::sync_sample`. It contains
the same camera, room verdict, WMO fog ramp and prepared ground query already
used by model/terrain consumers; it does not elect a second camera room.

Call `prepare_renderer` and `configure_scene` before composing. `Atmosphere::wire`
shares the viewer's precipitation → drift → glare → FFX → final decode graph.
The viewer additionally supplies its far/near model-effects passes. A host that
has not migrated those effects must state that separate ordering boundary.
The caller owns clock/time-of-day and weather packet/script input, and may
supply actual avatar wind state. `hide` withholds scene/pass draws for previews;
`despawn` removes nodes before their resource leases are released.
