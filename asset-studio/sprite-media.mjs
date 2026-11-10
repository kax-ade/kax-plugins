import { integer, splitGrid } from './sprite-pixels.mjs';
import { newSprite } from './pixel/editor.js';
import { serializeAseprite } from './pixel/ase-codec.js';
function cancelled(signal) { if (signal?.aborted) throw new DOMException('Sprite extraction cancelled.', 'AbortError'); }
function waitFor(element, event, signal) {
  cancelled(signal);
  return new Promise((resolve, reject) => {
    const done = error => { clearTimeout(timer); element.removeEventListener(event, ready); element.removeEventListener('error', failed); signal?.removeEventListener('abort', aborted); if (error) reject(error); else resolve(); };
    const ready = () => done(), failed = () => done(new Error('This browser could not decode the source media.')), aborted = () => done(new DOMException('Sprite extraction cancelled.', 'AbortError'));
    const timer = setTimeout(() => done(new Error('Media decoding timed out. Try a shorter or smaller file.')), 10000);
    element.addEventListener(event, ready, { once: true }); element.addEventListener('error', failed, { once: true }); signal?.addEventListener('abort', aborted, { once: true });
  });
}
function pixels(element, width, height, maxSide = 2048) {
  if (!width || !height || width > 4096 || height > 4096) throw new Error('Media dimensions must be at most 4096 × 4096.');
  const scale = Math.min(1, maxSide / Math.max(width, height)), canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(width * scale)); canvas.height = Math.max(1, Math.round(height * scale));
  const context = canvas.getContext('2d', { willReadFrequently: true }); if (!context) throw new Error('Canvas is unavailable.');
  context.drawImage(element, 0, 0, canvas.width, canvas.height);
  return { width: canvas.width, height: canvas.height, data: context.getImageData(0, 0, canvas.width, canvas.height).data };
}
// Inspect bounded raster headers before asking a browser to allocate a decoded surface.
// SVG and unrecognised formats are deliberately refused.
export async function gridDimensions(blob) {
  const b=new Uint8Array(await blob.slice(0,512*1024).arrayBuffer()),v=new DataView(b.buffer);
  let width=0,height=0;
  const ascii=(at,text)=>text.split('').every((c,i)=>b[at+i]===c.charCodeAt(0));
  if(b.length>=24&&b[0]===137&&ascii(1,'PNG\r\n\x1a\n')&&ascii(12,'IHDR')){width=v.getUint32(16);height=v.getUint32(20);}
  else if(b.length>=30&&ascii(0,'RIFF')&&ascii(8,'WEBP')){
    if(ascii(12,'VP8X')){width=1+b[24]+(b[25]<<8)+(b[26]<<16);height=1+b[27]+(b[28]<<8)+(b[29]<<16);}
    else if(ascii(12,'VP8 ')&&b[23]===157&&b[24]===1&&b[25]===42){width=v.getUint16(26,true)&0x3fff;height=v.getUint16(28,true)&0x3fff;}
    else if(ascii(12,'VP8L')&&b[20]===47){const bits=v.getUint32(21,true);width=(bits&0x3fff)+1;height=((bits>>>14)&0x3fff)+1;}
  } else if(b.length>=4&&b[0]===255&&b[1]===216){
    let at=2;
    while(at+3<b.length){if(b[at++]!==255)break;while(b[at]===255)at++;const marker=b[at++];if(marker===217||marker===218)break;if(marker===1||(marker>=208&&marker<=215))continue;if(at+2>b.length)break;const length=v.getUint16(at);if(length<2||at+length>b.length)break;if([192,193,194,195,197,198,199,201,202,203,205,206,207].includes(marker)&&length>=7){height=v.getUint16(at+3);width=v.getUint16(at+5);break;}at+=length;}
  }
  if(!width||!height)throw new Error('Choose PNG, JPEG or WebP with readable dimensions in its first 512 KiB.');
  if(width>4096||height>4096)throw new Error('Media dimensions must be at most 4096 × 4096.');
  return {width,height};
}
export async function decodeGrid(blob, spec, signal, split = (image, spec) => splitGrid(image, spec.columns, spec.rows, spec.count)) {
  if (!blob.size || blob.size > 20 * 1024 * 1024) throw new Error('Choose a grid image up to 20 MiB.');
  cancelled(signal); const dimensions=await gridDimensions(blob);cancelled(signal);const url = URL.createObjectURL(blob), image = new Image();
  try {
    const ready = waitFor(image, 'load', signal); image.src = url; await ready; cancelled(signal);
    if(!((image.naturalWidth===dimensions.width&&image.naturalHeight===dimensions.height)||(image.naturalWidth===dimensions.height&&image.naturalHeight===dimensions.width)))throw new Error('Decoded image dimensions differ from its header.');
    return await split(pixels(image, image.naturalWidth, image.naturalHeight, 4096),spec);
  } finally { image.src = ''; URL.revokeObjectURL(url); }
}
export async function decodeVideo(blob, spec, signal) {
  if (!blob.size || blob.size > 64 * 1024 * 1024) throw new Error('Choose a video up to 64 MiB.');
  integer(spec.count, 2, 48, 'Video frame count');
  if (!Number.isFinite(spec.start) || !Number.isFinite(spec.end) || spec.start < 0 || spec.end <= spec.start || spec.end - spec.start > 10) throw new Error('Choose a video interval longer than zero and at most ten seconds.');
  cancelled(signal); const url = URL.createObjectURL(blob), video = document.createElement('video'); video.muted = true; video.preload = 'metadata'; video.playsInline = true;
  try {
    const ready = waitFor(video, 'loadedmetadata', signal); video.src = url; video.load(); await ready;
    if (!Number.isFinite(video.duration) || spec.end > video.duration + .001) throw new Error('The selected interval exceeds this video’s finite duration.');
    if (!video.videoWidth || !video.videoHeight || video.videoWidth > 4096 || video.videoHeight > 4096) throw new Error('Video dimensions must be at most 4096 × 4096.');
    if(video.readyState<2){const decoded=waitFor(video,'loadeddata',signal);video.preload='auto';video.load();await decoded;}
    const frames = [];
    for (let i = 0; i < spec.count; i++) {
      cancelled(signal); const time = Math.min(video.duration - .001, spec.start + (spec.end - spec.start) * i / (spec.count - 1));
      if (Math.abs(video.currentTime - time) > .0001) { const sought = waitFor(video, 'seeked', signal); video.currentTime = Math.max(0, time); await sought; }
      cancelled(signal); frames.push(pixels(video, video.videoWidth, video.videoHeight, 512));
    }
    return frames;
  } finally { video.pause(); video.removeAttribute('src'); video.load(); URL.revokeObjectURL(url); }
}
export function spriteDocument(frames, fps, loop) {
  const doc = newSprite(frames[0].width, frames[0].height, frames.length);
  frames.forEach((frame, i) => { doc.frames[i].duration = Math.round(1000 / fps); doc.cels.set(`${i}:0`, { x: 0, y: 0, w: frame.width, h: frame.height, data: new Uint8ClampedArray(frame.data) }); });
  doc.tags = [{ name: '__cadre_animation_loop__', from: 0, to: frames.length - 1, loopDir: 0, repeat: loop ? 0 : 1 }];
  return serializeAseprite(doc);
}
export async function sheetPNG(sheet) {
  const canvas = document.createElement('canvas'); canvas.width = sheet.width; canvas.height = sheet.height;
  const context = canvas.getContext('2d'); if (!context) throw new Error('Canvas is unavailable.');
  context.putImageData(new ImageData(new Uint8ClampedArray(sheet.data), sheet.width, sheet.height), 0, 0);
  const blob = await new Promise(resolve => canvas.toBlob(resolve, 'image/png'));
  if (!blob) throw new Error('PNG encoding failed.'); return new Uint8Array(await blob.arrayBuffer());
}
