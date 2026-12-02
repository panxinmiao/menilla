# Contributing to Menilla

Start with the [development method](METHOD.md), the [workspace map](MAP.md) and the [client build instructions](../README.md). For a behavior change, give the client build, expected and observed behavior, and a way to reproduce it. For a rendering report include the map, position, camera and relevant client settings. A packet sequence, stock UI call or client address can help identify the matching code.

Implement WoW-specific behavior in the appropriate Menilla crate. The shared parsers, protocol, Lua and UI crates have callers across backends and platforms. Preserve their observable behavior when porting upstream fixes. Generic rendering facilities belong in Myth Engine. Keep revision-specific evidence with the affected mechanism.

Run the relevant Cargo tests and exercise the affected client or viewer entry point. Record the checks performed, including the platform and whether original assets or a live realm were used. Keep game data and account information outside patches and reports. The upstream project's own contribution process is documented in `docs/CONTRIBUTING.md` on the reference branch.
