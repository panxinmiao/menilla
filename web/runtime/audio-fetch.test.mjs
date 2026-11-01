import { readFile } from 'node:fs/promises';
import test from 'node:test';
import assert from 'node:assert/strict';
const source = await readFile(new URL('./audio-bridge.js', import.meta.url), 'utf8');
let nonce = 0;
async function bridge(fetch) {
  globalThis.window = { addEventListener() {}, removeEventListener() {} };
  globalThis.fetch = fetch;
  const { installAudioBridge } = await import(`data:text/javascript;base64,${Buffer.from(source + `\n// ${nonce++}`).toString('base64')}`);
  installAudioBridge();
  return window.__myth_audio_fetch;
}
const tick = () => new Promise(resolve => setImmediate(resolve));
test('sound fetches deduplicate and run at most six HTTP reads concurrently', async () => {
  let active = 0, peak = 0, calls = 0;
  const releases = [];
  const read = await bridge(async () => {
    calls++; active++; peak = Math.max(active, peak);
    await new Promise(resolve => releases.push(() => { active--; resolve(); }));
    return new Response(new Uint8Array([1,2,3]));
  });
  const first = read('https://assets/one', 10);
  assert.equal(read('https://assets/one', 10), first);
  const pending = [first];
  for (let i = 0; i < 19; i++) pending.push(read(`https://assets/${i}`, 10));
  assert.equal(calls, 6);
  for (let i = 0; i < 8; i++) { while (releases.length) releases.shift()(); await tick(); }
  const values = await Promise.all(pending);
  assert.equal(peak, 6); assert.equal(calls, 20);
  assert.ok(values.every(v => v.length === 3 && v[2] === 3));
});
test('missing asset and HTML failures are explicit; they do not poison another URL', async () => {
  const read = await bridge(async url => url.endsWith('missing') ? new Response('', { status: 404 }) :
    url.endsWith('html') ? new Response('<html>', { headers: { 'content-type':'text/html' } }) :
    new Response(new Uint8Array([4])));
  await assert.rejects(read('https://assets/missing', 16), /HTTP 404/);
  await assert.rejects(read('https://assets/html', 16), /returned HTML/);
  assert.deepEqual(await read('https://assets/valid', 16), new Uint8Array([4]));
});
test('both declared and streamed oversize responses are rejected before admission', async () => {
  let cancelled = false;
  const read = await bridge(async url => url.endsWith('header') ? new Response(new Uint8Array(1), { headers: { 'content-length': '99' } }) :
    new Response(new ReadableStream({ start(controller) { controller.enqueue(new Uint8Array(5)); }, cancel() { cancelled = true; } })));
  await assert.rejects(read('https://assets/header', 4), /exceeds/);
  await assert.rejects(read('https://assets/body', 4), /exceeds/);
  assert.equal(cancelled, true);
});

test('explicit startup music survives decoder transfers without another HTTP request', async () => {
  let requests = 0;
  const read = await bridge(async () => { requests++; throw Error('unexpected HTTP'); });
  const url = 'https://assets/releases/one/theme.mp3';
  const bytes = new Uint8Array([3, 6, 9]);
  window.__myth_audio_preload(url, bytes);
  bytes[0] = 0;
  const first = await read(url, 3);
  assert.deepEqual(first, new Uint8Array([3, 6, 9]));
  structuredClone(first, { transfer: [first.buffer] });
  assert.equal(first.byteLength, 0);
  assert.deepEqual(await read(url, 3), new Uint8Array([3, 6, 9]));
  assert.equal(requests, 0);
  await assert.rejects(read(url, 2), /budget/);
  assert.throws(() => window.__myth_audio_preload('oversize', new Uint8Array(16 * 1024 * 1024 + 1)), /budget/);
});
