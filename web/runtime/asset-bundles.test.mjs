import test from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {assetUrl, prefetchAssets, publishedBundles} from './asset-prefetch.js';

const hash = value => createHash('sha256').update(value).digest('hex');
const version = 'a'.repeat(64), base = `https://example.test/packs/${version}/data/`;
function fixture() {
  const data = Uint8Array.of(1,2,3,4,5,6,7,8,9,10,11,12);
  const files = ['UI\\one.blp','UI\\two.blp','UI\\unused.blp'].map((name, index) => ({
    name, offset: index * 4, size: 4, sha256: hash(data.subarray(index * 4, index * 4 + 4)),
  }));
  const group = {url: `/packs/${version}/bundles/${hash(data)}.bin`, sha256: hash(data), size: data.length, files};
  const bundles = {schema_version:1, asset_version:version, groups:[group]};
  return {data, files, group, bundles, selected: files.slice(0, 2).map(({name,size}) => ({name,size}))};
}

test('two selected small files share one request while retaining their canonical bytes, URLs and order', async () => {
  const f = fixture(), calls = [], installed = [];
  const stats = await prefetchAssets(f.selected.toReversed(), {base, bundles:f.bundles,
    fetcher: async url => {calls.push(url);return new Response(f.data);},
    install: (url, data) => installed.push({url,data:[...data]}),
  });
  assert.deepEqual(calls,[new URL(f.group.url, base).href]);
  assert.deepEqual(installed,[
    {url:assetUrl(base,f.files[1].name),data:[5,6,7,8]},
    {url:assetUrl(base,f.files[0].name),data:[1,2,3,4]},
  ]);
  assert.equal(stats.done,2);assert.equal(stats.bytes,8);
  assert.equal(stats.networkRequests,1);assert.equal(stats.bundledFiles,2);assert.equal(stats.overfetchBytes,4);
});

test('one requested icon, a wrong source version or invalid layout retains single-file loading', async () => {
  const cases = [
    f => ({selected:f.selected.slice(0,1),bundles:f.bundles}),
    f => ({selected:f.selected,bundles:{...f.bundles,asset_version:'b'.repeat(64)}}),
    f => ({selected:f.selected,bundles:{...f.bundles,groups:[{...f.group,url:'https://other.test'+f.group.url}]}}),
    f => ({selected:f.selected,bundles:{...f.bundles,groups:[{...f.group,files:f.files.map((file,index)=>index===1?{...file,offset:0}:file)}]}}),
  ];
  for (const change of cases) {
    const f = fixture(), {selected,bundles} = change(f), calls = [];
    const result = await prefetchAssets(selected,{base,bundles,fetcher:async url => {
      calls.push(url);return new Response(f.data.slice(url.endsWith('one.blp')?0:4,url.endsWith('one.blp')?4:8));
    }});
    assert.equal(result.bundleRequests,0);
    assert.equal(calls.length,selected.length);
    assert.ok(calls.every(url=>url.startsWith(base)));
  }
});

test('missing or corrupt bundles fall back to the original files before installing any member', async () => {
  for (const broken of ['missing','body','member']) {
    const f = fixture(), calls = [], installed = [];
    if (broken === 'member') f.files[1].sha256 = 'f'.repeat(64);
    const stats = await prefetchAssets(f.selected,{base,bundles:f.bundles,fetcher:async url => {
      calls.push(url);
      if (url.includes('/bundles/')) return broken === 'missing' ? new Response('',{status:404})
        : new Response(broken === 'body' ? new Uint8Array(12) : f.data);
      return new Response(f.data.slice(url.endsWith('one.blp')?0:4,url.endsWith('one.blp')?4:8));
    },install:(url,data)=>installed.push([url,[...data]])});
    assert.equal(stats.bundleFallbacks,1);assert.equal(stats.bundledFiles,0);assert.equal(stats.networkRequests,3);
    assert.deepEqual(installed,[
      [assetUrl(base,f.files[0].name),[1,2,3,4]],
      [assetUrl(base,f.files[1].name),[5,6,7,8]],
    ]);
    assert.equal(calls.length,3);
  }
});

test('cancelling a streamed bundle never starts fallback or installs a late member', async () => {
  const f = fixture(), controller = new AbortController(), reason = new Error('stop pack');
  let calls = 0, installed = 0, cancelled;
  const stream = new ReadableStream({pull(){return new Promise(()=>{});},cancel(value){cancelled=value;}});
  const pending = prefetchAssets(f.selected,{base,bundles:f.bundles,signal:controller.signal,
    fetcher:async()=>{calls++;return new Response(stream);},install:()=>installed++});
  const rejected = assert.rejects(pending,error=>error===reason);
  await new Promise(resolve=>setImmediate(resolve));
  controller.abort(reason);await rejected;
  assert.equal(cancelled,reason);assert.equal(calls,1);assert.equal(installed,0);
});

test('published bundle hints are forwarded only for the matching immutable source', () => {
  const f = fixture(), manifest={schema_version:1,asset_version:version,bundles:f.bundles};
  assert.equal(publishedBundles(manifest,{data:base}),f.bundles);
  assert.equal(publishedBundles(manifest,{data:base.replace(version,'b'.repeat(64))}),undefined);
  assert.equal(publishedBundles({...manifest,asset_version:'b'.repeat(64)},{data:base}),undefined);
});
