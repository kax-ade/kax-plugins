import test from 'node:test';
import assert from 'node:assert/strict';
import { newSprite, drawBrush, addLayer, compositeFrame, documentPixelBytes } from './pixel/editor.js';
import { serializeAseprite, parseAseprite } from './pixel/ase-codec.js';
test('4K pixels survive an editable binary round trip larger than the former 64 MiB limit', async () => {
  const doc = newSprite(4096, 4096); drawBrush(doc, 0, 0, 4095, 4095, {r:121,g:23,b:201,a:255}, 1);
  const bytes = serializeAseprite(doc); assert.ok(bytes.length > 64 * 1024 * 1024);
  const restored = await parseAseprite(bytes); assert.equal(restored.width,4096); assert.equal(restored.height,4096);
  assert.deepEqual([...restored.cels.get('0:0').data.subarray(-4)],[121,23,201,255]);
});
test('pixel allocation fails before a third full 4K layer is allocated and preserves the source', () => {
  const doc=newSprite(4096,4096);const color={r:20,g:40,b:60,a:255};drawBrush(doc,0,0,1,1,color,1);addLayer(doc,'second');drawBrush(doc,0,1,1,1,color,1);addLayer(doc,'third');
  const before=documentPixelBytes(doc);assert.throws(()=>drawBrush(doc,0,2,1,1,color,1),/pixel budget/);assert.equal(documentPixelBytes(doc),before);assert.equal(doc.cels.has('0:2'),false);
});
test('ordinary RGBA colour and alpha are not quantized during import/export', async () => {
 const doc=newSprite(2,2);drawBrush(doc,0,0,0,0,{r:13,g:79,b:137,a:111},1);const restored=await parseAseprite(serializeAseprite(doc));assert.deepEqual([...compositeFrame(restored,0,new Uint8ClampedArray(16)).subarray(0,4)],[13,79,137,111]);
});
