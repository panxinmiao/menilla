import init, { audio_worker_init, audio_worker_command,
  audio_worker_render, audio_worker_status, audio_worker_pcm_begin,
  audio_worker_pcm_append, audio_worker_pcm_end } from './wasm-api.js';
let ready = false;
let output;
let decoder;
let closed = false;
let pendingDecodeBytes = 0;
const decodeQueue = [];
let activeDecode = null;
function dispatchDecode() {
  if (closed || activeDecode || !decodeQueue.length) return;
  activeDecode = decodeQueue.shift();
  decoder.postMessage(activeDecode.message, [activeDecode.message.bytes.buffer]);
}
let statusBlocks = 0;
let maxMixMs = 0;
let maxUploadChunkMs = 0;
let maxUploadFinalizeMs = 0;
let maxDecodeMs = 0;
const uploadYield = new MessageChannel();
const yieldResolvers = [];
uploadYield.port1.onmessage = () => yieldResolvers.shift()?.();
function yieldUpload() {
  return new Promise(resolve => { yieldResolvers.push(resolve); uploadYield.port2.postMessage(0); });
}
function reportStatus() {
  const snapshot = JSON.parse(audio_worker_status());
  self.postMessage({ type: 'status', ...snapshot, maxMixMs, maxUploadChunkMs,
    maxUploadFinalizeMs, maxDecodeMs, queuedEncodedBytes: pendingDecodeBytes,
    decodeQueueLength: decodeQueue.length, decodeInFlight: !!activeDecode });
}
function command(value) {
  audio_worker_command(typeof value === 'string' ? value : JSON.stringify(value));
}
function failDecode(id, error) {
  command({ op: 'decode_failed', clip: id });
  self.postMessage({ type: 'decode_error', id, error: String(error) });
  reportStatus();
}
async function installPcm(id, pcm, sampleRate) {
  try {
    if (!(pcm instanceof Float32Array) || pcm.length % 2) throw new Error('Invalid stereo audio PCM');
    audio_worker_pcm_begin(id, pcm.length / 2, sampleRate);
    for (let offset = 0; offset < pcm.length; offset += 16384) {
      if (closed) return;
      const start = performance.now();
      audio_worker_pcm_append(id, pcm.subarray(offset, offset + 16384));
      maxUploadChunkMs = Math.max(maxUploadChunkMs, performance.now() - start);
      // Refill messages and stop/pause commands get a turn between uploads.
      await yieldUpload();
    }
    if (!closed) {
      const start = performance.now();
      audio_worker_pcm_end(id);
      maxUploadFinalizeMs = Math.max(maxUploadFinalizeMs, performance.now() - start);
    }
  } catch (error) { if (!closed) failDecode(id, error); }
}
function handle(message) {
  if (closed) return;
  try {
    if (message.type === 'command') {
      command(message.command);
    } else if (message.type === 'decode') {
      if (pendingDecodeBytes + message.bytes.byteLength > 64 * 1024 * 1024) {
        failDecode(message.id, 'Audio decoder queue exceeds 64 MiB'); return;
      }
      pendingDecodeBytes += message.bytes.byteLength;
      decodeQueue.push({ message, size: message.bytes.byteLength });
      dispatchDecode();
    } else if (message.type === 'pcm') {
      void installPcm(message.id, message.pcm, message.sampleRate);
    } else if (message.type === 'close') {
      closed = true;
      output?.close(); decoder?.close();
      uploadYield.port1.close(); uploadYield.port2.close(); self.close();
    }
  } catch (error) {
    if (message.id !== undefined) failDecode(message.id, error);
    else self.postMessage({ type: 'error', error: String(error) });
  }
}
self.onmessage = async ({ data }) => {
  if (data.type !== 'init' || ready) return;
  try {
    await init({ module_or_path: data.module });
    audio_worker_init(JSON.stringify(data.config));
    output = data.output;
    decoder = data.decoder;
    decoder.onmessage = async ({ data: result }) => {
      if (closed) return;
      if (!activeDecode || result.id !== activeDecode.message.id) {
        self.postMessage({ type: 'error', error: 'Out-of-order audio decode response' });
        return;
      }
      try {
        if (result.type === 'decoded') {
          maxDecodeMs = Math.max(maxDecodeMs, result.decodeMs || 0);
          // At most ONE transferred decoded buffer waits for admission. Only
          // release decoder credit after chunked installation is complete.
          await installPcm(result.id, result.pcm, result.sampleRate);
        } else if (result.type === 'decode_error') { failDecode(result.id, result.error); }
      } finally {
        pendingDecodeBytes = Math.max(0, pendingDecodeBytes - activeDecode.size);
        activeDecode = null;
        dispatchDecode();
      }
    };
    output.onmessage = ({ data: request }) => {
      if (request.type !== 'need' || closed) return;
      try {
        if (!Number.isSafeInteger(request.frames) || request.frames < 0 || request.frames > 8192) throw new Error('Invalid audio refill');
        let remaining = request.frames;
        while (remaining > 0) {
          const frames = Math.min(remaining, 1024);
          const start = performance.now();
          const pcm = audio_worker_render(frames);
          maxMixMs = Math.max(maxMixMs, performance.now() - start);
          output.postMessage({ type: 'pcm', pcm }, [pcm.buffer]);
          remaining -= frames;
          if (++statusBlocks % 4 === 0) reportStatus();
        }
      } catch (error) { self.postMessage({ type: 'error', error: String(error) }); }
    };
    decoder.start(); output.start();
    self.onmessage = ({ data: command }) => handle(command);
    ready = true;
    self.postMessage({ type: 'ready' });
  } catch (error) { self.postMessage({ type: 'error', error: String(error) }); }
};
