import { readFile } from 'node:fs/promises';
import { MessageChannel } from 'node:worker_threads';
import test from 'node:test';
import assert from 'node:assert/strict';
const source = (await readFile(new URL('./audio-bridge.js', import.meta.url), 'utf8'))
  .replaceAll('import.meta.url', JSON.stringify('https://unit.test/audio-bridge.js'));
let nonce = 0;
async function create({ failConstruction = false, autoplayAllowed = true } = {}) {
  const workers = [], contexts = [], listeners = new Map();
  const policy = { allowed: autoplayAllowed };
  class Context {
    state = 'suspended'; sampleRate = 48000;
    audioWorklet = { addModule: async () => {} };
    constructor() { contexts.push(this); }
    suspend() { this.state = 'suspended'; return Promise.resolve(); }
    resume() {
      this.resumes = (this.resumes || 0) + 1;
      if (!policy.allowed) return Promise.reject(Object.assign(new Error('needs gesture'), { name: 'NotAllowedError' }));
      this.state = 'running'; return Promise.resolve();
    }
    close() { this.state = 'closed'; this.closed = (this.closed || 0) + 1; return Promise.resolve(); }
  }
  class Worker {
    constructor() {
      if (failConstruction && workers.length) throw new Error('Worker blocked');
      this.ports = []; this.messages = []; workers.push(this);
    }
    postMessage(data, transfer = []) { this.messages.push(data); this.ports.push(...transfer); }
    terminate() { this.terminated = true; for (const port of this.ports) port.close(); }
  }
  globalThis.AudioContext = Context;
  globalThis.Worker = Worker;
  globalThis.MessageChannel = MessageChannel;
  globalThis.AudioWorkletNode = class {
    port = {postMessage(_data, transfer = []) { for (const port of transfer) port.close(); }, close() {}};
    connect() {} disconnect() {}
  };
  globalThis.window = { AudioWorkletNode: globalThis.AudioWorkletNode,
    __myth_wasm_module: new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])),
    addEventListener: (name, callback) => listeners.set(name, callback),
    removeEventListener: name => listeners.delete(name) };
  const module = await import(`data:text/javascript;base64,${Buffer.from(source + `\n// ${nonce++}`).toString('base64')}`);
  module.installAudioBridge();
  return { workers, contexts, listeners, policy, make: () => window.__myth_audio_create('{}') };
}
test('worker initialization failure closes the entire session and gesture hooks', async () => {
  const fixture = await create();
  const audio = fixture.make();
  const originalError = console.error;
  console.error = () => {};
  try {
    fixture.workers[0].onerror({ message: 'synthetic WASM init failure' });
    await new Promise(resolve => setImmediate(resolve));
    assert.ok(fixture.workers.every(worker => worker.terminated));
    assert.equal(fixture.contexts[0].closed, 1);
    assert.equal(fixture.listeners.size, 0);
    assert.equal(JSON.parse(audio.snapshot()).running, false);
    assert.match(JSON.parse(audio.snapshot()).error, /init failure/);
    audio.close();
    assert.equal(fixture.contexts[0].closed, 1, 'cleanup is idempotent');
  } finally { console.error = originalError; }
});
test('synchronous Worker creation failure releases already-created resources', async () => {
  const fixture = await create({ failConstruction: true });
  assert.throws(fixture.make, /Worker blocked/);
  assert.equal(fixture.workers[0].terminated, true);
  assert.equal(fixture.contexts[0].closed, 1);
  assert.equal(fixture.listeners.size, 0);
});


test('BFcache suspends and restores the same context without retiring Workers', async () => {
  const fixture = await create();
  const audio = fixture.make();
  const context = fixture.contexts[0];
  const resumes = context.resumes;
  context.state = 'running';
  fixture.listeners.get('pagehide')({ persisted: true });
  assert.equal(context.state, 'suspended');
  assert.equal(context.closed, undefined);
  assert.ok(fixture.workers.every(worker => !worker.terminated));
  fixture.listeners.get('pageshow')({ persisted: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(context.state, 'running');
  assert.equal(context.resumes, resumes + 1);
  assert.equal(fixture.contexts.length, 1);
  assert.equal(fixture.workers.length, 2);
  audio.close();
  assert.equal(fixture.listeners.size, 0);
});

test('BFcache autoplay refusal leaves trusted gestures able to resume playback', async () => {
  const fixture = await create();
  const audio = fixture.make();
  const context = fixture.contexts[0];
  context.state = 'running';
  const resume = context.resume;
  context.resume = () => Promise.reject(Object.assign(new Error('needs gesture'), { name: 'NotAllowedError' }));
  fixture.listeners.get('pagehide')({ persisted: true });
  fixture.listeners.get('pageshow')({ persisted: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(context.state, 'suspended');
  assert.equal(audio.closed, false);
  assert.equal(JSON.parse(audio.snapshot()).error, null);
  context.resume = resume;
  fixture.listeners.get('pointerdown')();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(context.state, 'running');
  audio.close();
});

test('a real page departure still closes context, Workers and listeners', async () => {
  const fixture = await create();
  const audio = fixture.make();
  fixture.listeners.get('pagehide')({ persisted: false });
  assert.equal(audio.closed, true);
  assert.equal(fixture.contexts[0].state, 'closed');
  assert.ok(fixture.workers.every(worker => worker.terminated));
  assert.equal(fixture.listeners.size, 0);
});

test('a loading-screen gesture unlocks the exact context later owned by the mixer', async () => {
  const fixture = await create();
  fixture.listeners.get('pointerdown')();
  const early = fixture.contexts[0];
  assert.equal(early.state, 'running');
  assert.equal(fixture.workers.length, 0);
  const audio = fixture.make();
  assert.equal(audio.context, early);
  assert.equal(fixture.contexts.length, 1);
  audio.close();
  assert.equal(early.closed, 1);
});

test('autoplay refusal retains the queued song through readiness and a later gesture', async () => {
  const fixture = await create({ autoplayAllowed: false });
  const audio = fixture.make();
  const song = JSON.stringify({ type: 'play', id: 17 });
  audio.command(song);
  fixture.workers.forEach(worker => worker.onmessage({ data: { type: 'ready' } }));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(audio.ready, true);
  assert.equal(JSON.parse(audio.snapshot()).running, false);
  assert.equal(audio.closed, false);
  assert.equal(audio.error, null);
  fixture.policy.allowed = true;
  fixture.listeners.get('keydown')();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(JSON.parse(audio.snapshot()).running, true);
  assert.deepEqual(fixture.workers[0].messages.filter(message => message.type === 'command'), [{type: 'command', command: song}]);
  assert.equal(fixture.contexts.length, 1);
  audio.close();
});

test('leaving during bootstrap closes an early context without creating Workers', async () => {
  const fixture = await create();
  fixture.listeners.get('keydown')();
  fixture.listeners.get('pagehide')({ persisted: false });
  assert.equal(fixture.contexts[0].closed, 1);
  assert.equal(fixture.workers.length, 0);
  assert.equal(fixture.listeners.size, 0);
});
