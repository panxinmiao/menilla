# Menilla workspace map

| Area | Crates | Role |
| --- | --- | --- |
| Native entry points | `menilla`, `menilla-worldview` | Network client and offline viewer |
| Client and session | `menilla-app`, `menilla-session`, `menilla-movement` | Native window, stock UI and input bindings, login and world connections, movement |
| World and resources | `menilla-world`, `menilla-assets` | Residency and visibility, scene composition, model preparation, materials and animation |
| Effects and audio | `menilla-ffx`, `menilla-audio` | Post-processing and sound playback |
| Browser host | `menilla-web-host` | Browser integration |
| Archive and file formats | `benilla-bytes`, `benilla-mpq`, `benilla-formats`, `benilla-adt`, `benilla-blp`, `benilla-dbc`, `benilla-m2`, `benilla-movie`, `benilla-wdt`, `benilla-wmo` | MPQ patch chain, binary readers and WoW data |
| Network protocol | `benilla-protocol`, `benilla-srp` | Packet encoding, decoding and authentication |
| Stock interface | `benilla-lua`, `benilla-mlua`, `benilla-ui` | Lua execution, host bindings and FrameXML |
| Tools | `benilla-buildstamp`, `benilla-visual` | Build metadata and image comparison |

Use `cargo metadata --no-deps --format-version 1` for the current package paths and targets. The [Menilla guide](MENILLA.md) describes the runtime, and the [Web guide](WEB.md) describes browser integration.
