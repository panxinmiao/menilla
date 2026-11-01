# Menilla browser runtime

Shared bounded asset transport and Worker/AudioWorklet output, extracted from the working Survivors client. The application supplies `wasm-api.js` reexporting its wasm-bindgen module, a compiled WebAssembly.Module and explicit entry points. No WASM start hook may launch a window in worker instances.

Asset receive budgets, ACK backpressure, cancellation, file cache and audio decode/mix scheduling are retained. Application boot, save locks, translation and content prefetch selection stay in the consumer. Survivors' `scripts/Build-Web.ps1` currently consumes `audio-bridge.js` and `audio-worklet.js` directly here. Its other Worker/asset modules still have application API differences; their extraction alone is not a completed consumer switch. Do not maintain another copy of the two shared output modules under the game.

Install the audio bridge before boot's network/WASM waits. A loading-screen gesture unlocks the same context later owned by the output bridge; autoplay refusal retains it and its queued commands for the next gesture. `__myth_audio_preload(url, bytes)` retains only explicitly selected startup audio, bounded to eight files and 16 MiB total. The asynchronous audio reader returns independent copies because decoder transfers consume their buffers. It does not prefetch content or change source music lifetimes. `__myth_audio_prefetch_metrics()` exposes aggregate counts only.

Run the existing runtime contracts with `node --test *.test.mjs` in this directory. These are transport/unit contracts, not real WebGPU/audio acceptance.
