# Menilla

This is the Myth Engine client for World of Warcraft 1.12.1. The stock client defines the behavior to reproduce. Start with the [development method](docs/METHOD.md), [workspace map](docs/MAP.md) and [contribution guide](docs/CONTRIBUTING.md). The pinned tables in `reference/` identify the client addresses and data used to check the implementation.

@docs/METHOD.md

## Local migration validation

Use scoped headless and background checks. Test substantial rendering changes in the native viewer.

## Menilla fork contract

Read `docs/MENILLA.md` for the runtime boundary. `UPSTREAM.json` records the
Benilla baseline, reference branch and engine revision.

- Preserve engine-independent formats, protocol, Lua, UI and data tools in their
  shared crates. Put Myth integration in `menilla-*`.
- Keep Bevy, bevy_egui and Avian outside Menilla's build, dev and test graphs.
- Preserve synchronous script calls, live getters and per-packet notification order.
  A shared-source upgrade does not upgrade every extracted Myth algorithm: retain
  each mechanism's actual provenance until its changed behavior is ported.
- Preserve source coordinates, units, algorithms, clocks, sampling and execution
  order. Record incomplete mechanisms explicitly; do not add guessed substitutes.
- No Survivors skill data, auto attacks, cards, waves, unlocks, accounts or saves.
  Do not depend on `survivors_core`, `survivors_client` or the Game's offline
  `wow_assets_tool` (formerly `wow_import`).
- Generic engine capability gaps belong in the sibling Myth Engine. WoW schemas,
  source behavior and client bindings belong here. Preserve user-owned engine work.
- Keep MPQs and the installation read-only; write all output to the repo's `out/`
  or an explicit path outside the installation. Never bundle original assets.
- Exercise the native client or the standalone viewer through the entry point
  affected by the change. Validate MPQ decoding, rendered output or input when
  the changed behavior depends on it.
- Run scoped checks once per completed change. Do not grow an open-ended reverse
  engineering or fixture project. Report build, CPU, GPU and OS-input separately.
- Tautological and change-detector unit tests are not useful. Add behavioral tests
  only for a real observable contract missing coverage.
