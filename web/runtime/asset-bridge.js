import {hintKey, readHints, saveHints, publishedHints, publishedBundles, mergeHints} from './asset-prefetch.js';
// A small credit window bounds Worker output without making each tiny texture
// wait an entire display frame. A large single object occupies the window alone.
export class AssetTransferWindow {
  constructor(read, send, maxItems = 8, maxBytes = 8 * 1024 * 1024) {
    this.read = read; this.send = send; this.maxItems = maxItems; this.maxBytes = maxBytes;
    this.outstanding = new Map(); this.bytes = 0; this.serial = 0;
    this.pending = null; this.exhausted = false; this.completed = false;
  }
  pump() {
    while (!this.exhausted && this.outstanding.size < this.maxItems && this.bytes < this.maxBytes) {
      const item = this.pending ?? this.read();
      this.pending = null;
      if (item === null) { this.exhausted = true; break; }
      const bytes = item.buffer.byteLength;
      if (this.outstanding.size && this.bytes + bytes > this.maxBytes) { this.pending = item; break; }
      item.sequence = ++this.serial;
      this.outstanding.set(item.sequence, bytes); this.bytes += bytes;
      this.send(item);
    }
    if (this.exhausted && !this.outstanding.size && !this.completed) {
      this.completed = true; this.send({kind: 'done'});
    }
  }
  acknowledge(sequence) {
    if (!this.outstanding.has(sequence)) return;
    this.bytes -= this.outstanding.get(sequence); this.outstanding.delete(sequence); this.pump();
  }
}

function messageScheduler(run) {
  const channel = new MessageChannel();
  channel.port1.onmessage = run;
  return {
    schedule() { channel.port2.postMessage(null); },
    close() { channel.port1.onmessage = null; channel.port1.close(); channel.port2.close(); },
  };
}

// Pure CPU delivery, deliberately independent of requestAnimationFrame/WebGPU.
// The sender still owns the credit window; ACK follows successful consumption.
// Yield after 4 ms or 8 items, with one indivisible large item allowed per task.
export class AssetReceivePump {
  constructor({consume, acknowledge, finished, failed, record, stats},
      {now = () => performance.now(), createScheduler = messageScheduler, budgetMs = 4, maxItems = 8} = {}) {
    Object.assign(this, {consume, acknowledge, finished, failed, record, stats, now, budgetMs, maxItems});
    this.queue = []; this.progress = null; this.bytes = 0; this.lastSequence = 0;
    this.closed = false; this.scheduled = false; this.running = false;
    this.scheduler = createScheduler(() => this.drain());
  }
  push(data) {
    if (this.closed) return;
    if (data.kind === 'progress') this.progress = {data, at: this.now()};
    else {
      const bytes = data.buffer?.byteLength ?? 0;
      // Reject query-data oversize before queueing or invoking the WASM receiver,
      // which would otherwise copy the whole ArrayBuffer before decoding it.
      // Current scene packets fragment these byte streams before encoding.
      // Lighting/environment are complete objects, subject to the single-item
      // wire limit rather than the fragment limit; credits still bound queues.
      const fragment = data.kind === 'package_terrain' || data.kind === 'package_atmosphere' || data.kind === 'package_surface' || data.kind === 'package_body_geometry';
      const maxPayloadBytes = fragment ? 256 * 1024 : 512 * 1024 * 1024;
      if (data.buffer && (!Number.isSafeInteger(data.sequence) || data.sequence !== this.lastSequence + 1
          || bytes > maxPayloadBytes || this.queue.filter(v => v.data.buffer).length >= 8
          || (this.bytes > 0 && this.bytes + bytes > 8 * 1024 * 1024))) {
        this.close(); this.failed(new Error('Asset Worker exceeded its receive credit or sequence contract')); return;
      }
      if (data.buffer) this.lastSequence = data.sequence;
      this.queue.push({data, at: this.now(), bytes}); this.bytes += bytes;
      this.stats.maxQueuedBytes = Math.max(this.stats.maxQueuedBytes || 0, this.bytes);
      this.stats.maxQueuedItems = Math.max(this.stats.maxQueuedItems || 0, this.queue.length);
    }
    if (!this.scheduled && !this.running) {
      this.scheduled = true; this.scheduler.schedule();
    }
  }
  drain() {
    if (this.closed || this.running) return;
    this.scheduled = false; this.running = true;
    const started = this.now();
    this.stats.dispatches = (this.stats.dispatches || 0) + 1;
    try {
      for (let count = 0; count < this.maxItems; count++) {
        const item = this.progress ?? this.queue.shift();
        if (!item) break;
        if (this.progress === item) this.progress = null; else this.bytes -= item.bytes;
        const itemStarted = this.now();
        const wait = itemStarted - item.at;
        this.stats.queueWaitMs = (this.stats.queueWaitMs || 0) + wait;
        this.stats.maxQueueWaitMs = Math.max(this.stats.maxQueueWaitMs || 0, wait);
        const accepted = this.consume(item.data);
        const duration = this.now() - itemStarted;
        this.record(item.data, duration);
        if (this.closed) return; // Cancellation from a callback never earns ACK.
        if (accepted === false) { this.close(); this.finished('error'); return; }
        if (Number.isSafeInteger(item.data.sequence)) {
          this.acknowledge(item.data.sequence);
          this.stats.acknowledged = (this.stats.acknowledged || 0) + 1;
        }
        if (item.data.kind === 'done' || item.data.kind === 'error') {
          this.close(); this.finished(item.data.kind); return;
        }
        if (this.now() - started >= this.budgetMs) break;
      }
    } catch (error) {
      this.close(); this.failed(error);
    } finally {
      this.running = false;
      this.stats.maxDispatchMs = Math.max(this.stats.maxDispatchMs || 0, this.now() - started);
      if (!this.closed && (this.progress || this.queue.length) && !this.scheduled) {
        this.scheduled = true; this.scheduler.schedule();
      }
    }
  }
  close() {
    if (this.closed) return;
    this.closed = true; this.progress = null; this.queue.length = 0; this.bytes = 0;
    this.scheduler.close();
  }
}

// Shared by map and wardrobe jobs; never stores game state or advances rules.
export function installAssetWorkers(module, receiveScheduling, readSets) {
  if (!(module instanceof WebAssembly.Module)) throw new Error('Asset workers require a compiled WASM module');
  globalThis.__myth_asset_start = (request, receive) => {
    const descriptor = JSON.parse(request);
    globalThis.__myth_cancel_background_prefetch?.();
    const hintsKey = hintKey(descriptor);
    descriptor.prefetch_names = mergeHints(readHints(hintsKey), publishedHints(readSets, descriptor));
    const bundles = publishedBundles(readSets, descriptor);
    if (bundles) descriptor.bundles = bundles;
    request = JSON.stringify(descriptor);
    const summary = {kind: descriptor.kind, region: descriptor.region, cacheHit: descriptor.cached_manifest !== undefined, started: performance.now(), status: 'decoding', prepareMs: 0, decodeMs: 0, bytes: 0, payloads: 0, receiveMs: 0, maxReceiveMs: 0, byKind: {}, stages: {}};
    const records = globalThis.__myth_asset_stats ??= [];
    records.push(summary);
    if (records.length > 12) records.splice(0, records.length - 12);
    const worker = new Worker(new URL('./asset-worker.js', import.meta.url), {type: 'module', name: 'Myth asset decoder'});
    let stopped = false;
    let pump;
    const stop = () => {
      if (stopped) return;
      stopped = true; pump?.close(); worker.terminate();
      summary.elapsedMs = performance.now() - summary.started;
      if (summary.status !== 'done' && summary.status !== 'error') summary.status = 'cancelled';
    };
    const finish = status => {
      summary.status = status;
      if (summary.preparedAt !== undefined) summary.transportMs = performance.now() - summary.preparedAt;
      stop();
    };
    const failure = error => {
      try { receive({kind: 'error', detail: error?.message || String(error)}); }
      finally { finish('error'); }
    };
    try {
      pump = new AssetReceivePump({consume: receive, stats: summary,
      acknowledge: sequence => { if (!stopped) worker.postMessage({kind:'ack', sequence}); },
      finished: finish, failed: failure,
      record: (data, milliseconds) => {
        const {kind, key = ''} = data;
        if (kind === 'progress') return;
        const group = summary.byKind[kind] ??= {count: 0, bytes: 0, receiveMs: 0, maxReceiveMs: 0, maxKey: ''};
        group.receiveMs += milliseconds;
        if (milliseconds > group.maxReceiveMs) { group.maxReceiveMs = milliseconds; group.maxKey = key; }
        summary.receiveMs += milliseconds;
        if (milliseconds > summary.maxReceiveMs) { summary.maxReceiveMs = milliseconds; summary.maxReceiveKind = kind; summary.maxReceiveKey = key; }
      },
      }, receiveScheduling);
    } catch (error) {
      finish('error'); throw error;
    }
    worker.onmessage = ({data}) => {
      if (stopped) return;
      if (data.kind === 'read_set') { saveHints(hintsKey, data.names); return; }
      if (data.kind === 'decoded') { summary.prepareMs = summary.decodeMs = data.milliseconds; summary.preparedAt = performance.now(); summary.status = 'transferring'; return; }
      if (data.kind === 'stage_metric') { summary.stages[data.stage] = data.milliseconds; return; }
      if (data.buffer) {
        const arrivedAt = performance.now();
        if (summary.lastPayloadAt !== undefined) summary.maxArrivalGapMs = Math.max(summary.maxArrivalGapMs || 0, arrivedAt - summary.lastPayloadAt);
        summary.firstPayloadAt ??= arrivedAt;
        summary.lastPayloadAt = arrivedAt;
        summary.bytes += data.buffer.byteLength; summary.payloads++;
        const group = summary.byKind[data.kind] ??= {count: 0, bytes: 0, receiveMs: 0, maxReceiveMs: 0, maxKey: ''};
        group.count++; group.bytes += data.buffer.byteLength;
      }
      pump.push(data);
    };
    worker.onerror = event => {
      if (stopped) return;
      event.preventDefault();
      pump.push({kind: 'error', detail: event.message || 'Asset worker terminated'});
    };
    worker.onmessageerror = () => {
      if (stopped) return;
      pump.push({kind: 'error', detail: 'Asset worker payload could not be transferred'});
    };
    try {
      worker.postMessage({kind: 'start', module, request});
    } catch (error) {
      // Rust has not received a Job handle yet and will drop its Closure when
      // this call throws. Stop all JS callback owners before returning to it.
      finish('error'); throw error;
    }
    return {
      cancel: stop,
    };
  };
}
