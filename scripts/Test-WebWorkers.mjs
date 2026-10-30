// Browser-independent transport contract: backpressure and cancellation. This
// does not claim to exercise WASM decoding, GPU publication or real Workers.
import assert from 'node:assert/strict';
import {installAssetWorkers, AssetTransferWindow} from '../web/runtime/asset-bridge.js';
const instances = [];
globalThis.Worker = class {
  constructor(url, options) { this.url = url; this.options = options; this.sent = []; this.stopped = false; instances.push(this); }
  postMessage(message) { this.sent.push(message); }
  terminate() { this.stopped = true; }
  emit(data) { this.onmessage({data}); }
};
const module = new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
let cpuMs = 0;
const tasks = [];
const drain = () => { while (tasks.length) tasks.shift()(); };
installAssetWorkers(module, {now: () => cpuMs, createScheduler(run) {
  let closed = false;
  return {schedule() { tasks.push(() => { if (!closed) run(); }); }, close() { closed = true; }};
}});
const received = [];
const job = globalThis.__myth_asset_start(JSON.stringify({kind: 'map'}), data => { received.push(data); cpuMs += 12.5; });
const worker = instances.at(-1);
assert.equal(worker.sent.length, 1);
worker.emit({kind: 'decoded', milliseconds: 12});
assert.equal(received.length, 0, 'Worker metrics are not game payloads');
worker.emit({kind: 'model', key: 'test-tree', sequence: 1, buffer: new ArrayBuffer(128)});
assert.equal(worker.sent.length, 1, 'Delivery does not eagerly request an entire map');
assert.equal(received.length, 0, 'WASM consumption is scheduled separately from message delivery');
drain();
assert.equal(worker.sent.length, 2, 'One acknowledgement releases exactly one payload credit');
assert.equal(globalThis.__myth_asset_stats.at(-1).byKind.model.maxReceiveMs,12.5);
assert.equal(globalThis.__myth_asset_stats.at(-1).prepareMs,12);
job.cancel();
const count = received.length;
worker.emit({kind: 'done'});
assert.equal(received.length, count, 'Cancelled Worker cannot publish a stale result');
assert.equal(worker.stopped, true);
assert.equal(globalThis.__myth_asset_stats.at(-1).status, 'cancelled');

const errors = [];
globalThis.__myth_asset_start(JSON.stringify({kind: 'appearance'}), data => errors.push(data));
const broken = instances.at(-1);
broken.onerror({message: 'network unavailable', preventDefault(){}});
drain();
assert.equal(errors[0].kind, 'error');
assert.equal(broken.stopped, true);
assert.equal(globalThis.__myth_asset_stats.at(-1).status, 'error');
console.log('Asset Worker transport contracts passed (backpressure, stale result rejection, failure cleanup).');

// Exercise the actual Worker credit controller, including an oversized object.
const queued = [4, 4, 16, 4].map(bytes => ({kind:'model', buffer:new ArrayBuffer(bytes)}));
const sent = [];
const flow = new AssetTransferWindow(() => queued.shift() ?? null, value => sent.push(value), 2, 8);
flow.pump();
assert.equal(sent.length, 2); assert.equal(flow.bytes, 8);
flow.acknowledge(1);
assert.equal(sent.length, 2, 'Large next object waits until the window is empty');
flow.acknowledge(2);
assert.equal(sent.length, 3); assert.equal(flow.bytes, 16); assert.equal(flow.outstanding.size, 1);
flow.acknowledge(2);
assert.equal(sent.length, 3, 'Duplicate acknowledgement cannot create credit');
flow.acknowledge(3);
assert.equal(sent.length, 4); assert.equal(flow.bytes, 4);
flow.acknowledge(4);
assert.equal(sent.at(-1).kind, 'done'); assert.equal(flow.bytes, 0);
flow.acknowledge(4); flow.pump();
assert.equal(sent.filter(item => item.kind === 'done').length, 1, 'Done follows final consumption exactly once');
console.log('Bounded Worker credit window passed (item/byte ceilings, oversized exclusivity, duplicate acknowledgements).');
