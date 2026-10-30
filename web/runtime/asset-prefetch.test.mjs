import test from 'node:test';
import assert from 'node:assert/strict';
import {indexAssets, selectAssets, commonAssets, assetUrl, prefetchAssets, readHints, saveHints, hintKey} from './asset-prefetch.js';

test('HUD startup includes the shipped cooldown M2 and both named textures before broad warmup', () => {
  const files = indexAssets([
    {name:'Interface/Cooldown/UI-Cooldown-Indicator.m2',size:7808},
    {name:'Interface\\Cooldown\\cooldown.blp',size:2564},
    {name:'Interface\\Cooldown\\star4.blp',size:12108},
    {name:'Interface\\Cooldown\\cooldown2.blp',size:2564},
    {name:'Character\\Human\\HumanFemale.m2',size:1000000},
  ]);
  const selected = selectAssets(commonAssets(files, 'hud-models'), {bytes:22480});
  assert.deepEqual(selected.map(f=>f.name), [...files.values()].slice(0,3).map(f=>f.name));
});

test('selection preserves canonical names, deduplicates and bounds actual planned bytes', () => {
  const files = indexAssets([{name:'A\\One.blp',size:6},{name:'a/one.blp',size:6},{name:'two.blp',size:5},{name:'all.mpq',size:1}]);
  const selected = selectAssets([...files.values()], {bytes:10,count:8});
  assert.deepEqual(selected.map(v=>v.name), ['A\\One.blp']);
  assert.equal(assetUrl('https://example.test/game/packs/v/data','A\\One.blp'), 'https://example.test/game/packs/v/data/A%5COne.blp');
  assert.throws(()=>indexAssets([{name:'bad',size:-1}]));
});

test('Fetch pool bounds concurrency and installs only complete files', async () => {
  let active=0, peak=0;
  const installed=[];
  const fetcher=async()=>{
    active++; peak=Math.max(active,peak);
    await new Promise(resolve=>setTimeout(resolve,2));
    active--; return new Response(new Uint8Array([1,2,3]));
  };
  const files=Array.from({length:19},(_,i)=>({name:`${i}.blp`,size:3}));
  const result=await prefetchAssets(files,{base:'https://example.test/data',fetcher,concurrency:3,install:(url,bytes)=>installed.push([url,bytes.length])});
  assert.equal(peak,3); assert.equal(installed.length,19); assert.equal(result.bytes,57);
});

test('oversize, stale size, HTML and HTTP failure never install corrupt cache entries', async () => {
  for(const response of [new Response(new Uint8Array(4)),new Response(new Uint8Array(2)),new Response('bad',{headers:{'content-type':'text/html'}}),new Response('',{status:409})]) {
    let installed=false;
    await assert.rejects(prefetchAssets([{name:'one',size:3}],{base:'https://example.test/data',fetcher:async()=>response,install:()=>installed=true}));
    assert.equal(installed,false);
  }
});

test('cancel stops the queue and prevents late installation', async () => {
  const controller=new AbortController();
  let calls=0, installed=0;
  const fetcher=async()=>{
    calls++; controller.abort(); return new Response(new Uint8Array([1]));
  };
  await assert.rejects(prefetchAssets([{name:'one',size:1},{name:'two',size:1}],{base:'https://example.test/data',concurrency:1,signal:controller.signal,fetcher,install:()=>installed++}));
  assert.equal(calls,1); assert.equal(installed,0);
});

test('read hints are version-separated, bounded and optional on storage failure',()=>{
  const values=new Map(); const storage={getItem:k=>values.get(k),setItem:(k,v)=>values.set(k,v)};
  const a=hintKey({data:'https://example.test/packs/a/data',kind:'map',region:0});
  const b=hintKey({data:'https://example.test/packs/b/data',kind:'map',region:0});
  saveHints(a,['one','one','two'],storage);
  assert.deepEqual(readHints(a,storage),['one','two']); assert.deepEqual(readHints(b,storage),[]);
  for(let i=0;i<6;i++)saveHints(String(i),['one'],storage);
  assert.deepEqual(readHints(a,storage),[]);
  const denied={getItem(){throw Error('quota');},setItem(){throw Error('quota');}};
  assert.doesNotThrow(()=>saveHints('key',['one'],denied)); assert.deepEqual(readHints('key',denied),[]);
});

test('unknown-size entries cannot exceed the aggregate prefetch budget', async () => {
  let installed=0;
  await assert.rejects(prefetchAssets([{name:'one',size:0},{name:'two',size:0}], {
    base:'https://example.test/data', maxBytes:5, concurrency:1,
    fetcher:async()=>new Response(new Uint8Array(3)), install:()=>installed++,
  }), /budget/);
  assert.equal(installed,1);
});
