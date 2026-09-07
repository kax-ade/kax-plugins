import { newSprite, compositeFrame } from './editor.js';
import { parseAseprite, serializeAseprite } from './ase-codec.js';
export async function imagePixels(bytes, mime = 'image/png', maxSide = 4096, size) {
  const url = URL.createObjectURL(new Blob([bytes], { type: mime }));
  try {
    const image = new Image(); image.src = url; await image.decode();
    if (!image.width || !image.height || image.width > maxSide || image.height > maxSide) throw new Error(`This image exceeds ${maxSide} pixels. Open a smaller copy to edit it.`);
    const canvas = document.createElement('canvas'); canvas.width = size?.width ?? image.width; canvas.height = size?.height ?? image.height;
    const context = canvas.getContext('2d'); context.drawImage(image, 0, 0, canvas.width, canvas.height);
    return { width: canvas.width, height: canvas.height, data: context.getImageData(0, 0, canvas.width, canvas.height).data };
  } finally { URL.revokeObjectURL(url); }
}
export async function imageDocument(bytes, mime) {
  if (mime === 'application/octet-stream') { await parseAseprite(bytes); return bytes; }
  const image = await imagePixels(bytes, mime), doc = newSprite(image.width, image.height);
  doc.cels.set('0:0', { x: 0, y: 0, w: image.width, h: image.height, data: image.data });
  return serializeAseprite(doc);
}
export async function encodeImage(doc, frame, mime = 'image/png', background) {
  const canvas = document.createElement('canvas'); canvas.width = doc.width; canvas.height = doc.height;
  const pixels = compositeFrame(doc, frame, new Uint8ClampedArray(doc.width * doc.height * 4));
  if (mime === 'image/jpeg') {
    if (!background && pixels.some((value, index) => index % 4 === 3 && value < 255)) throw new Error('JPEG cannot preserve transparency. Save as PNG or choose a background colour.');
    if (background) { const colour = /^#[a-f\d]{6}$/i.test(background) ? background : '#ffffff'; const rgb = [1, 3, 5].map(i => parseInt(colour.slice(i, i + 2), 16));
      for (let i = 0; i < pixels.length; i += 4) { const alpha = pixels[i + 3] / 255; for (let channel = 0; channel < 3; channel++) pixels[i + channel] = Math.round(pixels[i + channel] * alpha + rgb[channel] * (1 - alpha)); pixels[i + 3] = 255; }
    }
  }
  canvas.getContext('2d').putImageData(new ImageData(pixels, doc.width, doc.height), 0, 0);
  const blob = await new Promise(resolve => canvas.toBlob(resolve, mime, .95));
  if (!blob || blob.type !== mime) throw new Error(`This browser cannot encode ${mime}. Save as PNG instead.`);
  return new Uint8Array(await blob.arrayBuffer());
}
export function isAnimated(bytes, mime) {
  if (mime === 'image/gif') return true;
  // WebP's VP8X animation flag, or an ANIM chunk. Do not flatten animated sources on save.
  if (mime === 'image/webp') { for (let offset = 12; offset + 8 <= bytes.length;) { const kind = String.fromCharCode(...bytes.subarray(offset, offset + 4)); const size = new DataView(bytes.buffer, bytes.byteOffset + offset + 4, 4).getUint32(0, true); if (kind === 'ANIM' || (kind === 'VP8X' && (bytes[offset + 8] & 2))) return true; offset += 8 + size + (size % 2); } }
  return false;
}
