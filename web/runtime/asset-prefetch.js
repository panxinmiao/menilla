// Network preparation only; these hints never define required gameplay assets.
// Unknown dependencies retain the existing reader's explicit failure semantics.
export const normalizeAsset = name => name.replaceAll('/', '\\').toLowerCase();
const MiB = 1024 * 1024;

export function indexAssets(value) {
  const rows = Array.isArray(value) ? value : value?.files;
  if (!Array.isArray(rows)) throw new Error('Invalid asset index');
  const files = new Map();
  for (const row of rows) {
    const name = typeof row === 'string' ? row : row?.name;
    const size = typeof row === 'string' ? 0 : row?.size;
    if (typeof name !== 'string' || !name || /[\0\r\n]/.test(name)
        || !Number.isSafeInteger(size) || size < 0) throw new Error('Invalid asset index entry');
    if (!files.has(normalizeAsset(name))) files.set(normalizeAsset(name), {name, size});
  }
  return files;
}

export function selectAssets(candidates, {bytes = 24 * MiB, count = 384} = {}) {
  const seen = new Set();
  const selected = [];
  let reserved = 0;
  for (const file of candidates) {
    const key = normalizeAsset(file.name);
    if (seen.has(key) || /\.mpq$/i.test(file.name)) continue;
    const estimate = file.size || 64 * 1024;
    if (reserved + estimate > bytes || selected.length >= count) continue;
    seen.add(key); reserved += estimate; selected.push(file);
  }
  return selected;
}

// A published startup read-set spends the existing warmup allowance first.
// Both phases exclude bytes already installed by mandatory startup preparation.
export function splitAssetWarmup(primary, background, installed = [], {bytes = 32 * MiB, count = 768} = {}) {
  const seen = new Set(installed.map(file => normalizeAsset(file.name)));
  const beforeStart = selectAssets(primary.filter(file => !seen.has(normalizeAsset(file.name))), {bytes, count});
  for (const file of beforeStart) seen.add(normalizeAsset(file.name));
  const reserved = beforeStart.reduce((sum, file) => sum + (file.size || 64 * 1024), 0);
  const afterStart = selectAssets(background.filter(file => !seen.has(normalizeAsset(file.name))), {
    bytes: bytes - reserved, count: count - beforeStart.length,
  });
  return {beforeStart, afterStart};
}

export function commonAssets(files, phase) {
  return [...files].filter(([key]) => phase === 'catalog'
    ? /\.dbc$/.test(key) || /^(wow\.ini|myth\\.*\.json)$/.test(key)
    : phase === 'hud-models'
      // UI-Cooldown-Indicator's actual named texture dependencies. These must
      // be ready before synchronous FrameXML host construction, not a later
      // background warmup that can race the first HUD model request.
      ? /^interface\\cooldown\\(ui-cooldown-indicator\.m2|cooldown\.blp|star4\.blp)$/.test(key)
      : /^interface\\(buttons|characterframe|targetingframe|playerframe|minimap|mainmenubar|paperdoll|talentframe|dialogframe|tooltips|castingbar|cursor|glues)\\.*\.blp$/.test(key)
  ).map(([, file]) => file);
}

export const assetUrl = (base, name) => new URL(encodeURIComponent(name), base.replace(/\/?$/, '/')).href;

const HASH = /^[a-f0-9]{64}$/;
const EXTRA_BUNDLE_BYTES = 4 * MiB;

// Delivery hints are tied to the same immutable source as the canonical index.
// They never change which files the consumer selects or their original URLs.
export function publishedBundles(manifest, request) {
  const bundles = manifest?.bundles;
  if (manifest?.schema_version !== 1 || bundles?.schema_version !== 1
      || bundles.asset_version !== manifest.asset_version || !HASH.test(bundles.asset_version)) return undefined;
  try {
    const version = new URL(request.data).pathname.match(/\/packs\/([a-f0-9]{64})\/data\/?$/)?.[1];
    return version === bundles.asset_version ? bundles : undefined;
  } catch { return undefined; }
}

function bundleJobs(files, base, bundles) {
  const singles = () => files.map(file => ({file}));
  if (!bundles || bundles.schema_version !== 1 || !HASH.test(bundles.asset_version)
      || !Array.isArray(bundles.groups) || bundles.groups.length > 1024 || !globalThis.crypto?.subtle) return singles();
  let source;
  try {
    source = new URL(base.replace(/\/?$/, '/'));
    if (source.pathname.match(/\/packs\/([a-f0-9]{64})\/data\/$/)?.[1] !== bundles.asset_version
        || source.search || source.hash) return singles();
  } catch { return singles(); }
  const selected = new Map(files.filter(file => !file.url && file.size > 0)
    .map(file => [normalizeAsset(file.name), file]));
  if (selected.size !== files.filter(file => !file.url && file.size > 0).length) return singles();
  const assigned = new Map();
  let plannedExtra = 0;
  for (const group of bundles.groups) {
    try {
      if (!HASH.test(group.sha256) || !Number.isSafeInteger(group.size) || group.size <= 0 || group.size > MiB
          || !Array.isArray(group.files) || group.files.length < 2 || group.files.length > 4096) continue;
      const url = new URL(group.url, source);
      const expected = new URL(`../bundles/${group.sha256}.bin`, source);
      if (url.href !== expected.href || url.origin !== source.origin) continue;
      let end = 0;
      const names = new Set(), members = new Map();
      for (const member of group.files) {
        if (typeof member.name !== 'string' || !member.name || member.name.length >= 512
            || /[\0\r\n]/.test(member.name) || !HASH.test(member.sha256)
            || !Number.isSafeInteger(member.offset) || member.offset !== end
            || !Number.isSafeInteger(member.size) || member.size <= 0 || member.size > 64 * 1024)
          throw new Error('Invalid small-file bundle member');
        end += member.size;
        const key = normalizeAsset(member.name);
        if (end > group.size || names.has(key)) throw new Error('Invalid small-file bundle layout');
        names.add(key);
        const file = selected.get(key);
        if (file && file.size === member.size && !assigned.has(key)) members.set(key, member);
      }
      if (end !== group.size || members.size < 2) continue;
      const wantedBytes = [...members.values()].reduce((sum, file) => sum + file.size, 0);
      const extra = group.size - wantedBytes;
      if (wantedBytes < group.size / 2 || plannedExtra + extra > EXTRA_BUNDLE_BYTES) continue;
      const job = {group: {...group, url: url.href}, members, files: [], wantedBytes};
      for (const key of members.keys()) assigned.set(key, job);
      plannedExtra += extra;
    } catch { /* An invalid optional hint leaves the original single-file reader in charge. */ }
  }
  const jobs = [], queued = new Set();
  for (const file of files) {
    const job = !file.url && assigned.get(normalizeAsset(file.name));
    if (!job) jobs.push({file});
    else {
      job.files.push(file);
      if (!queued.has(job)) { queued.add(job); jobs.push(job); }
    }
  }
  return jobs;
}

async function sha256(data) {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', data)),
    byte => byte.toString(16).padStart(2, '0')).join('');
}

// Bound actual bytes, not just metadata estimates. The callback may copy bytes
// into WASM immediately; JS never retains an entire second copy of the batch.
export async function prefetchAssets(files, {base, signal, install, progress = () => {},
  concurrency = 6, fetcher = fetch, timeoutMs = 30000, bundles,
  maxBytes = files.reduce((sum, file) => sum + (file.size || 64 * 1024), 0)} = {}) {
  const abort = new AbortController();
  const cancel = () => abort.abort(signal.reason);
  if (signal?.aborted) cancel(); else signal?.addEventListener('abort', cancel, {once: true});
  const jobs = bundleJobs(files, base, bundles);
  const hasBundles = jobs.some(job => job.group);
  const networkBudget = maxBytes + (hasBundles ? EXTRA_BUNDLE_BYTES : 0);
  const stats = {networkRequests: 0, bundleRequests: 0, bundledFiles: 0, overfetchBytes: 0, bundleFallbacks: 0};
  let next = 0, done = 0, bytes = 0, received = 0;
  let reservedExtra = 0, reservedInstall = 0;
  const download = async (file, onBytes = () => {}) => {
    const controller = new AbortController();
    const cancelFile = () => controller.abort(abort.signal.reason);
    abort.signal.addEventListener('abort', cancelFile, {once: true});
    let timer, reader;
    // This bounds network inactivity, not total transfer time on slow links.
    const refreshTimeout = () => {
      clearTimeout(timer);
      timer = setTimeout(() => controller.abort(new Error('Asset prefetch timed out')), timeoutMs);
    };
    const cancelReader = () => reader?.cancel(controller.signal.reason).catch(() => {});
    controller.signal.addEventListener('abort', cancelReader, {once: true});
    refreshTimeout();
    try {
      abort.signal.throwIfAborted();
      const url = file.url || assetUrl(base, file.name);
      stats.networkRequests++;
      const response = await fetcher(url, {signal: controller.signal, cache: 'default'});
      if (!response.ok) throw new Error(`Asset HTTP ${response.status}: ${file.name}`);
      if ((response.headers.get('content-type') || '').includes('text/html')) throw new Error('Asset response is HTML');
      const limit = Math.min(32 * MiB, file.size || MiB);
      controller.signal.throwIfAborted();
      reader = response.body.getReader();
      refreshTimeout();
      const chunks = [];
      let length = 0;
      for (;;) {
        controller.signal.throwIfAborted();
        const {value, done: ended} = await reader.read();
        controller.signal.throwIfAborted();
        if (ended) break;
        if (value.byteLength) refreshTimeout();
        length += value.byteLength;
        received += value.byteLength;
        onBytes(value.byteLength);
        if (length > limit || received > networkBudget) {
          await reader.cancel(); throw new Error(`Asset exceeds declared budget: ${file.name}`);
        }
        chunks.push(value);
      }
      if (file.size && length !== file.size) throw new Error(`Asset size changed: ${file.name}`);
      const data = new Uint8Array(length);
      let offset = 0;
      for (const chunk of chunks) { data.set(chunk, offset); offset += chunk.length; }
      controller.signal.throwIfAborted();
      return data;
    } finally {
      clearTimeout(timer); abort.signal.removeEventListener('abort', cancelFile);
      controller.signal.removeEventListener('abort', cancelReader);
      reader?.releaseLock();
    }
  };
  const accept = async (file, data) => {
    abort.signal.throwIfAborted();
    if (bytes + reservedInstall + data.length > maxBytes) throw new Error(`Asset exceeds declared budget: ${file.name}`);
    reservedInstall += data.length;
    try { if (install) await install(file.url || assetUrl(base, file.name), data, file); }
    finally { reservedInstall -= data.length; }
    bytes += data.length; done++;
    progress({done, total: files.length, bytes});
  };
  const single = async file => accept(file, await download(file));
  const bundle = async job => {
    // Reserve the full attempt, so even a corrupt/missing pack can fall back
    // without spending more than 4 MiB beyond the selected files' byte budget.
    if (stats.overfetchBytes + reservedExtra + job.group.size > EXTRA_BUNDLE_BYTES) {
      for (const file of job.files) await single(file);
      return;
    }
    reservedExtra += job.group.size;
    let attemptBytes = 0, contents;
    try {
      stats.bundleRequests++;
      const data = await download({url: job.group.url, name: 'small-file bundle', size: job.group.size},
        length => { attemptBytes += length; });
      if (await sha256(data) !== job.group.sha256) throw new Error('Asset bundle integrity check failed');
      const verified = [];
      for (const file of job.files) {
        abort.signal.throwIfAborted();
        const member = job.members.get(normalizeAsset(file.name));
        const bytes = data.slice(member.offset, member.offset + member.size);
        if (await sha256(bytes) !== member.sha256) throw new Error('Asset bundle member integrity check failed');
        verified.push(bytes);
      }
      contents = verified;
    } catch {
      abort.signal.throwIfAborted();
      stats.bundleFallbacks++;
    } finally {
      reservedExtra -= job.group.size;
      stats.overfetchBytes += contents ? attemptBytes - job.wantedBytes : attemptBytes;
    }
    if (contents) {
      for (let index = 0; index < job.files.length; index++) await accept(job.files[index], contents[index]);
      stats.bundledFiles += job.files.length;
    } else {
      for (const file of job.files) await single(file);
    }
  };
  const run = async () => {
    while (next < jobs.length) {
      abort.signal.throwIfAborted();
      const job = jobs[next++];
      if (job.group) await bundle(job); else await single(job.file);
    }
  };
  try { await Promise.all(Array.from({length: Math.min(concurrency, jobs.length)}, run)); }
  catch (error) { abort.abort(error); throw error; }
  finally { signal?.removeEventListener('abort', cancel); }
  return {done, bytes, ...stats};
}

// Read-set hints are versioned URLs, not saves. Quota/private-mode failures only
// disable this optimization. Never request a path not in the current index.
const HINT_KEY = 'myth-survivors.asset-hints.v1';
export function hintScope(request) { return request.kind === 'appearance' ? 'appearance' : `region-${request.region}-${request.cached_manifest ? 'effects' : 'map'}`; }
export function hintKey(request) { return `${request.data}|${hintScope(request)}`; }
export function mergeHints(...groups) {
  const names = new Map();
  for (const group of groups) for (const name of group || []) {
    if (typeof name !== 'string' || !name || name.length >= 512 || /[\0\r\n]/.test(name)) continue;
    const key = normalizeAsset(name);
    if (!names.has(key) && names.size < 4096) names.set(key, name);
  }
  return [...names.values()];
}

// Published names remain optional hints, scoped to the exact bundle and job.
// Index resolution below remains the authority for spelling, size and existence.
export function publishedHints(manifest, request) {
  if (manifest?.schema_version !== 1 || !/^[a-f0-9]{64}$/.test(manifest.asset_version)) return [];
  let version;
  try { version = new URL(request.data).pathname.match(/\/packs\/([a-f0-9]{64})\/data\/?$/)?.[1]; }
  catch { return []; }
  if (version !== manifest.asset_version) return [];
  const names = request.kind === 'startup' ? manifest.startup : manifest.workers?.[hintScope(request)];
  return Array.isArray(names) ? mergeHints(names) : [];
}
export function readHints(key, storage) {
  try {
    storage ??= globalThis.localStorage;
    const entries = JSON.parse(storage?.getItem(HINT_KEY) || '[]');
    const names = entries.find(row => row.key === key)?.names;
    return Array.isArray(names) ? names.filter(n => typeof n === 'string').slice(0, 4096) : [];
  } catch { return []; }
}
export function saveHints(key, names, storage) {
  try {
    storage ??= globalThis.localStorage;
    const old = JSON.parse(storage?.getItem(HINT_KEY) || '[]');
    const rows = Array.isArray(old) ? old.filter(row => row.key !== key).slice(-3) : [];
    rows.push({key, names: [...new Set(names)].filter(n => typeof n === 'string' && n.length < 512).slice(0, 4096)});
    while (JSON.stringify(rows).length > 256 * 1024) {
      if (rows.length > 1) rows.shift(); else { rows[0].names.pop(); }
    }
    storage?.setItem(HINT_KEY, JSON.stringify(rows));
  } catch { /* Optional cache, never an authority for game or profile state. */ }
}

export function workerPrefetchAssets(files, names = []) {
  const hints = names.map(name => files.get(normalizeAsset(name))).filter(Boolean);
  const candidates = [...commonAssets(files, 'catalog'), ...hints];
  const small = file => file.size > 0 && file.size <= 64 * 1024;
  // Only transport scheduling changes: known small dependencies enter the same
  // allowance before large files; actual source parsing still runs afterwards.
  return selectAssets([...candidates.filter(small), ...candidates.filter(file => !small(file))],
    {bytes: 64 * MiB, count: 1536});
}

export async function prepareWorkerAssets(request, install, progress) {
  const base = request.data.replace(/\/?$/, '/');
  const response = await fetch(new URL('__index', base));
  if (!response.ok) throw new Error(`Asset index HTTP ${response.status}`);
  const raw = new Uint8Array(await response.arrayBuffer());
  if (raw.length > 16 * MiB) throw new Error('Asset index exceeds budget');
  const files = indexAssets(JSON.parse(new TextDecoder().decode(raw)));
  install(new URL('__index', base).href, raw);
  const chosen = workerPrefetchAssets(files, request.prefetch_names);
  const result = await prefetchAssets(chosen, {base, install, progress, bundles: request.bundles});
  return {files, result};
}
