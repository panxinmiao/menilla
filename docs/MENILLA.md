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
