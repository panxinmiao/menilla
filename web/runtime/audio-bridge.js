// Resource acquisition is asynchronous and bounded independently of the mixer.
// Neither UI updates nor already-playing music wait for this network queue.
const fetchQueue = [];
const fetching = new Map();
// Only explicitly selected startup audio is retained. Return a copy because the
// decoder transfers its buffer; an HTTP cache is not the format reader's cache.
const startupAudio = new Map();
let startupAudioBytes = 0;
let startupAudioHits = 0;
function preloadAudio(url, bytes) {
  if (!(bytes instanceof Uint8Array)) throw new TypeError('Invalid startup audio bytes');
  const previous = startupAudio.get(url);
  const total = startupAudioBytes - (previous?.byteLength || 0) + bytes.byteLength;
  if (bytes.byteLength > 16 * 1024 * 1024 || total > 16 * 1024 * 1024
      || (!previous && startupAudio.size >= 8)) throw new Error('Startup audio cache budget exceeded');
  startupAudio.set(url, bytes.slice());
  startupAudioBytes = total;
}
let activeFetches = 0;
function pumpFetches() {
  while (activeFetches < 6 && fetchQueue.length) {
    const job = fetchQueue.shift();
    activeFetches++;
    boundedFetch(job.url, job.limit).then(job.resolve, job.reject).finally(() => {
      activeFetches--; fetching.delete(job.key); pumpFetches();
    });
  }
}
async function boundedFetch(url, limit) {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), 30000);
  try {
    const response = await fetch(url, { signal: abort.signal, cache: 'default' });
    if (!response.ok) { abort.abort(); throw new Error(`Audio HTTP ${response.status}: ${url}`); }
    if ((response.headers.get('content-type') || '').includes('text/html')) { abort.abort(); throw new Error('Audio resource returned HTML'); }
    const declared = Number(response.headers.get('content-length') || 0);
    if (declared > limit) { abort.abort(); throw new Error('Encoded audio exceeds bounded fetch budget'); }
    const reader = response.body.getReader();
    const chunks = [];
    let size = 0;
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) { await reader.cancel(); throw new Error('Encoded audio exceeds bounded fetch budget'); }
      chunks.push(value);
    }
    const bytes = new Uint8Array(size);
    let offset = 0;
    for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
    return bytes;
  } finally { clearTimeout(timer); }
}
function fetchAudio(url, limit) {
  limit = Math.min(16 * 1024 * 1024, Math.max(1, Number(limit) || 0));
  if (startupAudio.has(url)) {
    const bytes = startupAudio.get(url);
    if (bytes.byteLength > limit) return Promise.reject(new Error('Encoded audio exceeds bounded fetch budget'));
    startupAudioHits++;
    return Promise.resolve(bytes.slice());
  }
  const key = `${url}|${limit}`;
  if (fetching.has(key)) return fetching.get(key);
  if (fetchQueue.length >= 4096) return Promise.reject(new Error('Audio fetch queue exhausted'));
  const pending = new Promise((resolve, reject) => fetchQueue.push({ url, limit, key, resolve, reject }));
  fetching.set(key, pending); pumpFetches();
  return pending;
}

// Browser output owns one context for its whole lifetime. Trusted input resumes
// that context; it never restarts Workers or schedules another copy of music.
class AudioBridge {
  constructor(config, preparedContext = null) {
    const module = window.__myth_wasm_module;
    if (!(module instanceof WebAssembly.Module)) throw new Error('Compiled audio WASM module unavailable');
    if (!window.AudioWorkletNode) throw new Error('AudioWorklet is unavailable');
    this.context = preparedContext || new AudioContext({ latencyHint: 'interactive' });
    this.sampleRate = this.context.sampleRate;
    config.sample_rate = this.sampleRate;
    this.closed = false;
    this.ready = false;
    this.queue = [];
    this.queueBytes = 0;
    this.events = [];
    this.errors = 0;
    this.error = null;
    this.frames = 0;
    this.initTimers = new Set();
    this.pendingPorts = new Set();
    this.metrics = { backend: 'kira-worker-audio-worklet', sampleRate: this.sampleRate,
      bufferedFrames: 0, underruns: 0, underrunFrames: 0, outputFrames: 0,
      workerFrames: 0, workerReady: false, decoderReady: false, peak: 0, clippedSamples: 0 };
    this.mixer = null;
    this.decoder = null;
    try {
      this.mixer = new Worker(new URL('./audio-worker.js', import.meta.url), { type: 'module', name: 'Myth audio mixer' });
      this.decoder = new Worker(new URL('./audio-decode-worker.js', import.meta.url), { type: 'module', name: 'Myth audio decode' });
    } catch (error) {
      this.mixer?.terminate();
      this.context.close().catch(() => {});
      throw error;
    }
    this.onGesture = () => { this.resume(); };
    window.addEventListener('pointerdown', this.onGesture, true);
    window.addEventListener('keydown', this.onGesture, true);
    this.pageCached = false;
    this.resumeAfterPageCache = false;
    this.cacheSuspension = Promise.resolve();
    this.onPageHide = event => {
      if (!event.persisted) { this.close(); return; }
      if (this.closed) return;
      // BFcache keeps the Rust instance and its voice handles alive. Closing
      // their bridge here would make the restored game permanently silent.
      this.pageCached = true;
      this.resumeAfterPageCache = this.context.state === 'running';
      this.cacheSuspension = this.context.suspend().catch(error => this.warn(error));
    };
    this.onPageShow = event => {
      if (!event.persisted || !this.pageCached || this.closed) return;
      this.pageCached = false;
      // Wait for a pending suspension before attempting resume; fast Back
      // navigation must not race suspend() and leave a running game muted.
      this.cacheSuspension.then(() => {
        if (!this.closed && !this.pageCached && this.resumeAfterPageCache) this.resume();
      });
    };
    window.addEventListener('pagehide', this.onPageHide);
    window.addEventListener('pageshow', this.onPageShow);
    // Small read-only snapshots for validation and the game's diagnostics. No
    // engine objects, save data or encoded/decoded audio are exposed here.
    window.__myth_audio_metrics = () => ({ ...this.metrics, contextState: this.context.state,
      errors: this.errors, error: this.error, closed: this.closed });
    this.start(module, config).catch(error => this.fail(error));
    // Existing permission or a gesture made while booting may already permit
    // output. A refusal retains this context, queued music and gesture hooks.
    this.resume();
  }
  fail(error) {
    if (this.closed) return;
    this.errors++;
    this.error = String(error);
    console.error('Myth audio:', this.error);
    // Initialization/processor failures retire the complete output session.
    // A broken mixer must not leave an idle decoder or suspended context alive.
    this.close();
  }
  warn(error) {
    this.errors++;
    console.warn('Myth audio clip:', String(error));
  }
  async start(module, config) {
    const ready = worker => new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Audio Worker initialization timeout')), 30000);
      this.initTimers.add(timer);
      const clear = () => { clearTimeout(timer); this.initTimers.delete(timer); };
      worker.onerror = event => { clear(); this.fail(event.message); reject(new Error(event.message)); };
      worker.onmessage = ({ data }) => {
        if (data.type === 'ready') { clear(); resolve(); }
        else if (data.type === 'error') { clear(); this.fail(data.error); reject(new Error(data.error)); }
        else if (data.type === 'decode_error') { this.warn(data.error); }
        else if (data.type === 'status') {
          this.frames = data.frames || 0;
          this.metrics.workerFrames = this.frames;
          for (const key of ['maxMixMs', 'maxUploadChunkMs', 'maxUploadFinalizeMs', 'maxDecodeMs', 'queuedEncodedBytes', 'decodeQueueLength']) {
            this.metrics[key] = data[key] || 0;
          }
          this.metrics.decodeInFlight = !!data.decodeInFlight;
          if (data.events) this.events.push(...data.events);
        }
      };
    });
    const mixerReady = ready(this.mixer);
    const decoderReady = ready(this.decoder);
    const decode = new MessageChannel();
    const output = new MessageChannel();
    this.pendingPorts.add(output.port2);
    this.mixer.postMessage({ type: 'init', module, config, decoder: decode.port1, output: output.port1 }, [decode.port1, output.port1]);
    this.decoder.postMessage({ type: 'init', module, port: decode.port2 }, [decode.port2]);
    const workletReady = this.context.audioWorklet.addModule(new URL('./audio-worklet.js', import.meta.url));
    await Promise.all([mixerReady, decoderReady, workletReady]);
    if (this.closed) { output.port2.close(); return; }
    this.metrics.workerReady = true;
    this.metrics.decoderReady = true;
    this.node = new AudioWorkletNode(this.context, 'myth-audio-output', {
      numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2], channelCount: 2,
      channelCountMode: 'explicit' });
    this.node.onprocessorerror = () => this.fail('AudioWorklet processor failed');
    this.node.port.onmessage = ({ data }) => {
      if (data.type === 'metrics') {
        Object.assign(this.metrics, data, { outputFrames: data.frames });
      } else if (data.type === 'error') this.fail(data.error);
    };
    this.node.port.postMessage({ type: 'connect', port: output.port2 }, [output.port2]);
    this.pendingPorts.delete(output.port2);
    this.node.connect(this.context.destination);
    this.ready = true;
    for (const [message, transfer] of this.queue) this.mixer.postMessage(message, transfer);
    this.queue = []; this.queueBytes = 0;
  }
  post(message, transfer = []) {
    if (this.closed) throw new Error('Audio output closed');
    if (this.error) throw new Error(this.error);
    if (this.ready) this.mixer.postMessage(message, transfer);
    else {
      const size = transfer.reduce((sum, buffer) => sum + buffer.byteLength, 0);
      if (this.queueBytes + size > 64 * 1024 * 1024 || this.queue.length > 8192) throw new Error('Audio startup queue budget exceeded');
      this.queueBytes += size;
      this.queue.push([message, transfer]);
    }
  }
  command(command) { this.post({ type: 'command', command }); }
  decode(id, bytes) { this.post({ type: 'decode', id, bytes }, [bytes.buffer]); }
  pcm(id, pcm, sampleRate) { this.post({ type: 'pcm', id, pcm, sampleRate }, [pcm.buffer]); }
  snapshot() {
    const events = this.events; this.events = [];
    return JSON.stringify({ running: this.ready && !this.error && this.context.state === 'running',
      frames: this.frames, errors: this.errors, error: this.error, events });
  }
  suspended() { return this.context.state === 'suspended'; }
  resume() {
    if (this.closed || this.context.state === 'running') return;
    this.context.resume().catch(error => {
      // A restored page may need another trusted gesture. Keep this same
      // context and the gesture listeners available instead of destroying it.
      if (error?.name !== 'NotAllowedError') this.fail(error);
    });
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    this.ready = false;
    for (const timer of this.initTimers) clearTimeout(timer);
    this.initTimers.clear();
    for (const port of this.pendingPorts) port.close();
    this.pendingPorts.clear();
    window.removeEventListener('pointerdown', this.onGesture, true);
    window.removeEventListener('keydown', this.onGesture, true);
    window.removeEventListener('pagehide', this.onPageHide);
    window.removeEventListener('pageshow', this.onPageShow);
    this.node?.port.postMessage({ type: 'close' });
    this.node?.disconnect();
    this.node?.port.close();
    this.mixer?.terminate(); this.decoder?.terminate();
    this.queue = []; this.events = [];
    this.context.close().catch(() => {});
  }
}
export function installAudioBridge() {
  let preparedContext = null;
  const forgetEarlyHooks = () => {
    window.removeEventListener('pointerdown', earlyGesture, true);
    window.removeEventListener('keydown', earlyGesture, true);
    window.removeEventListener('pagehide', earlyDeparture);
  };
  const earlyGesture = () => {
    try {
      preparedContext ||= new AudioContext({ latencyHint: 'interactive' });
      preparedContext.resume().catch(() => {});
    } catch { /* Output creation still reports a real failure when requested. */ }
  };
  const earlyDeparture = event => {
    if (event.persisted) return;
    forgetEarlyHooks();
    preparedContext?.close().catch(() => {});
    preparedContext = null;
  };
  // Install before any network/WASM wait, so a click on the loading screen
  // unlocks the exact output context later used by the mixer, never a dummy one.
  window.addEventListener('pointerdown', earlyGesture, true);
  window.addEventListener('keydown', earlyGesture, true);
  window.addEventListener('pagehide', earlyDeparture);
  window.__myth_audio_fetch = fetchAudio;
  window.__myth_audio_preload = preloadAudio;
  window.__myth_audio_prefetch_metrics = () => ({ files: startupAudio.size, bytes: startupAudioBytes, hits: startupAudioHits });
  window.__myth_audio_create = config => {
    const context = preparedContext;
    preparedContext = null;
    forgetEarlyHooks();
    try { return new AudioBridge(JSON.parse(config), context); }
    catch (error) { if (context && context.state !== 'closed') context.close().catch(() => {}); throw error; }
  };
}
