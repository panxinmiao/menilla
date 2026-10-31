# Incubating Menilla audio

The `src/` output and voice runtime is transferred from
`myth_survivors/crates/myth_audio` at local commit
`83703b0565c829d205fead65fe4e9d03eee62d49` (MIT OR Apache-2.0). It has no game,
archive, renderer or engine dependency. The package is `menilla-audio`, inside
the menilla workspace while its API and lifecycle mature; it is not a Myth Engine
core crate. Rust edition 2024 preserves the prior compiled source's edition.

Kira resolves to menilla's existing `third_party/kira` at pinned benilla commit
`03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`. The engine-local copy was verified
byte-for-byte identical (124 files) before its recoverable relocation to
`out/migration/audio-incubation/engine-kira-copy`. The original `BENILLA.md`,
licenses and custom fixes remain in the active third-party directory.

The host supplies decoded/encoded bytes and listener transforms. WoW kit selection and
FrameXML sound requests remain in menilla's `menilla-app`, outside this generic output boundary.
`myth_survivors` also consumes this runtime directly; its WoW routing and platform
Worker/AudioWorklet host stay in the game. The runtime gains no game dependency.

The five runtime source files are unchanged by this relocation. `UPSTREAM.json`
retains the frozen game input hashes and separate hashes of the prior port as
received, along with the relocation record. The before/after audit lives in
`out/migration/audio-incubation/`; it does not relabel earlier port differences
as byte-identical original source.

## Current game consumer cutover (2026-10-31)

The renewed `myth_survivors` cutover compares its current `crates/myth_audio/src`
against this crate before changing the dependency. The Native output, static and
streaming lifecycle, bounded budgets, and browser Worker/AudioWorklet protocol
fixes are all already present here. The only semantic additions in Menilla are
per-voice linear volume control, its browser command/pending-decode handling, and
the corresponding offline PCM test. The remaining source differences are import
formatting. No current Game repair is dropped or replaced by an older runtime.

The consumer keeps the Rust dependency alias `myth_audio` while selecting package
`menilla-audio`; its existing WASM exports and JS Worker host remain unchanged.
This consumes this generic crate directly and does not bring `menilla-app`, a
renderer, WoW selection rules, or Myth Engine audio into the dependency closure.
The retired Game crate stays on disk until the node is validated, but is removed
from workspace membership so it cannot add a second path identity for Kira.

The current Game reference Kira and Menilla-local `third_party/kira` have identical
source content after newline normalization, including the legacy WAV, streaming
EOF, and spatial interpolation patches. This cutover changes their owner/path,
not the mixer/decoder version or feature selection. `UPSTREAM.json` records the
consumer input revision and normalized file hashes separately from the historical
relocation record above.
