# benilla-formats

The engine-independent formats provider in menilla, based on benilla
`03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`. Source data stays in raw WoW
coordinates; renderers and gameplay remain outside this crate.

[UPSTREAM.json](UPSTREAM.json) records original source hashes and local platform
changes. [WEB-PLATFORM.md](WEB-PLATFORM.md) records transport provenance.
[CONSUMER-CUTOVER.json](CONSUMER-CUTOVER.json) records the recovered consumer's
formats node, including its three accepted upstream format fixes and unchanged
animation and Worker scheduling boundaries. The added optional WMO group
metadata changes the model bincode payload shape. Main and Worker use the same
compiled WASM module and content-hashed release; these payloads are not persisted
as a decoded disk cache, so deliver matching complete releases without a saved
data or raw-asset cache version change.

Consumers use `default-features = false` to avoid compiling the development-only
project-folder fallback into a player build. Raw parser dependencies must come
from this same checkout so their Rust types have one package identity.

Native MPQ patch order, tombstones and read APIs are retained. Browser Chain and
transport are the accepted consumer implementation, with its validated index,
raw cache and Worker binary-read seam unchanged. No rendering backend, network
session or Survivors rules are introduced. Original licenses are at the
workspace root. Migration checks follow
[the contribution guide](../../docs/CONTRIBUTING.md).
