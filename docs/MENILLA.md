# Menilla runtime guide

Menilla provides an offline world viewer and a native network client. Both use
your local World of Warcraft 1.12.1 (build 5875) installation.

## Build and run

See the [build requirements](../README.md#build-and-run) for the Rust toolchain,
the Myth dependency and platform prerequisites. Use a complete `Data` directory
and keep client state and capture output outside the game installation.

On Windows, build both programs and open the offline viewer:

```powershell
cargo build --release --locked --no-default-features -p menilla-worldview -p menilla
.\target\release\menilla-worldview.exe --data "C:\Games\WoW\Data"
```

Start the network client and set a compatible realm on the login screen:

```powershell
.\target\release\menilla.exe --data "C:\Games\WoW\Data" --state out/menilla-state
```

`--data` takes precedence over `WOW_DATA`. If a program reports that an
MPQ archive is missing, check that the path points to the complete 1.12.1
installation's `Data` directory. For all options, run either program with `--help`.

## Viewer controls

| Action | Control |
| --- | --- |
| Move and change height | W/A/S/D and Q/E |
| Look and adjust speed | Right mouse button, mouse wheel and Shift |
| Reset, select an animation or pause | Home, Tab and Space |
| Toggle the tool overlay | F1 |

## Asset checks and captures

With `$data` set to your installation's Data directory:

```powershell
.\target\release\menilla-worldview.exe --data $data --verify-assets out/assets.json
.\target\release\menilla-worldview.exe --data $data --capture out/world.png --seconds 1
.\target\release\menilla-worldview.exe --data $data --check 10 --silent
```

`--verify-assets` decodes the viewer's assets on the CPU. `--capture` renders
offscreen and writes a PNG with a JSON report. `--check` opens the native window
for a bounded interval. Use `--map`, `--at`, `--eye` and `--look` to describe a
repeatable location and camera.

## macOS release validation

The December 11, 2026 run used Menilla `0867ee50`, crates.io Myth Engine `0.4.0`,
Rust 1.98.1, macOS 26.5.2, and an Apple M5 Pro with a 20-core GPU. Both native
programs were built with `--release --locked --no-default-features`.

| Check | Result |
| --- | --- |
| Rust workspace, empty `WOW_DATA` | The test runner reported 6,555 passes, 0 failures and 300 ignored tests. The skip log recorded 419 data-dependent early returns. |
| Dependencies and generated messages | All-feature engine dependency boundary passed. All 465 message catalog rows matched. |
| Rustdoc links | The gate passed after fixing 23 links to removed symbols. |
| Web runtime | 51 tests passed. Worker transport and bounded credit checks passed. |
| Native client library, release features | The test runner reported 518 passes and 235 ignored tests. The data skip log recorded 12 early returns. |
| Installed UI and protocol fixtures | 7 passed using the installed UI and an in-process transport. Covered loot, party and raid, bank, mail, quest, world map and minimap. |
| CPU asset verification | 9 resident terrain tiles, 2,304 terrain chunks, 27 world model objects and 643 unique resident models. No load or UI errors. |
| Metal readback | The Northshire world and the first-launch login scene both produced 1920×1200 images. The client reported 60 rendered frames and zero capture errors. |
| Native client lifecycle | The installed Metal test passed through login, character selection, world entry and logout using an in-process transport. |

Four historical comparison tests depended on three JSON files absent from
the public checkout and were removed. The workspace still checks shadow
clipping, creature animation and picking. A deterministic picking test
covers tangent, rear-facing and off-axis rays and the missing-radius case.
The local run used the installed game data for the installed tests. Windows,
Linux, the external reference checkout and the addon corpus were outside
this validation run.

### Live Northshire performance

The native client connected to a dedicated VMaNGOS test realm using the
`ship --locked --no-default-features` build and one render worker. Each route
started at the server-confirmed Northshire position. After about 46 seconds of
warmup, it measured 12 seconds standing and 22 seconds turning in each direction.
The client remained foreground, and each phase omits the first and last 0.2
seconds. In-game camera samples confirmed both turns.

The tests used Metal Immediate on the 120 Hz built-in panel with VSync and
application frame pacing disabled, a 350-yard draw distance, 1× MSAA, no ground
clutter, rain grade 0.65, and sound muted. The notched panel's original
3024×1964 mode provided a 3024×1898 fullscreen drawable.

| Fullscreen drawable | Intervals | Mean (ms) | P50 (ms) | P95 (ms) | P99 (ms) | Presents/s | Process CPU (ms/frame) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 3024×1898 | 14,043 | 3.901 | 3.865 | 4.311 | 6.006 | 256.3 | 8.215 |
| 1920×1200 | 15,572 | 3.518 | 3.479 | 3.906 | 4.736 | 284.2 | 7.662 |

| Route phase | 3024×1898 presents/s | 1920×1200 presents/s | 3024×1898 P99 (ms) | 1920×1200 P99 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Standing | 274.2 | 291.2 | 5.510 | 4.111 |
| Turning left | 249.3 | 279.7 | 4.642 | 5.647 |
| Turning right | 253.7 | 285.1 | 8.319 | 4.119 |

The local probe measured consecutive returns from the primary
`wgpu::SurfaceTexture::present()` call. One valid process supplied each row.
The CPU column sums time spent across the client's threads per interval.
At 3024×1898, 99.59% of intervals were shorter than the panel's 8.33 ms
refresh period. At 1920×1200 the fraction was 99.90%. A first run was
discarded after a synthetic key release failed to stop the camera. Both
recorded runs confirmed that the camera stopped between turns.

Set `WOW_DATA` to the `Data` directory of a local 1.12.1 build 5875 installation
before running the asset and readback checks.

```sh
cargo build --release --locked --no-default-features -p menilla -p menilla-worldview
mkdir -p out/release-validation
set -- --data "$WOW_DATA" --map Azeroth --at=-8949.95,-132.49,83.53 \
  --eye=-8949.95,-132.49,110 --look=0,-28.64789 --minute 720 \
  --weather 1,0.65 --radius 1 --size 1920x1200 --silent
target/release/menilla-worldview "$@" --verify-assets out/release-validation/assets.json
target/release/menilla-worldview "$@" --capture out/release-validation/northshire.png
target/release/menilla --data "$WOW_DATA" --size 1920x1200 --silent \
  --capture out/release-validation/login.png
```
