# Shared native and browser format transport

Native parsers, schemas, sampling and MPQ mount/tombstone rules retain menilla's
benilla baseline `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`. The native `Chain`
adds only the opt-in `asset-trace` successful-read capture; it is compiled out by
default. Serde derives and fixed-array adapters support same-build Worker
transport without changing parser or sampler behavior.

The HTTP seam is informed by `OutThisLife/wenilla` commit
`d68dcc539460e8fc5169105c790443489d91ca76`, especially
`crates/benilla-formats/src/web.rs` and `chain.rs`. The active browser transport
is transferred from the existing Myth Survivors platform adapter:

- Game local source commit: `83703b0565c829d205fead65fe4e9d03eee62d49`.
- Its format baseline: `samwhosung/benilla`
  `7a403d0506fc4958f9aedb1f358d8032e3720240`.
- Its prior HTTP adaptation: `OutThisLife/azeroth-survivors-re`
  `dd5e330d7dbdcd25e0989535d71c49198a31819b`.
- Transferred paths: `crates/myth_wow_formats/src/chain_web.rs`, `web.rs`,
  `source_terrain.rs`, `equipment_animation.rs`, `doodad_animation.rs`, and the
  transport-only serde/validation additions in its light, material, model,
  terrain, WDL, particle and ribbon records.

The transferred cold-prewarm enumeration methods on FootstepCatalog and
MaterialCatalog do not change playback resolution. RenderSubmesh also carries
the existing game's optional original WMO group index: load_wmo assigns the
source group number before concatenation, preserving empty/skipped group slots
for interior fog and PVS membership. Generated geometry and M2 use None.

The stronger existing platform behavior is retained: a mandatory validated
per-file index, URL identity by deployment path, Worker binary XHR, a bounded
128 MiB raw cache, deterministic name equivalence, and asynchronous audio URL
access. Missing-index failures do not become an empty install or repeated HEAD
requests. No complete MPQ download or browser filesystem fallback is introduced.

`environment.rs` consolidates the existing menilla-assets environment DTO with
its complete structural checks; `source_terrain.rs` contains the existing raw
terrain texture/geometry DTO. These contain no GPU handles or gameplay rules.
Original licenses and source attribution remain in place. These documented
platform and transport changes are exceptions to the earlier byte-identical
engine-independent source audit; the pinned native algorithms remain the base.
