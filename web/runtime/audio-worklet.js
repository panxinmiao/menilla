// Independent audio render thread. No WASM, archive reads, timers, promises or
// per-sample allocations are permitted in process(). PCM comes directly from
// the Kira Worker through a MessagePort, never through the page event loop.
const CAPACITY = 16384;
const TARGET = 4096;
const BLOCK = 1024;
const RAMP = 64;

class MythAudioOutput extends AudioWorkletProcessor {
  constructor() {
    super();
    this.ring = new Float32Array(CAPACITY * 2);
    this.read = 0;
    this.write = 0;
    this.available = 0;
    this.pending = 0;
    this.mixer = null;
    this.closed = false;
    this.started = false;
    this.starved = false;
    this.lastLeft = 0;
    this.lastRight = 0;
    this.fade = 0;
    this.recovery = 0;
    this.frames = 0;
    this.underruns = 0;
    this.underrunFrames = 0;
    this.peak = 0;
    this.clippedSamples = 0;
    this.callbacks = 0;
    this.port.onmessage = ({ data }) => {
      if (data.type === 'connect') {
        this.mixer = data.port;
        this.mixer.onmessage = ({ data: block }) => this.receive(block);
        this.mixer.start();
        this.request();
      } else if (data.type === 'close') {
        this.closed = true;
        this.mixer?.close();
      }
    };
  }
  receive(message) {
    if (this.closed || message.type !== 'pcm') return;
    const pcm = message.pcm;
    if (!(pcm instanceof Float32Array) || pcm.length % 2 !== 0) return;
    const count = pcm.length / 2;
    this.pending = Math.max(0, this.pending - count);
    if (count > CAPACITY - this.available) {
      this.port.postMessage({ type: 'error', error: 'AudioWorklet PCM capacity exceeded' });
      return;
    }
    for (let i = 0; i < count; ++i) {
      this.ring[this.write * 2] = Number.isFinite(pcm[i * 2]) ? pcm[i * 2] : 0;
      this.ring[this.write * 2 + 1] = Number.isFinite(pcm[i * 2 + 1]) ? pcm[i * 2 + 1] : 0;
      this.write = (this.write + 1) % CAPACITY;
    }
    this.available += count;
    if (!this.started && this.available >= BLOCK) {
      this.started = true;
      this.recovery = RAMP;
    }
    this.request();
  }
  request() {
    if (!this.mixer || this.closed) return;
    const missing = TARGET - this.available - this.pending;
    if (missing < BLOCK) return;
    const frames = Math.floor(missing / BLOCK) * BLOCK;
    this.pending += frames;
    this.mixer.postMessage({ type: 'need', frames });
  }
  limit(value) {
    const abs = Math.abs(value);
    this.peak = Math.max(this.peak, abs);
    if (abs <= 0.9) return value;
    if (abs > 1) this.clippedSamples++;
    // A continuous soft knee avoids hard digital clipping on dense combat.
    const extra = abs - 0.9;
    return Math.sign(value) * (0.9 + 0.1 * extra / (0.1 + extra));
  }
  process(_inputs, outputs) {
    if (this.closed) return false;
    const output = outputs[0];
    if (!output || !output[0]) return true;
    const left = output[0];
    const right = output[1] || left;
    for (let i = 0; i < left.length; ++i) {
      if (this.started && this.available > 0) {
        if (this.starved) { this.starved = false; this.recovery = RAMP; }
        let l = this.ring[this.read * 2];
        let r = this.ring[this.read * 2 + 1];
        this.read = (this.read + 1) % CAPACITY;
        this.available--;
        if (this.recovery > 0) {
          const gain = (RAMP - this.recovery--) / RAMP;
          l *= gain; r *= gain;
        }
        this.lastLeft = this.limit(l); this.lastRight = this.limit(r);
        left[i] = this.lastLeft; right[i] = this.lastRight;
      } else {
        if (this.started) {
          if (!this.starved) { this.starved = true; this.underruns++; this.fade = RAMP; }
          this.underrunFrames++;
        }
        const gain = Math.max(0, this.fade--) / RAMP;
        left[i] = this.lastLeft * gain; right[i] = this.lastRight * gain;
      }
    }
    this.frames += left.length;
    this.request();
    if (++this.callbacks % 128 === 0) {
      this.port.postMessage({ type: 'metrics', frames: this.frames,
        bufferedFrames: this.available, pendingFrames: this.pending,
        underruns: this.underruns, underrunFrames: this.underrunFrames,
        peak: this.peak, clippedSamples: this.clippedSamples });
    }
    return true;
  }
}
registerProcessor('myth-audio-output', MythAudioOutput);
