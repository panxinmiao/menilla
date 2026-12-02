# Menilla

Menilla is a Rust client for World of Warcraft 1.12.1 (build 5875) using Myth Engine. It speaks the original network protocol and reads the player's MPQs for maps, models, audio, GlueXML and FrameXML. Supply your own installation and a compatible realm to play.

## Build and run

Use the toolchain in `rust-toolchain.toml`. Cargo expects the Myth Engine checkout at `../myth-engine-game-support`. That path can be a symlink or junction to an existing engine checkout. The engine revision for reproducible builds is recorded in [UPSTREAM.json](UPSTREAM.json).

```sh
cargo build --release --locked --no-default-features -p menilla
./target/release/menilla --data "/path/to/WoW/Data"

cargo build --release --locked -p menilla-worldview
./target/release/menilla-worldview --data "/path/to/WoW/Data"
```

The first executable opens the network client with the original login interface. The second opens the offline world viewer. On Windows the binaries have the `.exe` suffix. See the [client and viewer guide](docs/MENILLA.md) for controls and capture options, and the [test client guide](docs/MENILLA-TEST-CLIENT.md) for isolated local state.

## Comparing with Benilla

Menilla's shared `benilla-*` crates provide formats, protocol, Lua, UI and tools. [Workspace map](docs/MAP.md)

Menilla derives from [Benilla](https://github.com/samwhosung/benilla). The source is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Game assets are read from the installation at runtime.
