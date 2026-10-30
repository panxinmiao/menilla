import init, { audio_decode, audio_decode_sample_rate } from './wasm-api.js';
let port;
let ready = false;
self.onmessage = async ({ data }) => {
  if (data.type !== 'init' || ready) return;
  try {
    await init({ module_or_path: data.module });
    port = data.port;
    port.onmessage = ({ data: request }) => {
      if (request.type !== 'decode') return;
      try {
        const start = performance.now();
        const pcm = audio_decode(request.bytes);
        const decodeMs = performance.now() - start;
        const sampleRate = audio_decode_sample_rate();
        port.postMessage({ type: 'decoded', id: request.id, pcm, sampleRate, decodeMs }, [pcm.buffer]);
      } catch (error) {
        port.postMessage({ type: 'decode_error', id: request.id, error: String(error) });
      }
    };
    port.start();
    ready = true;
    self.postMessage({ type: 'ready' });
  } catch (error) { self.postMessage({ type: 'error', error: String(error) }); }
};
