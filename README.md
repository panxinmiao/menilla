[简体中文](README_zh.md)

# Menilla

Menilla is an independent Rust client and offline world viewer for World of Warcraft 1.12.1 (build 5875), built with Myth Engine. It is a fork of Benilla. Menilla keeps Benilla’s asset readers, Lua and interface runtime, and network protocol, and integrates them with Myth’s native renderer. [Myth Engine](https://github.com/panxinmiao/myth) · [Benilla](https://github.com/samwhosung/benilla)

## What you can run

| Entry point | What it does |
| --- | --- |
| `menilla-worldview` | Explore terrain, buildings and animated models with a free camera. Preview time of day, weather and water, or capture a frame. Runs offline without a realm or account. |
| `menilla` | Open the original login interface using local game data and connect to a compatible 1.12.1 realm. Client compatibility is still in development. |

The shared Web runtime provides asset loading, workers and audio for browser consumers. Menilla’s standalone viewer and network client are native applications.

## Build and run

You need Rust 1.98.1, a native build toolchain, and the `Data` directory from your own legally obtained 1.12.1 installation. On Windows, use the MSVC build tools. On macOS, install the Xcode command-line tools. On Debian or Ubuntu, install a C toolchain, `pkg-config`, `libasound2-dev` and `libudev-dev`. [Rust toolchain](rust-toolchain.toml)

Cargo fetches Myth Engine 0.4.0 from crates.io and uses the versions recorded in `Cargo.lock`. [Myth Engine 0.4.0](https://crates.io/crates/myth-engine/0.4.0)

From the Menilla repository root, start with the offline viewer:

```sh
cargo run --release --locked --no-default-features -p menilla-worldview -- --data "/path/to/WoW/Data"
```

Hold the right mouse button to look around, use W/A/S/D to move and Q/E to descend or ascend. The viewer opens game data read-only. For fixed cameras, asset checks and offline captures, see the [viewer guide](docs/MENILLA.md#build-and-run).

To open the network client, run the following command and set your compatible realm on the login screen. Keep the state directory outside the original installation.

```sh
cargo run --release --locked --no-default-features -p menilla -- --data "/path/to/WoW/Data" --state out/menilla-state
```

On Windows, replace the sample data path with one such as `"C:\Games\WoW\Data"`. Cargo builds `menilla-worldview.exe` and `menilla.exe` on Windows.

## Fullscreen performance

Menilla with Myth Engine 0.4.0 on an Apple M5 Pro, tested in Northshire on a live VMaNGOS test realm with VSync and the application frame cap disabled. Frame intervals are measured between consecutive `present()` returns.

| Fullscreen pixels | Presents/s | Mean frame interval | P95 | P99 |
| --- | ---: | ---: | ---: | ---: |
| 3024×1898 (native fullscreen) | 256.3 | 3.90 ms | 4.31 ms | 6.01 ms |
| 1920×1200 | 284.2 | 3.52 ms | 3.91 ms | 4.74 ms |

[Test conditions and per-phase results](docs/MENILLA.md#live-northshire-performance)

## How Menilla uses Myth

- The `benilla-*` crates read the MPQ patch chain and decode terrain, textures and M2/WMO geometry. They also provide the shared protocol, Lua and FrameXML runtime.
- `menilla-assets` converts decoded models, textures and terrain into Myth resources, including materials, skeletons and animation clips.
- `menilla-world` streams terrain and world objects as the camera moves. It uses Myth to render and compose world geometry, skeletal animation, environment effects and the interface.

The client and viewer share the same world integration. [Workspace map](docs/MAP.md)

## Contributing

For a bug report, include your Menilla revision, Myth version, operating system, and steps to reproduce. For a rendering issue, add the GPU, backend, map, position and camera settings. Redact account and realm credentials, and keep original game files out of reports and patches. [Contribution guide](docs/CONTRIBUTING.md)

## License and credits

Menilla’s project source is dual-licensed under MIT or Apache-2.0. Menilla derives from Benilla and retains upstream copyright and license notices. Dependency and component notices remain with their respective sources. [MIT](LICENSE-MIT) · [Apache-2.0](LICENSE-APACHE) · [Upstream provenance](UPSTREAM.json) · [Reference tables](reference/README.md)

Menilla reads the user’s game installation at runtime. The game data is governed by its own terms. World of Warcraft is a trademark of Blizzard Entertainment, Inc.
