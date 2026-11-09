import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fbxImages } from './fbx-images.mjs';
const png = () => readFileSync(new URL('../game-design/fixtures/fbx/checker.png',import.meta.url));
test('repeated concurrent references decode one checked image only once',async () => {
  const blob = new Blob([png()]), bitmaps = []; let calls = 0;
  const load = fbxImages(async () => { calls++; await new Promise(resolve => setTimeout(resolve,0)); return {width:4,height:4}; },bitmaps);
  const images = await Promise.all(Array.from({length:100},() => load(blob)));
  assert.equal(calls,1); assert.equal(bitmaps.length,1); assert.ok(images.every(image => image === images[0]));
});
test('cumulative pixels and image count refuse before another decoder invocation',async () => {
  const huge = png(); huge.writeUInt32BE(2048,16); huge.writeUInt32BE(2048,20);
  let calls = 0;
  const load = fbxImages(async () => { calls++; return {width:2048,height:2048}; },[]);
  const results = await Promise.allSettled([load(new Blob([huge])),load(new Blob([huge]))]);
  assert.deepEqual(results.map(result => result.status).sort(),['fulfilled','rejected']); assert.equal(calls,1);
  const small = fbxImages(async () => ({width:4,height:4}),[]);
  await Promise.all(Array.from({length:8},() => small(new Blob([png()]))));
  assert.throws(() => small(new Blob([png()])),/count/);
});
test('decode dimensions cannot contradict the prechecked image header',async () => {
  await assert.rejects(fbxImages(async () => ({width:8192,height:8192}),[])(new Blob([png()])),/dimensions disagree/);
});
