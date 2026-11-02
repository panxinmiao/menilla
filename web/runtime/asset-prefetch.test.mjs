import test from 'node:test';
import assert from 'node:assert/strict';
import {indexAssets, selectAssets, splitAssetWarmup, commonAssets, assetUrl, prefetchAssets, readHints, saveHints, hintKey, publishedHints, mergeHints, workerPrefetchAssets} from './asset-prefetch.js';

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

test('published startup reads share one warmup quota and never repeat installed files', () => {
  const installed = [{name:'UI\\already.blp',size:4}];
  const primary = [{name:'ui/already.blp',size:4},{name:'model.m2',size:6},{name:'large.blp',size:20}];
  const background = [{name:'MODEL.m2',size:6},{name:'background.blp',size:4},{name:'extra.blp',size:1}];
  const {beforeStart,afterStart} = splitAssetWarmup(primary,background,installed,{bytes:10,count:2});
  assert.deepEqual(beforeStart.map(file=>file.name),['model.m2']);
  assert.deepEqual(afterStart.map(file=>file.name),['background.blp']);
  assert.equal([...beforeStart,...afterStart].reduce((sum,file)=>sum+file.size,0),10);
});

test('published hints stay isolated by bundle version, region and map/effects scope', () => {
  const version='a'.repeat(64),base=`https://example.test/packs/${version}/data`;
  const manifest={schema_version:1,asset_version:version,startup:['UI\\One.blp'],workers:{
    appearance:['character.m2'],'region-0-map':['world.adt'],'region-0-effects':['effect.m2'],
  }};
  assert.deepEqual(publishedHints(manifest,{data:base,kind:'startup'}),['UI\\One.blp']);
  assert.deepEqual(publishedHints(manifest,{data:base,kind:'appearance'}),['character.m2']);
  assert.deepEqual(publishedHints(manifest,{data:base,kind:'map',region:0}),['world.adt']);
  assert.deepEqual(publishedHints(manifest,{data:base,kind:'map',region:0,cached_manifest:{}}),['effect.m2']);
  assert.deepEqual(publishedHints(manifest,{data:base,kind:'map',region:1}),[]);
  assert.deepEqual(publishedHints(manifest,{data:base.replace(version,'b'.repeat(64)),kind:'startup'}),[]);
  assert.deepEqual(mergeHints(['ui/one.blp'],manifest.startup,['two','two','bad\0name']),['ui/one.blp','two']);
});

test('known small Worker dependencies fit before large models without expanding byte/count caps or inventing reads', () => {
  const catalog = {name:'DBFilesClient\\known.dbc',size:4096};
  const large = Array.from({length:64},(_,index)=>({name:`World\\${index}.m2`,size:1024*1024}));
  const small = Array.from({length:1500},(_,index)=>({name:`Texture\\${index}.blp`,size:1024}));
  const files = indexAssets([catalog,...large,...small]);
  const hints = [...large,...small].map(file=>file.name);
  hints.push('missing-from-index.blp');
  const chosen = workerPrefetchAssets(files,hints);
  assert.deepEqual(chosen.slice(0,1501),[catalog,...small]);
  assert.equal(chosen.length,1536);
  assert.ok(chosen.reduce((sum,file)=>sum+file.size,0)<=64*1024*1024);
  assert.deepEqual(chosen.slice(1501),large.slice(0,35));
  assert.ok(!chosen.some(file=>file.name==='missing-from-index.blp'));
  assert.ok(files.has(large[63].name.toLowerCase()),'Non-prefetched files remain in the authoritative index for ordinary reads');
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

test('slow downloads keep making progress beyond one idle timeout and install only when complete', async () => {
  let chunk=0;
  const events=[];
  const stream=new ReadableStream({async pull(controller) {
    await new Promise(resolve=>setTimeout(resolve,20));
    controller.enqueue(Uint8Array.of(++chunk));
    if(chunk===6)controller.close();
  }});
  const result=await prefetchAssets([{name:'login.mp3',size:6}], {
    base:'https://example.test/data',timeoutMs:50,fetcher:async()=>new Response(stream),
    install:(_url,bytes)=>{assert.deepEqual([...bytes],[1,2,3,4,5,6]);events.push('install');},
    progress:()=>events.push('progress'),
  });
  assert.equal(result.done,1); assert.equal(result.bytes,6);
  assert.deepEqual(events,['install','progress']);
});

test('empty chunks do not extend the idle timeout and stalled readers are cancelled', async () => {
  let empties=0,cancelled,installed=0;
  const stream=new ReadableStream({
    start(controller){controller.enqueue(Uint8Array.of(1));},
    async pull(controller){
      if(empties===5)return new Promise(()=>{});
      await new Promise(resolve=>setTimeout(resolve,10));
      if(!cancelled){empties++;controller.enqueue(new Uint8Array());}
    },
    cancel(reason){cancelled=reason;},
  });
  await assert.rejects(prefetchAssets([{name:'stalled',size:2}], {
    base:'https://example.test/data',timeoutMs:30,fetcher:async()=>new Response(stream),install:()=>installed++,
  }),/Asset prefetch timed out/);
  assert.match(cancelled.message,/Asset prefetch timed out/);
  assert.ok(empties<5);
  assert.equal(installed,0);
});

test('cancel interrupts a pending streamed read without installing or starting the next file', async () => {
  const controller=new AbortController(),reason=new Error('cancel pending asset');
  let cancelled,calls=0,installed=0;
  const stream=new ReadableStream({pull(){return new Promise(()=>{});},cancel(value){cancelled=value;}});
  const result=prefetchAssets([{name:'one',size:1},{name:'two',size:1}], {
    base:'https://example.test/data',timeoutMs:1000,concurrency:1,signal:controller.signal,
    fetcher:async()=>{calls++;return new Response(stream);},install:()=>installed++,
  });
  const rejected=assert.rejects(result,error=>error===reason);
  await new Promise(resolve=>setImmediate(resolve));
  assert.ok(stream.locked);
  controller.abort(reason);
  await rejected;
  assert.equal(cancelled,reason);assert.equal(calls,1);assert.equal(installed,0);
});
