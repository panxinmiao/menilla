# Menilla browser runtime

Shared bounded asset transport and Worker/AudioWorklet output, extracted from the working Survivors client. The application supplies `wasm-api.js` reexporting its wasm-bindgen module, a compiled WebAssembly.Module and explicit entry points. No WASM start hook may launch a window in worker instances.

Asset receive budgets, ACK backpressure, cancellation, file cache and audio decode/mix scheduling are retained. Application boot, save locks, translation and content prefetch selection stay in the consumer. Survivors' `scripts/Build-Web.ps1` consumes all seven runtime modules directly here; its only Worker binding is the application-owned `wasm-api.js` reexport. Do not maintain another copy of these modules or their unit contracts under the game.

The current scene transfer contract bounds encoded `package_terrain`, `package_atmosphere`, `package_surface` and `package_body_geometry` fragments to 256 KiB. Lighting and environment remain complete objects with the existing 512 MiB single-payload wire limit. The eight-item/8 MiB credit window admits one indivisible large object alone; receive preserves sequence, acknowledges only successful consumption and never acknowledges a cancelled callback. Packet assembly and exact offsets remain checked by the Rust receiver.

Install the audio bridge before boot's network/WASM waits. A loading-screen gesture unlocks the same context later owned by the output bridge; autoplay refusal retains it and its queued commands for the next gesture. `__myth_audio_preload(url, bytes)` retains only explicitly selected startup audio, bounded to eight files and 16 MiB total. The asynchronous audio reader returns independent copies because decoder transfers consume their buffers. It does not prefetch content or change source music lifetimes. `__myth_audio_prefetch_metrics()` exposes aggregate counts only.

Run the existing runtime contracts with `node --test *.test.mjs` in this directory. These are transport/unit contracts, not real WebGPU/audio acceptance.
