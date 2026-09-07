import test from 'node:test';
import assert from 'node:assert/strict';
import sharp from 'sharp';
import { inspectImage, decodeDocument, previewImage, encodeDocument, validateSvg } from './images.mjs';
import { newSprite, compositeFrame } from './pixel/editor.js';
import { serializeAseprite, parseAseprite } from './pixel/ase-codec.js';

for (const format of ['gif', 'webp']) test(`${format} retains all frames, timing, loop and transparent pixels through editing`, async () => {
  const raw = Buffer.alloc(8 * 8 * 4 * 3);
  for (let frame = 0; frame < 3; frame++) for (let i = 0; i < 64; i++) {
    const off = (frame * 64 + i) * 4; raw[off + frame] = 255; raw[off + 3] = i < 32 ? 255 : 0;
  }
  const source = await sharp(raw, { raw: { width: 8, height: 24, channels: 4, pageHeight: 8 } })[format]({ lossless: true, delay: [80, 120, 200], loop: 3 }).toBuffer();
  const facts = await inspectImage(source, `image/${format}`); assert.equal(facts.frames, 3);
  const bytes = await decodeDocument(source, `image/${format}`), doc = await parseAseprite(bytes);
  assert.deepEqual(doc.frames.map(f => f.duration), [80, 120, 200]);
  doc.cels.get('1:0').data.set([255, 255, 255, 255], 0);
  const exported = await encodeDocument(serializeAseprite(doc), `image/${format}`);
  const metadata = await sharp(exported, { animated: true }).metadata();
  assert.equal(metadata.pages, 3); assert.deepEqual(metadata.delay, [80, 120, 200]); assert.equal(metadata.loop, 3);
  const reopened = await parseAseprite(await decodeDocument(exported, `image/${format}`));
  for (let i = 0; i < 3; i++) assert.deepEqual(compositeFrame(reopened, i, new Uint8ClampedArray(256)), compositeFrame(doc, i, new Uint8ClampedArray(256)));
  await assert.rejects(encodeDocument(bytes, 'image/png'), { code: 'ANIMATION_FORMAT' });
});

test('SVG conversion has requested dimensions and blocks scripts, external CSS, entities and references', async () => {
  const svg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><defs><linearGradient id="a"><stop stop-color="red"/></linearGradient></defs><rect width="20" height="10" fill="url(#a)"/></svg>');
  assert.equal((await inspectImage(svg, 'image/svg+xml')).copyRequired, true);
  const doc = await parseAseprite(await decodeDocument(svg, 'image/svg+xml', { width: 60, height: 30 }));
  assert.equal(doc.width, 60); assert.equal(doc.height, 30);
  assert.equal((await previewImage(svg, 'image/svg+xml')).mime, 'image/png');
  for (const content of ['<style><g/>rect{fill:url(data:image/svg+xml;base64,PHN2Zy8+#g)}</style>', '<script>alert(1)</script>', '<image href="file:///etc/passwd"/>', '<use href="https://example.com/a.svg#x"/>', '<style>@import "https://example.com/a.css";</style>', '<style>rect{fill:url(https://example.com/a)}</style>', '<style>rect{fill:u/**/rl(https://example.com/a)}</style>', '<rect style="fill:u\\72l(https://example.com/a)"/>', '<rect onclick="alert(1)"/>']) {
    assert.throws(() => validateSvg(Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg">${content}</svg>`)), { code: 'UNSAFE_SVG' });
  }
  assert.throws(() => validateSvg(Buffer.from('<!DOCTYPE svg [<!ENTITY x SYSTEM "file:///etc/passwd">]><svg>&x;</svg>')), { code: 'UNSAFE_SVG' });
  await assert.rejects(inspectImage(svg, 'image/png'), { code: 'INVALID_IMAGE' });
});

for (const format of ['png', 'jpeg', 'webp', 'tiff', 'avif']) test(`${format} opens as an editable document at original dimensions`, async () => {
  const bytes = await sharp({ create: { width: 19, height: 11, channels: 4, background: '#449977' } })[format]().toBuffer();
  const copy = await parseAseprite(await decodeDocument(bytes, `image/${format}`));
  assert.equal(copy.width, 19); assert.equal(copy.height, 11); assert.equal(copy.frames.length, 1);
  copy.cels.get('0:0').data.fill(255);
  const outputMime = ['tiff', 'avif'].includes(format) ? 'image/png' : `image/${format}`;
  const output = await encodeDocument(serializeAseprite(copy), outputMime);
  const reopened = await parseAseprite(await decodeDocument(output, outputMime));
  assert.deepEqual([...reopened.cels.get('0:0').data.subarray(0, 4)], [255, 255, 255, 255]);
});

test('oversized resources remain inspectable and require an explicit smaller copy', async () => {
  const bytes = await sharp({ create: { width: 4100, height: 2, channels: 4, background: 'red' } }).png().toBuffer();
  const facts = await inspectImage(bytes, 'image/png'); assert.equal(facts.editable, false); assert.equal(facts.previewable, true);
  await assert.rejects(decodeDocument(bytes, 'image/png'));
  assert.equal((await parseAseprite(await decodeDocument(bytes, 'image/png', { width: 2050, height: 1 }))).width, 2050);
  await assert.rejects(decodeDocument(bytes, 'image/png', { width: 4100, height: 1 }));
});

test('timing that GIF cannot represent is never rounded silently', async () => {
  const doc = newSprite(2, 2, 2, 123);
  await assert.rejects(encodeDocument(serializeAseprite(doc), 'image/gif'), { code: 'UNSUPPORTED_TIMING' });
});


test('unrepresentable animation timing remains previewable with an explicit reason', async () => {
  const raw = Buffer.alloc(2 * 2 * 4 * 2, 255); raw[0] = 0;
  const bytes = await sharp(raw, { raw: { width: 2, height: 4, channels: 4, pageHeight: 2 } }).webp({ delay: [100, 100], loop: 0, lossless: true }).toBuffer();
  // The encoder normalizes zero; write an actual zero-duration ANMF fixture.
  for (let offset = 12; offset < bytes.length;) {
    const length = bytes.readUInt32LE(offset + 4);
    if (bytes.toString('ascii', offset, offset + 4) === 'ANMF') { bytes.writeUIntLE(0, offset + 20, 3); break; }
    offset += 8 + length + length % 2;
  }
  assert.equal((await sharp(bytes, {animated: true}).metadata()).delay[0], 0);
  const facts = await inspectImage(bytes, 'image/webp');
  assert.equal(facts.editable, false); assert.equal(facts.previewable, true); assert.match(facts.reason, /timing/);
  assert.equal((await previewImage(bytes, 'image/webp')).bytes, bytes);
});
