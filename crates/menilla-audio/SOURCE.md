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
