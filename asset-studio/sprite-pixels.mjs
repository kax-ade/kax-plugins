/** Bounded, decoder-independent sprite processing. No source pixels are mutated. */
const fail = message => { throw new Error(message); };
export const SPRITE_MAX_FRAMES = 48;
export function integer(value, min, max, label) {
  if (!Number.isInteger(value) || value < min || value > max) fail(`${label} must be ${min}–${max}.`);
  return value;
}
export function validateFrames(frames) {
  integer(frames.length, 1, SPRITE_MAX_FRAMES, 'Frame count');
  let pixels = 0;
  for (const frame of frames) {
    integer(frame.width, 1, 2048, 'Source frame width'); integer(frame.height, 1, 2048, 'Source frame height');
    pixels += frame.width * frame.height;
    if (!(frame.data instanceof Uint8ClampedArray) || frame.data.length !== frame.width * frame.height * 4) fail('Invalid source pixels.');
  }
  if (pixels > 16 * 1024 * 1024) fail('Source frames exceed the 16 million pixel budget. Reduce frame count or source size.');
}
export function splitGrid(image, columns, rows, count) {
  integer(columns, 1, 16, 'Columns'); integer(rows, 1, 16, 'Rows'); integer(count, 1, Math.min(SPRITE_MAX_FRAMES, columns * rows), 'Frame count');
  if (!Number.isInteger(image.width / columns) || !Number.isInteger(image.height / rows)) fail('Image dimensions must divide evenly into the grid.');
  const width = image.width / columns, height = image.height / rows;
  if (width > 2048 || height > 2048 || width * height * count > 16 * 1024 * 1024) fail('Grid exceeds the source frame budget.');
  const frames = Array.from({ length: count }, (_, index) => {
    const data = new Uint8ClampedArray(width * height * 4), x = index % columns * width, y = Math.floor(index / columns) * height;
    for (let row = 0; row < height; row++) data.set(image.data.subarray(((y + row) * image.width + x) * 4, ((y + row) * image.width + x + width) * 4), row * width * 4);
    return { width, height, data };
  });
  validateFrames(frames); return frames;
}
function clearBackground(frame, colour, tolerance) {
  const { width: w, height: h, data } = frame, seen = new Uint8Array(w * h), queue = new Uint32Array(w * h); let start = 0, end = 0;
  const visit = p => {
    if (seen[p]) return; seen[p] = 1;
    if (data[p * 4 + 3] && Math.max(...colour.map((channel, c) => Math.abs(channel - data[p * 4 + c]))) > tolerance) return;
    queue[end++] = p;
  };
  for (let x = 0; x < w; x++) { visit(x); visit((h - 1) * w + x); }
  for (let y = 0; y < h; y++) { visit(y * w); visit(y * w + w - 1); }
  while (start < end) {
    const p = queue[start++], x = p % w, y = Math.floor(p / w); data[p * 4 + 3] = 0;
    if (x) visit(p - 1); if (x < w - 1) visit(p + 1); if (y) visit(p - w); if (y < h - 1) visit(p + w);
  }
}
function erode(frame, amount) {
  const { width: w, height: h, data } = frame;
  for (let pass = 0; pass < amount; pass++) {
    const alpha = new Uint8Array(w * h); for (let p = 0; p < alpha.length; p++) alpha[p] = data[p * 4 + 3];
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
      const p = y * w + x;
      if (!x || !y || x === w - 1 || y === h - 1 || !alpha[p - 1] || !alpha[p + 1] || !alpha[p - w] || !alpha[p + w]) data[p * 4 + 3] = 0;
    }
  }
}
function bounds(frame) {
  let left = frame.width, top = frame.height, right = -1, bottom = -1;
  for (let y = 0; y < frame.height; y++) for (let x = 0; x < frame.width; x++) if (frame.data[(y * frame.width + x) * 4 + 3]) {
    left = Math.min(left, x); top = Math.min(top, y); right = Math.max(right, x); bottom = Math.max(bottom, y);
  }
  return right < 0 ? null : { left, top, right, bottom, width: right - left + 1, height: bottom - top + 1 };
}
export function endpointDifference(frames) {
  validateFrames(frames); const a = frames[0], b = frames.at(-1);
  if (a.width !== b.width || a.height !== b.height) return 1;
  let difference = 0;
  for (let i = 0; i < a.data.length; i += 4) {
    const aa = a.data[i + 3] / 255, ba = b.data[i + 3] / 255;
    for (let c = 0; c < 3; c++) difference += Math.abs(a.data[i + c] * aa - b.data[i + c] * ba);
    difference += Math.abs(a.data[i + 3] - b.data[i + 3]);
  }
  return difference / (a.data.length * 255);
}
export function normalizeFrames(source, options = {}) {
  validateFrames(source);
  const edge = integer(options.edge ?? 0, 0, 2, 'Edge erosion'), floor = integer(options.floor ?? 0, 0, 40, 'Floor trim'), size = integer(options.size ?? 128, 8, 256, 'Output size');
  const tolerance = integer(options.tolerance ?? 24, 0, 120, 'Colour tolerance');
  if (options.background && !/^#[a-f\d]{6}$/i.test(options.background)) fail('Use a six-digit background colour.');
  if (options.align && !['motion', 'ground'].includes(options.align)) fail('Choose motion or ground alignment.');
  let frames = source.map(frame => ({ ...frame, data: new Uint8ClampedArray(frame.data) }));
  for (const frame of frames) {
    if (options.background) clearBackground(frame, [1, 3, 5].map(i => parseInt(options.background.slice(i, i + 2), 16)), tolerance);
    if (floor) frame.data.fill(0, frame.width * (frame.height - Math.ceil(frame.height * floor / 100)) * 4);
    if (edge) erode(frame, edge);
  }
  const difference = endpointDifference(frames);
  if (options.dropEndpoint) {
    if (frames.length < 2) fail('At least two frames are needed to drop an endpoint.');
    frames = frames.slice(0, -1);
  }
  const boxes = frames.map(bounds); if (boxes.every(box => !box)) fail('All frames are transparent. Adjust background, floor or edge cleanup.');
  const sameSize = frames.every(frame => frame.width === frames[0].width && frame.height === frames[0].height);
  if (options.align !== 'ground' && !sameSize) fail('Motion alignment needs equal source frame dimensions.');
  const visible = boxes.filter(Boolean), union = { left: Math.min(...visible.map(b => b.left)), top: Math.min(...visible.map(b => b.top)), right: Math.max(...visible.map(b => b.right)), bottom: Math.max(...visible.map(b => b.bottom)) };
  const ground = options.align === 'ground', width = ground ? Math.max(...visible.map(b => b.width)) : union.right - union.left + 1, height = ground ? Math.max(...visible.map(b => b.height)) : union.bottom - union.top + 1;
  const scale = Math.min(1, (size - 4) / Math.max(width, height)), outputWidth = Math.min(size, Math.max(1, Math.ceil(width * scale)) + 4), outputHeight = Math.min(size, Math.max(1, Math.ceil(height * scale)) + 4);
  const result = frames.map((frame, index) => {
    const data = new Uint8ClampedArray(outputWidth * outputHeight * 4), box = boxes[index];
    if (box) {
      const crop = ground ? box : { ...union, width, height }, dw = Math.max(1, Math.round(crop.width * scale)), dh = Math.max(1, Math.round(crop.height * scale));
      const ox = Math.floor((outputWidth - dw) / 2), oy = outputHeight - 2 - dh;
      for (let y = 0; y < dh; y++) for (let x = 0; x < dw; x++) {
        const sx = crop.left + Math.min(crop.width - 1, Math.floor(x / scale)), sy = crop.top + Math.min(crop.height - 1, Math.floor(y / scale));
        if (frame.data[(sy * frame.width + sx) * 4 + 3]) data.set(frame.data.subarray((sy * frame.width + sx) * 4, (sy * frame.width + sx) * 4 + 4), ((oy + y) * outputWidth + ox + x) * 4);
      }
    }
    return { width: outputWidth, height: outputHeight, data };
  });
  return { frames: result, endpointDifference: difference };
}
export function packSheet(frames, fps, loop) {
  validateFrames(frames); integer(fps, 1, 60, 'FPS'); if (typeof loop !== 'boolean') fail('Choose whether playback loops.');
  const fw = frames[0].width, fh = frames[0].height;
  if (fw > 256 || fh > 256 || frames.some(f => f.width !== fw || f.height !== fh)) fail('Output frames must be equal and at most 256 pixels.');
  const columns = Math.min(frames.length, Math.ceil(Math.sqrt(frames.length))), rows = Math.ceil(frames.length / columns), width = fw * columns, height = fh * rows, data = new Uint8ClampedArray(width * height * 4);
  frames.forEach((frame, index) => { for (let y = 0; y < fh; y++) data.set(frame.data.subarray(y * fw * 4, (y + 1) * fw * 4), ((Math.floor(index / columns) * fh + y) * width + index % columns * fw) * 4); });
  return { width, height, data, descriptor: { version: 1, frameWidth: fw, frameHeight: fh, columns, rows, count: frames.length, fps, loop, order: 'row-major' } };
}
