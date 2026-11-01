import assert from 'node:assert/strict';
import test from 'node:test';
import {AssetReceivePump, AssetTransferWindow, installAssetWorkers} from './asset-bridge.js';

function clock() {
  let time = 0;
  const tasks = [];
  const closed = [];
  return {
    tasks, closed, now: () => time, advance: milliseconds => { time += milliseconds; },
    createScheduler(run) {
      const state = {closed: false}; closed.push(state);
      return {schedule() { tasks.push(() => { if (!state.closed) run(); }); },
        close() { state.closed = true; }};
    },
    next() { tasks.shift()?.(); },
    drain() { for (let i = 0; tasks.length; i++) { assert.ok(i < 1000); tasks.shift()(); } },
  };
}
function fixture(consume = () => true) {
  const scheduler = clock(), stats = {}, acknowledged = [], finished = [], failed = [];
  const pump = new AssetReceivePump({consume, stats, record() {},
    acknowledge: sequence => acknowledged.push(sequence),
    finished: status => finished.push(status), failed: error => failed.push(error)}, scheduler);
  return {scheduler, stats, acknowledged, finished, failed, pump};
}
const payload = (sequence, bytes = 16) => ({kind:'model', sequence, buffer:new ArrayBuffer(bytes)});

test('CPU transport completes with zero render frames and bounded credits', () => {
  const scheduler = clock(), stats = {}, received = [], acknowledgements = [];
  let flow, result;
  const pump = new AssetReceivePump({stats, consume(data) {
    received.push(data); scheduler.advance(1); return true;
  }, record() {}, acknowledge(sequence) {
    acknowledgements.push(sequence); flow.acknowledge(sequence);
  }, finished(status) { result = status; }, failed(error) { throw error; }}, scheduler);
  const pending = Array.from({length:41}, () => ({kind:'model', buffer:new ArrayBuffer(256)}));
  flow = new AssetTransferWindow(() => pending.shift() ?? null, item => pump.push(item));
  flow.pump();
  assert.equal(flow.outstanding.size, 8);
  assert.equal(received.length, 0, 'Incoming messages cannot consume WASM synchronously');
  scheduler.drain(); // No update(), requestAnimationFrame or GPU callback exists.
  assert.equal(result, 'done');
  assert.equal(received.length, 42);
  assert.equal(received.at(-1).kind, 'done');
  assert.deepEqual(acknowledgements, Array.from({length:41}, (_, i) => i + 1));
  assert.equal(flow.outstanding.size, 0);
  assert.ok(stats.maxQueuedItems <= 8);
  assert.ok(stats.maxDispatchMs <= 4);
  assert.ok(stats.dispatches > 1);
});

test('real MessageChannel completes CPU delivery without a render callback', async () => {
  let flow, consumed = 0;
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('CPU transport waited for rendering')), 2000);
    const pump = new AssetReceivePump({stats: {}, consume() { consumed++; return true; }, record() {},
      acknowledge(sequence) { flow.acknowledge(sequence); },
      finished(status) { clearTimeout(timer); assert.equal(status, 'done'); resolve(); },
      failed(error) { clearTimeout(timer); reject(error); }});
    const items = Array.from({length:19}, () => ({kind:'model', buffer:new ArrayBuffer(32)}));
    flow = new AssetTransferWindow(() => items.shift() ?? null, item => pump.push(item));
    flow.pump();
  });
  assert.equal(consumed, 20);
});

test('time budget yields after an indivisible large item; small items retain eight-item limit', () => {
  let processed = 0;
  const f = fixture(() => { processed++; f.scheduler.advance(processed === 1 ? 12 : 0); return true; });
  for (let i = 1; i <= 8; i++) f.pump.push(payload(i));
  f.scheduler.next();
  assert.equal(processed, 1);
  assert.equal(f.stats.maxDispatchMs, 12, '4 ms is a soft budget, never truncates an object');
  f.scheduler.next();
  assert.equal(processed, 8);
  f.pump.close();
  const g = fixture();
  for (let i = 1; i <= 8; i++) g.pump.push(payload(i));
  g.pump.push({kind:'done'});
  g.scheduler.next();
  assert.deepEqual(g.finished, [], 'Terminal completion remains ordered after eight payloads');
  g.scheduler.next(); assert.deepEqual(g.finished, ['done']);
});

test('cancel releases queued bytes and scheduler, never acknowledges an unconsumed object', () => {
  let count = 0;
  const f = fixture(() => { count++; return true; });
  f.pump.push(payload(1, 12 * 1024 * 1024));
  f.pump.close(); f.scheduler.drain();
  f.pump.push(payload(2));
  assert.equal(count, 0); assert.equal(f.pump.bytes, 0); assert.equal(f.pump.queue.length, 0);
  assert.deepEqual(f.acknowledged, []); assert.equal(f.scheduler.closed[0].closed, true);
});

test('rejected or throwing decoders stop without earning credit', () => {
  const rejected = fixture(() => false);
  rejected.pump.push(payload(1)); rejected.scheduler.drain();
  assert.deepEqual(rejected.acknowledged, []); assert.deepEqual(rejected.finished, ['error']);
  const failure = fixture(() => { throw new Error('invalid source'); });
  failure.pump.push(payload(1)); failure.scheduler.drain();
  assert.deepEqual(failure.acknowledged, []); assert.equal(failure.failed[0].message, 'invalid source');
});

test('duplicate sequence and byte-credit violations are rejected before consumption', () => {
  const duplicate = fixture();
  duplicate.pump.push(payload(1)); duplicate.pump.push(payload(1));
  duplicate.scheduler.drain();
  assert.equal(duplicate.failed.length, 1); assert.deepEqual(duplicate.acknowledged, []);
  const overflow = fixture();
  overflow.pump.push(payload(1, 7 * 1024 * 1024));
  overflow.pump.push(payload(2, 2 * 1024 * 1024)); overflow.scheduler.drain();
  assert.equal(overflow.failed.length, 1); assert.equal(overflow.pump.bytes, 0);
});

for (const queryKind of ['package_terrain', 'package_atmosphere', 'package_surface', 'package_body_geometry']) {
test(`${queryKind} size limit rejects before WASM consumption without changing other payload limits`, () => {
  const received = [];
  const accepted = fixture(item => { received.push(item.kind); return true; });
  accepted.pump.push({kind:queryKind, sequence:1, buffer:new ArrayBuffer(256 * 1024)});
  accepted.pump.push(payload(2, 256 * 1024 + 1));
  accepted.pump.push({kind:'done'});
  accepted.scheduler.drain();
  assert.deepEqual(received, [queryKind, 'model', 'done']);
  assert.deepEqual(accepted.acknowledged, [1, 2]);
  assert.deepEqual(accepted.finished, ['done']);

  let copied = 0;
  const rejected = fixture(() => { copied++; return true; });
  rejected.pump.push({kind:queryKind, sequence:1, buffer:new ArrayBuffer(256 * 1024 + 1)});
  rejected.pump.push(payload(2)); // Closed jobs cannot deliver later messages.
  rejected.scheduler.drain();
  assert.equal(copied, 0);
  assert.equal(rejected.failed.length, 1);
  assert.deepEqual(rejected.acknowledged, []);
  assert.equal(rejected.pump.bytes, 0);
  assert.equal(rejected.pump.queue.length, 0);
  assert.equal(rejected.scheduler.closed[0].closed, true);
});
}

test('complete lighting and environment objects retain ordered delivery above the fragment budget', () => {
  const received = [];
  const f = fixture(item => { received.push(item.kind); return true; });
  f.pump.push({kind:'package_lighting', sequence:1, buffer:new ArrayBuffer(256 * 1024 + 1)});
  f.pump.push({kind:'package_environment', sequence:2, buffer:new ArrayBuffer(512 * 1024)});
  f.pump.push({kind:'done'});
  f.scheduler.drain();
  assert.deepEqual(received, ['package_lighting', 'package_environment', 'done']);
  assert.deepEqual(f.acknowledged, [1, 2]);
  assert.deepEqual(f.finished, ['done']);
  assert.deepEqual(f.failed, []);
});

test('progress coalesces and queue-wait diagnostics measure scheduler delay', () => {
  const received = [];
  const f = fixture(item => { received.push(item); return true; });
  for (let i = 0; i < 100; i++) f.pump.push({kind:'progress', detail:String(i)});
  f.pump.push(payload(1)); f.scheduler.advance(75); f.scheduler.drain();
  assert.equal(received.length, 2); assert.equal(received[0].detail, '99');
  assert.equal(f.stats.maxQueueWaitMs, 75); assert.equal(f.stats.queueWaitMs, 150);
  f.pump.close();
});

test('startup failures stop callback owners before Rust would release its Closure', () => {
  const originalWorker = globalThis.Worker;
  const workers = [];
  let throwOnPost = false, called = 0;
  globalThis.Worker = class {
    constructor() { this.stopped = false; workers.push(this); }
    postMessage() { if (throwOnPost) throw new Error('module clone failed'); }
    terminate() { this.stopped = true; }
  };
  const module = new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
  try {
    installAssetWorkers(module, {createScheduler() { throw new Error('channel creation failed'); }});
    assert.throws(() => globalThis.__myth_asset_start('{"kind":"map"}', () => { called++; }), /channel creation failed/);
    assert.equal(workers.at(-1).stopped, true);
    const scheduler = clock();
    installAssetWorkers(module, scheduler); throwOnPost = true;
    assert.throws(() => globalThis.__myth_asset_start('{"kind":"map"}', () => { called++; }), /module clone failed/);
    assert.equal(workers.at(-1).stopped, true);
    assert.equal(scheduler.closed[0].closed, true);
    workers.at(-1).onmessage({data: {kind:'done'}}); scheduler.drain();
    assert.equal(called, 0);
    assert.equal(globalThis.__myth_asset_stats.at(-1).status, 'error');
  } finally { globalThis.Worker = originalWorker; }
});
