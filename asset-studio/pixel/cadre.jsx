import { imagePixels, encodeImage } from './document.js'
import React, { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { parseAseprite, serializeAseprite, MAX_FRAME_PIXELS } from './ase-codec.js'
import { documentPixelBytes, requirePixelBudget, newSprite, cloneDoc, compositeFrame, drawBrush, drawLine, drawRect, floodFill, isLayerEditable, copySelection, clearSelection, pasteSelection, moveSelection, addLayer, removeLayer, moveLayer, addFrame, duplicateFrame, removeFrame, moveFrame, frameToPng, regionToPng, sheetToPng } from './editor.js'
import { executeBlueprint, imageFromDocument, imageToPng, writeImageToDocument } from './blueprints.js'
import { createMoonlitCourierDemo, hexColor, COURIER_PALETTE } from './demo.js'

const TOOLS = [['pencil', '✎', 'Pencil', 'B'], ['eraser', '◇', 'Eraser', 'E'], ['fill', '◈', 'Fill', 'F'], ['picker', '⌾', 'Eyedropper', 'I'], ['line', '╱', 'Line', 'L'], ['rect', '□', 'Rectangle', 'R'], ['select', '▧', 'Select', 'M'], ['pan', '✥', 'Pan', 'H']]
const toHex = c => '#' + [c.r, c.g, c.b].map(n => n.toString(16).padStart(2, '0')).join('')
const toRgbaHex = c => toHex(c) + c.a.toString(16).padStart(2, '0')
const emptyPaletteEntry = c => !c.name && c.r === 0 && c.g === 0 && c.b === 0 && c.a === 0
const base64 = bytes => { let text = ''; for (let i = 0; i < bytes.length; i += 16384) text += String.fromCharCode(...bytes.subarray(i, i + 16384)); return btoa(text) }
const errText = error => error instanceof Error ? error.message : String(error)
const rectBetween = (a, b) => ({ x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x) + 1, height: Math.abs(a.y - b.y) + 1 })

function Thumbnail({ doc, frame, revision, className = '', label }) {
  const ref = useRef(null)
  useLayoutEffect(() => { const canvas = ref.current; canvas.width = doc.width; canvas.height = doc.height; canvas.getContext('2d').putImageData(new ImageData(compositeFrame(doc, frame, new Uint8ClampedArray(doc.width * doc.height * 4)), doc.width, doc.height), 0, 0) }, [doc, frame, revision])
  return <canvas ref={ref} className={className} aria-label={label} role="img" />
}

/** Standalone React view: all host I/O is explicit, with no DSH globals or storage. */
export function PixelEditor({ onAsk, onDownload, onChange, initialDocument, initialName, initialDemo = true, initialUnsaved = false, readOnly = false, editorRef, embedded = false }) {
  const docRef = useRef(null)
  if (!docRef.current) docRef.current = initialDemo ? createMoonlitCourierDemo() : newSprite(32, 32)
  const [revision, setRevision] = useState(0), revisionRef = useRef(0)
  const history = useRef(null)
  if (!history.current) history.current = { docs: [cloneDoc(docRef.current)], index: 0 }
  const [name, setName] = useState(initialName || (initialDemo ? 'moonlit-courier' : 'untitled'))
  const [frame, setFrame] = useState(0), [layer, setLayer] = useState(initialDemo ? 3 : 0)
  const [durationDraft, setDurationDraft] = useState(String(docRef.current.frames[0].duration))
  const [tool, setTool] = useState('pencil'), [color, setColor] = useState(() => hexColor('#adf0ce')), [brush, setBrush] = useState(1)
  const [paletteIndex, setPaletteIndex] = useState(null), [showAllPalette, setShowAllPalette] = useState(false)
  const [zoom, setZoom] = useState('fit'), [size, setSize] = useState({ width: 600, height: 400 })
  const playedLoops = useRef(0)
  const [grid, setGrid] = useState(false), [onion, setOnion] = useState(false), [playing, setPlaying] = useState(false)
  const [selection, setSelection] = useState(null), [cursor, setCursor] = useState(null)
  const [clipboard, setClipboard] = useState(null)
  const protectProject = useRef(Boolean(initialDocument) || initialUnsaved)
  const [restoreFailure, setRestoreFailure] = useState(false)
  readOnly = readOnly || restoreFailure
  const [error, setError] = useState(''), [status, setStatus] = useState('Ready to create'), [dirty, setDirty] = useState(initialUnsaved)
  const [busy, setBusy] = useState(Boolean(initialDocument)), [dialog, setDialog] = useState(null), [askPrompt, setAskPrompt] = useState('')
  const [pipeline, setPipeline] = useState('crop-outline'), [pipelineSource, setPipelineSource] = useState('layer'), [pipelineResult, setPipelineResult] = useState(null)
  const [newWidth, setNewWidth] = useState('32'), [newHeight, setNewHeight] = useState('32')
  const rootRef = useRef(null), planeRef = useRef(null), canvasRef = useRef(null), fileRef = useRef(null), gesture = useRef(null), mounted = useRef(true), restoring = useRef(Boolean(initialDocument))
  const callbacks = useRef({ onChange, onAsk, onDownload }); callbacks.current = { onChange, onAsk, onDownload }
  const doc = docRef.current, frameLimit = Math.min(64, Math.floor(MAX_FRAME_PIXELS / (doc.width * doc.height))), activeLayer = doc.layers[Math.min(layer, doc.layers.length - 1)]
  const layerEditable = isLayerEditable(activeLayer), layerCanPaint = layerEditable && activeLayer.visible
  const firstEmptyEntry = doc.palette.findIndex(emptyPaletteEntry)
  const paletteEntries = doc.palette.map((entry, index) => ({ entry, index })).filter(({ entry, index }) => showAllPalette || index === firstEmptyEntry || !emptyPaletteEntry(entry))
  // ResizeObserver's content box already excludes the canvas plane's padding.
  const fit = Math.min(12, size.width / doc.width, size.height / doc.height)
  const scale = zoom === 'fit' ? (fit >= 1 ? Math.floor(fit) : Math.max(1 / 64, fit)) : Number(zoom)
  const safeName = (name.trim() || 'sprite').replace(/[\\/:*?"<>|]/g, '-').replace(/\.(aseprite|ase|png)$/i, '')
  const refresh = () => { revisionRef.current++; setRevision(revisionRef.current) }
  function persist(next, nextName = name) {
    const save = callbacks.current.onChange, version = revisionRef.current
    if (!save || restoring.current || readOnly) return
    setStatus('Saving draft…')
    try {
      // Begin the host write in the same event as the edit; closing the tab cannot cancel a timer.
      const pending = save({ name: nextName.trim() || 'sprite', data: serializeAseprite(next) })
      Promise.resolve(pending).then(result => {
        if (result?.saved === false) throw new Error('Draft was not saved')
        if (mounted.current && revisionRef.current === version) { setDirty(false); setStatus('Draft saved to Cadre') }
      }).catch(error => { if (mounted.current && revisionRef.current === version) { setStatus('Draft not saved'); setError('Autosave failed: ' + errText(error) + '. Export the project to keep a copy.'); setDirty(true) } })
    } catch (error) { setStatus('Draft not saved'); setError('Autosave failed: ' + errText(error)); setDirty(true) }
  }
  function record(next, message = 'Edited') {
    const stack = history.current, memory = [...next.cels.values()].reduce((n, cel) => n + cel.data.byteLength, 0)
    if (memory > 128 * 1024 * 1024) { docRef.current = cloneDoc(stack.docs[stack.index]); setError('Project exceeds the 128 MiB editable pixel budget. Export and split it into smaller sprites.'); refresh(); return }
    docRef.current = next
    const cap = Math.max(2, Math.min(40, Math.floor(256 * 1024 * 1024 / Math.max(1, memory))))
    stack.docs = [...stack.docs.slice(0, stack.index + 1), cloneDoc(next)].slice(-cap)
    while (stack.docs.length > 2 && stack.docs.reduce((sum, item) => sum + documentPixelBytes(item), 0) > 256 * 1024 * 1024) stack.docs.shift()
    stack.index = stack.docs.length - 1
    protectProject.current = true
    setDirty(true); setStatus(message); setError(''); refresh(); persist(next)
  }
  function edit(fn, message) {
    if (readOnly || busy || gesture.current) return false
    setPlaying(false)
    const next = cloneDoc(docRef.current)
    try {
      fn(next)
      if ([...next.cels.values()].reduce((n, c) => n + c.data.byteLength, 0) > 128 * 1024 * 1024) throw new Error('Project exceeds the 128 MiB editable pixel budget. Export and split it into smaller sprites.')
    } catch (error) { setFrame(frame); setLayer(layer); setSelection(selection); setTool(tool); setError(errText(error)); return false }
    record(next, message); return true
  }
  function commitDuration() {
    const current = docRef.current.frames[frame]?.duration ?? 100
    if (docRef.current !== doc || readOnly || busy || gesture.current) { setDurationDraft(String(current)); return }
    const value = Number(durationDraft)
    const duration = durationDraft.trim() && Number.isFinite(value) ? Math.max(1, Math.min(65535, Math.round(value))) : current
    setDurationDraft(String(duration))
    if (duration !== current) edit(next => { next.frames[frame].duration = duration }, 'Timing changed')
  }
  function travel(delta) {
    if (readOnly || busy || gesture.current) return
    const stack = history.current, index = stack.index + delta
    if (index < 0 || index >= stack.docs.length) return
    stack.index = index; docRef.current = cloneDoc(stack.docs[index]); setFrame(f => Math.min(f, docRef.current.frames.length - 1)); setLayer(l => Math.min(l, docRef.current.layers.length - 1)); setSelection(null); setPlaying(false); setDirty(true); setStatus(delta < 0 ? 'Undone' : 'Redone'); refresh(); persist(docRef.current)
  }
  function replace(next, nextName, message) {
    protectProject.current = true
    docRef.current = next; history.current = { docs: [cloneDoc(next)], index: 0 }; setName(nextName); setFrame(0); setLayer(Math.min(next.layers.length - 1, nextName === 'moonlit-courier' ? 3 : 0)); setPlaying(false); setSelection(null); setZoom('fit'); setPaletteIndex(null); setShowAllPalette(false); setDirty(true); setStatus(message); setError(''); refresh(); persist(next, nextName)
  }
  if (editorRef) editorRef.current = {
    ready: !busy && !restoreFailure,
    snapshot: async (mime = 'image/png', background) => ({ data: serializeAseprite(docRef.current), image: await encodeImage(docRef.current, frame, mime, background), width: docRef.current.width, height: docRef.current.height, frame, selection, revision: revisionRef.current, frames: docRef.current.frames.length }),
    selectionImage: () => selection ? regionToPng(docRef.current, frame, selection.x, selection.y, selection.width, selection.height, 1) : frameToPng(docRef.current, frame),
    apply: async (bytes, region, targetFrame = frame, isCurrent = () => true) => {
      const image = await imagePixels(bytes), current = docRef.current;
      if (!isCurrent()) throw new Error('The document changed while decoding the candidate. Your edits were preserved.');
      const area = region ?? { x: 0, y: 0, width: current.width, height: current.height };
      if (area.width !== image.width || area.height !== image.height || area.x < 0 || area.y < 0 || area.x + area.width > current.width || area.y + area.height > current.height || targetFrame >= current.frames.length) throw new Error('Candidate dimensions do not match the source. Open it as a new asset instead.');
      requirePixelBudget(current, image.data.byteLength);
      const applied = edit(next => { addLayer(next, 'AI candidate'); next.cels.set(`${targetFrame}:${next.layers.length - 1}`, { x: area.x, y: area.y, w: image.width, h: image.height, data: image.data }); setLayer(next.layers.length - 1); }, 'AI candidate accepted as a new layer');
      if (!applied) throw new Error('Candidate could not be applied. Finish the current operation and retry.');
    },
    undo: () => travel(-1), redo: () => travel(1), example: loadDemo, workflow: () => { setPipelineResult(null); setError(''); setDialog({ kind: 'pipeline' }); },
  };
  function guarded(action) { if (dirty || protectProject.current) setDialog({ kind: 'replace', action }); else action() }
  function loadDemo() { guarded(() => replace(createMoonlitCourierDemo(), 'moonlit-courier', 'Example loaded · every pixel is editable')) }

  function copyPixels(cut = false) {
    if (!selection || busy || gesture.current || (cut && (readOnly || !layerCanPaint))) return
    setClipboard(copySelection(doc, frame, layer, selection))
    if (cut) edit(next => clearSelection(next, frame, layer, selection), 'Selection cut · paste into any frame or layer')
    else setStatus('Selection copied · paste into any frame or layer')
  }
  function deletePixels() {
    if (selection && layerCanPaint) edit(next => clearSelection(next, frame, layer, selection), 'Selection deleted')
  }
  function pastePixels() {
    if (!clipboard || !layerCanPaint) return
    const width = Math.min(clipboard.width, doc.width), height = Math.min(clipboard.height, doc.height)
    const x = Math.min(selection?.x ?? clipboard.x, doc.width - width), y = Math.min(selection?.y ?? clipboard.y, doc.height - height)
    edit(next => { pasteSelection(next, frame, layer, clipboard, x, y); setSelection({ x, y, width, height }); setTool('select') }, 'Selection pasted · arrow keys move pixels')
  }
  function movePixels(dx, dy) {
    if (!selection || !layerCanPaint) return
    if (activeLayer.lflags & 4) { setStatus('Layer movement is locked'); return }
    const x = Math.max(0, Math.min(doc.width - selection.width, selection.x + dx)), y = Math.max(0, Math.min(doc.height - selection.height, selection.y + dy))
    if (x === selection.x && y === selection.y) return
    edit(next => { moveSelection(next, frame, layer, selection, x, y); setSelection({ ...selection, x, y }) }, 'Selection moved')
  }

  useEffect(() => { setDurationDraft(String(doc.frames[frame]?.duration ?? 100)) }, [doc, frame])
  useEffect(() => { mounted.current = true; return () => { mounted.current = false } }, [])
  useEffect(() => {
    if (!initialDocument) return
    let cancelled = false
    parseAseprite(initialDocument).then(next => { if (!cancelled) { replace(next, initialName || 'restored-sprite', 'Draft restored'); if (initialUnsaved) { restoring.current = false; persist(next, initialName || 'restored-sprite') } else setDirty(false) } }).catch(error => { if (!cancelled) { setRestoreFailure(true); setError('Could not restore your draft: ' + errText(error) + '. The stored original is preserved. Export a recovery copy before replacing it.') } }).finally(() => { if (!cancelled) { restoring.current = false; setBusy(false) } })
    return () => { cancelled = true }
  }, [])
  useEffect(() => {
    const observer = new ResizeObserver(entries => { const r = entries[0].contentRect; setSize({ width: r.width, height: r.height }) }); observer.observe(planeRef.current); return () => observer.disconnect()
  }, [])
  useEffect(() => {
    if (!playing || doc.frames.length < 2) { playedLoops.current = 0; return }
    const timer = setTimeout(() => {
      if (frame === doc.frames.length - 1) {
        const repeat = doc.tags.find(tag => tag.name === '__cadre_animation_loop__')?.repeat ?? 0
        if (repeat > 0 && ++playedLoops.current >= repeat) { setPlaying(false); return }
      }
      setFrame(f => (f + 1) % doc.frames.length)
    }, Math.max(1, doc.frames[frame]?.duration || 100)); return () => clearTimeout(timer)
  }, [playing, frame, doc])
  useEffect(() => {
    const warn = event => { if (dirty) { event.preventDefault(); event.returnValue = '' } }
    window.addEventListener('beforeunload', warn); return () => window.removeEventListener('beforeunload', warn)
  }, [dirty])
  useLayoutEffect(() => {
    const canvas = canvasRef.current, ctx = canvas.getContext('2d')
    canvas.width = doc.width; canvas.height = doc.height; ctx.clearRect(0, 0, doc.width, doc.height)
    if (onion && frame > 0 && !playing) {
      const data = compositeFrame(doc, frame - 1, new Uint8ClampedArray(doc.width * doc.height * 4))
      for (let i = 0; i < data.length; i += 4) { data[i] = 129; data[i + 1] = 133; data[i + 2] = 209; data[i + 3] = Math.round(data[i + 3] * .3) }
      ctx.putImageData(new ImageData(data, doc.width, doc.height), 0, 0)
    }
    const image = document.createElement('canvas'); image.width = doc.width; image.height = doc.height
    image.getContext('2d').putImageData(new ImageData(compositeFrame(doc, frame, new Uint8ClampedArray(doc.width * doc.height * 4)), doc.width, doc.height), 0, 0); ctx.drawImage(image, 0, 0)
  }, [revision, frame, onion, playing, doc])

  function point(event) { const box = canvasRef.current.getBoundingClientRect(); return { x: Math.max(0, Math.min(doc.width - 1, Math.floor((event.clientX - box.left) * doc.width / box.width))), y: Math.max(0, Math.min(doc.height - 1, Math.floor((event.clientY - box.top) * doc.height / box.height))) } }
  function pointerDown(event) {
    if (event.button !== 0 || tool === 'pan' || busy || playing || gesture.current) return
    const p = point(event); setCursor(p); rootRef.current.focus({ preventScroll: true })
    const current = docRef.current // Focusing may commit the duration field before this stroke.
    if (tool === 'picker') { const image = compositeFrame(current, frame, new Uint8ClampedArray(current.width * current.height * 4)), i = (p.y * current.width + p.x) * 4; setColor({ r: image[i], g: image[i + 1], b: image[i + 2], a: image[i + 3] }); setPaletteIndex(null); setStatus('Color sampled'); return }
    if (tool === 'select') { gesture.current = { start: p, last: p, tool, pointer: event.pointerId }; setSelection(rectBetween(p, p)); event.currentTarget.setPointerCapture(event.pointerId); return }
    if (readOnly || !layerCanPaint) { if (!layerEditable) setError('Unlock the selected layer before editing pixels.'); else if (!activeLayer.visible) setError('Show the selected layer before drawing.'); return }
    try { const cel = current.cels.get(`${frame}:${layer}`); requirePixelBudget(current, current.width * current.height * 4 - (cel?.data.byteLength ?? 0)); } catch (error) { setError(errText(error)); return; }
    const next = cloneDoc(current), c = tool === 'eraser' ? { r: 0, g: 0, b: 0, a: 0 } : color
    if (tool === 'fill') { if (floodFill(next, frame, layer, p.x, p.y, c, selection)) record(next, 'Area filled'); return }
    gesture.current = { start: p, last: p, tool, frame, layer, brush, selection, original: current, next, color: c, pointer: event.pointerId }
    if (tool === 'pencil' || tool === 'eraser') drawBrush(next, frame, layer, p.x, p.y, c, brush, selection)
    else if (tool === 'line') drawLine(next, frame, layer, p.x, p.y, p.x, p.y, c, brush, selection)
    else drawRect(next, frame, layer, p.x, p.y, p.x, p.y, c, false, brush, selection)
    docRef.current = next; refresh(); event.currentTarget.setPointerCapture(event.pointerId)
  }
  function pointerMove(event) {
    if (gesture.current?.tool === 'pan') return
    const p = point(event); setCursor(p)
    const g = gesture.current; if (!g || g.pointer !== event.pointerId) return
    if (g.tool === 'select') { setSelection(rectBetween(g.start, p)); return }
    if (g.tool === 'line' || g.tool === 'rect') { g.next = cloneDoc(g.original); (g.tool === 'line' ? drawLine : drawRect)(g.next, g.frame, g.layer, g.start.x, g.start.y, p.x, p.y, g.color, ...(g.tool === 'line' ? [g.brush, g.selection] : [false, g.brush, g.selection])) }
    else drawLine(g.next, g.frame, g.layer, g.last.x, g.last.y, p.x, p.y, g.color, g.brush, g.selection)
    g.last = p; docRef.current = g.next; refresh()
  }
  function pointerUp(event) { const g = gesture.current; if (!g || g.tool === 'pan' || g.pointer !== event.pointerId) return; gesture.current = null; if (g.next) record(g.next, g.tool === 'eraser' ? 'Pixels erased' : 'Stroke added'); else setSelection(current => current ? { ...current } : null); if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId) }
  function pointerCancel(event) { const g = gesture.current; gesture.current = null; if (g?.original) { docRef.current = g.original; refresh() } if (g?.tool === 'select') setSelection(null) }

  function panDown(event) {
    if (busy || gesture.current || (event.button !== 1 && (event.button !== 0 || tool !== 'pan'))) return
    event.preventDefault(); rootRef.current.focus({ preventScroll: true })
    gesture.current = { tool: 'pan', pointer: event.pointerId, x: event.clientX, y: event.clientY, left: planeRef.current.scrollLeft, top: planeRef.current.scrollTop }
    event.currentTarget.setPointerCapture(event.pointerId); setCursor(null); setStatus('Panning canvas')
  }
  function panMove(event) {
    const g = gesture.current
    if (g?.tool !== 'pan' || g.pointer !== event.pointerId) return
    planeRef.current.scrollLeft = g.left + g.x - event.clientX
    planeRef.current.scrollTop = g.top + g.y - event.clientY
  }
  function panUp(event) {
    if (gesture.current?.tool !== 'pan' || gesture.current.pointer !== event.pointerId) return
    gesture.current = null; setStatus('Canvas positioned')
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId)
  }

  async function importFile(file) {
    if (!file) return
    setBusy(true); setPlaying(false); setError('')
    try {
      if (file.size > 160 * 1024 * 1024) throw new Error('File is larger than 160 MiB')
      let next
      if (/\.png$/i.test(file.name) || file.type === 'image/png') {
        const url = URL.createObjectURL(file)
        try {
          const image = new Image(); image.src = url; await image.decode()
          if (!image.width || !image.height || image.width > 4096 || image.height > 4096) throw new Error('PNG dimensions must be between 1 and 4096 pixels')
          const canvas = document.createElement('canvas'); canvas.width = image.width; canvas.height = image.height
          const ctx = canvas.getContext('2d'); ctx.drawImage(image, 0, 0); next = newSprite(image.width, image.height); next.palette = COURIER_PALETTE.map(hexColor)
          next.cels.set('0:0', { x: 0, y: 0, w: image.width, h: image.height, data: ctx.getImageData(0, 0, image.width, image.height).data })
        } finally { URL.revokeObjectURL(url) }
      } else next = await parseAseprite(new Uint8Array(await file.arrayBuffer()))
      if ([...next.cels.values()].reduce((n, c) => n + c.data.byteLength, 0) > 128 * 1024 * 1024) throw new Error('Project exceeds the 128 MiB editable pixel budget')
      if (mounted.current) guarded(() => replace(next, file.name.replace(/\.(aseprite|ase|png)$/i, ''), 'Imported ' + file.name))
    } catch (error) { if (mounted.current) setError('Import failed: ' + errText(error)) }
    finally { if (mounted.current) setBusy(false) }
  }
  async function download(kind) {
    if (!callbacks.current.onDownload) { setError('This host has not enabled file export.'); return }
    setBusy(true); setError(''); setPlaying(false)
    try {
      const isAse = kind === 'ase', data = isAse ? base64(serializeAseprite(doc)) : (kind === 'sheet' ? sheetToPng(doc) : frameToPng(doc, frame)).split(',')[1]
      const result = await callbacks.current.onDownload({ name: safeName + (isAse ? '.aseprite' : kind === 'sheet' ? '-sheet.png' : '-frame-' + (frame + 1) + '.png'), mimeType: isAse ? 'application/octet-stream' : 'image/png', data })
      if (mounted.current) { if (result?.saved === false) setStatus('Export canceled'); else { setStatus(result?.confirmed === true ? (isAse ? 'Project exported' : kind === 'sheet' ? 'Sprite sheet exported' : 'Frame exported') : 'Download requested · check your downloads'); if (isAse && result?.confirmed === true) setDirty(false) } }
    } catch (error) { if (mounted.current) setError('Export failed: ' + errText(error)) }
    finally { if (mounted.current) setBusy(false) }
  }
  async function ask() {
    if (!askPrompt.trim() || !callbacks.current.onAsk) return
    setBusy(true); setError('')
    try {
      const area = selection || { x: 0, y: 0, width: doc.width, height: doc.height }
      const image = regionToPng(doc, frame, area.x, area.y, area.width, area.height, Math.max(1, Math.min(8, Math.floor(1024 / Math.max(area.width, area.height)))))
      await callbacks.current.onAsk({ prompt: askPrompt.trim(), image: { data: image.split(',')[1], mimeType: 'image/png', fileName: safeName + '-selection.png' }, selection })
      if (mounted.current) { setDialog(null); setAskPrompt(''); setStatus('Sent to Cadre · replies appear in the conversation') }
    } catch (error) { if (mounted.current) setError('Could not send to Cadre: ' + errText(error)) }
    finally { if (mounted.current) setBusy(false) }
  }
  function runPipeline() {
    try {
      const source = cloneDoc(doc)
      if (pipelineSource === 'layer') source.layers.forEach((item, i) => { item.visible = i === layer })
      const input = imageFromDocument(source, frame, selection ? { ...selection, w: selection.width, h: selection.height } : null)
      const types = ['input', ...(pipeline.includes('crop') ? ['crop'] : []), ...(pipeline.includes('outline') ? ['outline'] : []), 'output']
      const result = executeBlueprint({ name: 'Pixel Studio pipeline', nodes: types.map(type => ({ id: type, type, params: type === 'crop' ? { padding: 2 } : type === 'outline' ? { thickness: 1, color: [color.r, color.g, color.b, color.a] } : {} })), edges: types.slice(1).map((type, i) => ({ from: types[i], to: type })) }, input)
      if (!result.ok) throw new Error(result.error)
      setPipelineResult(result.image); setError(''); setStatus('Pipeline preview ready · original pixels preserved')
    } catch (error) { setError('Pipeline failed: ' + errText(error)) }
  }
  async function exportPipeline() {
    if (!pipelineResult || !onDownload) return
    setBusy(true)
    try { const saved = await onDownload({ name: safeName + '-pipeline.png', mimeType: 'image/png', data: imageToPng(pipelineResult, 1).split(',')[1] }); setStatus(saved?.saved === false ? 'Export canceled' : 'Pipeline PNG exported') }
    catch (error) { setError('Pipeline export failed: ' + errText(error)) }
    finally { setBusy(false) }
  }
  async function askPipeline() {
    if (!pipelineResult || !onAsk || !askPrompt.trim()) return
    setBusy(true)
    try { await onAsk({ prompt: askPrompt.trim(), image: { data: imageToPng(pipelineResult, 4).split(',')[1], mimeType: 'image/png', fileName: safeName + '-pipeline.png' }, selection }); setDialog(null); setAskPrompt(''); setStatus('Pipeline sent to Cadre · replies appear in the conversation') }
    catch (error) { setError('Could not send pipeline: ' + errText(error)) }
    finally { setBusy(false) }
  }
  function keyDown(event) {
    if (gesture.current) { event.preventDefault(); return }
    if (/INPUT|TEXTAREA|SELECT/.test(event.target.tagName) || dialog) return
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'z') { event.preventDefault(); travel(event.shiftKey ? 1 : -1); return }
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 's') { event.preventDefault(); if (!busy) download('ase'); return }
    if (event.metaKey || event.ctrlKey) {
      const key = event.key.toLowerCase()
      if (key === 'a') { event.preventDefault(); setSelection({ x: 0, y: 0, width: doc.width, height: doc.height }); setTool('select'); return }
      if (key === 'c' || key === 'x') { event.preventDefault(); copyPixels(key === 'x'); return }
      if (key === 'v') { event.preventDefault(); pastePixels(); return }
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return
    if ((event.key === 'Delete' || event.key === 'Backspace') && selection) { event.preventDefault(); deletePixels(); return }
    const direction = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key]
    if (selection && direction) { event.preventDefault(); movePixels(...direction.map(n => n * (event.shiftKey ? 10 : 1))); return }
    if ((event.key === ',' || event.key === '.') && !busy) { event.preventDefault(); setFrame(f => Math.max(0, Math.min(doc.frames.length - 1, f + (event.key === ',' ? -1 : 1)))); setPlaying(false); return }
    if (event.code === 'Space' && event.target.tagName !== 'BUTTON' && !busy && doc.frames.length > 1) { event.preventDefault(); setPlaying(v => !v); return }
    if (event.key === 'Escape') { setSelection(null); return }
    const match = TOOLS.find(t => t[3].toLowerCase() === event.key.toLowerCase()); if (match) { setTool(match[0]); event.preventDefault() }
  }
  const btn = (label, action, disabled = false, extra = {}) => <button type="button" onClick={action} disabled={disabled || busy || Boolean(gesture.current)} {...extra}>{label}</button>
  const mutable = !readOnly && !busy && !gesture.current
  return <div className="px-studio" data-embedded={embedded || undefined} ref={rootRef} tabIndex={0} onKeyDown={keyDown} aria-label="Pixel Studio">
    <style>{CSS}</style>
    <header className="px-header"><div className="px-brand"><span className="px-brandmark">▦</span><div><strong role="heading" aria-level={1}>Pixel Studio</strong><small>ANIMATION WORKSHOP</small></div></div><div className="px-document"><span className={dirty ? 'px-dot dirty' : 'px-dot'} /><input aria-label="Project name" value={name} maxLength={80} disabled={!mutable} onChange={e => { protectProject.current = true; setName(e.target.value); setDirty(true); refresh(); persist(doc, e.target.value) }} /><span className="px-extension">.aseprite</span></div><div className="px-header-actions">{btn('New', () => { setNewWidth('32'); setNewHeight('32'); guarded(() => setDialog({ kind: 'new' })) }, !mutable)}{btn('Open', () => fileRef.current.click(), !mutable)}{btn('Export project ↗', () => download('ase'), !onDownload, { className: 'px-primary' })}</div><input ref={fileRef} type="file" accept=".aseprite,.ase,.png,image/png" hidden onChange={e => { const file = e.target.files?.[0]; e.target.value = ''; importFile(file) }} /></header>
    <div className="px-commandbar"><div className="px-example-label"><span>✦</span><strong>{name === 'moonlit-courier' ? 'MOONLIT COURIER' : 'YOUR PIXEL WORLD'}</strong><span className="px-subtle">{doc.width} × {doc.height} px · {doc.frames.length} frames</span></div><div className="px-command-actions">{btn('◇ Workflow', () => { setPipelineResult(null); setError(''); setDialog({ kind: 'pipeline' }) })}{btn('✦ Load example', loadDemo, !mutable)}<span className="px-divider" />{btn('↶', () => travel(-1), !mutable || !history.current.index, { 'aria-label': 'Undo', title: 'Undo · ⌘/Ctrl Z' })}{btn('↷', () => travel(1), !mutable || history.current.index >= history.current.docs.length - 1, { 'aria-label': 'Redo', title: 'Redo · ⇧⌘/Ctrl Z' })}</div></div>
    {restoreFailure && <div className="px-error" role="alert"><span>Draft recovery · editing is locked to protect the original.</span>{btn('Export recovery file', async () => { try { await onDownload?.({ name: (initialName || 'recovered') + '.aseprite', mimeType: 'application/octet-stream', data: base64(initialDocument) }) } catch (error) { setError('Recovery export failed: ' + errText(error)) } }, !onDownload)}{btn('Replace unreadable draft', () => setDialog({ kind: 'replace', action: () => { setRestoreFailure(false); replace(initialDemo ? createMoonlitCourierDemo() : newSprite(32, 32), initialDemo ? 'moonlit-courier' : 'untitled', 'Recovery draft replaced · edit to save') } }))}</div>}{error && <div className="px-error" role="alert"><span>{error}</span><button aria-label="Dismiss error" onClick={() => setError('')}>×</button></div>}
    <div className="px-workspace"><aside className="px-tools" aria-label="Drawing tools">{TOOLS.map(([id, icon, title, shortcut]) => <button key={id} aria-label={title} title={title + ' · ' + shortcut} aria-pressed={tool === id} disabled={busy || Boolean(gesture.current) || ((readOnly || !layerCanPaint) && !['select', 'picker', 'pan'].includes(id))} className={tool === id ? 'px-selected' : ''} onClick={() => { setTool(id); setPlaying(false) }}><span>{icon}</span><kbd>{shortcut}</kbd></button>)}<div className="px-tool-color px-color-chip" style={{ '--px-swatch': toRgbaHex(color) }} title={toHex(color) + ' · ' + Math.round(color.a / 255 * 100) + '% opacity'} /><span className="px-tool-separator" /><label className="px-brush-label">SIZE<input aria-label="Brush size" disabled={Boolean(gesture.current)} type="number" min={1} max={16} value={brush} onChange={e => setBrush(Math.max(1, Math.min(16, Number(e.target.value) || 1)))} /></label></aside>
      <main className="px-center"><div className="px-canvas-toolbar"><span><i className="px-live-dot" />{playing ? 'LIVE PREVIEW' : activeLayer.name + (!layerEditable ? ' · Locked' : (activeLayer.lflags & 4) ? ' · Movement locked' : '')}</span><div><label><input type="checkbox" checked={grid} onChange={e => setGrid(e.target.checked)} />Grid</label><label><input type="checkbox" checked={onion} onChange={e => setOnion(e.target.checked)} />Onion</label><select aria-label="Canvas zoom" disabled={Boolean(gesture.current)} value={zoom} onChange={e => setZoom(e.target.value)}><option value="fit">Fit · {Math.round(scale * 100)}%</option>{[0.0625, 0.125, 0.25, 0.5, 0.75, 1, 2, 3, 4, 6, 8, 12, 16].map(n => <option value={n} key={n}>{n * 100}%</option>)}</select></div></div>
        <div className="px-selection-toolbar" aria-label="Selection editing"><span>{selection ? `${selection.width} × ${selection.height} · arrows move` : clipboard ? 'Editor clipboard ready' : 'Select pixels · M'}</span>{btn('Copy', () => copyPixels(), !selection, { title: 'Copy active-layer pixels · ⌘/Ctrl C' })}{btn('Cut', () => copyPixels(true), !mutable || !selection || !layerCanPaint, { title: 'Cut selection · ⌘/Ctrl X' })}{btn('Paste', pastePixels, !mutable || !clipboard || !layerCanPaint, { title: 'Paste editor clipboard · ⌘/Ctrl V' })}{btn('Delete', deletePixels, !mutable || !selection || !layerCanPaint, { title: 'Delete selected pixels · Delete' })}{btn('Deselect', () => setSelection(null), !selection, { title: 'Clear selection · Esc' })}</div>
        <div className="px-plane" ref={planeRef} onPointerDown={panDown} onPointerMove={panMove} onPointerUp={panUp} onPointerCancel={panUp} onLostPointerCapture={panUp} style={{ cursor: tool === 'pan' ? 'grab' : undefined }}><div className="px-artboard" style={{ width: doc.width * scale, height: doc.height * scale }}><canvas ref={canvasRef} className="px-main-canvas" aria-label="Pixel canvas" role="img" style={{ width: doc.width * scale, height: doc.height * scale, cursor: tool === 'pan' ? 'grab' : tool === 'picker' ? 'copy' : 'crosshair' }} onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={pointerUp} onPointerCancel={pointerCancel} onLostPointerCapture={pointerCancel} onPointerLeave={() => { if (!gesture.current) setCursor(null) }} />{grid && scale >= 4 && <div className="px-grid" style={{ backgroundSize: `${scale}px ${scale}px` }} />}{selection && <div className="px-selection" style={{ left: selection.x * scale, top: selection.y * scale, width: selection.width * scale, height: selection.height * scale }} />}</div><span className="px-canvas-caption">{doc.width} × {doc.height} · RGBA · {Math.round(scale * 100)}%</span></div>
        <div className="px-timeline"><div className="px-timeline-heading"><div><span className="px-eyebrow">TIMELINE</span><span className="px-subtle">{doc.frames.length} frames · {(doc.frames.reduce((n, f) => n + f.duration, 0) / 1000).toFixed(2)}s loop</span></div><div>{btn(playing ? 'Ⅱ Pause' : '▶ Play', () => setPlaying(v => !v), doc.frames.length < 2, { 'aria-label': playing ? 'Pause animation' : 'Play animation', className: playing ? 'px-playing' : '' })}{btn('+ Frame', () => edit(next => setFrame(addFrame(next, frame)), 'Blank frame added'), !mutable || doc.frames.length >= frameLimit)}{btn('⧉', () => edit(next => setFrame(duplicateFrame(next, frame)), 'Frame duplicated'), !mutable || doc.frames.length >= frameLimit, { 'aria-label': 'Duplicate frame', title: 'Duplicate frame' })}{btn('−', () => { edit(next => { removeFrame(next, frame); setFrame(Math.max(0, frame - 1)) }, 'Frame removed') }, !mutable || doc.frames.length <= 1, { 'aria-label': 'Delete frame', title: 'Delete frame · undo available' })}</div></div><div className="px-frame-strip">{doc.frames.map((item, i) => <button key={i} className={'px-frame ' + (frame === i ? 'px-frame-active' : '')} disabled={busy || Boolean(gesture.current)} aria-label={'Frame ' + (i + 1)} aria-pressed={frame === i} onClick={() => { setFrame(i); setPlaying(false) }}><Thumbnail doc={doc} revision={revision} frame={i} label={'Frame ' + (i + 1) + ' thumbnail'} /><span><b>{String(i + 1).padStart(2, '0')}</b><small>{item.duration} ms</small></span></button>)}</div><div className="px-timing"><span>FRAME {String(frame + 1).padStart(2, '0')}</span><label>Duration<input aria-label="Frame duration" type="number" min={1} max={65535} value={durationDraft} disabled={!mutable} onFocus={() => setPlaying(false)} onChange={e => setDurationDraft(e.target.value)} onBlur={commitDuration} onKeyDown={e => { if (e.key === 'Enter') { e.preventDefault(); e.currentTarget.blur() } }} />ms</label>{btn('←', () => edit(next => { moveFrame(next, frame, frame - 1); setFrame(frame - 1) }, 'Frame moved earlier'), !mutable || frame === 0, { 'aria-label': 'Move frame earlier', title: 'Move frame earlier' })}{btn('→', () => edit(next => { moveFrame(next, frame, frame + 1); setFrame(frame + 1) }, 'Frame moved later'), !mutable || frame === doc.frames.length - 1, { 'aria-label': 'Move frame later', title: 'Move frame later' })}{btn('PNG frame ↗', () => download('frame'), !onDownload)}{btn('Sprite sheet ↗', () => download('sheet'), !onDownload)}</div></div>
      </main>
      <aside className="px-inspector"><section className="px-preview"><div className="px-section-heading"><span className="px-eyebrow">NAVIGATOR</span><span className="px-badge">{playing ? 'PLAYING' : 'PREVIEW'}</span></div><div className="px-preview-image"><Thumbnail doc={doc} revision={revision} frame={frame} label="Animation preview" /></div><p>{doc.width} × {doc.height} pixels · Frame {frame + 1}</p></section><section className="px-palette">
        <div className="px-section-heading"><span className="px-eyebrow">PALETTE</span><span className="px-subtle">{doc.palette.length} entries</span></div>
        <div className="px-swatches">{paletteEntries.map(({ entry: c, index: i }) => <button key={i} className="px-color-chip" aria-label={'Color ' + toHex(c) + (c.a === 255 ? '' : ' · ' + Math.round(c.a / 255 * 100) + '% opacity')} aria-pressed={paletteIndex === i} disabled={busy || Boolean(gesture.current)} title={'Index ' + i + ' · ' + (c.name || toHex(c)) + ' · ' + Math.round(c.a / 255 * 100) + '% opacity'} style={{ '--px-swatch': toRgbaHex(c) }} onClick={() => { setColor({ ...c }); setPaletteIndex(i) }} />)}</div>
        {doc.palette.filter(emptyPaletteEntry).length > 1 && <button className="px-palette-toggle" aria-expanded={showAllPalette} onClick={() => setShowAllPalette(!showAllPalette)}>{showAllPalette ? 'Collapse empty entries' : 'Show all ' + doc.palette.length + ' entries'}</button>}
        <div className="px-color-field"><input type="color" aria-label="Brush color" disabled={Boolean(gesture.current)} value={toHex(color)} onChange={e => { setColor({ ...hexColor(e.target.value), a: color.a }); setPaletteIndex(null) }} /><code>{toHex(color).toUpperCase()}</code><span>RGBA</span></div>
        <label className="px-brush-opacity">Opacity<input type="range" aria-label="Brush opacity" aria-valuetext={Math.round(color.a / 255 * 100) + '%'} min={0} max={255} value={color.a} disabled={Boolean(gesture.current)} onChange={e => { setColor({ ...color, a: Number(e.target.value) }); setPaletteIndex(null) }} /><span>{Math.round(color.a / 255 * 100)}%</span></label>
      </section><section className="px-layers"><div className="px-section-heading"><span className="px-eyebrow">LAYERS</span>{btn('+', () => edit(next => setLayer(addLayer(next)), 'Layer added'), !mutable || doc.layers.length >= 32, { 'aria-label': 'Add layer' })}</div><div className="px-layer-list">{doc.layers.map((item, i) => ({ item, i })).reverse().map(({ item, i }) => <div key={i} className={'px-layer ' + (layer === i ? 'px-layer-active' : '')}><button aria-label={(item.visible ? 'Hide ' : 'Show ') + item.name} title={item.visible ? 'Hide layer' : 'Show layer'} disabled={!mutable} onClick={() => edit(next => { next.layers[i].visible = !item.visible }, 'Layer visibility changed')}>{item.visible ? '◉' : '○'}</button><button disabled={busy || Boolean(gesture.current)} aria-label={'Select layer ' + item.name} aria-pressed={layer === i} onClick={() => setLayer(i)}><span className="px-layer-tile">▧</span><span>{item.name}{!isLayerEditable(item) ? ' · locked' : ''}</span></button></div>)}</div><div className="px-layer-controls"><input aria-label="Layer name" value={activeLayer.name} maxLength={80} disabled={!mutable || !layerEditable} onChange={e => edit(next => { next.layers[layer].name = e.target.value }, 'Layer renamed')} />{btn(layerEditable ? 'Lock layer' : 'Unlock layer', () => edit(next => { next.layers[layer].lflags = (next.layers[layer].lflags ?? 3) ^ 2 }, layerEditable ? 'Layer locked' : 'Layer unlocked'), !mutable, { className: 'px-lock-button' })}{Boolean(activeLayer.lflags & 4) && btn('Unlock movement', () => { edit(next => { next.layers[layer].lflags &= ~4 }, 'Layer movement unlocked'); rootRef.current.focus({ preventScroll: true }) }, !mutable, { className: 'px-lock-button' })}<div><label>Opacity<input aria-label="Layer opacity" type="range" min={0} max={255} value={activeLayer.opacity} disabled={!mutable || !layerEditable} onChange={e => edit(next => { next.layers[layer].opacity = Number(e.target.value) }, 'Opacity changed')} /><span>{Math.round(activeLayer.opacity / 255 * 100)}%</span></label>{btn('↑', () => edit(next => { moveLayer(next, layer, layer + 1); setLayer(layer + 1) }, 'Layer moved up'), !mutable || layer >= doc.layers.length - 1, { 'aria-label': 'Move layer up' })}{btn('↓', () => edit(next => { moveLayer(next, layer, layer - 1); setLayer(layer - 1) }, 'Layer moved down'), !mutable || layer === 0, { 'aria-label': 'Move layer down' })}{btn('−', () => edit(next => { removeLayer(next, layer); setLayer(Math.max(0, layer - 1)) }, 'Layer removed'), !mutable || !layerEditable || doc.layers.length <= 1, { 'aria-label': 'Delete layer', title: 'Delete layer · undo available' })}</div></div></section><section className="px-ask"><div><span className="px-eyebrow">CREATE WITH CADRE</span><span>✦</span></div><p>{selection ? `${selection.width} × ${selection.height} selection ready to share.` : 'Select a detail. Explore a new direction.'}</p>{btn('✦ Ask about ' + (selection ? 'selection' : 'frame'), () => { setError(''); setDialog({ kind: 'ask' }) }, !onAsk, { className: 'px-ask-button', title: onAsk ? 'Send a PNG and prompt to your Cadre conversation' : 'Open a writable Cadre conversation to ask' })}<small>Sends a PNG + prompt. Replies stay in chat.</small>{selection && btn('Clear selection', () => setSelection(null))}</section></aside>
    </div><footer className="px-footer"><span className={error ? 'px-status-error' : ''} role="status"><i className="px-live-dot" />{busy ? 'Working…' : status}</span><span>{readOnly ? 'READ ONLY' : !layerEditable ? 'LAYER LOCKED' : (TOOLS.find(t => t[0] === tool)?.[2] || 'Pencil') + ' · ' + brush + ' px'}{cursor ? ` · X ${cursor.x}  Y ${cursor.y}` : ''}<span className="px-footer-tip"> · H pan · ,/. frames · Space play</span></span></footer>
    {dialog && <div className="px-modal-backdrop" onKeyDown={e => { if (e.key === 'Escape' && !busy) setDialog(null); if (e.key === 'Tab') { const controls = [...e.currentTarget.querySelectorAll('button,input,textarea,select')].filter(el => !el.disabled); if (e.shiftKey && document.activeElement === controls[0]) { e.preventDefault(); controls.at(-1)?.focus() } else if (!e.shiftKey && document.activeElement === controls.at(-1)) { e.preventDefault(); controls[0]?.focus() } } }}><div role="dialog" aria-modal="true" aria-labelledby="px-dialog-title" className="px-modal">{error && <div className="px-modal-error" role="alert">{error}</div>}<div className="px-section-heading"><h2 id="px-dialog-title">{dialog.kind === 'replace' ? 'Replace this project?' : dialog.kind === 'new' ? 'A fresh canvas' : dialog.kind === 'pipeline' ? 'Pixel workflow' : 'Ask Cadre'}</h2><button aria-label="Close dialog" disabled={busy} onClick={() => setDialog(null)}>×</button></div>{dialog.kind === 'replace' ? <><p>Replacing this project also replaces its saved draft and clears undo history. Export a project first to keep your layers and frames.</p><div className="px-modal-actions">{btn('Keep editing', () => setDialog(null), false, { autoFocus: true })}{btn('Export a copy', () => download('ase'), !onDownload)}{btn('Replace project', () => { const action = dialog.action; setDialog(null); action() }, false, { className: 'px-primary' })}</div></> : dialog.kind === 'new' ? <><p>Start small. Every pixel counts.</p><div className="px-dimensions"><label>Width<input autoFocus aria-label="New sprite width" type="number" min={1} max={256} value={newWidth} onChange={e => setNewWidth(e.target.value)} /></label><span>×</span><label>Height<input aria-label="New sprite height" type="number" min={1} max={256} value={newHeight} onChange={e => setNewHeight(e.target.value)} /></label></div><p className="px-subtle">1–256 pixels · transparent canvas · one layer</p><div className="px-modal-actions">{btn('Cancel', () => setDialog(null))}{btn('Create sprite', () => { const next = newSprite(Number(newWidth), Number(newHeight)); next.palette = COURIER_PALETTE.map(hexColor); replace(next, 'untitled', 'New sprite created'); setDialog(null) }, ![newWidth, newHeight].every(v => Number.isInteger(Number(v)) && Number(v) >= 1 && Number(v) <= 256), { className: 'px-primary' })}</div></> : dialog.kind === 'pipeline' ? <><p>A local pixel pipeline powered by the original blueprint engine. Preview the result, export it, or send it to Cadre.</p><div className="px-pipeline-controls"><label>Input<select aria-label="Workflow source" value={pipelineSource} onChange={e => { setPipelineSource(e.target.value); setPipelineResult(null) }}><option value="layer">Active layer{selection ? ' · selection' : ''}</option><option value="composite">Visible layers{selection ? ' · selection' : ''}</option></select></label><label>Workflow<select aria-label="Workflow preset" value={pipeline} onChange={e => { setPipeline(e.target.value); setPipelineResult(null) }}><option value="crop-outline">Trim + outline</option><option value="crop">Trim transparent edges</option><option value="outline">Outline in brush color</option></select></label></div><div className="px-pipeline-graph"><span>INPUT</span>{pipeline.includes('crop') && <><i>→</i><span>TRIM</span></>}{pipeline.includes('outline') && <><i>→</i><span style={{ borderColor: toRgbaHex(color) }}>OUTLINE</span></>}<i>→</i><span>OUTPUT</span></div>{btn('Run workflow', runPipeline, false, { className: 'px-primary', autoFocus: true })}{pipelineResult && <><div className="px-pipeline-preview"><img src={imageToPng(pipelineResult, 1)} alt="Workflow result" /><span>{pipelineResult.width} × {pipelineResult.height} px</span></div><div className="px-modal-actions">{btn('Export workflow PNG', exportPipeline, !onDownload)}{btn('Open as new sprite', () => { const result = pipelineResult; const action = () => { const next = newSprite(result.width, result.height); next.palette = doc.palette.map(c => ({ ...c })); writeImageToDocument(next, 0, 0, result); replace(next, safeName + '-workflow', 'Workflow opened as editable sprite'); setDialog(null) }; guarded(action) }, !mutable)}</div><textarea aria-label="Workflow Ask prompt" placeholder="Optional: ask Cadre to refine this output…" value={askPrompt} maxLength={4000} onChange={e => setAskPrompt(e.target.value)} />{btn('Send workflow to Cadre', askPipeline, !onAsk || !askPrompt.trim())}<small className="px-subtle">PNG + prompt only. AI replies do not automatically change pixels.</small></>}</> : <><p>The {selection ? `${selection.width} × ${selection.height} selection` : 'current frame'} will be attached as a PNG. Cadre's reply appears in your conversation; the canvas stays under your control.</p><textarea autoFocus aria-label="Ask prompt" value={askPrompt} maxLength={4000} placeholder="Give the courier a brighter scarf. Keep the palette and pixel scale…" onChange={e => setAskPrompt(e.target.value)} /><div className="px-modal-actions">{btn('Cancel', () => setDialog(null))}{btn('Send to Cadre', ask, !askPrompt.trim() || !onAsk, { className: 'px-primary' })}</div></>}</div></div>}
  </div>
}

const CSS = `
.px-studio{--px-bg:#14171c;--px-panel:#1b1e24;--px-line:#2d323b;--px-text:#e5e7ec;--px-muted:#9299a8;--px-mint:#adf0ce;display:flex;flex-direction:column;width:100%;height:100%;min-height:520px;min-width:200px;overflow:hidden;position:relative;background:var(--px-bg);color:var(--px-text);font:12px/1.45 Inter,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;outline:none;color-scheme:dark}
.px-studio *{box-sizing:border-box}.px-studio button,.px-studio input,.px-studio select,.px-studio textarea{font:inherit}.px-studio button{background:transparent;border:1px solid transparent;border-radius:5px;color:inherit;padding:6px 9px;cursor:pointer;white-space:nowrap}.px-studio button:hover:not(:disabled){background:#2d333c}.px-studio button:disabled{opacity:.38;cursor:not-allowed}.px-studio button:focus-visible,.px-studio input:focus-visible,.px-studio select:focus-visible,.px-studio textarea:focus-visible{outline:2px solid var(--px-mint);outline-offset:2px}.px-studio input,.px-studio select,.px-studio textarea{background:#13161b;border:1px solid var(--px-line);border-radius:4px;color:var(--px-text);padding:5px 7px;min-width:0}.px-studio input[type=checkbox]{accent-color:var(--px-mint);width:12px;height:12px}.px-studio input[type=range]{accent-color:var(--px-mint);padding:0}.px-studio .px-primary{background:var(--px-mint);color:#17322c;font-weight:650;padding:8px 12px}.px-studio .px-primary:hover:not(:disabled){background:#c8f7df}.px-header{height:66px;min-height:66px;display:flex;align-items:center;gap:20px;padding:0 20px;border-bottom:1px solid var(--px-line);background:#1b1e24}.px-brand{display:flex;align-items:center;gap:10px;flex-shrink:0}.px-brandmark{width:32px;height:32px;display:grid;place-items:center;background:#30443d;border:1px solid #527969;color:#c5f9df;font-size:26px;border-radius:7px}.px-brand strong{display:block;font-size:16px;letter-spacing:-.4px}.px-brand small{font-size:8px;letter-spacing:1.8px;color:var(--px-muted)}.px-document{display:flex;align-items:center;gap:5px;min-width:70px;flex:1;justify-content:center}.px-document input{background:transparent;border:0;width:150px;font-size:12px;padding:4px}.px-extension{font-size:11px;color:#747d8c}.px-dot{width:5px;height:5px;background:var(--px-mint);border-radius:50%;flex-shrink:0}.px-dot.dirty{background:#efbf66}.px-header-actions,.px-command-actions{display:flex;align-items:center;gap:4px}.px-commandbar{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:9px 18px;border-bottom:1px solid var(--px-line);min-height:44px}.px-example-label{display:flex;align-items:center;gap:9px;min-width:0}.px-example-label>span:first-child{color:var(--px-mint);font-size:16px}.px-example-label strong{font-size:9px;letter-spacing:1.6px}.px-subtle{color:var(--px-muted);font-size:10px}.px-command-actions button{font-size:11px}.px-divider{height:14px;width:1px;background:var(--px-line);margin:0 8px}.px-workspace{display:flex;flex:1;min-height:0;overflow:hidden}.px-tools{width:58px;min-width:58px;display:flex;align-items:center;flex-direction:column;padding:12px 7px;gap:5px;background:#1b1e24;border-right:1px solid var(--px-line);overflow-y:auto}.px-tools>button{width:40px;height:40px;position:relative;color:#adb5c5}.px-tools>button>span{font-size:24px;line-height:1}.px-tools kbd{position:absolute;right:3px;bottom:2px;font:8px monospace;opacity:.6}.px-tools>button.px-selected{background:#304a40;border-color:#557a6c;color:#c7f8df}.px-tool-color{width:25px;height:25px;border:3px solid #dce1e7;border-radius:4px;margin:12px 0 3px;box-shadow:4px 4px #111419}.px-tool-separator{height:1px;width:28px;background:var(--px-line);margin:10px 0 3px}.px-brush-label{font-size:8px;color:var(--px-muted);text-align:center;letter-spacing:1px}.px-brush-label input{display:block;width:38px;margin-top:5px;text-align:center;padding:4px}.px-center{display:flex;flex:1;min-width:0;flex-direction:column;min-height:0}.px-canvas-toolbar{height:40px;min-height:40px;padding:0 15px;display:flex;align-items:center;justify-content:space-between;border-bottom:1px solid #252a32;background:#171a20;font-size:10px;color:#a6afbc;gap:8px}.px-canvas-toolbar>span{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.px-canvas-toolbar>div{display:flex;align-items:center;gap:11px}.px-canvas-toolbar label{display:flex;align-items:center;gap:4px}.px-canvas-toolbar select{padding:3px;font-size:10px}.px-live-dot{display:inline-block;width:5px;height:5px;background:#83cbaa;border-radius:50%;margin-right:7px;vertical-align:middle}.px-plane{flex:1;min-height:120px;position:relative;overflow:auto;display:grid;place-items:center;padding:26px 28px 32px;background-color:#12151a;background-image:radial-gradient(#303641 1px,transparent 1px);background-size:12px 12px}.px-artboard{position:relative;flex-shrink:0;box-shadow:0 12px 40px #0007,0 0 0 1px #4d5362;background-color:#272a34;background-image:conic-gradient(#343845 25%,transparent 0 50%,#343845 0 75%,transparent 0);background-size:16px 16px;line-height:0}.px-main-canvas{display:block;image-rendering:pixelated;touch-action:none}.px-grid,.px-selection{position:absolute;inset:0;pointer-events:none}.px-grid{background-image:linear-gradient(to right,#bcc3d626 1px,transparent 1px),linear-gradient(to bottom,#bcc3d626 1px,transparent 1px)}.px-selection{inset:auto;border:1px dashed #fff;box-shadow:0 0 0 1px #101329;animation:px-march 1s steps(2) infinite}.px-canvas-caption{position:absolute;bottom:9px;right:14px;font:9px monospace;color:#626c7e;pointer-events:none}.px-timeline{flex-shrink:0;background:#1a1d23;border-top:1px solid var(--px-line)}.px-timeline-heading{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:10px 14px 7px}.px-timeline-heading>div{display:flex;align-items:center;gap:10px}.px-eyebrow{font-size:9px;letter-spacing:1.8px;font-weight:600;color:#a8b0be}.px-timeline-heading button{font-size:10px;padding:4px 7px}.px-studio .px-playing{color:var(--px-mint);background:#30443d}.px-frame-strip{display:flex;gap:8px;overflow-x:auto;padding:4px 14px 10px;scrollbar-width:thin;scrollbar-color:#465160 transparent}.px-studio .px-frame{flex:0 0 86px;background:#13161a;border:1px solid #353b45;border-radius:5px;padding:4px;overflow:hidden}.px-frame canvas{display:block;width:76px;height:57px;object-fit:contain;image-rendering:pixelated;background:#111318}.px-frame>span{display:flex;justify-content:space-between;align-items:center;padding:5px 2px 1px}.px-frame b{font:9px monospace;color:#929dad}.px-frame small{font-size:8px;color:#7d8796}.px-studio .px-frame-active{border-color:var(--px-mint);background:#2b3f37;box-shadow:0 0 0 1px #89bba43b}.px-frame-active b{color:var(--px-mint)}.px-timing{display:flex;align-items:center;gap:12px;border-top:1px solid var(--px-line);padding:5px 14px;color:#8590a0;font-size:9px}.px-timing>span{letter-spacing:1px}.px-timing label{display:flex;align-items:center;gap:6px}.px-timing input{width:55px;font-size:10px;padding:2px 4px}.px-timing button{font-size:9px;padding:4px}.px-inspector{width:232px;min-width:232px;background:#1b1e24;border-left:1px solid var(--px-line);overflow-y:auto;scrollbar-width:thin;scrollbar-color:#465160 transparent}.px-inspector section{padding:14px;border-bottom:1px solid var(--px-line)}.px-section-heading{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-bottom:11px}.px-section-heading button{padding:0 5px;font-size:16px;line-height:20px}.px-badge{color:#8793a4;font-size:7px;letter-spacing:1px;border:1px solid #38404c;border-radius:3px;padding:2px 4px}.px-preview-image{display:grid;place-items:center;background:#12151a;border:1px solid #303744;border-radius:5px;padding:10px}.px-preview-image canvas{width:154px;max-width:100%;height:115px;object-fit:contain;image-rendering:pixelated}.px-preview p{font-size:10px;line-height:1.6;color:#7d8798;text-align:center;margin:10px 0 0}.px-swatches{display:grid;grid-template-columns:repeat(8,1fr);gap:5px;max-height:125px;overflow-y:auto;padding:3px;scrollbar-width:thin;scrollbar-color:#465160 transparent}.px-studio .px-swatches button{padding:0;min-height:20px;border-radius:3px;height:20px;border:1px solid #ffffff12}.px-studio .px-swatches button[aria-pressed=true]{outline:1px solid #e6fff0;outline-offset:2px}.px-studio .px-color-chip,.px-studio .px-color-chip:hover:not(:disabled){background-color:#353b47;background-image:linear-gradient(var(--px-swatch),var(--px-swatch)),conic-gradient(#677080 25%,transparent 0 50%,#677080 0 75%,transparent 0);background-size:auto,8px 8px}.px-studio .px-palette-toggle{display:block;width:100%;padding:7px 2px 0;font-size:9px;color:var(--px-muted);white-space:normal}.px-brush-opacity{display:flex;align-items:center;gap:7px;font-size:9px;color:var(--px-muted);margin-top:9px}.px-brush-opacity input{flex:1;min-width:15px;width:50px}.px-brush-opacity span{min-width:29px;text-align:right}.px-color-field{display:flex;align-items:center;gap:8px;margin-top:12px;padding:5px 7px;background:#15181d;border:1px solid #303743;border-radius:4px}.px-color-field input{padding:0;width:20px;height:20px;border:0;background:transparent}.px-color-field input::-webkit-color-swatch-wrapper{padding:0}.px-color-field input::-webkit-color-swatch{border:0;border-radius:2px}.px-color-field code{font-size:10px;color:#c3cbd6}.px-color-field>span{font-size:9px;color:#788492;margin-left:auto}.px-layer-list{display:flex;flex-direction:column;gap:3px}.px-layer{display:flex;border:1px solid transparent;border-radius:4px;min-width:0}.px-layer>button:first-child{width:26px;padding:4px;color:#778798}.px-layer>button:last-child{display:flex;align-items:center;gap:7px;padding:5px 3px;min-width:0;flex:1;font-size:10px}.px-layer>button:last-child>span:last-child{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.px-layer-tile{display:grid;place-items:center;background:#252b35;border:1px solid #47505e;border-radius:3px;width:21px;height:21px;flex-shrink:0;font-size:14px;color:#8896a9}.px-layer-active{background:#283b35;border-color:#395f50}.px-layer-active>button:last-child{color:#c5f1dc}.px-layer-controls{border-top:1px solid var(--px-line);padding-top:9px;margin-top:9px}.px-layer-controls>input{width:100%;font-size:10px;background:#171a1f;padding:4px 6px}.px-layer-controls>div{display:flex;align-items:center;gap:2px;margin-top:6px}.px-layer-controls label{display:flex;align-items:center;gap:4px;font-size:8px;color:#8995a6;flex:1;min-width:0}.px-layer-controls input[type=range]{width:50px;min-width:15px;flex:1}.px-layer-controls label span{font-size:8px}.px-layer-controls button{padding:3px 5px;font-size:11px}.px-ask{background:linear-gradient(135deg,#25373044,transparent)}.px-ask>div{display:flex;justify-content:space-between;color:var(--px-mint)}.px-ask p{font-size:10px;color:#8c9c9b;margin:8px 0}.px-studio .px-ask-button{width:100%;background:#2d433a;border:1px solid #456c59;color:#c4f5dc;font-size:11px}.px-ask small{display:block;color:#73837b;font-size:8px;margin:8px 0 0}.px-ask>button:last-child:not(.px-ask-button){font-size:9px;padding:4px 0;color:#9bb7a9}.px-footer{display:flex;align-items:center;justify-content:space-between;gap:10px;min-height:29px;border-top:1px solid var(--px-line);padding:5px 14px;font-size:9px;color:#8a94a3;background:#1b1e24}.px-footer>span{overflow:hidden;white-space:nowrap;text-overflow:ellipsis}.px-status-error{color:#efb293}.px-error{display:flex;align-items:center;justify-content:space-between;gap:8px;background:#493129;border-bottom:1px solid #875344;color:#ffd1b9;font-size:11px;padding:7px 14px}.px-error button{padding:0 6px}.px-modal-backdrop{position:absolute;inset:0;z-index:20;background:#070b11b8;display:grid;grid-template-columns:minmax(0,1fr);place-items:center;padding:20px;backdrop-filter:blur(5px)}.px-modal{width:420px;max-width:100%;min-width:0;background:#21262e;border:1px solid #414b5a;border-radius:12px;padding:24px;box-shadow:0 20px 100px #0008}.px-modal-error{padding:9px 11px;margin-bottom:15px;background:#493129;border:1px solid #875344;border-radius:5px;color:#ffd1b9;font-size:11px;line-height:1.6}.px-modal h2{font-size:20px;letter-spacing:-.5px;margin:0}.px-modal p{font-size:12px;line-height:1.7;color:#aab6c4}.px-modal-actions{display:flex;justify-content:flex-end;gap:8px;margin-top:20px}.px-modal textarea{width:100%;min-height:114px;resize:vertical;line-height:1.6;padding:10px}.px-pipeline-controls{display:flex;gap:10px}.px-pipeline-controls label{display:flex;flex-direction:column;gap:6px;flex:1;color:#aab6c4;font-size:10px}.px-pipeline-controls select{width:100%;font-size:10px}.px-pipeline-graph{display:flex;align-items:center;gap:6px;margin:16px 0;flex-wrap:wrap}.px-pipeline-graph span{background:#2a3a35;border:1px solid #466652;border-radius:5px;font-size:8px;letter-spacing:1px;padding:10px 8px}.px-pipeline-graph i{font-style:normal;color:#849990}.px-pipeline-preview{display:flex;align-items:center;justify-content:center;gap:16px;padding:18px;background:#12151a;margin-top:16px;border:1px solid #3b4554;border-radius:5px}.px-pipeline-preview img{image-rendering:pixelated;width:auto;max-width:200px;height:120px;object-fit:contain}.px-pipeline-preview span{font:10px monospace;color:#95a4b5}.px-modal:has(.px-pipeline-graph){max-height:90%;overflow-y:auto}.px-modal:has(.px-pipeline-graph) textarea{margin-top:12px;min-height:66px}.px-dimensions{display:flex;align-items:center;gap:12px;margin:20px 0}.px-dimensions label{display:flex;flex-direction:column;gap:6px;color:#aab6c4;flex:1}.px-dimensions input{width:100%;padding:9px}.px-dimensions>span{margin-top:22px;color:#7f8ea1}@keyframes px-march{50%{border-color:#adf0ce}}
.px-lock-button{width:100%;margin-top:5px}.px-selection-toolbar{display:flex;align-items:center;flex-wrap:wrap;gap:4px;padding:4px 12px;border-bottom:1px solid var(--px-line);font-size:10px;background:var(--px-panel)}.px-selection-toolbar>span{margin-right:auto;color:var(--px-muted)}.px-selection-toolbar button{padding:3px 5px}.px-plane{touch-action:none}.px-modal-actions{flex-wrap:wrap}
@media(max-width:1000px){.px-inspector{width:200px;min-width:200px}.px-header{gap:12px;padding:0 14px}.px-brand strong{font-size:14px}.px-document input{width:120px}.px-extension{display:none}.px-example-label>.px-subtle{display:none}.px-preview-image canvas{height:93px}.px-frame{flex-basis:76px}.px-footer-tip{display:none}}
@media(max-width:760px){.px-inspector{width:172px;min-width:172px}.px-inspector section{padding:10px}.px-preview p{display:none}.px-preview-image{padding:5px}.px-preview-image canvas{height:77px}.px-swatches{gap:4px}.px-studio .px-swatches button{height:16px}.px-header{height:58px;min-height:58px;gap:7px}.px-brand small,.px-extension{display:none}.px-document{min-width:0}.px-document input{width:100%;font-size:11px}.px-header-actions{margin-left:auto}.px-header-actions button{font-size:10px;padding:6px}.px-brandmark{width:27px;height:27px}.px-brand{gap:6px}.px-tools{width:48px;min-width:48px;padding:9px 4px}.px-tools>button{width:36px;height:36px}.px-commandbar{padding:7px 10px}.px-command-actions{gap:0}.px-command-actions button{font-size:10px;padding:4px 6px}.px-example-label strong{font-size:8px;letter-spacing:1px}.px-canvas-toolbar{padding:0 9px}.px-canvas-toolbar>span{display:none}.px-canvas-toolbar>div{justify-content:space-between;width:100%;gap:5px}.px-timeline-heading{padding:8px;gap:4px}.px-timeline-heading>div{gap:4px}.px-timeline-heading .px-subtle{display:none}.px-timeline-heading button{padding:4px;font-size:9px}.px-frame-strip{padding:4px 8px 8px;gap:6px}.px-timing{padding:5px 8px;gap:7px;flex-wrap:wrap}.px-timing>span{display:none}.px-timing button{font-size:8px}.px-layer-controls>div{flex-wrap:wrap}.px-layer-controls label{flex-basis:100%}.px-layer>button:last-child{font-size:9px}.px-preview .px-badge{font-size:6px;letter-spacing:0}.px-footer{padding:4px 8px;font-size:8px}.px-ask p{font-size:9px}.px-ask .px-eyebrow{font-size:8px;letter-spacing:1px}}
@media(max-width:540px){.px-inspector{width:134px;min-width:134px}.px-preview{display:none}.px-inspector section{padding:8px}.px-palette .px-section-heading>.px-subtle{display:none}.px-swatches{grid-template-columns:repeat(6,1fr)}.px-layer-tile{display:none}.px-eyebrow{font-size:8px;letter-spacing:1px}.px-studio .px-ask-button{font-size:9px;padding:6px 4px}.px-header-actions .px-primary{font-size:0}.px-header-actions .px-primary:after{content:'Export ↗';font-size:10px}.px-brand strong{font-size:12px}.px-command-actions .px-divider{margin:0 3px}.px-example-label strong{max-width:85px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}.px-timeline-heading>div:first-child{display:none}.px-timeline-heading>div:last-child{width:100%;justify-content:space-between}.px-footer>span:last-child{display:none}.px-color-field{gap:4px;padding:4px}.px-color-field code{font-size:9px}.px-color-field>span{display:none}}
@media(max-width:420px){.px-header{padding:0 8px;gap:4px}.px-brand strong,.px-brand small{display:none}.px-header-actions{gap:1px}.px-header-actions button{padding:5px}.px-header-actions .px-primary:after{font-size:9px}.px-commandbar{padding:6px}.px-example-label{display:none}.px-command-actions{width:100%;justify-content:space-between}.px-command-actions button{font-size:9px;padding:4px}.px-command-actions .px-divider{display:none}.px-workspace{display:grid;grid-template-columns:44px minmax(0,1fr);grid-template-rows:430px auto;overflow-y:auto}.px-tools{grid-column:1;grid-row:1/3;width:44px;min-width:44px;position:sticky;top:0;align-self:start;overflow:visible;border-right:0}.px-center{grid-column:2;grid-row:1;min-height:430px;border-left:1px solid var(--px-line)}.px-inspector{grid-column:2;grid-row:2;width:auto;min-width:0;overflow:visible;border-top:1px solid var(--px-line)}.px-palette .px-swatches{grid-template-columns:repeat(8,1fr)}.px-preview{display:none}.px-inspector section{padding:12px}.px-layer-tile{display:grid}.px-layer-controls>div{flex-wrap:nowrap}.px-layer-controls label{flex-basis:auto}.px-canvas-toolbar{padding:0 5px}.px-canvas-toolbar label{font-size:9px;gap:1px}.px-canvas-toolbar>div{gap:3px}.px-canvas-toolbar select{font-size:9px;max-width:67px}.px-plane{padding:14px 10px 25px}.px-timeline-heading{padding:6px 4px}.px-timeline-heading button{font-size:8px;padding:3px}.px-timing{gap:5px;padding:5px}.px-timing input{width:47px}.px-timing label{gap:4px}.px-timing button{font-size:8px}.px-frame-strip{padding:3px 5px 7px}.px-studio .px-frame{flex-basis:72px}.px-frame canvas{width:62px;height:47px}.px-footer{min-height:27px;padding:4px 7px}.px-modal-backdrop{padding:10px}.px-modal{padding:14px}.px-modal h2{font-size:17px}.px-modal-actions{flex-wrap:wrap}.px-pipeline-controls{flex-direction:column}.px-modal p{font-size:11px}.px-modal .px-primary{font-size:10px}}
@media(prefers-reduced-motion:reduce){.px-selection{animation:none}}
`
