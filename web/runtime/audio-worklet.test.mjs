import { readFile } from 'node:fs/promises';
import vm from 'node:vm';
import test from 'node:test';
import assert from 'node:assert/strict';
const source = await readFile(new URL('./audio-worklet.js', import.meta.url), 'utf8');
function create() {
  const messages = [];
  let Processor;
  class Base { constructor() { this.port = { onmessage: null, postMessage: value => messages.push(value) }; } }
  vm.runInNewContext(source, { AudioWorkletProcessor: Base,
    registerProcessor: (_name, value) => { Processor = value; }, Float32Array, Number, Math });
  const output = new Processor();
  const requests = [];
  const mixer = { onmessage: null, postMessage: value => requests.push(value), start() {}, close() {} };
  output.port.onmessage({ data: { type: 'connect', port: mixer } });
  return { output, messages, requests, mixer };
}
function render(output, frames = 128) {
  const left = new Float32Array(frames), right = new Float32Array(frames);
  const active = output.process([], [[left, right]]);
  return { left, right, active };
}

test('initial autoplay delay is silence, not a false underrun or unbounded request', () => {
  const { output, requests } = create();
  for (let i = 0; i < 100; i++) assert.ok(render(output).left.every(value => value === 0));
  assert.equal(output.underruns, 0);
  assert.deepEqual(requests.map(value => value.frames), [4096]);
});
test('direct Worker PCM plays with smooth startup and bounded soft clipping', () => {
  const { output, mixer } = create();
  const pcm = new Float32Array(8192).fill(1.5);
  mixer.onmessage({ data: { type: 'pcm', pcm } });
  const { left, right } = render(output);
  assert.equal(left[0], 0);
  assert.ok(left[32] > 0.3 && left[32] < left[64]);
  assert.ok(left.every(value => Number.isFinite(value) && Math.abs(value) < 1));
  assert.deepEqual(left, right);
  assert.ok(output.clippedSamples > 0);
  assert.equal(output.underruns, 0);
});
test('producer stall fades to zero and resumes smoothly instead of buzzing', () => {
  const { output, mixer } = create();
  mixer.onmessage({ data: { type: 'pcm', pcm: new Float32Array(8192).fill(0.5) } });
  for (let i = 0; i < 32; i++) render(output);
  const stalled = render(output);
  assert.equal(stalled.left[0], 0.5);
  assert.ok(stalled.left[32] > 0 && stalled.left[32] < 0.5);
  assert.ok(stalled.left.slice(64).every(value => value === 0));
  assert.equal(output.underruns, 1);
  assert.ok(render(output).left.every(value => value === 0));
  mixer.onmessage({ data: { type: 'pcm', pcm: new Float32Array(2048).fill(0.5) } });
  const recovered = render(output);
  assert.equal(recovered.left[0], 0);
  assert.equal(recovered.left[64], 0.5);
  assert.equal(output.underruns, 1);
});
test('PCM admission remains bounded and malformed samples never reach device', () => {
  const { output, mixer, messages } = create();
  const pcm = new Float32Array(8192).fill(Number.NaN);
  mixer.onmessage({ data: { type: 'pcm', pcm } });
  assert.ok(render(output).left.every(value => value === 0));
  mixer.onmessage({ data: { type: 'pcm', pcm: new Float32Array(32768) } });
  assert.equal(messages.at(-1).type, 'error');
  assert.ok(output.available <= 16384);
});
test('closing a session retires the render processor', () => {
  const { output } = create();
  output.port.onmessage({ data: { type: 'close' } });
  assert.equal(render(output).active, false);
});
