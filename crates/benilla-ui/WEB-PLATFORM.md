# Browser platform seam

FrameXML, layout, call dispatch and Lua UI behavior retain menilla's pinned
benilla baseline `03b99f4942a3f0f83497a9dfdc705d7a3c07a8d3`.

The wasm seam is informed by `OutThisLife/wenilla`
`d68dcc539460e8fc5169105c790443489d91ca76` (`web_saved.rs`, addon loading and
browser clocks), and the existing Myth Survivors `myth_wow_ui` adapter (source
baseline `7a403d0506fc4958f9aedb1f358d8032e3720240`, local source commit
`83703b0565c829d205fead65fe4e9d03eee62d49`).

- `web-time` preserves native clocks and supplies wasm clocks.
- Native-only optional instrumentation reads an absent process environment on
  wasm; native calls retain `std::env` semantics.
- The browser `Date` API supplies local offsets and names to the current civil
  timezone sampler. The current first-read latch, span ordering, epoch limits and
  native CRT paths remain; wenilla's older UTC-only civil implementation is not
  substituted.
- `web_saved::set_reader` installs a host-owned file reader for SavedVariables
  and loose addon reads. No reader means NotFound, matching an absent native
  file. The UI core owns no browser profile schema, localStorage namespace,
  network login or game rules.

The host must explicitly install its reader. Native disk paths still use the
original filesystem implementation. This crate does not create an application
automatically when instantiated in a Worker.

## Recovered consumer upgrade

The recovered game explicitly adopts this fixed `03b99f4` UI, replacing its
temporary `menilla-ui` copy of the earlier `7a403d0` core. Existing Web source
bytes are reused. FrameXML inheritance/OnLoad order and event error-handler
dispatch follow the newer upstream implementation; live reads still support
the pushed-snapshot host path. Movie decoding remains an upstream dependency,
without claiming Myth movie rendering or audio acceptance. See the
[consumer boundary](../../docs/UI-UPGRADE-CONSUMER.md) and `UPSTREAM.json`.

## Windows test-support seam

The existing `ZoneGuard` helper synchronizes its test `TZ` value into the Windows
CRT environment before resetting the test-only timezone latch. Rust's process
environment setter updates the OS copy; `_tzset` reads the CRT copy. The helper's
set, restore and explicit reread therefore exercise the intended test timezone.
This synchronization is compiled only for tests or `test-support`; Native
production `localtime_s`, `_tzset`, bias reads and date algorithms stay unchanged.

The existing transition-to-the-second fixture uses `EST5EDT` and the 2024-03-10
07:00 UTC transition on Windows, the same supported TZ form its stdlib tests use.
Other platforms retain the original full-rule CET fixture. Both branches retain
the before/at-second, daylight flag, standard/daylight bias and epoch-boundary
assertions for their own zone; no test is ignored or replaced with a weaker check.
