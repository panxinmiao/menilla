# Contributing to Menilla

Start with the [build instructions](../README.md#build-and-run) and [workspace map](MAP.md).

- In a bug report, include the Menilla revision, Myth version, operating system,
  executable and reproduction steps. For a rendering issue, add the GPU,
  graphics backend, map, position and camera settings.
- Keep game-specific behavior in Menilla and general rendering facilities in
  Myth Engine. Preserve observable behavior when porting changes to shared crates.
  Record each source revision with the code that uses it.
- Reproduce the issue and run the relevant tests. For rendering changes, check
  actual pixels at the reported camera. Exercise the affected client or viewer
  entry point and report the platform and coverage.
- Keep the game installation read-only and write local test output under `out/`.
  Keep original game files, credentials and private realm details out of reports.
