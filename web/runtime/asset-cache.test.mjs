// Browser-independent cache-hit transport test. Rust tests cover cache identity,
// source invalidation and the metadata-only request contract separately.
import assert from 'node:assert/strict';
import {installAssetWorkers} from './asset-bridge.js';
const instances = [];
globalThis.Worker = class {
  constructor(url, options) { this.url = url; this.options = options; this.sent = []; this.stopped = false; instances.push(this); }
  postMessage(message) { this.sent.push(message); }
  terminate() { this.stopped = true; }
  emit(data) { this.onmessage({data}); }
};
const module = new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]));
const tasks = [];
const drain = () => { while (tasks.length) tasks.shift()(); };
installAssetWorkers(module, {createScheduler(run) {
  let closed = false;
  return {schedule() { tasks.push(() => { if (!closed) run(); }); }, close() { closed = true; }};
}});
// A cache-hit transaction still creates fresh FX/audio, and cancellation cannot
// acknowledge old packets or contaminate a subsequent attempt for the same map.
const cachedRequest = JSON.stringify({kind:'map', source:'bundle', region:0, audio:true,
  cached_manifest:{region:{loaded:true,region_id:'elwynn'},models:{}}});
const cachedEvents = [];
const cancelled = globalThis.__myth_asset_start(cachedRequest, event => cachedEvents.push(event));
const oldCachedWorker = instances.at(-1);
const {prefetch_names, ...requestedMap} = JSON.parse(oldCachedWorker.sent[0].request);
assert.deepEqual(requestedMap, JSON.parse(cachedRequest));
assert.ok(Array.isArray(prefetch_names), 'Prefetch hints accompany the unchanged map contract');
assert.equal(globalThis.__myth_asset_stats.at(-1).cacheHit, true);
oldCachedWorker.emit({kind:'effects_header', sequence:1, buffer:new ArrayBuffer(10)});
cancelled.cancel();
const retryEvents = [];
const retry = globalThis.__myth_asset_start(cachedRequest, event => retryEvents.push(event));
const retryWorker = instances.at(-1);
oldCachedWorker.emit({kind:'audio', sequence:2, buffer:new ArrayBuffer(10)});
oldCachedWorker.emit({kind:'done'});
drain();
assert.equal(cachedEvents.length, 0, 'Cancellation discards queued CPU objects before decoding');
assert.equal(oldCachedWorker.sent.length, 1);
retryWorker.emit({kind:'effects_header', sequence:1, buffer:new ArrayBuffer(10)});
drain();
retryWorker.emit({kind:'audio', sequence:2, buffer:new ArrayBuffer(10)});
drain();
retryWorker.emit({kind:'done'});
drain();
assert.deepEqual(retryEvents.map(event => event.kind), ['effects_header','audio','done']);
assert.equal(globalThis.__myth_asset_stats.at(-1).status, 'done');
assert.equal(globalThis.__myth_asset_stats.at(-1).cacheHit, true);
assert.equal(globalThis.__myth_asset_stats.at(-1).byKind.model, undefined);
console.log('Cached-map Worker cancellation/retry contract passed (fresh FX/audio, isolated stale results).');

// A first visit has no local hints. The verified published map seed still
// reaches the same Worker request without changing its map/FX contract.
const assetVersion = 'a'.repeat(64);
const data = `https://example.test/packs/${assetVersion}/data`;
installAssetWorkers(module, undefined, {schema_version:1,asset_version:assetVersion,
  workers:{'region-0-map':['World\\Maps\\Test.adt']},
});
const seeded = globalThis.__myth_asset_start(JSON.stringify({kind:'map',data,region:0}), () => {});
assert.deepEqual(JSON.parse(instances.at(-1).sent[0].request).prefetch_names,['World\\Maps\\Test.adt']);
seeded.cancel();
const differentRegion = globalThis.__myth_asset_start(JSON.stringify({kind:'map',data,region:1}), () => {});
assert.deepEqual(JSON.parse(instances.at(-1).sent[0].request).prefetch_names,[]);
differentRegion.cancel();
console.log('Published first-visit readset reaches only the matching Worker scope.');
