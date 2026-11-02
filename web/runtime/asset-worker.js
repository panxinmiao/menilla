// Dedicated CPU WASM instance: source parsing never runs on the Window thread.
import init, { asset_worker_prepare, asset_worker_next, install_asset_file } from './wasm-api.js';
import {AssetTransferWindow} from './asset-bridge.js';
import {prepareWorkerAssets} from './asset-prefetch.js';
let ready = false;
let failed = false;
let flow;
globalThis.__myth_asset_progress = detail => postMessage({
  kind: 'progress', detail: typeof detail === 'string' ? detail : JSON.stringify(detail),
});
globalThis.__myth_asset_stage = (stage, milliseconds) => postMessage({kind: 'stage_metric', stage, milliseconds});
self.onmessage = async ({data}) => {
  if (failed) return;
  try {
    if (data.kind === 'start' && !ready) {
      await init({module_or_path: data.module});
      const started = performance.now();
      const request = JSON.parse(data.request);
      const seen = new Set(request.prefetch_names || []);
      const prefix = request.data.replace(/\/?$/, '/');
      globalThis.__myth_asset_read = url => {
        if (url.startsWith(prefix) && seen.size < 4096) {
          try { seen.add(decodeURIComponent(url.slice(prefix.length))); } catch { /* ignored hint */ }
        }
      };
      const {result: prefetch} = await prepareWorkerAssets(request, install_asset_file, ({done, total}) => {
        globalThis.__myth_asset_progress({stage: 'region_prefetch', completed: done, total});
      });
      globalThis.__myth_asset_progress({stage: 'region_prefetch_summary', ...prefetch});
      globalThis.__myth_asset_stage('async_prefetch', performance.now() - started);
      asset_worker_prepare(data.request);
      postMessage({kind: 'read_set', names: [...seen]});
      postMessage({kind: 'decoded', milliseconds: performance.now() - started});
      ready = true;
      flow = new AssetTransferWindow(asset_worker_next, payload => {
        if (payload.buffer) postMessage(payload, [payload.buffer]); else postMessage(payload);
      });
      flow.pump();
    } else if (data.kind === 'ack' && ready) flow.acknowledge(data.sequence);
  } catch (error) {
    failed = true;
    postMessage({kind: 'error', detail: `Asset worker: ${error?.stack || error}`});
  }
};
