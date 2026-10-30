# Browser platform seam

This facade uses the same pure-Rust interpreter as `benilla-lua`, at fixed
benilla revision `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`. It introduces no C Lua
VM, WASI toolchain, rendering backend or game state. `UPSTREAM.json` records the
upstream source hashes and the exact local identity adaptation.

Opaque `to_pointer` values use the existing Myth Survivors pointer-width adapter.
The 64-bit encoding remains the upstream native encoding. The 32-bit encoding
checks its type/handle range instead of shifting beyond the pointer width or
allowing class/handle aliases. `LightUserData` remains the caller's full-width
value; it is not encoded as an owned Lua object.

The adapter was carried by the game-owned `myth_wow_mlua`, whose upstream source
was `7a403d0506fc4958f9aedb1f358d8032e3720240`. Its unchanged
`src/object_identity.rs` and existing `tests/pointer_identity.rs` are retained
from game recovery commit `2ca8645819f7571bad602bd766703fd5d40b19e8`: three encoding
boundary tests and two host-level tests of stable object identities and distinct
full-width lightuserdata keys. These are transferred behavioral tests, not new
tests that merely assert a source move.

A consumer moving from that older facade also adopts the upstream `03b99f4`
API and interpreter behavior. `Lua::call_with_globals` now takes an explicit
`Option<&Function>` error handler. A prior caller without one passes `None`;
this retains its no-handler call path but does not undo other upstream Lua
changes. A complete UI-core or rendering migration is not required to consume
this facade, provided all of that consumer's Lua values use this same package
identity.
