/**
 * dsh-aseprite editor model: pure document operations over the normalized
 * sprite document (see ase-codec.js). Everything mutates a deep-ish copy so
 * React state can swap in a new version; undo is a snapshot stack keyed on the
 * touched cel(s).
 */
import { emptyDoc, validateSpriteDimensions } from './ase-codec.js'

export const MAX_DOCUMENT_PIXEL_BYTES = 128 * 1024 * 1024
export function documentPixelBytes(doc) { return [...doc.cels.values()].reduce((sum, cel) => sum + cel.data.byteLength, 0) }
export function requirePixelBudget(doc, additional = 0) { if (documentPixelBytes(doc) + additional > MAX_DOCUMENT_PIXEL_BYTES) throw new Error('The document exceeds the 128 MiB pixel budget. Split the asset or use a smaller copy.') }

/** Clone a cel's pixel data. */
function cloneCel(cel) {
  if (!cel) return null
  return { x: cel.x, y: cel.y, w: cel.w, h: cel.h, opacity: cel.opacity ?? 255, data: new Uint8ClampedArray(cel.data) }
}

/** Deep-clone a document (cels included). */
export function cloneDoc(doc) {
  const cels = new Map()
  for (const [k, v] of doc.cels) cels.set(k, cloneCel(v))
  return {
    width: doc.width,
    height: doc.height,
    mode: doc.mode,
    frames: doc.frames.map((f) => ({ duration: f.duration })),
    layers: doc.layers.map((l) => ({ ...l })),
    cels,
    palette: doc.palette.map((c) => ({ ...c })),
    tags: doc.tags.map((t) => ({ ...t })),
    meta: { ...doc.meta, ...(doc.meta.colorProfile ? { colorProfile: doc.meta.colorProfile.slice() } : {}) }
  }
}

/** The default brush color (opaque black). */
export const DEFAULT_COLOR = { r: 0, g: 0, b: 0, a: 255 }

export const isLayerEditable = layer => Boolean(layer) && ((layer.lflags ?? 3) & 2) !== 0

export function newSprite(width, height, frames = 1, duration = 100, layers = 1) {
  validateSpriteDimensions(width, height, frames)
  const doc = emptyDoc(width, height, frames, duration)
  doc.layers = []
  for (let i = 0; i < layers; i++) {
    doc.layers.push({
      name: i === 0 ? 'Layer 1' : 'Layer ' + (i + 1),
      visible: true,
      opacity: 255,
      blendMode: 0,
      childLevel: 0,
      lflags: 3,
      type: 0
    })
  }
  return doc
}

/**
 * A tiny undo/redo manager over whole documents. Call push(doc) before
 * mutating; snapshot() captures the current doc; undo/redo restore snapshots.
 */
export class History {
  constructor(initial) {
    this.stack = [cloneDoc(initial)]
    this.index = 0
    this.cap = 50
  }
  snapshot() {
    this.stack = this.stack.slice(0, this.index + 1)
    this.stack.push(cloneDoc(this.stack[this.index]))
    if (this.stack.length > this.cap) this.stack.shift()
    this.index = this.stack.length - 1
  }
  canUndo() { return this.index > 0 }
  canRedo() { return this.index < this.stack.length - 1 }
  undo() {
    if (!this.canUndo()) return null
    this.index--
    return cloneDoc(this.stack[this.index])
  }
  redo() {
    if (!this.canRedo()) return null
    this.index++
    return cloneDoc(this.stack[this.index])
  }
  reset(doc) {
    this.stack = [cloneDoc(doc)]
    this.index = 0
  }
}

// ── pixel helpers ───────────────────────────────────────────────────────────

/** Index into a full-canvas cel buffer. */
function idx(doc, cel, x, y) {
  return (y * doc.width + x) * 4
}

/** Get or create the full-canvas cel for (frame, layer). */
function ensureCel(doc, frameIdx, layerIdx) {
  const key = frameIdx + ':' + layerIdx
  let cel = doc.cels.get(key)
  if (!cel || cel.w !== doc.width || cel.h !== doc.height || cel.x !== 0 || cel.y !== 0) {
    requirePixelBudget(doc, doc.width * doc.height * 4 - (cel?.data.byteLength ?? 0))
    const data = new Uint8ClampedArray(doc.width * doc.height * 4)
    if (cel) {
      // blit existing smaller cel at its offset
      for (let y = 0; y < cel.h; y++) {
        for (let x = 0; x < cel.w; x++) {
          const sx = x + cel.x, sy = y + cel.y
          if (sx < 0 || sx >= doc.width || sy < 0 || sy >= doc.height) continue
          const si = (y * cel.w + x) * 4
          const di = idx(doc, { w: doc.width, h: doc.height }, sx, sy)
          data[di] = cel.data[si]; data[di+1] = cel.data[si+1]; data[di+2] = cel.data[si+2]; data[di+3] = cel.data[si+3]
        }
      }
    }
    cel = { x: 0, y: 0, w: doc.width, h: doc.height, opacity: cel?.opacity ?? 255, data }
    doc.cels.set(key, cel)
  }
  return cel
}

/** Composite the visible layers of a frame into an RGBA buffer (bottom to top). */
export function compositeFrame(doc, frameIdx, into) {
  const w = doc.width, h = doc.height
  into.fill(0)
  for (let l = 0; l < doc.layers.length; l++) {
    const layer = doc.layers[l]
    if (!layer.visible) continue
    const cel = doc.cels.get(frameIdx + ':' + l)
    if (!cel) continue
    const opacity = (layer.opacity / 255) * ((cel.opacity ?? 255) / 255)
    for (let y = 0; y < cel.h; y++) {
      for (let x = 0; x < cel.w; x++) {
        const dx = x + cel.x, dy = y + cel.y
        if (dx < 0 || dy < 0 || dx >= w || dy >= h) continue
        const si = (y * cel.w + x) * 4, di = (dy * w + dx) * 4
        const sa = cel.data[si + 3] * opacity / 255
        if (!sa) continue
        const da = into[di + 3] / 255, oa = sa + da * (1 - sa)
        for (let c = 0; c < 3; c++) into[di + c] = Math.round((cel.data[si + c] * sa + into[di + c] * da * (1 - sa)) / oa)
        into[di + 3] = Math.round(oa * 255)
      }
    }
  }
  return into
}

// ── drawing ops (each mutates doc in place; caller snapshots history) ───────

function insideSelection(x, y, selection) {
  return !selection || (x >= selection.x && y >= selection.y && x < selection.x + selection.width && y < selection.y + selection.height)
}

/** Set one pixel with a color {r,g,b,a} (a=0 erases). Returns true when changed. */
export function setPixel(doc, frameIdx, layerIdx, x, y, color, selection = null) {
  if (!isLayerEditable(doc.layers[layerIdx]) || x < 0 || x >= doc.width || y < 0 || y >= doc.height || !insideSelection(x, y, selection)) return false
  const cel = ensureCel(doc, frameIdx, layerIdx)
  const i = idx(doc, cel, x, y)
  if (cel.data[i] === color.r && cel.data[i+1] === color.g && cel.data[i+2] === color.b && cel.data[i+3] === color.a) return false
  cel.data[i] = color.r; cel.data[i+1] = color.g; cel.data[i+2] = color.b; cel.data[i+3] = color.a
  return true
}

/** Stamp a square pixel brush centered on (x,y). */
export function drawBrush(doc, frameIdx, layerIdx, x, y, color, size = 1, selection = null) {
  const brush = Math.max(1, Math.round(Number(size) || 1))
  const startX = x - Math.floor((brush - 1) / 2)
  const startY = y - Math.floor((brush - 1) / 2)
  let changed = false
  for (let yy = startY; yy < startY + brush; yy++) {
    for (let xx = startX; xx < startX + brush; xx++) {
      changed = setPixel(doc, frameIdx, layerIdx, xx, yy, color, selection) || changed
    }
  }
  return changed
}

/** Draw a straight line with an optional square brush size. */
export function drawLine(doc, frameIdx, layerIdx, x0, y0, x1, y1, color, size = 1, selection = null) {
  const dx = Math.abs(x1 - x0), dy = -Math.abs(y1 - y0)
  const sx = x0 < x1 ? 1 : -1, sy = y0 < y1 ? 1 : -1
  let err = dx + dy
  let changed = false
  for (;;) {
    changed = drawBrush(doc, frameIdx, layerIdx, x0, y0, color, size, selection) || changed
    if (x0 === x1 && y0 === y1) break
    const e2 = 2 * err
    if (e2 >= dy) { err += dy; x0 += sx }
    if (e2 <= dx) { err += dx; y0 += sy }
  }
  return changed
}

/** Draw a rectangle outline (or filled when fill=true) with an optional brush size. */
export function drawRect(doc, frameIdx, layerIdx, x0, y0, x1, y1, color, fill, size = 1, selection = null) {
  const minX = Math.min(x0, x1), maxX = Math.max(x0, x1)
  const minY = Math.min(y0, y1), maxY = Math.max(y0, y1)
  let changed = false
  for (let y = minY; y <= maxY; y++) {
    for (let x = minX; x <= maxX; x++) {
      if (fill || x === minX || x === maxX || y === minY || y === maxY) {
        changed = drawBrush(doc, frameIdx, layerIdx, x, y, color, size, selection) || changed
      }
    }
  }
  return changed
}

/** Flood fill from (x,y) with tolerance 0 (exact match on the layer). */
export function floodFill(doc, frameIdx, layerIdx, x, y, color, selection = null) {
  if (!isLayerEditable(doc.layers[layerIdx]) || x < 0 || x >= doc.width || y < 0 || y >= doc.height || !insideSelection(x, y, selection)) return false
  const cel = ensureCel(doc, frameIdx, layerIdx)
  const w = doc.width, h = doc.height
  const target = [cel.data[(y * w + x) * 4], cel.data[(y * w + x) * 4 + 1], cel.data[(y * w + x) * 4 + 2], cel.data[(y * w + x) * 4 + 3]]
  if (target[0] === color.r && target[1] === color.g && target[2] === color.b && target[3] === color.a) return false
  const stack = [[x, y]]
  let changed = false
  while (stack.length > 0) {
    const [px, py] = stack.pop()
    if (px < 0 || px >= w || py < 0 || py >= h || !insideSelection(px, py, selection)) continue
    const i = (py * w + px) * 4
    if (cel.data[i] !== target[0] || cel.data[i+1] !== target[1] || cel.data[i+2] !== target[2] || cel.data[i+3] !== target[3]) continue
    cel.data[i] = color.r; cel.data[i+1] = color.g; cel.data[i+2] = color.b; cel.data[i+3] = color.a
    changed = true
    stack.push([px + 1, py], [px - 1, py], [px, py + 1], [px, py - 1])
  }
  return changed
}

/** Sample the color under (x,y) on the active layer (or composite). */
export function pickPixel(doc, frameIdx, layerIdx, x, y) {
  if (x < 0 || x >= doc.width || y < 0 || y >= doc.height) return null
  const cel = doc.cels.get(frameIdx + ':' + layerIdx)
  if (!cel) return { r: 0, g: 0, b: 0, a: 0 }
  const cx = x - cel.x, cy = y - cel.y
  if (cx < 0 || cy < 0 || cx >= cel.w || cy >= cel.h) return { r: 0, g: 0, b: 0, a: 0 }
  const i = (cy * cel.w + cx) * 4
  return { r: cel.data[i], g: cel.data[i+1], b: cel.data[i+2], a: cel.data[i+3] }
}

/** Copy raw pixels from the active cel; offsets and transparent pixels are preserved. */
export function copySelection(doc, frameIdx, layerIdx, selection) {
  const { x, y, width, height } = selection
  const data = new Uint8ClampedArray(width * height * 4)
  for (let row = 0; row < height; row++) for (let col = 0; col < width; col++) {
    const c = pickPixel(doc, frameIdx, layerIdx, x + col, y + row)
    if (c) data.set([c.r, c.g, c.b, c.a], (row * width + col) * 4)
  }
  return { x, y, width, height, data }
}

export function clearSelection(doc, frameIdx, layerIdx, selection) {
  if (!isLayerEditable(doc.layers[layerIdx]) || !doc.cels.has(frameIdx + ':' + layerIdx)) return
  for (let y = selection.y; y < selection.y + selection.height; y++) {
    for (let x = selection.x; x < selection.x + selection.width; x++) setPixel(doc, frameIdx, layerIdx, x, y, { r: 0, g: 0, b: 0, a: 0 })
  }
}

/** Transparent clipboard pixels leave the destination intact, like a floating cel. */
export function pasteSelection(doc, frameIdx, layerIdx, image, x, y) {
  if (!isLayerEditable(doc.layers[layerIdx])) return
  for (let row = 0; row < image.height; row++) for (let col = 0; col < image.width; col++) {
    const i = (row * image.width + col) * 4
    if (image.data[i + 3]) setPixel(doc, frameIdx, layerIdx, x + col, y + row, { r: image.data[i], g: image.data[i + 1], b: image.data[i + 2], a: image.data[i + 3] })
  }
}

export function moveSelection(doc, frameIdx, layerIdx, selection, x, y) {
  if (!isLayerEditable(doc.layers[layerIdx]) || (doc.layers[layerIdx].lflags & 4)) return false
  const image = copySelection(doc, frameIdx, layerIdx, selection)
  clearSelection(doc, frameIdx, layerIdx, selection)
  pasteSelection(doc, frameIdx, layerIdx, image, x, y)
  return true
}

// ── layer ops ───────────────────────────────────────────────────────────────

export function addLayer(doc, name, index = doc.layers.length) {
  const at = Math.max(0, Math.min(doc.layers.length, index))
  const layer = { name: name || 'Layer ' + (doc.layers.length + 1), visible: true, opacity: 255, blendMode: 0, childLevel: 0, lflags: 3, type: 0 }
  remapCels(doc, (f, l) => [f, l >= at ? l + 1 : l])
  doc.layers.splice(at, 0, layer)
  return at
}

function remapCels(doc, map) {
  const cels = new Map()
  for (const [key, cel] of doc.cels) {
    const mapped = map(...key.split(':').map(Number))
    if (mapped) cels.set(mapped.join(':'), cel)
  }
  doc.cels = cels
}

function movedIndex(index, from, to) {
  if (index === from) return to
  if (from < to && index > from && index <= to) return index - 1
  if (from > to && index >= to && index < from) return index + 1
  return index
}

export function removeLayer(doc, layerIdx) {
  if (doc.layers.length <= 1 || !isLayerEditable(doc.layers[layerIdx])) return false
  doc.layers.splice(layerIdx, 1)
  remapCels(doc, (f, l) => l === layerIdx ? null : [f, l > layerIdx ? l - 1 : l])
  return true
}

export function moveLayer(doc, from, to) {
  if (!doc.layers[from] || !doc.layers[to] || from === to) return
  doc.layers.splice(to, 0, doc.layers.splice(from, 1)[0])
  remapCels(doc, (f, l) => [f, movedIndex(l, from, to)])
}

export function addFrame(doc, after = doc.frames.length - 1, duration) {
  validateSpriteDimensions(doc.width, doc.height, doc.frames.length + 1)
  const at = Math.max(0, Math.min(doc.frames.length, after + 1))
  remapCels(doc, (f, l) => [f >= at ? f + 1 : f, l])
  doc.frames.splice(at, 0, { duration: duration ?? doc.frames[after]?.duration ?? 100 })
  doc.tags = doc.tags.map(t => ({ ...t, from: t.from >= at ? t.from + 1 : t.from, to: t.to >= at ? t.to + 1 : t.to }))
  return at
}

export function duplicateFrame(doc, frameIdx) {
  const extra = [...doc.cels].filter(([key]) => Number(key.split(":")[0]) === frameIdx).reduce((n, [, cel]) => n + cel.data.byteLength, 0)
  requirePixelBudget(doc, extra)
  const at = addFrame(doc, frameIdx)
  for (let l = 0; l < doc.layers.length; l++) {
    const cel = doc.cels.get(frameIdx + ':' + l)
    if (cel) doc.cels.set(at + ':' + l, cloneCel(cel))
  }
  return at
}

export function removeFrame(doc, frameIdx) {
  if (doc.frames.length <= 1 || !doc.frames[frameIdx]) return false
  doc.frames.splice(frameIdx, 1)
  remapCels(doc, (f, l) => f === frameIdx ? null : [f > frameIdx ? f - 1 : f, l])
  doc.tags = doc.tags.filter(t => !(t.from === frameIdx && t.to === frameIdx)).map(t => {
    const from = t.from > frameIdx ? t.from - 1 : t.from
    return { ...t, from, to: t.to >= frameIdx ? Math.max(from, t.to - 1) : t.to }
  })
  return true
}

export function moveFrame(doc, from, to) {
  if (!doc.frames[from] || !doc.frames[to] || from === to) return
  const tags = doc.tags.map(tag => {
    const members = Array.from({ length: tag.to - tag.from + 1 }, (_, i) => movedIndex(tag.from + i, from, to))
    const first = Math.min(...members), last = Math.max(...members)
    if (last - first + 1 !== members.length) throw new Error(`Moving this frame would split animation tag "${tag.name}". Move within the tag or across its whole range instead.`)
    return { ...tag, from: first, to: last }
  })
  doc.frames.splice(to, 0, doc.frames.splice(from, 1)[0])
  remapCels(doc, (f, l) => [movedIndex(f, from, to), l])
  doc.tags = tags
}

/** Return a data-URL PNG for one frame (or the composite). */
export function frameToPng(doc, frameIdx, scale = 1) {
  return regionToPng(doc, frameIdx, 0, 0, doc.width, doc.height, scale)
}

/** Return a scaled PNG data URL for a rectangular composite region. */
export function regionToPng(doc, frameIdx, x, y, width, height, scale = 8) {
  const sx = Math.max(0, Math.min(doc.width - 1, Math.floor(x)))
  const sy = Math.max(0, Math.min(doc.height - 1, Math.floor(y)))
  const sw = Math.max(1, Math.min(doc.width - sx, Math.floor(width)))
  const sh = Math.max(1, Math.min(doc.height - sy, Math.floor(height)))
  const factor = Math.max(1, Math.floor(scale) || 1)
  const source = document.createElement('canvas')
  source.width = sw
  source.height = sh
  const sourceCtx = source.getContext('2d')
  const buf = compositeFrame(doc, frameIdx, new Uint8ClampedArray(doc.width * doc.height * 4))
  const crop = new Uint8ClampedArray(sw * sh * 4)
  for (let row = 0; row < sh; row++) {
    const from = ((sy + row) * doc.width + sx) * 4
    crop.set(buf.subarray(from, from + sw * 4), row * sw * 4)
  }
  sourceCtx.putImageData(new ImageData(crop, sw, sh), 0, 0)
  const canvas = document.createElement('canvas')
  canvas.width = sw * factor
  canvas.height = sh * factor
  const ctx = canvas.getContext('2d')
  ctx.imageSmoothingEnabled = false
  ctx.drawImage(source, 0, 0, canvas.width, canvas.height)
  return canvas.toDataURL('image/png')
}

/** Return a PNG sprite-sheet data URL: frames laid out horizontally. */
export function sheetToPng(doc, scale = 1) {
  const fw = doc.width, fh = doc.height
  const w = fw * doc.frames.length * scale, h = fh * scale
  if (w > 16384 || h > 16384 || w * h > 16 * 1024 * 1024) throw new Error('Sprite sheet exceeds browser canvas limits. Export fewer frames or reduce the sprite dimensions.')
  const canvas = document.createElement('canvas')
  canvas.width = w
  canvas.height = h
  const ctx = canvas.getContext('2d')
  ctx.imageSmoothingEnabled = false
  const tmp = document.createElement('canvas')
  tmp.width = fw; tmp.height = fh
  const tctx = tmp.getContext('2d')
  for (let f = 0; f < doc.frames.length; f++) {
    const buf = compositeFrame(doc, f, new Uint8ClampedArray(fw * fh * 4))
    tctx.putImageData(new ImageData(new Uint8ClampedArray(buf), fw, fh), 0, 0)
    if (scale === 1) ctx.drawImage(tmp, f * fw, 0)
    else ctx.drawImage(tmp, f * fw * scale, 0, fw * scale, fh * scale)
  }
  return canvas.toDataURL('image/png')
}
