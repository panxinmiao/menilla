# WoW source effect GPU backend

The source contract is benilla commit
`03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`, particularly
`benilla-world/src/particles/{buffer,render}.rs`, its effect shader, model surface
shader, ribbons, precipitation, and celestial glare.

The initial Myth implementation was reused from the frozen local files
`myth_survivors/crates/survivors_client/src/presentation/wow_effect_pass.rs` and
`presentation/shaders/{wow_effect,wow_gamma}.wgsl`. That earlier backend cited
benilla `7a403d0506fc4958f9aedb1f358d8032e3720240`. This menilla copy removes its
game dependencies and retains source material/light programs from
`benilla-assets/src/myth_backend/shaders`. It does not link the source game crate.
Source copyright remains Sam, 2026, MIT OR Apache-2.0.

## Domains and composition

- `FxTexture` retains decoded source BLP bytes and authored mip levels. No
  brightness-to-alpha conversion or gamma decode is baked into these bytes.
- Ordinary effects bind the raw UNORM view and blend authored gamma values.
- Celestial glare binds the same atlas's sRGB view, so texels are decoded before
  hardware filtering, then applies the source linear tint and gamma premultiply.
- `wire_world_gamma_hdr` consumes the current world color attachment. Draws
  that only test depth can load the HDR color and share the scene's single-sample
  `Depth32Float` attachment. The world forwards the returned color and depth
  through the far-side effects, liquid, near-side effects, and FFX.
- `wire_gamma_hdr_with_depth` takes a sampled `Rgba16Float` input and returns
  separate color and depth, so other consumers can still read the original scene.
- `wire_gamma_unorm` requires `Rgba8Unorm` source gamma for FrameXML model panes.
  Its render target remains byte UNORM, preserving per-write clamping. It does not
  turn UI tiles into an HDR accumulation path.
- The old `wire` entry remains explicit legacy linear-scene presentation. Its
  status is distinct in statistics; it is not the source world HDR path.

Depth-writing draws and sampled inputs use a private reverse-Z attachment.
Its published depth includes both preceding scene coverage and the new writes.

World and UI consumers upload the source position, UV, and color stream.
Draws with per-vertex lighting also carry their normals and point-light values.
Each draw uses its batch-local indices and selects its lighting row through
the instance index.

## Non-model draw-row extension contract

The existing 16-row draw layout is shared with the source model material lane.
Model mode (`rows[8].x > 1.5`) retains its original rows and returns through the
shared model surface program before any non-model extension is interpreted.

| Rows | Non-model meaning |
| --- | --- |
| `8.x` | Scene world-up lighting when above 0.5; zero is unlit |
| `8.z` | Source per-blend fog: off / scene / black / white / gray-128 |
| `15.xyz` | Explicit fog start/end/enable, used by source rain's independent 70–75 yard fog |
| `8.w` | Celestial glare lane; hardware sRGB sampling, fixed far clip Z, no scene fog/farclip |
| `7` in glare lane | Source linear RGB tint and alpha |

`set_source_light_with_up` and the world runtime's `prepare_frame_with_axes`
retain portrait/UI camera bases. The common shader does not replace these cameras
with the world's Y-up basis.

`FxFrame`/`FxBatch` contain generic geometry/material state. Weather and UI own
their source simulations and clocks; this renderer introduces no survivor content
or independent weather authority.
