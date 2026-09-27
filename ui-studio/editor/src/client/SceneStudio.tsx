import { copyText } from './clipboard.js'
import React, { useEffect, useMemo, useRef, useState } from 'react'
import { useDrawerFocus } from './useDrawerFocus.js'

import { appendOperation, commitHistory, redoHistory, undoHistory, type PatchHistory } from '../shared/operations.js'
import type { ExportResult, GodotJsonValue, GodotLayoutPatchV1, LayoutOperation, ProjectLayoutRecordV1, RenderedScene, SceneNodeSnapshot, Transform2DValue } from '../shared/types.js'
import type { LayoutHeadResponse, LayoutOpenResponse, SceneLayoutResponse } from './contracts.js'

function nextId(): string { return `op-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}` }
function message(error: unknown): string { return error instanceof Error ? error.message : String(error) }
function vector(value: GodotJsonValue | undefined, fallback: { x: number; y: number }): { type: 'Vector2'; x: number; y: number } {
  const record = value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined
  return record?.type === 'Vector2'
    ? { type: 'Vector2', x: Number(record.x), y: Number(record.y) }
    : { type: 'Vector2', ...fallback }
}

function colorHex(value: GodotJsonValue | undefined): string | undefined {
  const color = value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined
  if (color?.type !== 'Color') return undefined
  const channels = ['r', 'g', 'b', 'a'].map(key => Number(color[key]))
  if (!channels.every(Number.isFinite)) return undefined
  const hex = channels.map(channel => Math.round(Math.max(0, Math.min(1, channel)) * 255).toString(16).padStart(2, '0'))
  return `#${hex.slice(0, channels[3] === 1 ? 3 : 4).join('')}`
}

function transformDelta(transform: Transform2DValue, delta: { x: number; y: number }, inverse = false): { x: number; y: number } {
  const { x, y } = transform
  if (!inverse) return { x: x.x * delta.x + y.x * delta.y, y: x.y * delta.x + y.y * delta.y }
  const determinant = x.x * y.y - y.x * x.y
  if (Math.abs(determinant) < 1e-10) throw new Error('This node has a zero-scale transform and cannot be positioned from the canvas.')
  return { x: (y.y * delta.x - y.x * delta.y) / determinant, y: (x.x * delta.y - x.y * delta.x) / determinant }
}

function parentDelta(node: SceneNodeSnapshot, delta: { x: number; y: number }, toLocal: boolean): { x: number; y: number } {
  // Global = parent × local. Translation vectors use only the linear parts.
  return toLocal
    ? transformDelta(node.localTransform, transformDelta(node.globalTransform, delta, true))
    : transformDelta(node.globalTransform, transformDelta(node.localTransform, delta, true))
}

interface SceneStudioProps {
  projectId: string
  layout: ProjectLayoutRecordV1
  rendered: RenderedScene
  call<T>(endpoint: string, payload?: Record<string, unknown>, signal?: AbortSignal): Promise<T>
  queueAgentMessage(text: string): void | Promise<void>
  onBack(sourceScene?: string): void
}

export function SceneStudio(props: SceneStudioProps): React.ReactElement {
  const initialPatch = props.layout.document.payload.kind === 'scene-patch' ? props.layout.document.payload.patch : undefined
  if (!initialPatch) throw new Error('Scene Studio requires a scene-patch layout.')
  const [record, setRecord] = useState(props.layout)
  const [rendered, setRendered] = useState(props.rendered)
  const [history, setHistory] = useState<PatchHistory>({ past: [], present: initialPatch, future: [] })
  const [selectedPath, setSelectedPath] = useState<string>()
  const [hoveredPath, setHoveredPath] = useState<string>()
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [treeOpen, setTreeOpen] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  useDrawerFocus(root, inspectorOpen ? '.gac-scene-inspector' : treeOpen ? '.gac-scene-tree' : undefined)
  const [manualZoom, setManualZoom] = useState<number>()
  const [canvasSize, setCanvasSize] = useState({ width: 0, height: 0 })
  const canvasScroll = useRef<HTMLDivElement>(null)
  const [busy, setBusy] = useState(false)
  const [saveState, setSaveState] = useState<'saved' | 'saving' | 'error' | 'conflict'>('saved')
  const [sourceChanged, setSourceChanged] = useState(JSON.stringify(initialPatch.baseFingerprint) !== JSON.stringify(props.rendered.snapshot.fingerprint))
  const [error, setError] = useState('')
  const [exported, setExported] = useState<ExportResult>()
  const [saveAttempt, setSaveAttempt] = useState(0)
  const version = useRef(record.version)
  const skip = useRef(true)
  const revision = useRef(0)
  const saveChain = useRef<Promise<void>>(Promise.resolve())
  const latestSaveTask = useRef<Promise<void>>(Promise.resolve())
  const savedPatch = useRef(initialPatch)
  const cancelMove = useRef<() => void>()
  const patch = history.present
  const patchRef = useRef(patch)
  patchRef.current = patch
  const optimistic = useMemo(() => rendered.snapshot, [rendered.snapshot])
  const fitZoom = canvasSize.width > 0 && canvasSize.height > 0
    ? Math.max(.001, Math.min(1, (canvasSize.width - 32) / optimistic.viewport.width, (canvasSize.height - 32) / optimistic.viewport.height))
    : 1
  const zoom = manualZoom ?? fitZoom
  const nodes = optimistic.nodes
  const nodesByPath = useMemo(() => new Map(nodes.map(node => [node.path, node])), [nodes])
  const selected = nodes.find(node => node.path === selectedPath)
  const effectiveProperty = (node: SceneNodeSnapshot, key: string): GodotJsonValue | undefined => {
    for (let index = patch.operations.length - 1; index >= 0; index -= 1) {
      const operation = patch.operations[index]
      if (operation.kind === 'set_properties' && operation.nodePath === node.path && key in operation.after) return operation.after[key]
    }
    return node.properties[key]
  }
  const selectedText = selected && effectiveProperty(selected, 'text')
  const selectedFontSize = selected && effectiveProperty(selected, 'theme_override_font_sizes/font_size')
  const selectedFontColor = selected && colorHex(effectiveProperty(selected, 'theme_override_colors/font_color'))
  const visibleInScene = (node: SceneNodeSnapshot): boolean => {
    let current: SceneNodeSnapshot | undefined = node
    const visited = new Set<string>()
    while (current && !visited.has(current.path)) {
      if (!(effectiveProperty(current, 'visible') ?? current.visible)) return false
      visited.add(current.path)
      current = current.parentPath ? nodesByPath.get(current.parentPath) : undefined
    }
    return true
  }
  const localSize = (node: SceneNodeSnapshot) => vector(effectiveProperty(node, 'size'), { x: 0, y: 0 })
  const currentBounds = (node: SceneNodeSnapshot) => {
    const original = vector(node.properties.position, node.localTransform.origin)
    const position = vector(effectiveProperty(node, 'position'), original)
    if (position.x === original.x && position.y === original.y) return node.bounds
    const delta = parentDelta(node, { x: position.x - original.x, y: position.y - original.y }, false)
    return { ...node.bounds, x: node.bounds.x + delta.x, y: node.bounds.y + delta.y }
  }

  useEffect(() => {
    const element = canvasScroll.current
    if (!element) return
    const measure = () => setCanvasSize({ width: element.clientWidth, height: element.clientHeight })
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  const fitViewport = () => {
    setManualZoom(undefined)
    if (canvasScroll.current) { canvasScroll.current.scrollLeft = 0; canvasScroll.current.scrollTop = 0 }
  }

  const reload = async (signal?: AbortSignal): Promise<void> => {
    const localPatch = patchRef.current
    const localVersion = version.current
    const isCurrent = () => !signal?.aborted && patchRef.current === localPatch && version.current === localVersion
    const opened = await props.call<LayoutOpenResponse>('layout.open', { projectId: props.projectId, layoutId: record.document.id }, signal)
    if (!isCurrent()) return
    const next = opened.layout
    if (!next || next.document.payload.kind !== 'scene-patch') throw new Error('The shared scene layout no longer exists.')
    const preview = await props.call<RenderedScene>('scene.preview', { projectId: props.projectId, scenePath: next.document.payload.scenePath, patch: next.document.payload.patch }, signal)
    if (!isCurrent()) return
    revision.current += 1; savedPatch.current = next.document.payload.patch; latestSaveTask.current = Promise.resolve()
    version.current = next.version; setRecord(next); setRendered(preview); setHistory({ past: [], present: next.document.payload.patch, future: [] }); setSourceChanged(JSON.stringify(next.document.payload.patch.baseFingerprint) !== JSON.stringify(preview.snapshot.fingerprint)); setSaveState('saved'); setError(''); skip.current = true
  }

  useEffect(() => {
    if (skip.current) { skip.current = false; return }
    const currentRevision = ++revision.current
    setSaveState('saving')
    const saving = saveChain.current.then(async () => {
      try {
        const saved = await props.call<{ layout: ProjectLayoutRecordV1 }>('layout.save', {
          projectId: props.projectId,
          layoutId: record.document.id,
          name: record.document.name,
          payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch },
          expectedRevision: version.current.revision,
          expectedEtag: version.current.etag,
        })
        version.current = saved.layout.version
        savedPatch.current = patch
        setRecord(saved.layout)
        if (currentRevision === revision.current) { setSaveState('saved'); setError('') }
      } catch (problem) {
        if (currentRevision === revision.current) {
          if ((problem as { code?: string }).code === 'LAYOUT_CONFLICT') setSaveState('conflict')
          else { setSaveState('error'); setError(`Save failed: ${message(problem)}`) }
        }
        throw problem
      }
    })
    latestSaveTask.current = saving
    saveChain.current = saving.catch(() => undefined)
    void saving.then(async () => {
      const preview = await props.call<RenderedScene>('scene.preview', { projectId: props.projectId, scenePath: patch.scenePath, patch })
      if (currentRevision === revision.current) { setRendered(preview); setSourceChanged(JSON.stringify(patch.baseFingerprint) !== JSON.stringify(preview.snapshot.fingerprint)) }
    }, () => undefined).catch(problem => {
      if (currentRevision === revision.current) setError(`Saved, but preview failed: ${message(problem)}`)
    })
  }, [patch, props.call, props.projectId, record.document.id, record.document.name, saveAttempt])

  const flushSave = async (): Promise<void> => {
    let pending: Promise<void>
    do { pending = latestSaveTask.current; await pending } while (pending !== latestSaveTask.current)
    if (savedPatch.current !== patchRef.current) throw new Error('The latest edit has not been saved yet. Keep this layout open and retry.')
  }
  const back = async (sourceScene?: string) => {
    setBusy(true)
    try { await flushSave(); props.onBack(sourceScene) }
    catch (problem) { setError(`Cannot leave with unsaved edits: ${message(problem)}`) }
    finally { setBusy(false) }
  }

  useEffect(() => {
    if (saveState !== 'saved') return
    const controller = new AbortController()
    const timer = window.setInterval(() => {
      void props.call<LayoutHeadResponse>('layout.head', { projectId: props.projectId, layoutId: record.document.id }, controller.signal).then(result => {
        if (!controller.signal.aborted && result.version && result.version.etag !== version.current.etag) void reload(controller.signal).catch(problem => { if (!controller.signal.aborted) setError(message(problem)) })
      }).catch(() => undefined)
    }, 3000)
    return () => { controller.abort(); window.clearInterval(timer) }
  }, [patch, props.call, props.projectId, record.document.id, saveState])

  useEffect(() => () => cancelMove.current?.(), [zoom])

  useEffect(() => {
    if (!inspectorOpen && !treeOpen) return
    const close = (event: KeyboardEvent) => { if (event.key === 'Escape') { setInspectorOpen(false); setTreeOpen(false) } }
    window.addEventListener('keydown', close)
    return () => window.removeEventListener('keydown', close)
  }, [inspectorOpen, treeOpen])

  const add = (operation: LayoutOperation) => setHistory(current => commitHistory(current, appendOperation(current.present, operation)))
  const setProperties = (node: SceneNodeSnapshot, after: Record<string, GodotJsonValue>) => add({
    id: nextId(), kind: 'set_properties', nodePath: node.path, nodeType: node.type,
    before: Object.fromEntries(Object.keys(after).map(key => [key, node.properties[key] ?? null])), after,
  })
  const setFontColor = (node: SceneNodeSnapshot, value: string) => {
    const hex = value.trim()
    if (!/^#[\da-f]{6}([\da-f]{2})?$/i.test(hex)) { setError('Font color must be #RRGGBB or #RRGGBBAA.'); return }
    setError('')
    if (hex.toLowerCase() === colorHex(effectiveProperty(node, 'theme_override_colors/font_color'))) return
    const channel = (offset: number) => parseInt(hex.slice(offset, offset + 2), 16) / 255
    setProperties(node, { 'theme_override_colors/font_color': { type: 'Color', r: channel(1), g: channel(3), b: channel(5), a: hex.length === 9 ? channel(7) : 1 } })
  }
  const setBounds = (node: SceneNodeSnapshot, key: 'x' | 'y' | 'width' | 'height', value: number) => {
    if (!Number.isFinite(value) || !node.constraints.editable || node.constraints.containerManaged) return
    if (key === 'width' || key === 'height') {
      if (node.kind !== 'control') return
      const size = localSize(node)
      const axis = key === 'width' ? 'x' : 'y'
      if (size[axis] !== Math.max(1, value)) setProperties(node, { size: { ...size, [axis]: Math.max(1, value) } })
      return
    }
    try {
      const position = vector(effectiveProperty(node, 'position'), node.localTransform.origin)
      const bounds = currentBounds(node)
      const delta = parentDelta(node, { x: key === 'x' ? value - bounds.x : 0, y: key === 'y' ? value - bounds.y : 0 }, true)
      setProperties(node, { position: { ...position, x: position.x + delta.x, y: position.y + delta.y } })
    } catch (problem) { setError(message(problem)) }
  }

  const startMove = (event: React.PointerEvent, node: SceneNodeSnapshot) => {
    if (!node.constraints.editable || node.constraints.containerManaged) return
    event.preventDefault(); event.stopPropagation()
    cancelMove.current?.()
    const target = event.currentTarget as HTMLElement
    const start = { x: event.clientX, y: event.clientY }
    const position = vector(effectiveProperty(node, 'position'), { x: node.bounds.x, y: node.bounds.y })
    const move = (next: PointerEvent) => {
      const dx = (next.clientX - start.x) / zoom; const dy = (next.clientY - start.y) / zoom
      target.style.transform = `translate(${dx}px, ${dy}px)`
    }
    const cancel = () => {
      target.style.transform = ''
      window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', up)
      window.removeEventListener('pointercancel', cancel); window.removeEventListener('blur', cancel)
      window.removeEventListener('keydown', keydown)
      cancelMove.current = undefined
    }
    const keydown = (next: KeyboardEvent) => { if (next.key === 'Escape') { next.preventDefault(); cancel() } }
    const up = (next: PointerEvent) => {
      cancel()
      const dx = Math.round((next.clientX - start.x) / zoom); const dy = Math.round((next.clientY - start.y) / zoom)
      try {
        const delta = parentDelta(node, { x: dx, y: dy }, true)
        if (dx || dy) setProperties(node, { position: { ...position, x: position.x + delta.x, y: position.y + delta.y } })
      } catch (problem) { setError(message(problem)) }
    }
    cancelMove.current = cancel
    window.addEventListener('pointermove', move); window.addEventListener('pointerup', up, { once: true })
    window.addEventListener('pointercancel', cancel); window.addEventListener('blur', cancel)
    window.addEventListener('keydown', keydown)
  }

  const exportScene = async (send: boolean, reviewOnly = false) => {
    setBusy(true); setError(''); setExported(undefined); setCopiedExportPath(false)
    try {
      await flushSave()
      const currentPatch = patchRef.current
      const result = await props.call<ExportResult>('design.export', { projectId: props.projectId, layoutId: record.document.id, scenePath: currentPatch.scenePath, patch: currentPatch, ...(reviewOnly ? { reviewOnly: true } : {}) })
      setExported(result)
      if (send) await props.queueAgentMessage(result.agentPrompt)
    } catch (problem) { if ((problem as { code?: string }).code === 'SOURCE_CHANGED') setSourceChanged(true); setError(message(problem)) } finally { setBusy(false) }
  }

  const rebase = async () => {
    setBusy(true); setError('')
    try {
      const result = await props.call<SceneLayoutResponse>('layout.rebaseScene', { projectId: props.projectId, layoutId: record.document.id, version: version.current })
      if (result.layout.document.payload.kind !== 'scene-patch') throw new Error('The Host returned the wrong layout kind.')
      revision.current += 1; savedPatch.current = result.layout.document.payload.patch; latestSaveTask.current = Promise.resolve(); version.current = result.layout.version; skip.current = true; setRecord(result.layout); setRendered(result.rendered); setHistory({ past: [], present: result.layout.document.payload.patch, future: [] }); setSourceChanged(false); setSaveState('saved')
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }

  const saveCopy = async () => {
    try {
      const result = await props.call<{ layout: ProjectLayoutRecordV1 }>('layout.copyLocal', { projectId: props.projectId, name: `${record.document.name} copy`, payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } })
      revision.current += 1; savedPatch.current = patch; latestSaveTask.current = Promise.resolve(); version.current = result.layout.version; setRecord(result.layout); setSaveState('saved'); setError('Saved the local edits as a separate layout.')
    } catch (problem) { setError(message(problem)) }
  }

  const captureSource = optimistic.diagnostics.find(item => item.code === 'RUNTIME_CAPTURE')?.sourcePath
  const isCapture = optimistic.diagnostics.some(item => item.code === 'RUNTIME_CAPTURE')
  const editableCount = nodes.filter(node => node.constraints.editable).length
  const transparentButtons = new Set(optimistic.diagnostics.filter(item => item.code === 'TRANSPARENT_BUTTON').map(item => item.nodePath))
  const nodeName = (node: SceneNodeSnapshot) => isCapture
    ? ({ RuntimeBackground: 'Capture background', RuntimeClearColor: 'Background color', RuntimeDrawingReference: 'Captured drawing' } as Record<string, string>)[node.name] ?? node.name
    : node.name
  const diagnostics = optimistic.diagnostics.filter(item => item.code !== 'RUNTIME_CAPTURE')
  const [copiedExportPath, setCopiedExportPath] = useState(false)
  const copyExportPath = async () => {
    if (!exported) return
    try { await copyText(exported.directory); setCopiedExportPath(true) }
    catch (problem) { setError(`Could not copy export path: ${message(problem)}`) }
  }

  return <div ref={root} className="gac-root gac-scene-root">
    <header className="gac-header"><button className="gac-button" type="button" disabled={busy} onClick={() => void back()}>← Layouts</button><div className="gac-brand"><span className="gac-brand-mark">S</span><span><strong title={record.document.name}>{record.document.name}</strong><small>{captureSource ?? patch.scenePath}</small></span></div><span className="gac-spacer"/><span className={`gac-save-state is-${saveState}`}>{saveState === 'saving' ? 'Saving…' : saveState === 'conflict' ? 'Shared version changed' : saveState === 'error' ? 'Save failed' : `Autosaved · v${version.current.revision}`}</span><button className="gac-button gac-scene-tree-toggle" type="button" aria-expanded={treeOpen} onClick={() => { setTreeOpen(value => !value); setInspectorOpen(false) }}>Scene tree</button><button className="gac-button gac-scene-inspect-toggle" type="button" aria-expanded={inspectorOpen} onClick={() => { setInspectorOpen(value => !value); setTreeOpen(false) }}>Inspect</button><button className="gac-button" disabled={!history.past.length} onClick={() => setHistory(undoHistory(history))}>Undo</button><button className="gac-button" disabled={!history.future.length} onClick={() => setHistory(redoHistory(history))}>Redo</button><button className="gac-button" disabled={busy || sourceChanged} onClick={() => void exportScene(false)}>Export change package</button><button className="gac-button gac-primary" disabled={busy || saveState === 'conflict' || sourceChanged} title="Export a change package and ask the current Agent to apply it to the game" onClick={() => void exportScene(true)}>Send to Agent</button></header>
    {saveState === 'error' && <div className="gac-conflict"><strong>Your edits are still open.</strong><button type="button" onClick={() => setSaveAttempt(value => value + 1)}>Retry save</button></div>}
    {saveState === 'conflict' && <div className="gac-conflict" role="alert"><strong>Another editor saved this layout.</strong><span>Your local changes were not overwritten.</span><button type="button" onClick={() => void reload().catch(problem => setError(message(problem)))}>Load shared version</button><button type="button" onClick={() => void saveCopy()}>Save local as copy</button></div>}
    {sourceChanged && saveState !== 'conflict' && <div className="gac-conflict" role="alert"><strong>{captureSource ? 'The game changed since capture.' : 'The source .tscn changed.'}</strong><span>{captureSource ? 'Your edits remain in this layout. Export them for review, or start a separate capture without these edits. Changed preview settings or snapshot files still require a new capture.' : 'Replay the layout patch against the current scene before export.'}</span><button type="button" disabled={busy} onClick={() => void (captureSource ? back(captureSource) : rebase())}>{captureSource ? 'Start a separate capture' : 'Reload and rebase'}</button>{captureSource && <button type="button" disabled={busy} onClick={() => void exportScene(false, true)}>Export saved changes for review</button>}</div>}
    {exported && <div className="gac-scene-export" role="status" aria-label="Export result"><div><strong>{exported.reviewOnly ? 'Review package ready · reconcile before applying' : 'Change package ready'} · {Object.keys(exported.files).length} files</strong><code title={exported.directory}>{exported.directory.replace(/^.*[\\/]\.ui-studio[\\/]/, '.ui-studio/')}</code></div><button type="button" onClick={() => void copyExportPath()}>{copiedExportPath ? 'Path copied' : 'Copy full path'}</button><button type="button" aria-label="Dismiss export result" onClick={() => setExported(undefined)}>×</button></div>}
    {isCapture && <div className="gac-runtime-notice" role="status" aria-label="Runtime snapshot"><strong>Runtime snapshot · {editableCount} editable nodes · {nodes.length - editableCount} locked nodes{transparentButtons.size > 0 && ` · ${transparentButtons.size} transparent input region${transparentButtons.size === 1 ? '' : 's'}`}</strong><span>Existing native nodes can be edited. Drawing and its dependent layout stay locked. To add artwork or new controls, return to Layouts and create an asset layout.</span><span>{patch.operations.length ? 'Export saves a change package. Send to Agent asks it to apply the changes to the game.' : 'No layout changes yet. Export contains reference files only; it does not change the game.'}</span></div>}
    <div className="gac-scene-workspace">
      <button className={`gac-scene-backdrop ${inspectorOpen || treeOpen ? 'is-visible' : ''}`} type="button" aria-label="Close scene panels" onClick={() => { setInspectorOpen(false); setTreeOpen(false) }} />
      <aside className={`gac-scene-tree ${treeOpen ? 'is-open' : ''}`} aria-label="Scene tree"><div className="gac-panel-head"><div><span className="gac-eyebrow">SCENE TREE</span><h2>{nodes.length} nodes</h2></div><button className="gac-drawer-close" type="button" aria-label="Close scene tree" onClick={() => setTreeOpen(false)}>×</button></div><p className="gac-tree-legend">◆ Editable · ◇ Container-positioned · · Locked</p>{nodes.map(node => <button key={node.path} type="button" title={`${node.path}${node.constraints.reason ? ` — ${node.constraints.reason}` : ''}`} onPointerEnter={() => setHoveredPath(node.path)} onPointerLeave={() => setHoveredPath(undefined)} className={`${selectedPath === node.path ? 'is-selected' : ''} ${!node.constraints.editable ? 'is-reference' : ''}`} style={{ paddingLeft: 10 + Math.max(0, node.path.split('/').length - 2) * 12 }} onClick={() => { setSelectedPath(node.path); setTreeOpen(false) }}><span>{node.constraints.editable ? node.constraints.containerManaged ? '◇' : '◆' : '·'}</span><strong>{nodeName(node)}</strong><small>{node.type}{transparentButtons.has(node.path) ? ' · Transparent input region' : ''}{typeof node.properties.text === 'string' && node.properties.text ? ` · ${node.properties.text}` : ''}{!node.constraints.editable ? ' · Locked' : ''}</small></button>)}</aside>
      <main className="gac-scene-canvas">
        <div className="gac-scene-toolbar" role="toolbar" aria-label="Scene viewport">
          <span>{optimistic.viewport.width}×{optimistic.viewport.height} · {isCapture ? 'Frozen preview' : 'Static preview'}</span>
          <button type="button" aria-label="Fit viewport" aria-pressed={manualZoom === undefined} onClick={fitViewport}>Fit</button>
          <button type="button" aria-label="Zoom out" onClick={() => setManualZoom(Math.max(.001, zoom / 1.2))}>−</button>
          <output aria-label="Scene zoom">{Math.round(zoom * 100)}%</output>
          <button type="button" aria-label="Zoom in" onClick={() => setManualZoom(Math.min(3, zoom * 1.2))}>+</button>
        </div>
        <div className="gac-scene-scroll" ref={canvasScroll} onPointerDown={() => setSelectedPath(undefined)}>
          <div className="gac-scene-size" style={{ width: optimistic.viewport.width * zoom, height: optimistic.viewport.height * zoom }}>
            <div className="gac-scene-artboard" style={{ width: optimistic.viewport.width, height: optimistic.viewport.height, transform: `scale(${zoom})` }}>
              <img src={rendered.imageDataUrl} alt="Godot scene preview" />
              {nodes.filter(node => visibleInScene(node) && node.bounds.width > 0 && node.bounds.height > 0).map(node => <button data-scene-node={node.path} key={node.path} type="button" aria-label={`Select ${node.name}`} aria-pressed={selectedPath === node.path} onClick={() => setSelectedPath(node.path)} className={`${selectedPath === node.path ? 'is-selected' : ''} ${hoveredPath === node.path ? 'is-highlighted' : ''} ${node.constraints.editable && !node.constraints.containerManaged ? 'is-editable' : 'is-locked'}`} style={{ left: node.bounds.x, top: node.bounds.y, width: node.bounds.width, height: node.bounds.height }} onPointerDown={event => { event.stopPropagation(); setSelectedPath(node.path); startMove(event, node) }} />)}
            </div>
          </div>
        </div>
      </main>
      <aside className={`gac-scene-inspector ${inspectorOpen ? 'is-open' : ''}`} aria-label="Scene inspector"><div className="gac-panel-head"><div><span className="gac-eyebrow">INSPECTOR</span><h2>{selected ? nodeName(selected) : 'Layout overview'}</h2></div><button className="gac-drawer-close" type="button" aria-label="Close inspector" onClick={() => setInspectorOpen(false)}>×</button></div>{selected ? <><div className="gac-inspector-kind"><span>{selected.type}{transparentButtons.has(selected.path) ? ' · Transparent input region' : ''}</span><code>{selected.path}</code></div>{selected.constraints.reason && <p className="gac-scene-reason">{selected.constraints.reason}</p>}<div className="gac-inspector-section"><h3>Canvas bounds position</h3><div className="gac-property-grid">{(['x','y'] as const).map(key => <label key={`${selected.path}-${key}-${Math.round(currentBounds(selected)[key])}`}><span>{key.toUpperCase()}</span><input type="number" defaultValue={Math.round(currentBounds(selected)[key])} disabled={!selected.constraints.editable || selected.constraints.containerManaged} onBlur={event => setBounds(selected, key, Number(event.target.value))} onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}/></label>)}</div>
        {selected.kind === 'control' && <><h3>Local size</h3><div className="gac-property-grid">{(['width','height'] as const).map(key => {
          const value = localSize(selected)[key === 'width' ? 'x' : 'y']
          return <label key={`${selected.path}-${key}-${value}`}><span>{key.toUpperCase()}</span><input type="number" min="1" step="any" defaultValue={value} disabled={!selected.constraints.editable || selected.constraints.containerManaged} onBlur={event => setBounds(selected, key, Number(event.target.value))} onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}/></label>
        })}</div></>}
        <label className="gac-field gac-checkbox-field"><span>Visible</span><input type="checkbox" checked={Boolean(effectiveProperty(selected, 'visible') ?? selected.visible)} disabled={!selected.constraints.editable} onChange={event => setProperties(selected, { visible: event.target.checked })}/></label></div>
        {typeof selectedText === 'string' && <div className="gac-inspector-section"><h3>Text appearance</h3>
          <label className="gac-field"><span>{transparentButtons.has(selected.path) ? 'Text (transparent)' : 'Text'}</span><textarea key={`${selected.path}-text-${selectedText}`} rows={3} defaultValue={selectedText} disabled={!selected.constraints.editable} onBlur={event => { if (event.target.value !== selectedText) setProperties(selected, { text: event.target.value }) }}/></label>
          {typeof selectedFontSize === 'number' && <label className="gac-field"><span>Font size</span><input key={`${selected.path}-font-${selectedFontSize}`} type="number" min="1" step="1" defaultValue={selectedFontSize} disabled={!selected.constraints.editable} onBlur={event => {
            const size = Number(event.target.value)
            if (!Number.isInteger(size) || size < 1) { setError('Font size must be a positive whole number.'); return }
            setError('')
            if (size !== selectedFontSize) setProperties(selected, { 'theme_override_font_sizes/font_size': size })
          }} onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}/></label>}
          {selectedFontColor && <label className="gac-field"><span>Font color</span><input key={`${selected.path}-color-${selectedFontColor}`} type="text" defaultValue={selectedFontColor} placeholder="#RRGGBB or #RRGGBBAA" spellCheck={false} disabled={!selected.constraints.editable} onBlur={event => setFontColor(selected, event.target.value)} onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}/></label>}
        </div>}
        <div className="gac-inspector-actions"><button type="button" disabled={!selected.parentPath || !selected.constraints.editable} onClick={() => selected.parentPath && add({ id: nextId(), kind: 'reorder', nodePath: selected.path, parentPath: selected.parentPath, fromIndex: selected.childIndex, toIndex: Math.max(0, selected.childIndex - 1) })}>Move up</button><button type="button" disabled={!selected.parentPath || !selected.constraints.editable} onClick={() => selected.parentPath && add({ id: nextId(), kind: 'reorder', nodePath: selected.path, parentPath: selected.parentPath, fromIndex: selected.childIndex, toIndex: selected.childIndex + 1 })}>Move down</button><button type="button" disabled={!selected.parentPath || !selected.constraints.editable} onClick={() => selected.parentPath && add({ id: nextId(), kind: 'duplicate', nodePath: selected.path, nodeType: selected.type, newName: `${selected.name}Copy`, parentPath: selected.parentPath, toIndex: selected.childIndex + 1 })}>Duplicate</button><button className="is-danger" type="button" disabled={!selected.parentPath || !selected.constraints.editable} onClick={() => add({ id: nextId(), kind: 'delete', nodePath: selected.path, nodeType: selected.type })}>Delete</button></div></> : <div className="gac-lint-list">{isCapture && !editableCount && <div className="gac-scene-reason"><strong>No editable nodes in this snapshot</strong><p>This game draws its interface as pixels. Select a locked layer to see its reason, or create a new layout to arrange artwork and controls.</p><button className="gac-button" type="button" disabled={busy} onClick={() => void back()}>Back to layouts</button></div>}{diagnostics.length ? diagnostics.map((item, index) => <button type="button" key={`${item.code}-${index}`} className={`is-${item.severity}`} onClick={() => item.nodePath && setSelectedPath(item.nodePath)}><strong>{item.code === 'IMPORTED_ASSET_CACHE_COPIED' ? 'Asset previews ready' : item.code === 'TRANSPARENT_BUTTON' ? 'Transparent input region' : item.code.replaceAll('_', ' ').toLowerCase()}</strong><span>{item.message}</span></button>) : <p className="gac-scene-reason">Select a node on the canvas or in the scene tree to inspect it. Green outlines mark nodes you can move.</p>}</div>}</aside>
    </div>
    {error && <div className="gac-toast is-error" role="alert"><span>{error}</span><button type="button" onClick={() => setError('')}>Dismiss</button></div>}
  </div>
}
