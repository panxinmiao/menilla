# Model effects and world room adapter

This is the Myth backend for model-owned benilla particles and ribbons. It has no
survivor skills, combat, waves, cards, progression, or game asset manifests.

The fixed upstream is `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`. Backend code was
reused from the existing Myth port and reconciled against these source modules:

| Backend | Source responsibility |
| --- | --- |
| `emit.rs` | `particles/emit.rs`: emission shapes, spline and random arithmetic |
| `simulation.rs` | `particles/sim.rs`, `particles/quads.rs`, `ribbons.rs`: live pools, birth/integration order, quad expansion and strip history |
| `recursive.rs` | `particles::wire_child_emitters`, `particles/sim::drive_child`: first four child records and per-parent drive |
| `geometry.rs` | `particles/model.rs` and model-particle birth/tumble: separate model instances and static child materials |
| `lighting.rs` | `fold_committed_light`, source model material/light rows, per-blend fog |
| `ride.rs` | `ride_frame.rs`: yaw-only stored frame, re-expression only on frame transitions |
| `../interior.rs` | Backend lifetime adapter for `benilla_assets::source_wmo_portal`, `source_entity_light`, `source_world_lights`, and `source_liquid` |

Copyright and license notices from the retained source are preserved in the
implementation. The renderer's reuse/source map is in the assets effect directory.

## Model runtime

`effects::kernel` is also the engine-independent host boundary for standalone
spell/world-object effects. It provides source model clocks, pose sampling,
particle/recursive integration, ribbon history, mesh/quad construction, ground
projection and material lighting. Hosts retain their skill/event/lifetime rules
and feed source transforms and clocks; they do not duplicate these algorithms.
`kernel::routing::RoutingFrame` consumes the world's existing camera/body room
queries and liquid lane. Its policy is resolved before pool/trail integration:
hidden owners freeze without accumulated catch-up, while host lifetimes can
still release expired owners. The same policy routes the rendered far/near
streams. Static material records use source placement keys, not model paths.

The world HDR effect producer stores the depth attachment it publishes to later
graph stages. `effects::depth_chain_tests` covers two preceding non-depth-writing
passes followed by rear/foreground effect occlusion against a real source
surface. It does not require changing authored material depth flags.

1. `EffectsRuntime::register_model(&Chain, &PublishedModel)` caches source emitter
   records, skeleton, authored mip chains, recursive definitions and child geometry.
2. Instantiate the model and call `PublishedModel::attach_runtime` first.
3. Call `EffectsRuntime::attach(scene, root, camera, model, clock, kind)` after the
   normal/global/material/billboard palette writers have been registered.
4. Before the engine update, publish the owning model's `EffectPolicy` and the
   world's shared scene clock. `set_source_origin` identifies the viewer's region
   origin; `set_ground` consumes absolute source-render coordinates.
5. After the engine's single animation update, call `prepare_frame`, or
   `prepare_frame_with_axes` for a portrait/FrameXML camera with its own basis.
6. `passes()` returns disjoint `(far, near)` streams for one graph lifetime.
   Compose them around the native liquid band and propagate both color and depth
   returned by `wire_gamma_hdr_with_depth`.

FrameXML orthographic panes also set `set_eye_size_scale(star_px_per_unit)`;
perspective panes and the world use 1. This is the original `DrawFrame.size_scale`
choice for quad half-extents. The authored instance-size flag still selects the
placement's own X scale instead, without applying both unit conversions.

Model-owned pools freeze out of their owner's draw set, resume with the current
frame only, and are freed when the node-owned behavior is destroyed. The source
1024-particle / 512-edge caps, emission-density LOD, burst gate, continuous debt,
fresh-particle follow rule, current sequence clocks, heap depth/tie order, and
128-instance geometry draw cap remain separate state and rules.

`set_ride(root, transport_node)` copies the actual source move-base. The caller
owns parent/equipment inheritance; the runtime never guesses a transport from
proximity. Pools and ribbons draw through the current yaw-only deck matrix.

`take_events()` consumes source M2 animation callbacks with their original 4CC,
DBC payload, bone index and current-palette position. It reads Myth's event index
instead of identifying a repeated marker by 4CC. `owners()` provides actual node
lifetime identities for audio release. Audio resolution/playback belongs to the
host; the particle module does not invent spell or sound tables.

## Resident world rooms

`WorldRooms::load_wmo` retains raw group slots, MOGI/MOGP, portals, walking faces,
MOLT/MOLR, MODD/MODR, MODS, MFOG, MLIQ and raw `name_set`. `add_tile` retains the
original terrain/holes/shadows/liquids. `rebuild` prepares source query data and
retains `liquid_visited` for a continuously resident placement. Explicit removal
followed by re-creation clears that lifetime latch.

`sample(CameraQuery)` is the sole camera verdict. `publish_models` uses that same
verdict for group PVS, exterior windows, fog flags, model distance fade, per-body
room/light classification, committed emitter light, probe seats and point-light
admission. Model and liquid visibility remain distinct source policies. Static
WMO parts use their individual mesh bounds; animated M2 parts union their bind
and authored bounds as upstream does. A node-owned AfterAnimation behavior folds
this visibility/fade into the material writer's current alpha.

The world passes an optional shared `InstanceAdmission` to the material runtime.
`publish_models` fills it from the current source worklist, independently of node
visibility and sampled material alpha. Culled parts still sample alpha and their
material clock with `drawn=false`; both material and room writers skip GPU uniform
publication. Readmission publishes fresh values immediately. Existing UI/portrait
entry points leave admission unspecified, which means all parts are admitted.

`bind_model` can first attach without room metadata and later receive the real
placement/groups. `set_entity` explicitly marks a WorldUnit. `bind_wmo_doodad`
adds the original MODD index; repeated default/selected-set occurrences keep
distinct root/probe lifetimes. Source prop recipes and MOLT topology are cached
at residency changes rather than rebuilt per instance per frame.

`bind_terrain(scene, assets, root)` caches each terrain mesh's authored local
bound. Frame publication tests that bound through the current world transform;
it never asks a visibility-filtered scene-bounds API to rediscover a hidden
mesh's cull subject. A closed interior window therefore remains closed on
successive frames.

`register_m2(chain, model)` reuses the published model's decoded skeleton/bounds
and reads only the source light records. `point_lights`, `body_claim`,
`entity_light`, and per-root `effect_policy` expose the resulting shared state.

`ground_query()` returns an immutable `SourceGroundQuery` snapshot. Its downward
ray selects the nearest original terrain or WMO walking face within the actual
caller-supplied segment; it excludes camera-only faces and never applies PVS to
collision. Weather uses its own source segment. `ground_callback()` supplies the
particle birth snap's 20-yard segment.

## Validation limits

The unified viewer owns the Cargo and real MPQ/GPU acceptance run. Its first
integrated world capture submitted 5 effect batches / 36 vertices with 9 live
particles, all 23 atlases / 122 mip levels resident, and zero rejected batches.
That view had no far-side effect draws or authored ribbon records. Those counters
prove actual particle publication; they do not certify every authored effect,
equipment/transport path, ribbon appearance, or water-side combination visually.

Focused behavior tests cover emission gates/density, heap ties, integration and
expiry order, ride-frame boundaries, committed RGB versus alpha, downward ground
segments, and water residency latch/reset. The source's documented arithmetic
deviations remain source behavior; this adapter does not claim a new native-client
reverse-engineering result.
