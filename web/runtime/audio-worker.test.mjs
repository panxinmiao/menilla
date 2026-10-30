import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';
const source = (await readFile(new URL('./audio-worker.js', import.meta.url), 'utf8'))
  .replace(/^import[\s\S]*?from '\.\/wasm-api\.js';/, '');
function port() { return { sent: [], onmessage: null, postMessage(message) { this.sent.push(message); }, start() {}, close() {} }; }
async function worker() {
  const decoder = port(), output = port(), self = port(), installs = [];
  class Channel { constructor() {
    this.port1 = port(); this.port2 = port();
    this.port2.postMessage = value => queueMicrotask(() => this.port1.onmessage?.({ data: value }));
  } }
  const scope = { self, MessageChannel: Channel, performance, Float32Array, Number, Math, JSON, Promise,
    init: async () => {}, audio_worker_init: () => {}, audio_worker_command: () => {},
    audio_worker_pcm_begin: (id, frames) => installs.push(['begin',id,frames]),
    audio_worker_pcm_append: (id, pcm) => installs.push(['chunk',id,pcm.length]),
    audio_worker_pcm_end: id => installs.push(['end',id]),
    audio_worker_render: count => new Float32Array(count * 2), audio_worker_status: () => '{}', };
  vm.runInNewContext(source, scope);
  await self.onmessage({ data: { type: 'init', module: {}, config: {}, decoder, output } });
  return { decoder, output, self, installs };
}
test('decoder credit is released only after complete incremental PCM admission', async () => {
  const { self, decoder, installs } = await worker();
  self.onmessage({ data: { type: 'decode', id: 1, bytes: new Uint8Array(8) } });
  self.onmessage({ data: { type: 'decode', id: 2, bytes: new Uint8Array(8) } });
  assert.equal(decoder.sent.length, 1);
  const finish = decoder.onmessage({ data: { type:'decoded', id:1, pcm:new Float32Array(32768), sampleRate:48000 } });
  assert.equal(decoder.sent.length, 1, 'second decode cannot allocate while first PCM is still being admitted');
  await finish;
  assert.deepEqual(installs.map(v=>v[0]), ['begin','chunk','chunk','end']);
  assert.ok(installs.filter(v=>v[0]==='chunk').every(v=>v[2]<=16384));
  assert.equal(decoder.sent.length, 2);
  assert.equal(decoder.sent[1].id, 2);
});
test('failed decode returns queue credit so later valid audio still proceeds', async () => {
  const { self, decoder } = await worker();
  self.onmessage({ data: { type: 'decode', id: 1, bytes: new Uint8Array(8) } });
  self.onmessage({ data: { type: 'decode', id: 2, bytes: new Uint8Array(8) } });
  await decoder.onmessage({ data: { type:'decode_error', id:1, error:'bad format' } });
  assert.equal(decoder.sent.length, 2);
  assert.ok(self.sent.some(message=>message.type==='decode_error' && message.id===1));
});
