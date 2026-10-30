# menilla

Menilla is a Myth Engine client for World of Warcraft 1.12.1. See the
[viewer instructions](docs/MENILLA.md) and [upstream baseline](UPSTREAM.json).
Audio remains an incubating menilla module in [`crates/menilla-audio`](crates/menilla-audio/SOURCE.md), with the custom Kira under `third_party/kira`.

Build Myth: `cargo build --release --locked -j 4 -p menilla-worldview --bin menilla-worldview`.
Run: `target/release/menilla-worldview --data /path/to/WoW/Data`.

Upstream documentation is available in [Benilla](https://github.com/samwhosung/benilla).
