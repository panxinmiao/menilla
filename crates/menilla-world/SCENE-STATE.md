# Shared source scene ownership

`runtime::scene_state::SourceSceneState` accepts the decoded environment, source
region identity/origin and model facts. It owns the room/liquid camera sample,
WMO fog ramp, source light recipes and current resolved lighting. The camera
query delegates to the same `WorldRooms` prepared-environment kernel used by the
standalone viewer. Immutable transported geometry is held through Arc; taking a
residency edit detaches it before mutation.

`runtime::source_render`, `source_visibility`, `source_body_visibility` and
`source_lighting` own scene node/material/probe lifetimes and bindings. The
existing pre-animation and post-animation publication phases remain separate;
the host supplies actual current camera and transforms in the same order.
No Snapshot, enemy policy, corpse timer, arena rule or account state enters these
modules. `runtime::scene_assets` retains GPU publication leases independently
from a host's shared CPU package or loading transaction identity.

The sky uses the existing `environment::sky` implementation for both hosts. The
source blob scene owner is `environment::blob_shadow`, using canonical decoded
textures and the single menilla-assets shader source. Source classification,
lighting, portal, liquid, material, cloud and blob algorithms remain in their
existing menilla-assets/benilla-formats kernels.

The scene bindings were carried from Myth Survivors local source commit
`83703b0565c829d205fead65fe4e9d03eee62d49`, preserving its original attribution
to benilla `7a403d0506fc4958f9aedb1f358d8032e3720240`. The current native viewer
remains pinned to `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3` as recorded by the
root UPSTREAM.json; this relocation does not relabel older port algorithms.
Loading transaction identity and gameplay presentation
policy remain in the game wrapper.
