# Shared source FFX backend

`menilla-ffx` is the common production implementation used by the menilla viewer
and Myth Survivors. It depends on Myth rendering, wgpu and anyhow. It has no
dependency on `benilla-formats`, MPQ files, HTTP, Worker schemas or game rules.

The host resolves its existing state to `FfxFrame { uniform, wave, filter }`.
`SourceFfxGpu` and `graph::SourceFfxGraph` retain their current interfaces. The
quarter-size law, truncating wave LUT and authored-gamma shader are owned here.
The shader is embedded relative to this crate's source, on Native and Web.

The two host `source_ffx::state` modules retain their own `Submersion` inputs and
source world/glue rules, while re-exporting this crate's `FfxFrame` and helpers.
This avoids changing the game's serialized format or browser loading transport.
The superseded game GPU/graph files are recoverable from frozen Git revision
`83703b0565c829d205fead65fe4e9d03eee62d49`; independent reference fixtures remain.

Source commits, original paths and pre-cutover SHA-256 values are recorded in
`PROVENANCE.json`. Compilation and real Native/Web acceptance are separate checks.
