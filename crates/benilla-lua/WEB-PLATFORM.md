# Browser platform seam

The interpreter, numeric conversion, grammar and VM state retain menilla's
`samwhosung/benilla` baseline
`03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`.

Browser support follows the Rust implementation in `OutThisLife/wenilla`
`d68dcc539460e8fc5169105c790443489d91ca76` and the existing Myth Survivors
`myth_wow_lua` adapter (format/source baseline
`7a403d0506fc4958f9aedb1f358d8032e3720240`, local game commit
`83703b0565c829d205fead65fe4e9d03eee62d49`, retained by recovery commit
`2ca8645819f7571bad602bd766703fd5d40b19e8`). Only the platform clock type and
the 64-bit-only VM frame layout assertion change. `web-time` reexports native
clock behavior and supplies browser clocks on wasm32.

`UPSTREAM.json` records the exact upstream source hashes and the existing local
platform adaptations. Consuming this crate from a game previously pinned at
`7a403d0` also adopts the Lua semantics of `03b99f4`; it is not a byte-identical
relocation. Numeric conversion/formatting, library edge cases, error handling and
metamethod limits follow the fixed upstream revision. No game rules, renderer,
asset transport or scheduling code is introduced by this crate.

The `benilla-mlua` API still uses this same Rust interpreter. Its opaque
`to_pointer` identity now uses the existing game adapter's width-specific
encoding: native 64-bit values remain exact, while 32-bit type/handle tags are
checked rather than shifted past the pointer width or truncated into aliases.
The transferred `object_identity.rs` retains its existing three boundary tests.
The mlua crate also retains the game's two existing host-level identity tests
in `tests/pointer_identity.rs`; its own `WEB-PLATFORM.md` records that transfer.
Wenilla's README
mentions historical C Lua/WASI setup, but the fixed commit's actual interpreter
and MLua facade are Rust; this integration adds no C VM or WASI requirement.
