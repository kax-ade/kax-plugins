/**
 * dsh-aseprite: Aseprite (.aseprite / .ase) binary codec.
 *
 * Pure JS, no dependencies. Reads and writes the official file format
 * (docs/ase-file-specs.md from the Aseprite repo). Normalizes everything to
 * RGBA internally (mode "rgba") so file-format details don't leak into the
 * editor's document model.
 *
 * Reader handles: RGBA(32) / grayscale(16) / indexed(8) via palette, raw +
 * ZLIB image cels (types 0 & 2), linked cels (1), old (0x0004/0x0011) and new
 * (0x2019) palette chunks (static for indexed animation), frame tags (0x2018),
 * and default/sRGB profiles.
 * Unsupported metadata is rejected so an editable import cannot silently
 * discard it on its first save. Writer emits RGBA with raw cels, a palette, and
 * frame tags so files open straight in Aseprite with no external dependency.
 */
export class ASEError extends Error {
  constructor(message) { super(message); this.name = 'ASEError' }
}

class Reader {
  constructor(bytes) { this.b = bytes; this.o = 0 }
  get remaining() { return this.b.length - this.o }
  u8() { if (this.o + 1 > this.b.length) throw new ASEError('truncated file'); return this.b[this.o++] }
  u16() {
    if (this.o + 2 > this.b.length) throw new ASEError('truncated file')
    const v = this.b[this.o] | (this.b[this.o + 1] << 8); this.o += 2; return v
  }
  s16() { const v = this.u16(); return v >= 0x8000 ? v - 0x10000 : v }
  u32() {
    if (this.o + 4 > this.b.length) throw new ASEError('truncated file')
    let v = 0; for (let i = 0; i < 4; i++) v |= this.b[this.o + i] << (8 * i); this.o += 4; return v >>> 0
  }
  s32() { const v = this.u32(); return v >= 0x80000000 ? v - 0x100000000 : v }
  skip(n) { if (this.o + n > this.b.length) throw new ASEError('truncated file'); this.o += n }
  string() { return new TextDecoder().decode(this.bytes(this.u16())) }
  bytes(n) { if (this.o + n > this.b.length) throw new ASEError('truncated file'); const out = this.b.subarray(this.o, this.o + n); this.o += n; return out }
}

export const MAX_FRAME_PIXELS = 32 * 1024 * 1024

/** Shared import, export and editing limit, including empty animation frames. */
export function validateSpriteDimensions(width, height, frames) {
  if (![width, height, frames].every(Number.isInteger) || width < 1 || height < 1 || width > 4096 || height > 4096 || frames < 1 || frames > 256 || width * height * frames > MAX_FRAME_PIXELS) {
    throw new ASEError('sprite exceeds editor limits: 4096 px, 256 frames, 16 million frame pixels')
  }
}

export function emptyDoc(width, height, frames = 1, duration = 100) {
  const fr = []
  for (let i = 0; i < frames; i++) fr.push({ duration })
  return {
    width, height, mode: 'rgba',
    frames: fr,
    layers: [{ name: 'Layer 1', visible: true, opacity: 255, blendMode: 0, lflags: 3 }],
    cels: new Map(),
    palette: [{ r: 0, g: 0, b: 0, a: 255, name: 'Black' }, { r: 255, g: 255, b: 255, a: 255, name: 'White' }],
    tags: [],
    meta: { colorDepth: 32 }
  }
}

function makeCel(doc, frameIdx, layerIdx) {
  const data = new Uint8ClampedArray(doc.width * doc.height * 4)
  const cel = { x: 0, y: 0, w: doc.width, h: doc.height, data }
  doc.cels.set(frameIdx + ':' + layerIdx, cel)
  return cel
}
function getCel(doc, frameIdx, layerIdx) {
  const key = frameIdx + ':' + layerIdx
  return doc.cels.get(key) ?? makeCel(doc, frameIdx, layerIdx)
}

async function inflateAsync(zlibBuffer, expected) {
  if (typeof DecompressionStream === 'undefined') throw new ASEError('no DecompressionStream')
  const stream = new Blob([zlibBuffer.slice(0)]).stream().pipeThrough(new DecompressionStream('deflate'))
  const reader = stream.getReader(), chunks = []
  let length = 0
  for (;;) {
    const { done, value } = await reader.read()
    if (done) break
    length += value.length
    if (length > expected) { await reader.cancel(); throw new ASEError('compressed cel exceeds its dimensions') }
    chunks.push(value)
  }
  if (length !== expected) throw new ASEError('truncated compressed cel')
  const result = new Uint8Array(length)
  let offset = 0
  for (const chunk of chunks) { result.set(chunk, offset); offset += chunk.length }
  return result
}

function decodePixels(bytes, width, height, depth, palette, transparentIndex = -1) {
  if (bytes.length !== width * height * (depth / 8)) throw new ASEError('invalid cel pixel length')
  const out = new Uint8ClampedArray(width * height * 4)
  let p = 0
  const n = width * height
  if (depth === 32) {
    for (let i = 0; i < n; i++) { out[p++] = bytes[i*4]; out[p++] = bytes[i*4+1]; out[p++] = bytes[i*4+2]; out[p++] = bytes[i*4+3] }
  } else if (depth === 16) {
    for (let i = 0; i < n; i++) { const v = bytes[i*2], a = bytes[i*2+1]; out[p++]=v; out[p++]=v; out[p++]=v; out[p++]=a }
  } else if (depth === 8) {
    for (let i = 0; i < n; i++) { const c = palette[bytes[i]] ?? { r:0,g:0,b:0,a:255 }; out[p++]=c.r; out[p++]=c.g; out[p++]=c.b; out[p++]=bytes[i] === transparentIndex ? 0 : c.a }
  } else throw new ASEError('unsupported color depth ' + depth)
  return out
}

function parseOldPalette(r, into, scale) {
  const packets = r.u16(); let pos = 0
  for (let i = 0; i < packets; i++) {
    const skip = r.u8(); let n = r.u8(); if (n === 0) n = 256
    pos += skip
    if (pos + n > 256) throw new ASEError('palette exceeds 256 colors')
    for (let j = 0; j < n; j++) {
      into[pos++] = { r: Math.round(r.u8() * scale), g: Math.round(r.u8() * scale), b: Math.round(r.u8() * scale), a: 255, name: '' }
    }
  }
}
function parseNewPalette(r, into) {
  r.u32(); const first = r.u32(); const last = r.u32(); r.skip(8)
  if (last >= 256 || first > last) throw new ASEError('palette exceeds 256 colors')
  for (let i = first; i <= last; i++) {
    const flags = r.u16(); const a = r.bytes(4); let name = ''
    if (flags & 1) name = r.string()
    into[i] = { r: a[0], g: a[1], b: a[2], a: a[3], name }
  }
}

export async function parseAseprite(input) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input)
  const r = new Reader(bytes)
  const fileSize = r.u32()
  if (fileSize !== bytes.length || fileSize > 160 * 1024 * 1024) throw new ASEError('invalid file size (maximum 160 MiB)')
  const magic = r.u16()
  if (magic !== 0xa5e0) throw new ASEError('not an .aseprite file (magic 0x' + magic.toString(16) + ')')
  const frameCount = r.u16()
  const width = r.u16()
  const height = r.u16()
  validateSpriteDimensions(width, height, frameCount)
  const depth = r.u16()
  if (![8, 16, 32].includes(depth)) throw new ASEError('unsupported color depth ' + depth)
  const flags = r.u32()
  if (flags & 4) throw new ASEError('Layer UUID metadata is not supported. Export a copy without layer UUIDs from Aseprite before editing here; the original file is unchanged.')
  const legacySpeed = r.u16()
  r.skip(8); const transparentIndex = r.u8(); r.skip(3); r.skip(2)
  const pixelWidth = r.u8(), pixelHeight = r.u8(), gridX = r.s16(), gridY = r.s16(), gridWidth = r.u16(), gridHeight = r.u16()
  if (pixelWidth && pixelHeight && pixelWidth !== pixelHeight) throw new ASEError('Non-square pixel ratios are not supported. Convert a copy to square pixels in Aseprite before editing here.')
  r.skip(84)
  if (r.o !== 128) throw new ASEError('header is ' + r.o + ' bytes, expected 128')

  const doc = emptyDoc(width, height, frameCount, legacySpeed || 100)
  doc.meta.colorDepth = depth
  doc.meta.legacySpeed = legacySpeed
  Object.assign(doc.meta, { pixelWidth, pixelHeight, gridX, gridY, gridWidth, gridHeight })

  const layers = []
  const buffer = Array.from({ length: 256 }, (_, i) => ({ r: i, g: i, b: i, a: 255, name: '' }))
  let sawNewPalette = false
  let indexedPalette
  let celPixels = 0
  doc.palette = []

  for (let f = 0; f < frameCount; f++) {
    const frameSize = r.u32()
    const frameEnd = r.o + frameSize - 4
    if (frameSize < 16 || frameEnd > bytes.length) throw new ASEError('frame out of bounds')
    const frameMagic = r.u16()
    if (frameMagic !== 0xf1fa) throw new ASEError('bad frame magic 0x' + frameMagic.toString(16))
    const oldChunks = r.u16()
    const duration = r.u16()
    r.skip(2)
    const newChunks = r.u32()
    const chunkCount = newChunks !== 0 ? newChunks : oldChunks
    if (duration > 0) doc.frames[f].duration = duration

    for (let c = 0; c < chunkCount; c++) {
      const chunkBase = r.o
      const chunkSize = r.u32()
      const chunkType = r.u16()
      const chunkEnd = chunkBase + chunkSize
      if (chunkSize < 6 || chunkEnd > frameEnd) throw new ASEError('chunk out of bounds')
      const originalBytes = r.b
      r.b = originalBytes.subarray(0, chunkEnd)

      switch (chunkType) {
        case 0x2004: {
          const lflags = r.u16(); const ltype = r.u16(); const childLevel = r.u16()
          r.skip(4); const blendMode = r.u16(); const opacity = r.u8(); r.skip(3)
          const name = r.string()
          if (ltype === 2) r.skip(4)
          if (flags & 4) r.skip(16)
          if (ltype !== 0 || blendMode !== 0 || childLevel !== 0 || (lflags & 64)) throw new ASEError('this editor supports normal image layers; flatten group, tilemap, reference, or blend-mode layers in a copy in Aseprite first')
          if (layers.length >= 64) throw new ASEError('maximum 64 layers')
          if (f === 0) layers.push({ name, visible: (lflags & 1) !== 0, opacity: flags & 1 ? opacity : 255, blendMode, childLevel, lflags, type: ltype })
          break
        }
        case 0x2005: {
          const layerIdx = r.u16(); const x = r.s16(); const y = r.s16()
          const celOpacity = r.u8(); const celType = r.u16(); const zIndex = r.s16(); r.skip(5)
          if (zIndex !== 0 || celType > 2) throw new ASEError('unsupported cel ordering or tilemap cel')
          const layer = layers[layerIdx]
          if (!layer) throw new ASEError('cel references missing layer ' + layerIdx)
          if (celType === 0) {
            const w = r.u16(); const h = r.u16()
            celPixels += w * h
            if (w > 4096 || h > 4096 || celPixels > 32 * 1024 * 1024) throw new ASEError('cel pixel budget exceeded')
            const raw = r.bytes(w * h * (depth / 8))
            doc.cels.set(f + ':' + layerIdx, { x, y, w, h, opacity: celOpacity, data: depth === 8 ? raw.slice() : decodePixels(raw, w, h, depth, buffer) })
          } else if (celType === 1) {
            const linkFrame = r.u16()
            const src = doc.cels.get(linkFrame + ':' + layerIdx)
            if (!src || linkFrame >= f) throw new ASEError('invalid linked cel')
            celPixels += src.w * src.h
            if (celPixels > 32 * 1024 * 1024) throw new ASEError('cel pixel budget exceeded')
            doc.cels.set(f + ':' + layerIdx, { x, y, w: src.w, h: src.h, opacity: celOpacity, data: new Uint8ClampedArray(src.data) })
          } else if (celType === 2) {
            const w = r.u16(); const h = r.u16()
            celPixels += w * h
            if (w > 4096 || h > 4096 || celPixels > 32 * 1024 * 1024) throw new ASEError('cel pixel budget exceeded')
            // No explicit length field: the ZLIB stream runs to the chunk's end.
            const byteLen = chunkBase + chunkSize - r.o
            if (byteLen < 0) throw new ASEError('compressed cel out of bounds')
            const compressed = r.bytes(byteLen)
            const raw = await inflateAsync(compressed, w * h * (depth / 8))
            doc.cels.set(f + ':' + layerIdx, { x, y, w, h, opacity: celOpacity, data: depth === 8 ? raw : decodePixels(raw, w, h, depth, buffer) })
          }
          break
        }
        case 0x2019: {
          sawNewPalette = true
          parseNewPalette(r, buffer)
          doc.palette = buffer.map((c) => ({ r: c.r, g: c.g, b: c.b, a: c.a, name: c.name }))
          break
        }
        case 0x0004: if (!sawNewPalette) { parseOldPalette(r, buffer, 1); doc.palette = buffer.map((c) => ({ ...c })) } break
        case 0x0011: if (!sawNewPalette) { parseOldPalette(r, buffer, 255 / 63); doc.palette = buffer.map((c) => ({ ...c })) } break
        case 0x2018: {
          const tagCount = r.u16(); r.skip(8)
          if (tagCount > 256 || doc.tags.length + tagCount > 256) throw new ASEError('maximum 256 animation tags')
          for (let t = 0; t < tagCount; t++) {
            const from = r.u16(); const to = r.u16(); const loopDir = r.u8(); const repeat = r.u16()
            if (from > to || to >= frameCount) throw new ASEError('animation tag out of bounds')
            r.skip(6); const color = { r: r.u8(), g: r.u8(), b: r.u8() }; r.u8(); const name = r.string()
            doc.tags.push({ from, to, name, loopDir, repeat, color })
          }
          break
        }
        case 0x2007: {
          const type = r.u16(), profileFlags = r.u16()
          r.u32(); r.skip(8)
          if (type > 1 || profileFlags !== 0 || chunkSize !== 22 || doc.meta.colorProfile) throw new ASEError('Custom color profiles or gamma are not supported. Convert a copy to sRGB in Aseprite before editing here.')
          doc.meta.colorProfile = originalBytes.slice(chunkBase + 6, chunkEnd)
          break
        }
        default: {
          const label = ({ 0x2006: 'Precise cel bounds', 0x2008: 'External files', 0x2016: 'Mask', 0x2017: 'Path', 0x2020: 'User Data', 0x2022: 'Slice', 0x2023: 'Tileset' })[chunkType] || 'Unknown'
          throw new ASEError(`${label} metadata (0x${chunkType.toString(16)}) is not supported. Export a copy without this metadata from Aseprite before editing here; the original file is unchanged.`)
        }
      }

      r.b = originalBytes
      const consumed = r.o - chunkBase
      if (consumed < chunkSize) r.skip(chunkSize - consumed)
      else if (consumed > chunkSize) throw new ASEError('chunk ' + chunkType.toString(16) + ' overran its bounds')
    }

    if (r.o < frameEnd) r.skip(frameEnd - r.o)
    else if (r.o > frameEnd) throw new ASEError('frame overran its bounds')
    if (depth === 8) {
      const palette = JSON.stringify(buffer)
      // ponytail: one editable palette; require RGB conversion for palette animation.
      if (f > 0 && palette !== indexedPalette) throw new ASEError('Animated indexed palettes are not supported. Convert a copy to RGB Color in Aseprite before editing here; the original file is unchanged.')
      indexedPalette = palette
    }
  }

  // Palette chunks may follow cels. Keep indices (including linked copies) until
  // every frame has confirmed the same palette, then normalize to editable RGBA.
  if (depth === 8) for (const [key, cel] of doc.cels) {
    const layer = layers[Number(key.split(':')[1])]
    cel.data = decodePixels(cel.data, cel.w, cel.h, depth, buffer, layer.lflags & 8 ? -1 : transparentIndex)
  }

  if (doc.palette.length === 0) doc.palette = [{ r: 0, g: 0, b: 0, a: 255, name: 'Black' }, { r: 255, g: 255, b: 255, a: 255, name: 'White' }]
  doc.layers = layers
  if (doc.layers.length === 0) doc.layers = [{ name: 'Layer 1', visible: true, opacity: 255, blendMode: 0, childLevel: 0, lflags: 3, type: 0 }]
  return doc
}

const isLE = true
class Writer {
  constructor() { this.chunks = [] }
  get length() { return this.chunks.reduce((n, c) => n + c.length, 0) }
  u8(v) { this.chunks.push(Uint8Array.from([v & 0xff])) }
  u16(v) { const b = new Uint8Array(2); new DataView(b.buffer).setUint16(0, v & 0xffff, isLE); this.chunks.push(b) }
  s16(v) { const b = new Uint8Array(2); new DataView(b.buffer).setInt16(0, v, isLE); this.chunks.push(b) }
  u32(v) { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, v >>> 0, isLE); this.chunks.push(b) }
  zero(n) { this.chunks.push(new Uint8Array(n)) }
  raw(b) { this.chunks.push(b instanceof Uint8Array ? b : new Uint8Array(b)) }
  string(s) { const bytes = new TextEncoder().encode(s); this.u16(bytes.length); this.raw(bytes) }
  concat() { const out = new Uint8Array(this.length); let o = 0; for (const c of this.chunks) { out.set(c, o); o += c.length } return out }
}

function buildPaletteChunk(palette) {
  const w = new Writer()
  const list = []
  for (let i = 0; i < 256; i++) {
    const c = palette[i] ?? { r: 0, g: 0, b: 0, a: 0, name: '' }
    list.push(c)
  }
  w.u32(256); w.u32(0); w.u32(255); w.zero(8)
  for (const c of list) {
    const hasName = c.name !== undefined && String(c.name).length > 0
    w.u16(hasName ? 1 : 0)
    w.u8(c.r & 0xff); w.u8(c.g & 0xff); w.u8(c.b & 0xff); w.u8(c.a & 0xff)
    if (hasName) w.string(String(c.name))
  }
  return { type: 0x2019, data: w.concat() }
}

function buildLayerChunk(layer, index) {
  const w = new Writer()
  const lflags = ((layer.lflags ?? 3) & ~1) | (layer.visible ? 1 : 0)
  w.u16(lflags); w.u16(layer.type ?? 0); w.u16(layer.childLevel ?? 0)
  w.u16(0); w.u16(0); w.u16(layer.blendMode ?? 0); w.u8(layer.opacity ?? 255); w.zero(3)
  w.string(layer.name ?? 'Layer ' + (index + 1))
  return { type: 0x2004, data: w.concat() }
}

function buildCelChunk(cel, layerIdx) {
  const w = new Writer()
  w.u16(layerIdx); w.s16(cel.x); w.s16(cel.y); w.u8(cel.opacity ?? 255); w.u16(0)
  w.s16(0); w.zero(5); w.u16(cel.w); w.u16(cel.h); w.raw(cel.data.slice(0))
  return { type: 0x2005, data: w.concat() }
}

function buildTagsChunk(tags) {
  if (tags.length === 0) return null
  const w = new Writer(); w.u16(tags.length); w.zero(8)
  for (const tag of tags) {
    w.u16(tag.from); w.u16(tag.to); w.u8(tag.loopDir ?? 0); w.u16(tag.repeat ?? 0)
    w.zero(6); w.u8(tag.color?.r ?? 128); w.u8(tag.color?.g ?? 128); w.u8(tag.color?.b ?? 128); w.u8(0)
    w.string(tag.name ?? '')
  }
  return { type: 0x2018, data: w.concat() }
}

export function serializeAseprite(doc) {
  validateSpriteDimensions(doc.width, doc.height, doc.frames.length)
  const width = doc.width
  const height = doc.height
  const frames = doc.frames.length
  const frameBodies = []
  const layerChunks = doc.layers.map((layer, i) => buildLayerChunk(layer, i))
  const paletteChunk = buildPaletteChunk(doc.palette)
  const tagsChunk = buildTagsChunk(doc.tags)

  for (let f = 0; f < frames; f++) {
    const chunks = []
    if (f === 0) {
      for (const c of layerChunks) chunks.push(c)
      if (doc.meta.colorProfile) chunks.push({ type: 0x2007, data: doc.meta.colorProfile })
      chunks.push(paletteChunk)
      if (tagsChunk) chunks.push(tagsChunk)
    }
    for (let l = 0; l < doc.layers.length; l++) {
      const cel = doc.cels.get(f + ':' + l)
      if (cel) chunks.push(buildCelChunk(cel, l))
    }
    const w = new Writer()
    for (const c of chunks) { w.u32(6 + c.data.length); w.u16(c.type); w.raw(c.data) }
    frameBodies.push(w.concat())
  }

  const totalLen = 128 + frameBodies.reduce((n, b) => n + 16 + b.length, 0)
  const all = new Uint8Array(totalLen)
  const view = new DataView(all.buffer)
  view.setUint32(0, totalLen, isLE)
  view.setUint16(4, 0xa5e0, isLE)
  view.setUint16(6, frames, isLE)
  view.setUint16(8, width, isLE)
  view.setUint16(10, height, isLE)
  view.setUint16(12, 32, isLE)
  view.setUint32(14, 1, isLE)
  view.setUint16(18, doc.frames[0]?.duration ?? 100, isLE)
  view.setUint8(34, doc.meta.pixelWidth ?? 1); view.setUint8(35, doc.meta.pixelHeight ?? 1)
  view.setInt16(36, doc.meta.gridX ?? 0, isLE); view.setInt16(38, doc.meta.gridY ?? 0, isLE)
  view.setUint16(40, doc.meta.gridWidth ?? 0, isLE); view.setUint16(42, doc.meta.gridHeight ?? 0, isLE)
  let o = 128
  for (let f = 0; f < frames; f++) {
    const body = frameBodies[f]
    const nChunks = chunkCountFor(body)
    view.setUint32(o, 16 + body.length, isLE)
    view.setUint16(o + 4, 0xf1fa, isLE)
    view.setUint16(o + 6, nChunks >= 0xffff ? 0xffff : nChunks, isLE)
    view.setUint16(o + 8, doc.frames[f].duration ?? 100, isLE)
    view.setUint16(o + 10, 0, isLE)
    view.setUint32(o + 12, nChunks, isLE)
    all.set(body, o + 16)
    o += 16 + body.length
  }
  return all
}

function chunkCountFor(body) {
  let n = 0, o = 0
  while (o < body.length) {
    const size = (body[o] | (body[o+1] << 8) | (body[o+2] << 16) | (body[o+3] << 24)) >>> 0
    if (size < 6) return n
    o += size; n++
  }
  return n
}
