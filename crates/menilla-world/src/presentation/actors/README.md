# Canonical object presentation

`ActorInput` borrows one canonical session descriptor table and its already-integrated WoW
pose. This adapter never advances positions, transport offsets, splines or descriptors. The
application dispatches each source object notice synchronously: `CreateHook` creates,
`ReactivatedEnd` restores a released visual and revisits display records, every `Field` updates
its watchers, and release or
destruction removes the model. A field arriving before `CreateHook` does not create early.
The protocol's `bridged` flag gates interface notification, not the display watcher.

`WorldView::load_client` uses the existing terrain, placement, room, lighting, atmosphere and
effects owners without spawning the viewer's inspected actor. The caller controls disposal
through `unload`. `set_client_focus` supplies the canonical controlled body's streaming focus;
`set_client_camera` independently supplies the current eye for rooms/light/render admission.
The native update order is canonical simulation, actor projection, resident collision refresh,
source camera update, world update once, engine animation once, then render preparation.

The native client uses `load_client_at` with the application's current virtual seconds before
any placement/material/body captures an attachment time. Each frame, `set_client_clock` runs
before ingress notices. The world never adds that delta again. Material shared phases and
body-private global-sequence ages therefore use one clock domain across map loads; a new body
starts at age zero even when the application has been running for hours. ActorMotionFrame has
no independent timestamp. `update_at` still accepts a separate real timestamp for the source
weather state; light/fog chasing uses virtual delta. Standalone viewer and the legacy self-driven
`load_client` entry keep their existing clock ownership.

Display resolution uses the source creature/gameobject catalogs, NPC appearance records and
player/corpse descriptors. SCALE_X already contains the display's scale; its visible channel is
the source two-second cosine ease. `animation_motion()` from session supplies the source
animation unify result, including synthesized spline forward motion. The real creature driver
and source-local pose writer select and sample clips; this is not a second simulation.

Player item entries are queried as entries and become immutable visual item facts only after a
reply. The compositor waits for every relevant item. A refused query is a settled empty visual,
not a repeated request or an inferred display ID. `client_actors_waiting_for` identifies only
affected actors; the application retains canonical `listed` dispatch order. The shared
`menilla_assets::appearance::client` helper assembles the actual 19 inventory slots, eight body
composite slots, helm/shoulders/cape and held attachments. Glue uses the same helper with source
roster/outfit facts, melee sheath 1 and ranged slot omitted.

Same-body player/NPC redress preserves the actual root, body joints, mixer/action/event clocks,
source creature driver, source pose state, global channels and body FX host. Stable source body
batch identities reveal/hide parts; stable inventory-slot/side/display identities retain item
mesh and palette handles, including re-seating a sheath change. Materials are re-bound in the
existing behavior, preserving complete clocks of standing parts. Room publication retains the
living light/ground/fade owner. A different display remains a model teardown. New item models
receive new item lifetimes; no old action time is replayed to imitate continuity.

Live sheath uses the unit's shared committed word and each ceremony arm's actual visual state.
Attack/cast requests and per-play AnimationData reconciliation move the independent held carriers
and update equipment material/effect gates; the body atlas and source actions stay resident.
Z commits and sends synchronously, then the real arm clips supply swap sounds and portrait marks.
Hand sockets close only their own clamped HandsClosed finger poses; shields stay open.
See `menilla-assets/src/source_creature_animation/sheath.provenance.json` for its source boundary.

Collision publication uses the current ADT/WMO walking geometry, source liquid grids and placed
physical M2 hulls. The same resident revision publishes the source down-ray ground query.
Camera collision separately selects camera-audience WMO faces and physical M2 hulls. Missing
authored floors remain absent. Loading facts count actual authored desired/resident tiles and
the collision revision; synchronous merge/placement/GX lanes have no fabricated queue work.
Errors and unresolved actor items keep the scene from claiming presentable.

Mounts publish a separate source M2 driven by the rider's movement. The stable rider
seat follows the live bone at attachment 0 and returns to the unit on dismount. Mounted
model picks return the rider, and the actual visual enables the mounted name-point.

The original actor publication tracked source body-facing/pitch/bank and terrain-conform application, display-base/aura/camera alpha,
appear/despawn visual lifetimes, full GO transient/state/custom
animation dispatch, corpse drowned verdicts, spell/aura/combat visual requests and the complete
equipment emitter/animation/light graph still need their source consumers connected. GO starts
at its source rest slot and an unprobed corpse at Dead (including the source fallback).
The individual source-kernel manifests record their own revisions.
The server's TimeSpeed/game-minute owner is also not yet connected: this view still uses its
configured `minute` (default 720). Virtual animation age and weather real time are separate
from that remaining time-of-day consumer.

In particular the network WorldView currently binds the assets model-runtime material host,
whereas the extracted `wow_material_animation` route installs `source_equipment` and serves
the full source render graph. These two owners must be integrated coherently before claiming
equipment flex, independent item alpha, carried lights and item emitter parity. Cast/melee
requests and model-event audio/footfall/shake consumers also still need their actual session
inputs and output owners; the actor adapter deliberately supplies no invented combat events.

The focused CPU cases cover scale retargeting and real descriptor/item-refusal semantics. The
ignored installed-data GPU fixture dresses actual HumanMale source data from two CharStartOutfit
rows, verifies body/action/event/FX identity and ages across redress, and compares GPU pixels
at the same body time. Root-coordinated native entry/cover/world/logout acceptance is separate
from this fixture and from OS input or a live realm.

The GPU6 native `world`, `world-direct-control` and `world-self-unlit-control` captures resolve the
apparently gray naked Human without changing production lighting. The live instance has
`HAS_MAP`, its resident atlas contains 64,212 colored texels, and actual UVs span the authored
regions. At virtual time 4.700000235, the unlit control changes only `model_flags.w` from 0 to 1;
an RAII guard restores it after the draw. The warm skin is visible in that control. The two
ordinary/forced-Direct samples agree, while only 5,592 pixels in the character's surrounding
rectangle (446,301)-(513,413) differ in the unlit draw. For example the back changes from
RGB (81,87,68) to (255,206,125). The actual source SH header gives a blue back-facing primary
approximately (0.346404,0.477036,0.603922), which explains the ordinary color of the warm atlas.
This is a lighting diagnostic, not evidence of a missing map and not a reason to replace the
source primary with a preferred skin tone. These captures are outside the source checkout at
the task's `outputs/native-client` evidence directory.

`installed_reactivated_object_notices_republish_the_actual_model` covers the actual canonical
release/near/values/end notice sequence against a loaded world. Reactivated objects emit no
second CreateHook: their non-bridged fields must stay unpublished until ReactivatedEnd restores
the real M2 batches, mixer and source pose behavior.
The same loaded-world fixture starts at application time 12345, reads the production pose
driver's actual global-sequence age, advances by 0.25 twice around a real skin-field redress,
and checks that the world does not double-advance the injected time. A later reactivated new
body starts with its own age zero.
