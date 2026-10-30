# Menilla browser runtime

Shared bounded asset transport and Worker/AudioWorklet output, extracted from the working Survivors client. The application supplies `wasm-api.js` reexporting its wasm-bindgen module, a compiled WebAssembly.Module and explicit entry points. No WASM start hook may launch a window in worker instances.

Asset receive budgets, ACK backpressure, cancellation, file cache and audio decode/mix scheduling are retained. Application boot, save locks, translation and content prefetch selection stay in the consumer. `scripts/Build-Web.ps1` in Survivors copies these sources into its verified release; do not maintain a second runtime under the game.

Run the existing runtime contracts with `node --test *.test.mjs` in this directory. These are transport/unit contracts, not real WebGPU/audio acceptance.
