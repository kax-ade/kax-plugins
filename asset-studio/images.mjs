/** Decode to the existing editor document; keep file formats out of the pixel engine. */
import sharp from 'sharp';
import { SaxesParser } from 'saxes';
import { newSprite, compositeFrame } from './pixel/editor.js';
import { parseAseprite, serializeAseprite, validateSpriteDimensions } from './pixel/ase-codec.js';
const fail = (code, message) => { throw Object.assign(new Error(message), { code, recoverable: true }); };
const LOOP_TAG = '__cadre_animation_loop__';
const SVG_ELEMENTS = new Set('svg g defs symbol use path rect circle ellipse line polyline polygon text tspan textPath title desc linearGradient radialGradient stop clipPath mask pattern marker filter feBlend feColorMatrix feComponentTransfer feComposite feConvolveMatrix feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood feFuncA feFuncB feFuncG feFuncR feGaussianBlur feMerge feMergeNode feMorphology feOffset fePointLight feSpecularLighting feSpotLight feTile feTurbulence style'.split(' '));
export function validateSvg(bytes) {
  if (bytes.length > 20 * 1024 * 1024) fail('TOO_LARGE', 'SVG exceeds the 20 MiB rendering limit.');
  const xml = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  const parser = new SaxesParser({ xmlns: true }); let depth = 0, style = false, styleText = '';
  const css = value => {
    // CSS escapes and imports can disguise URLs. This renderer accepts local fragment references only.
    if (/[\\@]/.test(value)) fail('UNSAFE_SVG', 'SVG scripts and external resources are disabled.');
    const clean = value.replace(/\/\*[\s\S]*?\*\//g, '');
    if (/url\s*\(/i.test(clean.replace(/url\s*\([^)]*\)/gi, ''))) fail('UNSAFE_SVG', 'Incomplete SVG URL references are disabled.');
    for (const match of clean.matchAll(/url\s*\(([^)]*)\)/gi)) {
      if (!/^(['"]?)#[^\s'"()]+\1$/.test(match[1].trim())) fail('UNSAFE_SVG', 'SVG external resources are disabled.');
    }
  };
  parser.on('doctype', () => fail('UNSAFE_SVG', 'SVG document types and entities are disabled.'));
  parser.on('processinginstruction', () => fail('UNSAFE_SVG', 'SVG processing instructions are disabled.'));
  parser.on('opentag', tag => {
    if (style) fail('UNSAFE_SVG', 'SVG style elements cannot contain markup.');
    if ((!depth && tag.local !== 'svg') || (tag.uri && tag.uri !== 'http://www.w3.org/2000/svg') || !SVG_ELEMENTS.has(tag.local)) fail('UNSAFE_SVG', `SVG element ${tag.name} is not permitted in the preview.`);
    depth++; style = tag.local === 'style';
    for (const attr of Object.values(tag.attributes)) {
      if (/^on/i.test(attr.local) || attr.name === 'xml:base') fail('UNSAFE_SVG', 'SVG scripts and external resources are disabled.');
      if (attr.local === 'href' && !/^#[^\s]+$/.test(attr.value)) fail('UNSAFE_SVG', 'SVG external references are disabled.');
      if (attr.uri !== 'http://www.w3.org/2000/xmlns/') css(attr.value);
    }
  });
  parser.on('text', text => { if (style) styleText += text; });
  parser.on('cdata', text => { if (style) styleText += text; });
  parser.on('closetag', tag => { depth--; if (tag.local === 'style') { css(styleText); styleText = ''; style = false; } });
  parser.write(xml).close();
}
function bmpMetadata(bytes) {
  if (bytes.length < 26 || bytes.toString('ascii', 0, 2) !== 'BM') fail('INVALID_IMAGE', 'Invalid BMP header.');
  const core = bytes.readUInt32LE(14) === 12;
  const width = core ? bytes.readUInt16LE(18) : bytes.readInt32LE(18);
  const height = core ? bytes.readUInt16LE(20) : Math.abs(bytes.readInt32LE(22));
  if (width < 1 || height < 1) fail('INVALID_IMAGE', 'Invalid BMP dimensions.');
  return { width, height, format: 'bmp', pages: 1 };
}
function validateSignature(bytes, mime) {
  const head = bytes.subarray(0, 16).toString('hex');
  const valid = { 'image/png': head.startsWith('89504e470d0a1a0a'), 'image/jpeg': head.startsWith('ffd8'),
    'image/gif': /^474946383[79]61/.test(head), 'image/webp': bytes.toString('ascii', 0, 4) === 'RIFF' && bytes.toString('ascii', 8, 12) === 'WEBP',
    'image/bmp': head.startsWith('424d'), 'image/tiff': /^(49492a00|4d4d002a|49492b00|4d4d002b)/.test(head),
    'image/avif': bytes.toString('ascii', 4, 8) === 'ftyp', 'image/svg+xml': true };
  if (!valid[mime]) fail('INVALID_IMAGE', 'The file bytes do not match its image format.');
}
export async function inspectImage(bytes, mime) {
  if (mime === 'application/octet-stream') {
    const doc = await parseAseprite(bytes);
    return { width: doc.width, height: doc.height, frames: doc.frames.length, animated: doc.frames.length > 1, editable: true, previewable: true, copyRequired: false, exports: doc.frames.length > 1 ? ['aseprite', 'webp', 'gif'] : ['aseprite', 'png', 'jpeg', 'webp', 'gif'] };
  }
  validateSignature(bytes, mime);
  if (mime === 'image/svg+xml') validateSvg(bytes);
  const meta = mime === 'image/bmp' ? bmpMetadata(bytes) : await sharp(bytes, { limitInputPixels: 268402689 }).metadata();
  const width = meta.autoOrient?.width ?? meta.width, frames = meta.pages ?? 1;
  const height = meta.pageHeight ?? meta.autoOrient?.height ?? meta.height;
  let reason;
  try { validateSpriteDimensions(width, height, frames); } catch (error) { reason = error.message; }
  if (meta.delay?.some(ms => ms < 1 || ms > 65535)) reason = 'This animation uses frame timing outside the editable 1–65535 ms range. It can be previewed without changing the original.';
  const copyRequired = ['image/svg+xml', 'image/bmp', 'image/tiff', 'image/avif'].includes(mime);
  // Multi-page TIFFs are editable as a multi-frame copy, never flattened implicitly.
  return { width, height, frames, animated: frames > 1, editable: !reason, previewable: true, copyRequired, reason,
    exports: frames > 1 ? ['gif', 'webp', 'aseprite'] : copyRequired ? ['png', 'aseprite'] : ['png', 'jpeg', 'webp', 'gif', 'aseprite'],
    loop: meta.loop ?? 1, delays: meta.delay ?? [] };
}
export async function decodeDocument(bytes, mime, size) {
  if (mime === 'application/octet-stream') { await parseAseprite(bytes); return Buffer.from(bytes); }
  const facts = await inspectImage(bytes, mime);
  let width = facts.width, height = facts.height;
  if (size) {
    width = size.width; height = size.height;
    if (![width, height].every(Number.isInteger)) fail('INVALID_SIZE', 'Enter integer width and height.');
  }
  validateSpriteDimensions(width, height, facts.frames);
  if (mime === 'image/bmp') fail('BROWSER_DECODE', 'BMP conversion uses the browser image decoder.');
  let pipeline = sharp(bytes, { animated: true, limitInputPixels: 268402689, ...(mime === 'image/svg+xml' && size ? { density: Math.max(1, Math.min(100000, 72 * Math.max(width / facts.width, height / facts.height))) } : {}) }).autoOrient().toColourspace('srgb').ensureAlpha();
  if (size) pipeline = pipeline.resize(width, height, { fit: 'fill' });
  const { data, info } = await pipeline.raw().toBuffer({ resolveWithObject: true });
  width = info.width; height = info.height / facts.frames;
  validateSpriteDimensions(width, height, facts.frames);
  const doc = newSprite(width, height, facts.frames);
  if (facts.animated) doc.tags.push({ name: LOOP_TAG, from: 0, to: facts.frames - 1, loopDir: 0, repeat: facts.loop });
  const stride = width * height * 4;
  for (let i = 0; i < facts.frames; i++) {
    const duration = facts.delays[i] ?? 100;
    if (duration < 1 || duration > 65535) fail('UNSUPPORTED_TIMING', 'This animation uses frame timing outside the editable 1–65535 ms range. The original is unchanged.');
    doc.frames[i].duration = duration;
    doc.cels.set(`${i}:0`, { x: 0, y: 0, w: width, h: height, data: new Uint8ClampedArray(data.subarray(i * stride, (i + 1) * stride)) });
  }
  return Buffer.from(serializeAseprite(doc));
}
export async function previewImage(bytes, mime) {
  if (mime !== 'application/octet-stream') validateSignature(bytes, mime);
  if (mime === 'image/svg+xml') validateSvg(bytes);
  if (mime === 'image/bmp') return { bytes, mime };
  if (mime === 'application/octet-stream') {
    const doc = await parseAseprite(bytes), pixels = compositeFrame(doc, 0, new Uint8ClampedArray(doc.width * doc.height * 4));
    return { bytes: await sharp(Buffer.from(pixels), { raw: { width: doc.width, height: doc.height, channels: 4 } }).resize(1024, 1024, { fit: 'inside', withoutEnlargement: true }).png().toBuffer(), mime: 'image/png' };
  }
  const info = await inspectImage(bytes, mime);
  if (info.animated && ['image/gif', 'image/webp'].includes(mime)) return { bytes, mime };
  return { bytes: await sharp(bytes, { limitInputPixels: 268402689 }).autoOrient().resize(1024, 1024, { fit: 'inside', withoutEnlargement: true }).png().toBuffer(), mime: 'image/png' };
}
export async function encodeDocument(bytes, mime, background) {
  const doc = await parseAseprite(bytes), count = doc.frames.length;
  if (mime === 'application/octet-stream') return Buffer.from(bytes);
  if (!['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(mime)) fail('UNSUPPORTED', 'Choose PNG, JPEG, WebP, GIF or Aseprite.');
  if (count > 1 && !['image/gif', 'image/webp'].includes(mime)) fail('ANIMATION_FORMAT', 'This document has multiple frames. Choose GIF, WebP or Aseprite to preserve the animation; use Export frame for a still.');
  const stride = doc.width * doc.height * 4, pixels = Buffer.alloc(stride * count);
  for (let i = 0; i < count; i++) pixels.set(compositeFrame(doc, i, new Uint8ClampedArray(stride)), stride * i);
  let image = sharp(pixels, { raw: { width: doc.width, height: doc.height * count, channels: 4, pageHeight: doc.height } });
  if (mime === 'image/jpeg') {
    if (!background && pixels.some((v, i) => i % 4 === 3 && v < 255)) fail('TRANSPARENCY', 'JPEG cannot preserve transparency. Choose a background or save as PNG.');
    if (background) image = image.flatten({ background });
    return image.jpeg({ quality: 95 }).toBuffer();
  }
  const delay = doc.frames.map(frame => frame.duration), loop = doc.tags.find(tag => tag.name === LOOP_TAG)?.repeat ?? 0;
  if (mime === 'image/gif') {
    if (delay.some(ms => ms % 10)) fail('UNSUPPORTED_TIMING', 'GIF stores timing in 10 ms increments. Save as WebP or Aseprite to preserve these frame durations.');
    return image.gif({ delay, loop, keepDuplicateFrames: true, dither: 0 }).toBuffer();
  }
  if (mime === 'image/webp') return image.webp({ lossless: true, delay, loop, minSize: false }).toBuffer();
  return image.png().toBuffer();
}
