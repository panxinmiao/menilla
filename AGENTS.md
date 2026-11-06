# benilla

A from-scratch World of Warcraft 1.12.1 client in Rust and Bevy. The reference client is the
spec: benilla is a faithful, modern implementation of it, not a place to get creative.

Read, in this order:

1. `docs/METHOD.md` — the rules and how we work. Binding for every session.
2. `docs/MAP.md` — what is built right now, generated from the code. Orient here before
   touching anything.
3. `docs/CONTRIBUTING.md` — what gets in and how a change is judged.

What the real client does comes from [benilla-re](https://github.com/samwhosung/benilla-re), the
reverse engineering of 1.12.1, before you build: clone it beside this repo and grep it, or look an
address up at `https://samwhosung.github.io/benilla-re/?0x5e6853`. `docs/CONTRIBUTING.md`, "The
reference", says how to read it and what to do when it has a gap.

The rest of the root is code and data: `crates/` the workspace, `reference/` benilla-re's
tables vendored at a pinned commit, which the tests check against, `scripts/` the gates and
instruments, `third_party/` vendored code.

@docs/METHOD.md

## Local migration validation

Use scoped headless and background checks. Test substantial rendering changes in the native viewer.

## Menilla fork contract

This checkout is the user-authorized Myth backend fork, pinned by `UPSTREAM.json`.
Read `docs/MENILLA.md` for the fork's active boundary and commands.

- Keep engine-independent upstream crates byte-for-byte unless a demonstrated
  backend requirement actually needs a separately documented change.
- Put Myth bindings in the `menilla-*` crates. Keep shared formats, protocol, Lua and UI engine-independent.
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
- First deliver a standalone native world viewer. Its MPQ decoding, animation,
  actual GPU image and input must be checked before changing the working game's
  dependency graph. A partial viewer is not full engine/backend parity.
- Run scoped checks once per completed change. Do not grow an open-ended reverse
  engineering or fixture project. Report build, CPU, GPU and OS-input separately.
- Tautological and change-detector unit tests are not useful. Add behavioral tests
  only for a real observable contract missing coverage.
