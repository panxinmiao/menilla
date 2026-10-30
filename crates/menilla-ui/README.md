# Menilla UI compatibility surface

`menilla-ui` is the engine-free FrameXML, layout, widget and Lua-host surface
consumed by the recovered Myth Survivors client. Its library name remains
`benilla_ui`, so ownership can move without changing callers or runtime state.

The UI algorithm revision is benilla
`7a403d0506fc4958f9aedb1f358d8032e3720240`, with the existing platform seams and
Lua-call compatibility from Myth Survivors
`cd9d388783f81dc3436b973d36ee8b80f635e6d5`. Every `src/` and `reference/` file
is copied unchanged from that accepted consumer node. `UPSTREAM.json` retains
the original source and reference hashes, licenses and modified-file inventory.
The consumer's former Lua pin build script is not part of this provider; the
consumer fixes the complete provider closure at its own build boundary.

The existing `benilla-ui` crate remains the separate `03b99f4` upstream UI used
by benilla's original backend and the already incubating viewer. This crate does
not select between UI versions at runtime and does not forward to that crate.
Upgrading the recovered client to its newer live-state, layout, movie and script
semantics requires a separate migration node. Moving this compatible surface
must not silently perform that upgrade.

`benilla-mlua` and `benilla-lua` are shared with the existing accepted Lua node
(`4ed3b135fde9cf8c748ae45493c8efd38b1d4e7e`); no duplicate interpreter is added.
The existing `test-support` feature is retained for host test harnesses.

This crate owns no renderer, asset transport, game profile, networking, combat,
cards, waves or progression. See [the Web seam](WEB-PLATFORM.md) and
[the contribution guide](../../docs/CONTRIBUTING.md).
