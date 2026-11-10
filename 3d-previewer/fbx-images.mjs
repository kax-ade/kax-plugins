import { FBX_LIMIT, fbxImage } from '../game-design/model-fbx-budget.mjs';

/** Reserve the cumulative decoder budget before invoking an image decoder; share in-flight loads. */
export function fbxImages(decode, bitmaps) {
  const decoded = new Map();
  let pixels = 0, bytes = 0;
  return blob => {
    if (decoded.has(blob)) return decoded.get(blob);
    if (decoded.size >= 8) throw new Error('FBX bitmap decode count exceeds 8 images.');
    const promise = (async () => {
      const content = new Uint8Array(await blob.arrayBuffer()), info = fbxImage(content);
      pixels += info.pixels; bytes += content.length;
      if (pixels > 8000000 || bytes > FBX_LIMIT) throw new Error('FBX bitmap decodes exceed the cumulative byte/pixel budget.');
      const bitmap = await decode(blob,{premultiplyAlpha:'none',colorSpaceConversion:'none'});
      bitmaps.push(bitmap);
      if (bitmap.width !== info.width || bitmap.height !== info.height) throw new Error('Decoded FBX texture dimensions disagree with its checked header.');
      return bitmap;
    })();
    decoded.set(blob,promise); return promise;
  };
}
