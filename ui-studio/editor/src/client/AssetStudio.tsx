import { copyText } from './clipboard.js'
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { defaultAnchors, expandDesignSelection, reconcileDesignGroups, touchDesign } from '../shared/screen-design.js'
import { pushDesignHistory, redoDesignHistory, undoDesignHistory, type DesignHistoryV1 } from '../shared/design-history.js'
import type {
  AssetCatalogV1,
  DesignElementV1,
  DesignLintReportV1,
  DesignPageSuggestionV1,
  GodotScreenDesignV1,
  LayoutVersionV1,
  ProjectLayoutRecordV1,
  ProjectLayoutSummaryV1,
  ProjectSummary,
  RenderedScene,
  RuntimeCaptureStatus,
  SceneSummary,
  ScreenDesignExportResult,
  VisualAssetV1,
} from '../shared/types.js'
import type {
  AssetThumbnailResponse,
  DesignSuggestionsResponse,
  DiscoverResponse,
  UiStudioInjectedProps,
  GodotStatus,
  LayoutHeadResponse,
  LayoutListResponse,
  LayoutOpenResponse,
  OpenScreenDesignResponse,
  SceneLayoutResponse,
  ScreenDesignPreviewResponse,
  ScreenDesignResponse,
  VersionedScreenDesignResponse,
  ScreenDesignVerifyResponse,
} from './contracts.js'
import { rpcValue } from './contracts.js'
import { SceneStudio } from './SceneStudio.js'
import { useDrawerFocus } from './useDrawerFocus.js'

type AssetStudioProps = UiStudioInjectedProps

const CATEGORY_LABELS: Record<string, string> = {
  all: 'All assets', 'gameplay-hud': 'Gameplay HUD', modal: 'Modals', 'skill-icons': 'Skill icons', 'chest-states': 'Chest states',
  characters: 'Characters', backgrounds: 'Backgrounds', typography: 'Typography', world: 'World', effects: 'Effects', components: 'Components', other: 'Other',
}

function message(error: unknown): string { return error instanceof Error ? error.message : String(error) }
function nextId(prefix: string): string { return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}` }
function clone<T>(value: T): T { return JSON.parse(JSON.stringify(value)) as T }
function clamp(value: number, minimum: number, maximum: number): number { return Math.max(minimum, Math.min(maximum, value)) }
function grid(value: number): number { return Math.round(value / 8) * 8 }
function fontFamily(assetId: string): string { return `gdu-${assetId.replace(/[^a-z0-9-]/gi, '-')}` }

const loadedFonts = new Set<string>()
async function ensureFont(assetId: string, url: string): Promise<void> {
  if (loadedFonts.has(assetId) || typeof FontFace === 'undefined' || !url.startsWith('data:font/')) return
  const face = new FontFace(fontFamily(assetId), `url(${JSON.stringify(url)})`)
  await face.load()
  document.fonts?.add(face)
  loadedFonts.add(assetId)
}

function preferredButtonFamily(assets: VisualAssetV1[]): VisualAssetV1[] | undefined {
  const families = new Map<string, VisualAssetV1[]>()
  for (const asset of assets) {
    if (asset.kind === 'image' && asset.family && asset.state && ['normal', 'hover', 'pressed', 'disabled'].includes(asset.state)) {
      families.set(asset.family, [...(families.get(asset.family) ?? []), asset])
    }
  }
  const score = (items: VisualAssetV1[]): number => {
    const normal = items.find((item) => item.state === 'normal')!
    return (normal.path.startsWith('assets/') ? 0 : 20)
      + (/-v\d+\.png$/i.test(normal.path) ? 4 : 0)
      + (/(?:archive|tests?|demos?|references?|raw)\//i.test(normal.path) ? 40 : 0)
  }
  return [...families.values()]
    .filter((items) => ['normal', 'hover', 'pressed', 'disabled'].every((state) => items.some((item) => item.state === state)))
    .sort((left, right) => score(left) - score(right))[0]
}

function openPlacement(design: GodotScreenDesignV1, width: number, height: number): { x: number; y: number } {
  const centerX = Math.round((design.viewport.width - width) / 2)
  const centerY = Math.round((design.viewport.height - height) / 2)
  const gap = 20
  const candidates = [
    [centerX, centerY], [centerX, centerY + height + gap], [centerX, centerY - height - gap],
    [centerX + width + gap, centerY], [centerX - width - gap, centerY],
    [centerX + width + gap, centerY + height + gap], [centerX - width - gap, centerY + height + gap],
  ]
  const occupied = design.elements.filter((element) => element.visible && !element.contextOnly && element.kind !== 'group')
  const overlaps = (x: number, y: number) => occupied.some((element) => x < element.x + element.width + gap && x + width + gap > element.x && y < element.y + element.height + gap && y + height + gap > element.y)
  for (const [rawX, rawY] of candidates) {
    const x = clamp(rawX, design.safeArea.left, Math.max(design.safeArea.left, design.safeArea.right - width))
    const y = clamp(rawY, design.safeArea.top, Math.max(design.safeArea.top, design.safeArea.bottom - height))
    if (!overlaps(x, y)) return { x, y }
  }
  return { x: clamp(centerX, design.safeArea.left, design.safeArea.right - width), y: clamp(centerY, design.safeArea.top, design.safeArea.bottom - height) }
}

function smartAxis(value: number, size: number, peers: DesignElementV1[], axis: 'x' | 'y'): { value: number; guide?: number } {
  const extent = axis === 'x' ? 'width' : 'height'
  const sourcePoints = [value, value + size / 2, value + size]
  let best: { distance: number; value: number; guide: number } | undefined
  for (const peer of peers) {
    const start = peer[axis]
    for (const target of [start, start + peer[extent] / 2, start + peer[extent]]) {
      sourcePoints.forEach((point, index) => {
        const distance = Math.abs(target - point)
        if (distance <= 6 && (!best || distance < best.distance)) best = { distance, value: value + target - point, guide: target }
      })
    }
  }
  return best ?? { value: grid(value) }
}

function image(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const result = new Image()
    result.onload = () => resolve(result)
    result.onerror = () => reject(new Error('An asset preview could not be decoded.'))
    result.src = url
  })
}

export async function renderPng(design: GodotScreenDesignV1, thumbnails: Map<string, string>): Promise<string> {
  const canvas = document.createElement('canvas')
  canvas.width = design.viewport.width
  canvas.height = design.viewport.height
  const context = canvas.getContext('2d')
  if (!context) throw new Error('This browser cannot render a design image.')
  context.fillStyle = '#101917'
  context.fillRect(0, 0, canvas.width, canvas.height)
  const elements = [...design.elements].filter((element) => element.visible && element.kind !== 'group').sort((a, b) => a.zIndex - b.zIndex)
  await Promise.all(elements.flatMap((element) => element.fontAssetId ? ensureFont(element.fontAssetId, thumbnails.get(element.fontAssetId) ?? '') : []))
  for (const element of elements) {
    context.save()
    context.globalAlpha = element.opacity
    context.translate(element.x + element.width / 2, element.y + element.height / 2)
    context.rotate(element.rotation * Math.PI / 180)
    context.translate(-element.width / 2, -element.height / 2)
    const assetId = element.kind === 'button' ? element.stateAssets?.normal ?? element.assetId : element.assetId
    const url = assetId ? thumbnails.get(assetId) : undefined
    if (url) {
      try {
        const source = await image(url)
        if (element.stretchMode === 'tile') {
          const pattern = context.createPattern(source, 'repeat')
          if (pattern) { context.fillStyle = pattern; context.fillRect(0, 0, element.width, element.height) }
        } else if (element.stretchMode === 'keep-aspect' || element.stretchMode === 'keep-aspect-covered') {
          const scale = element.stretchMode === 'keep-aspect-covered'
            ? Math.max(element.width / source.naturalWidth, element.height / source.naturalHeight)
            : Math.min(element.width / source.naturalWidth, element.height / source.naturalHeight)
          const width = source.naturalWidth * scale
          const height = source.naturalHeight * scale
          if (element.stretchMode === 'keep-aspect-covered') { context.beginPath(); context.rect(0, 0, element.width, element.height); context.clip() }
          context.drawImage(source, (element.width - width) / 2, (element.height - height) / 2, width, height)
        } else context.drawImage(source, 0, 0, element.width, element.height)
      } catch { /* the placeholder below remains sufficient for export diagnostics */ }
    } else if (element.kind === 'rectangle' || element.kind === 'panel') {
      context.fillStyle = element.backgroundColor ?? '#23322e'
      context.fillRect(0, 0, element.width, element.height)
      if (element.kind === 'panel') { context.strokeStyle = '#cfa45b'; context.lineWidth = 2; context.strokeRect(1, 1, element.width - 2, element.height - 2) }
    } else if (element.kind === 'button') {
      context.fillStyle = element.backgroundColor ?? '#31584c'
      context.fillRect(0, 0, element.width, element.height)
      context.strokeStyle = '#d8ad61'; context.lineWidth = 2; context.strokeRect(1, 1, element.width - 2, element.height - 2)
    }
    if (element.text) {
      context.fillStyle = element.color ?? '#f5efe3'
      context.font = `600 ${element.fontSize ?? 18}px ${element.fontAssetId ? `"${fontFamily(element.fontAssetId)}", ` : ''}system-ui, sans-serif`
      context.textAlign = 'center'; context.textBaseline = 'middle'
      context.fillText(element.text, element.width / 2, element.height / 2, Math.max(4, element.width - 12))
    }
    context.restore()
  }
  return canvas.toDataURL('image/png')
}

export function AssetStudio(props: AssetStudioProps): React.ReactElement {
  const inputDraft = props.useInput((state) => state.draft)
  const inputImageIds = props.useInput((state) => state.imageIds)
  const [status, setStatus] = useState<GodotStatus>()
  const [projects, setProjects] = useState<ProjectSummary[]>([])
  const [projectId, setProjectId] = useState('')
  const [layouts, setLayouts] = useState<ProjectLayoutSummaryV1[]>([])
  const [scenes, setScenes] = useState<SceneSummary[]>([])
  const [sceneLayout, setSceneLayout] = useState<{ layout: ProjectLayoutRecordV1; rendered: RenderedScene }>()
  const [layoutId, setLayoutId] = useState<string>()
  const [layoutVersion, setLayoutVersion] = useState<LayoutVersionV1>()
  const [conflict, setConflict] = useState(false)
  const [sceneToImport, setSceneToImport] = useState('')
  const [allowCaptureScripts, setAllowCaptureScripts] = useState(false)
  const [captureDelay, setCaptureDelay] = useState(3)
  const [captureProgress, setCaptureProgress] = useState('')
  const [captureJobId, setCaptureJobId] = useState<string>()
  const [captureCancelling, setCaptureCancelling] = useState(false)
  const [suggestions, setSuggestions] = useState<DesignPageSuggestionV1[]>([])
  const [catalog, setCatalog] = useState<AssetCatalogV1>()
  const [category, setCategory] = useState('all')
  const [libraryTab, setLibraryTab] = useState<'library' | 'layers'>('library')
  const [query, setQuery] = useState('')
  const [history, setHistory] = useState<DesignHistoryV1>()
  const [initialDesign, setInitialDesign] = useState<GodotScreenDesignV1>()
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [primary, setPrimary] = useState<string>()
  const [thumbnails, setThumbnails] = useState<Map<string, string>>(new Map())
  const [failedThumbnails, setFailedThumbnails] = useState<Set<string>>(new Set())
  const [lint, setLint] = useState<DesignLintReportV1>()
  const [zoom, setZoom] = useState(.55)
  const [pan, setPan] = useState({ x: 36, y: 36 })
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [toast, setToast] = useState('')
  const [drawer, setDrawer] = useState<'assets' | 'inspector'>()
  const [focusCanvas, setFocusCanvas] = useState(false)
  const [exported, setExported] = useState<ScreenDesignExportResult>()
  const [verification, setVerification] = useState<ScreenDesignVerifyResponse>()
  const [saveState, setSaveState] = useState<'saved' | 'pending' | 'saving' | 'error'>('saved')
  const [addingPrimitive, setAddingPrimitive] = useState(false)
  const [buttonAssets, setButtonAssets] = useState<VisualAssetV1[]>()
  const [layout, setLayout] = useState<'wide' | 'compact' | 'narrow'>(() => typeof window !== 'undefined' && window.innerWidth < 620 ? 'narrow' : 'wide')
  const [drag, setDrag] = useState<{ mode: 'move' | 'resize'; ids: string[]; primary: string; clientX: number; clientY: number; start: Map<string, { x: number; y: number; width: number; height: number }> }>()
  const [interaction, setInteraction] = useState({ x: 0, y: 0 })
  const [guides, setGuides] = useState<{ x?: number; y?: number }>({})
  const [panDrag, setPanDrag] = useState<{ clientX: number; clientY: number; x: number; y: number }>()
  const canvasShell = useRef<HTMLDivElement>(null)
  const root = useRef<HTMLDivElement>(null)
  const movedPointer = useRef(false)
  useDrawerFocus(root, history && !sceneLayout && !loading && drawer ? `.gac-${drawer === 'assets' ? 'assets' : 'inspector'}` : undefined)
  const thumbnailInFlight = useRef<Set<string>>(new Set())
  const thumbnailController = useRef<AbortController>()
  const captureController = useRef<AbortController>()
  useEffect(() => () => captureController.current?.abort(), [])
  const thumbnailProject = useRef('')
  const autoFit = useRef(true)
  const saveTimer = useRef<number>()
  const lintTimer = useRef<number>()
  const saveChain = useRef<Promise<void>>(Promise.resolve())
  const latestSaveTask = useRef<Promise<void>>(Promise.resolve())
  const saveRevision = useRef(0)
  const lintRevision = useRef(0)
  const assetListRevision = useRef(0)
  const addingPrimitiveInFlight = useRef(false)
  const buttonAssetRequest = useRef<{ projectId: string; promise: Promise<AssetCatalogV1 | undefined> }>()
  const scheduledSave = useRef<{ revision: number; projectId: string; design: GodotScreenDesignV1; identity: string }>()
  const savedDesign = useRef<GodotScreenDesignV1>()
  const saveIdentity = useRef('')
  const present = history?.present
  const presentRef = useRef<GodotScreenDesignV1>()
  const projectIdRef = useRef('')
  const layoutIdRef = useRef<string>()
  const layoutVersionRef = useRef<LayoutVersionV1>()
  const skipAutosave = useRef(false)
  const conflictRef = useRef(false)
  const copyingRef = useRef(false)
  presentRef.current = present
  projectIdRef.current = projectId
  layoutIdRef.current = layoutId
  layoutVersionRef.current = layoutVersion
  conflictRef.current = conflict
  saveIdentity.current = JSON.stringify([props.scopeKey, props.sessionId, projectId, layoutId, present?.id])

  const call = useCallback(async <T,>(endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal): Promise<T> => rpcValue<T>(await props.call(endpoint, payload, signal)), [props.call])

  const enqueueAutosave = useCallback((revision: number, targetProjectId: string, design: GodotScreenDesignV1, identity: string): Promise<void> => {
    const isCurrent = () => saveIdentity.current === identity
    if (!isCurrent()) return Promise.reject(new Error('The active layout changed while saving.'))
    if (conflictRef.current) return Promise.reject(new Error('Resolve the shared layout conflict before saving.'))
    setSaveState('saving')
    const task = saveChain.current.catch(() => undefined).then(async () => {
      if (!isCurrent()) throw new Error('The active layout changed while saving.')
      if (conflictRef.current) throw new Error('Resolve the shared layout conflict before saving.')
      const currentLayoutId = layoutIdRef.current
      const currentVersion = layoutVersionRef.current
      const saved = await call<VersionedScreenDesignResponse>('design.save', {
        projectId: targetProjectId, design,
        ...(currentLayoutId && currentVersion ? { layoutId: currentLayoutId, version: currentVersion } : {}),
      })
      if (!isCurrent()) return
      savedDesign.current = design
      if (saved.layout) {
        layoutIdRef.current = saved.layout.document.id; layoutVersionRef.current = saved.layout.version
        setLayoutId(saved.layout.document.id); setLayoutVersion(saved.layout.version)
      }
      if (saveRevision.current === revision) setSaveState('saved')
    }).catch((problem) => {
      if (isCurrent()) {
        if (saveRevision.current === revision && (!scheduledSave.current || scheduledSave.current.revision < revision)) scheduledSave.current = { revision, projectId: targetProjectId, design, identity }
        if ((problem as { code?: string }).code === 'LAYOUT_CONFLICT') { conflictRef.current = true; setConflict(true); setSaveState('error') }
        else { setSaveState('error'); setError(`Autosave failed: ${message(problem)}`) }
      }
      throw problem
    })
    saveChain.current = task.catch(() => undefined)
    latestSaveTask.current = task
    return task
  }, [call])

  const flushAutosave = useCallback(async (): Promise<void> => {
    const identity = saveIdentity.current
    for (;;) {
      if (saveIdentity.current !== identity) throw new Error('The active layout changed while saving.')
      const pending = scheduledSave.current
      let task = latestSaveTask.current
      if (pending) {
        if (saveTimer.current) window.clearTimeout(saveTimer.current)
        scheduledSave.current = undefined
        task = enqueueAutosave(pending.revision, pending.projectId, pending.design, pending.identity)
      }
      await task
      if (saveIdentity.current !== identity) throw new Error('The active layout changed while saving.')
      if (scheduledSave.current || latestSaveTask.current !== task) continue
      const current = presentRef.current
      if (!current || savedDesign.current === current) return
      // React may have rendered an edit before its debounce effect ran. Save
      // that exact immutable history snapshot before releasing a leave/export.
      scheduledSave.current = { revision: ++saveRevision.current, projectId: projectIdRef.current, design: current, identity }
    }
  }, [enqueueAutosave])

  useEffect(() => {
    const controller = new AbortController()
    setLoading(true)
    Promise.all([call<GodotStatus>('status', {}, controller.signal), call<DiscoverResponse>('project.discover', {}, controller.signal)]).then(([nextStatus, discovered]) => {
      setStatus(nextStatus); setProjects(discovered.projects)
      setProjectId((current) => current || (discovered.projects.length === 1 ? discovered.projects[0].id : ''))
    }).catch((problem) => { if (!controller.signal.aborted) setError(message(problem)) }).finally(() => { if (!controller.signal.aborted) setLoading(false) })
    return () => controller.abort()
  }, [call, props.scopeKey, props.sessionId])

  useEffect(() => {
    setSuggestions([]); setCatalog(undefined); setButtonAssets(undefined); setHistory(undefined); setInitialDesign(undefined); setLint(undefined); setSelected(new Set()); setPrimary(undefined); setLayouts([]); setScenes([]); setSceneLayout(undefined); setLayoutId(undefined); setLayoutVersion(undefined); setConflict(false); conflictRef.current = false
    saveRevision.current += 1; lintRevision.current += 1; assetListRevision.current += 1; scheduledSave.current = undefined; savedDesign.current = undefined; latestSaveTask.current = Promise.resolve(); setSaveState('saved')
    if (thumbnailProject.current !== projectId) {
      thumbnailController.current?.abort()
      thumbnailController.current = undefined
      thumbnailProject.current = projectId
      thumbnailInFlight.current.clear()
      setThumbnails(new Map()); setFailedThumbnails(new Set())
    }
    if (!projectId) return
    setAllowCaptureScripts(false)
    const controller = new AbortController()
    setLoading(true)
    // Start the small state-family lookup before any image thumbnail work.
    // The same promise is reused by Add Button, so a click never queues a
    // control request behind dozens of base64 thumbnail responses.
    const prefetchedButtons = call<AssetCatalogV1>('asset.list', { projectId, category: 'all', query: 'button', limit: 80 }, controller.signal).catch(() => undefined)
    buttonAssetRequest.current = { projectId, promise: prefetchedButtons }
    void prefetchedButtons.then((result) => {
      if (!controller.signal.aborted && projectIdRef.current === projectId && result) setButtonAssets(result.assets)
    })
    void Promise.all([
      call<LayoutListResponse>('layout.list', { projectId }, controller.signal).catch(() => ({ layouts: [] })),
      call<{ scenes: SceneSummary[] }>('scene.list', { projectId }, controller.signal).catch(() => ({ scenes: [] })),
    ]).then(([saved, sceneList]) => {
      if (controller.signal.aborted) return
      setLayouts(saved.layouts); setScenes(sceneList.scenes)
      setSceneToImport(sceneList.scenes.find(scene => scene.isMain)?.path ?? sceneList.scenes[0]?.path ?? '')
    })
    Promise.all([
      call<DesignSuggestionsResponse>('design.suggest', { projectId }, controller.signal),
      call<AssetCatalogV1>('asset.list', { projectId, category: 'all', limit: 60 }, controller.signal),
    ]).then(([suggested, assets]) => {
      if (!Array.isArray(suggested?.suggestions) || !Array.isArray(assets?.assets)) throw new Error('The Asset Canvas host is out of date. Reinstall the plugin and restart DSH Web.')
      setSuggestions(suggested.suggestions); setCatalog(assets)
    })
      .catch((problem) => {
        if (controller.signal.aborted) return
        setError(/unexpected endpoint|unknown ui studio endpoint|endpoint.not.found/i.test(message(problem))
          ? 'The Asset Canvas host is out of date. Reinstall the plugin and restart DSH Web.'
          : message(problem))
      })
      .finally(() => { if (!controller.signal.aborted) setLoading(false) })
    return () => controller.abort()
  }, [call, projectId])

  useEffect(() => {
    if (!projectId) return
    const controller = new AbortController()
    const revision = ++assetListRevision.current
    const timer = window.setTimeout(() => {
      call<AssetCatalogV1>('asset.list', { projectId, category, query, limit: 60 }, controller.signal).then((result) => {
        if (revision === assetListRevision.current) setCatalog(result)
      }).catch((problem) => { if (!controller.signal.aborted && revision === assetListRevision.current) setError(message(problem)) })
    }, 120)
    return () => { window.clearTimeout(timer); controller.abort() }
  }, [call, category, projectId, query])

  const requiredThumbnailIds = useMemo(() => {
    const ids = new Set<string>()
    // Canvas and recommendation imagery is visible before the asset-library
    // tail, so load it first. Set insertion order is the priority queue.
    for (const element of present?.elements ?? []) {
      if (element.assetId) ids.add(element.assetId)
      if (element.fontAssetId) ids.add(element.fontAssetId)
      Object.values(element.stateAssets ?? {}).forEach((id) => { if (id) ids.add(id) })
    }
    if (!present) for (const suggestion of suggestions) suggestion.heroAssetIds.forEach((id) => ids.add(id))
    for (const asset of catalog?.assets ?? []) ids.add(asset.id)
    return [...ids]
  }, [catalog?.assets, present, suggestions])
  const requiredFontIds = useMemo(() => new Set((present?.elements ?? []).flatMap((element) => element.fontAssetId ?? [])), [present?.elements])

  useEffect(() => {
    // Transport is shared with save/lint/export requests. Keep only one
    // thumbnail in flight and pause the low-priority pump during interaction
    // so large data URLs cannot starve control RPCs.
    if (!projectId || addingPrimitive || busy || saveState !== 'saved') return
    const assetId = requiredThumbnailIds.find((id) => !thumbnails.has(id) && !failedThumbnails.has(id) && !thumbnailInFlight.current.has(id))
    if (!assetId) return
    thumbnailInFlight.current.add(assetId)
    const controller = new AbortController()
    thumbnailController.current = controller
    const timer = window.setTimeout(() => {
      void call<AssetThumbnailResponse>('asset.thumbnail', { projectId, assetId, full: requiredFontIds.has(assetId) }, controller.signal).then(async (result) => {
        if (controller.signal.aborted) return
        if (requiredFontIds.has(result.assetId)) await ensureFont(result.assetId, result.imageDataUrl)
        setThumbnails((current) => new Map(current).set(result.assetId, result.imageDataUrl))
      }).catch(() => {
        if (!controller.signal.aborted) setFailedThumbnails((current) => new Set(current).add(assetId))
      }).finally(() => {
        thumbnailInFlight.current.delete(assetId)
        if (thumbnailController.current === controller) thumbnailController.current = undefined
      })
    }, 40)
    return () => {
      window.clearTimeout(timer)
      controller.abort()
      thumbnailInFlight.current.delete(assetId)
      if (thumbnailController.current === controller) thumbnailController.current = undefined
    }
  }, [addingPrimitive, busy, call, failedThumbnails, projectId, requiredFontIds, requiredThumbnailIds, saveState, thumbnails])

  const failThumbnail = (assetId: string) => {
    setThumbnails(current => { const next = new Map(current); next.delete(assetId); return next })
    setFailedThumbnails(current => new Set(current).add(assetId))
  }
  const copyExportPath = async (directory: string) => {
    try { await copyText(directory); setToast('Export path copied') }
    catch (problem) { setError(`Could not copy export path: ${message(problem)}`) }
  }

  const cancelLowPriorityThumbnails = useCallback(() => {
    thumbnailController.current?.abort()
    thumbnailController.current = undefined
  }, [])

  const commit = useCallback((update: (design: GodotScreenDesignV1) => GodotScreenDesignV1) => {
    // Cancel synchronously with the gesture, before React effects can mark the
    // draft pending. A just-started preview cannot sit ahead of autosave.
    cancelLowPriorityThumbnails()
    setHistory((current) => {
      if (!current) return current
      const updated = update(current.present)
      const next = touchDesign({ ...updated, elements: reconcileDesignGroups(updated.elements) }, {})
      if (JSON.stringify(next.elements) === JSON.stringify(current.present.elements) && next.name === current.present.name && next.targetScene === current.present.targetScene && next.createScenePath === current.present.createScenePath && next.notes === current.present.notes) return current
      return pushDesignHistory(current, next)
    })
    setExported(undefined); setVerification(undefined)
  }, [cancelLowPriorityThumbnails])

  useEffect(() => {
    if (!present || !projectId) return
    if (skipAutosave.current) { skipAutosave.current = false; savedDesign.current = present; return }
    if (savedDesign.current === present) return
    if (conflictRef.current) return
    if (saveTimer.current) window.clearTimeout(saveTimer.current)
    const pending = { revision: ++saveRevision.current, projectId, design: present, identity: saveIdentity.current }
    scheduledSave.current = pending
    setSaveState('pending')
    saveTimer.current = window.setTimeout(() => {
      if (scheduledSave.current?.revision !== pending.revision) return
      scheduledSave.current = undefined
      void enqueueAutosave(pending.revision, pending.projectId, pending.design, pending.identity).catch(() => undefined)
    }, 280)
    return () => { if (saveTimer.current) window.clearTimeout(saveTimer.current) }
  }, [enqueueAutosave, present, projectId])

  useEffect(() => () => {
    void flushAutosave().catch(() => undefined)
  }, [flushAutosave])

  useEffect(() => {
    if (!present || !projectId) return
    if (lintTimer.current) window.clearTimeout(lintTimer.current)
    const revision = ++lintRevision.current
    lintTimer.current = window.setTimeout(() => {
      void call<ScreenDesignPreviewResponse>('design.lint', { projectId, design: present }).then((result) => {
        if (revision === lintRevision.current) setLint(result.lint)
      }).catch((problem) => { if (revision === lintRevision.current) setError(message(problem)) })
    }, 260)
    return () => { if (lintTimer.current) window.clearTimeout(lintTimer.current) }
  }, [call, present, projectId])

  useEffect(() => { if (!toast) return; const timer = window.setTimeout(() => setToast(''), 2600); return () => window.clearTimeout(timer) }, [toast])

  const createDesign = useCallback(async (suggestion: DesignPageSuggestionV1) => {
    if (!projectId) return
    lintRevision.current += 1
    setBusy(true); setError(''); setExported(undefined)
    try {
      const opened = await call<OpenScreenDesignResponse>('design.open', { projectId, designId: `design-${suggestion.kind}` }).catch(() => ({ design: undefined }))
      const result = opened.design
        ? { ...(await call<ScreenDesignPreviewResponse>('design.lint', { projectId, design: opened.design })), layout: opened.layout }
        : await call<VersionedScreenDesignResponse>('design.create', { projectId, suggestionId: suggestion.id })
      if (result.layout) { layoutIdRef.current = result.layout.document.id; layoutVersionRef.current = result.layout.version; setLayoutId(result.layout.document.id); setLayoutVersion(result.layout.version) }
      setHistory({ past: [], present: result.design, future: [] }); setInitialDesign(clone(result.design)); setLint(result.lint)
      setSelected(new Set()); setPrimary(undefined); setCategory(suggestion.kind === 'chest-popup' ? 'modal' : suggestion.kind === 'main-menu' ? 'backgrounds' : suggestion.kind === 'blank' ? 'all' : 'gameplay-hud')
      window.requestAnimationFrame(() => fitCanvas(result.design))
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }, [call, projectId])

  const refreshLayouts = useCallback(async () => {
    if (!projectId) return
    const result = await call<LayoutListResponse>('layout.list', { projectId })
    setLayouts(result.layouts)
  }, [call, projectId])

  const openSavedLayout = useCallback(async (item: ProjectLayoutSummaryV1) => {
    if (!projectId) return
    setBusy(true); setError('')
    try {
      if (item.kind === 'scene-patch') {
        const opened = await call<LayoutOpenResponse>('layout.open', { projectId, layoutId: item.id })
        const record = opened.layout
        if (!record || record.document.payload.kind !== 'scene-patch') throw new Error('The shared scene layout no longer exists.')
        const { scenePath, patch } = record.document.payload
        const rendered = await call<RenderedScene>('scene.preview', { projectId, scenePath, patch })
        setSceneLayout({ layout: record, rendered }); return
      }
      const opened = await call<LayoutOpenResponse>('layout.open', { projectId, layoutId: item.id })
      const record = opened.layout
      if (!record || record.document.payload.kind !== 'screen-design') throw new Error('The shared screen layout no longer exists.')
      const design = record.document.payload.design
      const preview = await call<ScreenDesignPreviewResponse>('design.lint', { projectId, design })
      layoutIdRef.current = record.document.id; layoutVersionRef.current = record.version; conflictRef.current = false
      setLayoutId(record.document.id); setLayoutVersion(record.version); setConflict(false); setHistory({ past: [], present: preview.design, future: [] }); setInitialDesign(clone(preview.design)); setLint(preview.lint)
      autoFit.current = true
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }, [call, projectId])

  const createBlank = useCallback(async () => {
    if (!projectId) return
    const name = window.prompt('Layout name', 'New screen')?.trim()
    if (!name) return
    setBusy(true); setError('')
    try {
      const result = await call<VersionedScreenDesignResponse>('design.createBlank', { projectId, name })
      if (!result.layout) throw new Error('The Host did not return a project layout record.')
      layoutIdRef.current = result.layout.document.id; layoutVersionRef.current = result.layout.version; conflictRef.current = false
      setLayoutId(result.layout.document.id); setLayoutVersion(result.layout.version); setConflict(false); setHistory({ past: [], present: result.design, future: [] }); setInitialDesign(clone(result.design)); setLint(result.lint)
      autoFit.current = true
      void refreshLayouts().catch(() => undefined)
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }, [call, projectId, refreshLayouts])

  const importScene = useCallback(async (scenePath = sceneToImport) => {
    if (!projectId || !scenePath) return
    setBusy(true); setError('')
    try {
      const result = await call<SceneLayoutResponse>('layout.importScene', { projectId, scenePath })
      setSceneLayout(result); void refreshLayouts().catch(() => undefined)
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }, [call, projectId, refreshLayouts, sceneToImport])

  const cancelCapture = async () => {
    if (!captureJobId) return
    setCaptureCancelling(true)
    try { await call('layout.cancelCapture', { projectId, captureId: captureJobId }) }
    catch (problem) { setCaptureCancelling(false); setError(message(problem)) }
  }

  const captureScene = async () => {
    if (!projectId || !sceneToImport || !allowCaptureScripts) return
    const controller = new AbortController()
    captureController.current = controller
    setBusy(true); setError(''); setCaptureProgress('Starting capture'); setCaptureCancelling(false)
    let cancelOnClose: (() => void) | undefined
    let terminal = false
    try {
      // Keep the short start reply even if the view closes: its id is needed
      // to cancel the host job. Aborting this request would lose that handle.
      const { captureId } = await call<{ captureId: string }>('layout.startCapture', { projectId, scenePath: sceneToImport, allowScripts: true, delaySeconds: captureDelay })
      cancelOnClose = () => { void call('layout.cancelCapture', { projectId, captureId }).catch(() => undefined) }
      if (controller.signal.aborted) { cancelOnClose(); return }
      setCaptureJobId(captureId)
      controller.signal.addEventListener('abort', cancelOnClose, { once: true })
      while (!controller.signal.aborted) {
        const status = await call<RuntimeCaptureStatus>('layout.captureStatus', { projectId, captureId }, controller.signal)
        if (controller.signal.aborted) return
        if (['completed', 'failed', 'cancelled'].includes(status.state)) terminal = true
        if (status.state === 'completed') { setSceneLayout(status.result); void refreshLayouts().catch(() => undefined); return }
        if (status.state === 'failed') throw new Error(status.message)
        if (status.state === 'cancelled') { setToast('Capture cancelled.'); return }
        setCaptureProgress(status.phase); setCaptureCancelling(current => current || status.state === 'cancelling')
        await new Promise(resolve => window.setTimeout(resolve, 750))
      }
    } catch (problem) {
      if (!terminal && !controller.signal.aborted) cancelOnClose?.()
      if (!controller.signal.aborted) setError(message(problem))
    } finally {
      if (cancelOnClose) controller.signal.removeEventListener('abort', cancelOnClose)
      captureController.current = undefined
      if (!controller.signal.aborted) { setBusy(false); setAllowCaptureScripts(false); setCaptureJobId(undefined); setCaptureCancelling(false); setCaptureProgress('') }
    }
  }

  const loadSharedScreen = useCallback(async (signal?: AbortSignal) => {
    const currentLayoutId = layoutIdRef.current
    if (!projectId || !currentLayoutId) return
    const localDesign = presentRef.current
    const localVersion = layoutVersionRef.current
    const isCurrent = () => !signal?.aborted && projectIdRef.current === projectId && layoutIdRef.current === currentLayoutId && presentRef.current === localDesign && layoutVersionRef.current === localVersion
    const opened = await call<LayoutOpenResponse>('layout.open', { projectId, layoutId: currentLayoutId }, signal)
    if (!isCurrent()) return
    const record = opened.layout
    if (!record || record.document.payload.kind !== 'screen-design') throw new Error('The shared screen layout no longer exists.')
    const preview = await call<ScreenDesignPreviewResponse>('design.lint', { projectId, design: record.document.payload.design }, signal)
    if (!isCurrent()) return
    skipAutosave.current = true; conflictRef.current = false; layoutVersionRef.current = record.version
    scheduledSave.current = undefined; latestSaveTask.current = Promise.resolve()
    setConflict(false); setLayoutVersion(record.version); setHistory({ past: [], present: preview.design, future: [] }); setInitialDesign(clone(preview.design)); setLint(preview.lint); setSaveState('saved')
  }, [call, projectId])

  const saveScreenCopy = useCallback(async () => {
    if (!projectId || !present || copyingRef.current) return
    copyingRef.current = true
    const sourceLayoutId = layoutIdRef.current
    try {
      const result = await call<{ layout: ProjectLayoutRecordV1 }>('layout.copyLocal', { projectId, name: `${present.name} copy`, payload: { kind: 'screen-design', design: { ...present, name: `${present.name} copy` } } })
      const record = result.layout
      if (record.document.payload.kind !== 'screen-design') throw new Error('The Host returned the wrong layout kind.')
      if (projectIdRef.current !== projectId || layoutIdRef.current !== sourceLayoutId) return
      const copied = record.document.payload.design
      const rebind = (snapshot: GodotScreenDesignV1) => ({ ...snapshot, id: copied.id, name: copied.name, createdAt: copied.createdAt })
      skipAutosave.current = presentRef.current === present
      conflictRef.current = false; layoutIdRef.current = record.document.id; layoutVersionRef.current = record.version
      scheduledSave.current = undefined; latestSaveTask.current = Promise.resolve()
      setConflict(false); setLayoutId(record.document.id); setLayoutVersion(record.version)
      setHistory(current => current ? { past: current.past.map(rebind), present: rebind(current.present), future: current.future.map(rebind) } : current)
      setInitialDesign(current => current ? rebind(current) : copied); setSaveState(skipAutosave.current ? 'saved' : 'pending'); void refreshLayouts().catch(() => undefined)
    } finally { copyingRef.current = false }
  }, [call, present, projectId, refreshLayouts])

  useEffect(() => {
    if (!layoutId || !layoutVersion || !present || saveState !== 'saved' || conflict) return
    const controller = new AbortController()
    const timer = window.setInterval(() => {
      void call<LayoutHeadResponse>('layout.head', { projectId, layoutId }, controller.signal).then(result => {
        if (!controller.signal.aborted && result.version && result.version.etag !== layoutVersionRef.current?.etag) void loadSharedScreen(controller.signal).catch(problem => { if (!controller.signal.aborted) setError(message(problem)) })
      }).catch(() => undefined)
    }, 3000)
    return () => { controller.abort(); window.clearInterval(timer) }
  }, [call, conflict, layoutId, layoutVersion, loadSharedScreen, present, projectId, saveState])

  const changePage = useCallback(async (): Promise<void> => {
    try {
      await flushAutosave()
      saveRevision.current += 1
      lintRevision.current += 1
      scheduledSave.current = undefined
      setSaveState('saved')
      setHistory(undefined)
      setDrawer(undefined)
      setInitialDesign(undefined)
      setSelected(new Set())
      setPrimary(undefined)
      setLayoutId(undefined); setLayoutVersion(undefined); setConflict(false); conflictRef.current = false; layoutIdRef.current = undefined; layoutVersionRef.current = undefined
      void refreshLayouts().catch(() => undefined)
    } catch {
      // The autosave error is already visible. Keep the draft open so the
      // user cannot accidentally leave a newer in-memory design behind.
    }
  }, [flushAutosave, refreshLayouts])

  const changeProject = useCallback(async (nextProjectId: string): Promise<void> => {
    if (nextProjectId === projectId) return
    if (present) {
      setBusy(true)
      try { await flushAutosave() }
      catch { return }
      finally { setBusy(false) }
    }
    setDrawer(undefined)
    setProjectId(nextProjectId)
  }, [flushAutosave, present, projectId])

  const fitCanvas = useCallback((design = present) => {
    const shell = canvasShell.current
    if (!shell || !design) return
    const padding = 44
    const scale = clamp(Math.min((shell.clientWidth - padding * 2) / design.viewport.width, (shell.clientHeight - padding * 2) / design.viewport.height), .12, 1)
    setZoom(scale); setPan({ x: (shell.clientWidth - design.viewport.width * scale) / 2, y: (shell.clientHeight - design.viewport.height * scale) / 2 })
    autoFit.current = true
  }, [present])

  const fitElements = useCallback((elements: DesignElementV1[]) => {
    const shell = canvasShell.current
    if (!shell || !present || !elements.length) return
    const left = Math.min(...elements.map((element) => element.x)); const top = Math.min(...elements.map((element) => element.y))
    const right = Math.max(...elements.map((element) => element.x + element.width)); const bottom = Math.max(...elements.map((element) => element.y + element.height))
    const width = Math.max(1, right - left); const height = Math.max(1, bottom - top); const padding = 72
    const scale = clamp(Math.min((shell.clientWidth - padding * 2) / width, (shell.clientHeight - padding * 2) / height), .12, 2)
    setZoom(scale); setPan({ x: (shell.clientWidth - width * scale) / 2 - left * scale, y: (shell.clientHeight - height * scale) / 2 - top * scale })
    autoFit.current = false
  }, [present])

  useEffect(() => {
    const shell = canvasShell.current
    if (!shell || !present || typeof ResizeObserver === 'undefined') return
    let frame = 0
    const observer = new ResizeObserver(() => { if (!autoFit.current) return; window.cancelAnimationFrame(frame); frame = window.requestAnimationFrame(() => fitCanvas()) })
    observer.observe(shell)
    return () => { observer.disconnect(); window.cancelAnimationFrame(frame) }
  }, [fitCanvas, focusCanvas, present])

  useEffect(() => {
    const element = root.current
    if (!element || typeof ResizeObserver === 'undefined') return
    const update = (width: number) => {
      if (width > 0) setLayout(width < 620 ? 'narrow' : width < 900 ? 'compact' : 'wide')
    }
    update(element.clientWidth)
    const observer = new ResizeObserver((entries) => update(entries[0]?.contentRect.width ?? element.clientWidth))
    observer.observe(element)
    return () => observer.disconnect()
  }, [loading, present?.id, projectId])

  useEffect(() => {
    if (!drag || !present) return
    let cancelled = false
    const cancel = () => { cancelled = true; setDrag(undefined); setInteraction({ x: 0, y: 0 }); setGuides({}) }
    const move = (event: PointerEvent) => {
      if (cancelled) return
      const rawDx = (event.clientX - drag.clientX) / zoom; const rawDy = (event.clientY - drag.clientY) / zoom
      const primaryStart = drag.start.get(drag.primary)
      if (drag.mode === 'move' && primaryStart) {
        const peers = present.elements.filter((element) => !drag.ids.includes(element.id) && element.visible && element.kind !== 'group')
        const x = smartAxis(primaryStart.x + rawDx, primaryStart.width, peers, 'x')
        const y = smartAxis(primaryStart.y + rawDy, primaryStart.height, peers, 'y')
        setInteraction({ x: x.value - primaryStart.x, y: y.value - primaryStart.y }); setGuides({ x: x.guide, y: y.guide })
      } else setInteraction({ x: grid(primaryStart?.width ? primaryStart.width + rawDx : rawDx) - (primaryStart?.width ?? 0), y: grid(primaryStart?.height ? primaryStart.height + rawDy : rawDy) - (primaryStart?.height ?? 0) })
    }
    const keydown = (event: KeyboardEvent) => { if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); cancel() } }
    const up = (event: PointerEvent) => {
      if (cancelled) return
      if (Math.hypot(event.clientX - drag.clientX, event.clientY - drag.clientY) < 3) { cancel(); return }
      const rawDx = (event.clientX - drag.clientX) / zoom; const rawDy = (event.clientY - drag.clientY) / zoom
      const primaryStart = drag.start.get(drag.primary)
      const peers = present.elements.filter((element) => !drag.ids.includes(element.id) && element.visible && element.kind !== 'group')
      const snappedX = primaryStart && drag.mode === 'move' ? smartAxis(primaryStart.x + rawDx, primaryStart.width, peers, 'x').value : undefined
      const snappedY = primaryStart && drag.mode === 'move' ? smartAxis(primaryStart.y + rawDy, primaryStart.height, peers, 'y').value : undefined
      const dx = snappedX !== undefined && primaryStart ? snappedX - primaryStart.x : rawDx
      const dy = snappedY !== undefined && primaryStart ? snappedY - primaryStart.y : rawDy
      movedPointer.current = true
      commit((design) => ({ ...design, elements: design.elements.map((element) => {
        const start = drag.start.get(element.id)
        if (!start) return element
        if (drag.mode === 'move') return { ...element, x: start.x + dx, y: start.y + dy, confidence: 'manual' as const, provenance: 'Adjusted manually in Asset Canvas.' }
        if (element.id === drag.primary) return { ...element, width: Math.max(8, grid(start.width + dx)), height: Math.max(8, grid(start.height + dy)), confidence: 'manual' as const, provenance: 'Resized manually in Asset Canvas.' }
        return element
      }) }))
      setDrag(undefined); setInteraction({ x: 0, y: 0 }); setGuides({})
    }
    window.addEventListener('pointermove', move); window.addEventListener('pointerup', up, { once: true })
    window.addEventListener('pointercancel', cancel); window.addEventListener('blur', cancel)
    window.addEventListener('keydown', keydown, true)
    return () => { cancelled = true; window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', up); window.removeEventListener('pointercancel', cancel); window.removeEventListener('blur', cancel); window.removeEventListener('keydown', keydown, true) }
  }, [commit, drag, present, zoom])

  useEffect(() => {
    if (!panDrag) return
    let cancelled = false
    const move = (event: PointerEvent) => { if (!cancelled) setPan({ x: panDrag.x + event.clientX - panDrag.clientX, y: panDrag.y + event.clientY - panDrag.clientY }) }
    const up = () => { cancelled = true; setPanDrag(undefined) }
    const cancel = () => { up(); setPan({ x: panDrag.x, y: panDrag.y }) }
    window.addEventListener('pointermove', move); window.addEventListener('pointerup', up, { once: true })
    window.addEventListener('pointercancel', cancel); window.addEventListener('blur', cancel)
    return () => { cancelled = true; window.removeEventListener('pointermove', move); window.removeEventListener('pointerup', up); window.removeEventListener('pointercancel', cancel); window.removeEventListener('blur', cancel) }
  }, [panDrag])

  useEffect(() => {
    const editor = root.current
    if (!editor) return
    const handler = (event: KeyboardEvent) => {
      const target = event.target as { matches?: (selector: string) => boolean } | null
      if (typeof target?.matches === 'function' && target.matches('input, textarea, select, [contenteditable="true"]')) return
      const modifier = event.metaKey || event.ctrlKey
      if (modifier && event.key.toLowerCase() === 'z') {
        event.preventDefault(); setHistory((current) => {
          if (!current) return current
          return event.shiftKey ? redoDesignHistory(current) : undoDesignHistory(current)
        })
      } else if (modifier && event.key.toLowerCase() === 'd' && selected.size) { event.preventDefault(); duplicateSelected() }
      else if ((event.key === 'Delete' || event.key === 'Backspace') && selected.size) { event.preventDefault(); removeSelected() }
      else if (selected.size && ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) {
        event.preventDefault(); const amount = event.shiftKey ? 8 : 1
        const dx = event.key === 'ArrowLeft' ? -amount : event.key === 'ArrowRight' ? amount : 0
        const dy = event.key === 'ArrowUp' ? -amount : event.key === 'ArrowDown' ? amount : 0
        commit((design) => {
          const moving = expandDesignSelection(design.elements, selected)
          return { ...design, elements: design.elements.map((element) => moving.has(element.id) && !element.locked ? { ...element, x: element.x + dx, y: element.y + dy, confidence: 'manual' as const } : element) }
        })
      }
      else if (event.key === 'Escape') { if (focusCanvas) setFocusCanvas(false); else if (drawer) setDrawer(undefined); else { setSelected(new Set()); setPrimary(undefined) } }
    }
    editor.addEventListener('keydown', handler)
    return () => editor.removeEventListener('keydown', handler)
  })

  const selectedElement = present?.elements.find((element) => element.id === primary) ?? present?.elements.find((element) => selected.has(element.id))
  const updateSelectedLayout = (key: 'x' | 'y' | 'width' | 'height', rawValue: number) => {
    if (!selectedElement || selectedElement.locked || selectedElement.contextOnly) return
    const value = Math.max(key === 'width' || key === 'height' ? 1 : -4096, rawValue)
    commit((design) => {
      if (selectedElement.kind === 'group' && (key === 'x' || key === 'y')) {
        const moving = expandDesignSelection(design.elements, [selectedElement.id])
        const delta = value - selectedElement[key]
        return { ...design, elements: design.elements.map((element) => moving.has(element.id) && !element.locked && !element.contextOnly ? { ...element, [key]: element[key] + delta, confidence: 'manual' as const, provenance: 'Adjusted as a group in Asset Canvas.' } : element) }
      }
      return { ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, [key]: value, confidence: 'manual' as const } : element) }
    })
  }
  const assetsById = useMemo(() => new Map((catalog?.assets ?? []).map((asset) => [asset.id, asset])), [catalog?.assets])
  const familyStates = useMemo(() => {
    const result = new Map<string, Partial<Record<'normal' | 'hover' | 'pressed' | 'disabled', string>>>()
    for (const asset of catalog?.assets ?? []) if (asset.family && asset.state && ['normal', 'hover', 'pressed', 'disabled'].includes(asset.state)) {
      const states = result.get(asset.family) ?? {}; states[asset.state as 'normal'] = asset.id; result.set(asset.family, states)
    }
    return result
  }, [catalog?.assets])
  const displayAssets = useMemo(() => {
    const seenFamilies = new Set<string>()
    const source = catalog?.assets ?? []
    const result: VisualAssetV1[] = []
    for (const asset of source) {
      if (!asset.family || !asset.state) { result.push(asset); continue }
      if (seenFamilies.has(asset.family)) continue
      seenFamilies.add(asset.family)
      result.push(source.find((candidate) => candidate.family === asset.family && candidate.state === 'normal') ?? asset)
    }
    return result
  }, [catalog?.assets])

  const chooseElement = (id: string, additive: boolean) => {
    setPrimary(additive && selected.has(id) ? [...selected].find(candidate => candidate !== id) : id); setSelected((current) => {
      if (!additive) return new Set([id])
      const next = new Set(current); if (next.has(id)) next.delete(id); else next.add(id); return next
    })
  }

  const startInteraction = (event: React.PointerEvent, id: string, mode: 'move' | 'resize') => {
    event.stopPropagation()
    movedPointer.current = false
    if (event.button !== 0 || (event.shiftKey && mode === 'move')) return
    const ids = [...expandDesignSelection(present?.elements ?? [], selected.has(id) ? selected : [id])]
    if (!selected.has(id)) chooseElement(id, false)
    const start = new Map<string, { x: number; y: number; width: number; height: number }>()
    for (const element of present?.elements ?? []) if (ids.includes(element.id) && !element.locked) start.set(element.id, { x: element.x, y: element.y, width: element.width, height: element.height })
    if (start.size) setDrag({ mode, ids, primary: id, clientX: event.clientX, clientY: event.clientY, start })
  }

  const removeSelected = useCallback(() => {
    if (!selected.size) return
    commit((design) => {
      const protectedIds = expandDesignSelection(design.elements, design.elements.filter(element => element.locked || element.contextOnly).map(element => element.id))
      const remove = new Set<string>()
      for (const id of selected) {
        const subtree = expandDesignSelection(design.elements, [id])
        if ([...subtree].some(childId => protectedIds.has(childId))) continue
        subtree.forEach(childId => remove.add(childId))
      }
      return { ...design, elements: design.elements.filter((element) => !remove.has(element.id)).map((element) => ({ ...element, childIds: element.childIds.filter((id) => !remove.has(id)) })) }
    })
    setSelected(new Set()); setPrimary(undefined)
  }, [commit, selected])

  const duplicateSelected = () => {
    if (!present || !selected.size) return
    const copyIds = expandDesignSelection(present.elements, selected)
    const originals = present.elements.filter((element) => copyIds.has(element.id) && !element.locked)
    const idMap = new Map(originals.map((element) => [element.id, nextId(element.kind)]))
    const copies = originals.map((element) => ({
      ...clone(element), id: idMap.get(element.id)!, name: selected.has(element.id) ? `${element.name} copy` : element.name,
      x: element.x + 16, y: element.y + 16, parentId: element.parentId && idMap.has(element.parentId) ? idMap.get(element.parentId)! : null,
      childIds: element.childIds.flatMap((id) => idMap.get(id) ?? []), confidence: 'manual' as const, provenance: 'Duplicated manually in Asset Canvas.',
    }))
    if (!copies.length) return
    const copiedRoots = [...selected].flatMap((id) => idMap.get(id) ?? [])
    commit((design) => ({ ...design, elements: [...design.elements, ...copies] })); setSelected(new Set(copiedRoots)); setPrimary(copiedRoots[0] ?? copies[0].id)
  }

  const alignSelected = (axis: 'left' | 'center-x' | 'right' | 'top' | 'center-y' | 'bottom') => {
    if (!present) return
    const items = present.elements.filter((element) => selected.has(element.id) && !element.locked && element.kind !== 'group')
    if (!items.length) return
    const bounds = items.length === 1 ? { left: 0, top: 0, right: present.viewport.width, bottom: present.viewport.height } : { left: Math.min(...items.map((item) => item.x)), right: Math.max(...items.map((item) => item.x + item.width)), top: Math.min(...items.map((item) => item.y)), bottom: Math.max(...items.map((item) => item.y + item.height)) }
    commit((design) => ({ ...design, elements: design.elements.map((element) => {
      if (!items.some((item) => item.id === element.id)) return element
      if (axis === 'left') return { ...element, x: bounds.left }
      if (axis === 'right') return { ...element, x: bounds.right - element.width }
      if (axis === 'center-x') return { ...element, x: Math.round((bounds.left + bounds.right - element.width) / 2) }
      if (axis === 'top') return { ...element, y: bounds.top }
      if (axis === 'bottom') return { ...element, y: bounds.bottom - element.height }
      return { ...element, y: Math.round((bounds.top + bounds.bottom - element.height) / 2) }
    }) }))
  }

  const distributeSelected = (axis: 'x' | 'y') => {
    if (!present || selected.size < 3) return
    const items = present.elements.filter((element) => selected.has(element.id) && !element.locked && element.kind !== 'group').sort((a, b) => a[axis] - b[axis])
    if (items.length < 3) return
    const extent = axis === 'x' ? 'width' : 'height'; const start = items[0][axis]; const end = items.at(-1)![axis] + items.at(-1)![extent]
    const occupied = items.reduce((sum, item) => sum + item[extent], 0); const gap = (end - start - occupied) / (items.length - 1)
    const positions = new Map<string, number>(); let cursor = start
    for (const item of items) { positions.set(item.id, Math.round(cursor)); cursor += item[extent] + gap }
    commit((design) => ({ ...design, elements: design.elements.map((element) => positions.has(element.id) ? { ...element, [axis]: positions.get(element.id)! } : element) }))
  }

  const groupSelected = () => {
    if (!present || selected.size < 2) return
    const items = present.elements.filter((element) => selected.has(element.id) && !element.locked && element.kind !== 'group')
    if (items.length < 2) return
    const id = nextId('group'); const left = Math.min(...items.map((item) => item.x)); const top = Math.min(...items.map((item) => item.y)); const right = Math.max(...items.map((item) => item.x + item.width)); const bottom = Math.max(...items.map((item) => item.y + item.height))
    const group: DesignElementV1 = { id, name: 'Group', kind: 'group', godotType: 'Control', parentId: null, childIds: items.map((item) => item.id), x: left, y: top, width: right - left, height: bottom - top, rotation: 0, opacity: 1, zIndex: Math.min(...items.map((item) => item.zIndex)), visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('top-left'), confidence: 'manual', provenance: 'Grouped in Asset Canvas.' }
    commit((design) => ({ ...design, elements: [...design.elements.map((element) => items.some((item) => item.id === element.id) ? { ...element, parentId: id } : element), group] }))
    setSelected(new Set([id])); setPrimary(id)
  }

  const ungroupSelected = () => {
    if (!present) return
    const groups = present.elements.filter((element) => selected.has(element.id) && element.kind === 'group' && !element.locked)
    if (!groups.length) return
    const ids = new Set(groups.map((group) => group.id)); const children = groups.flatMap((group) => group.childIds)
    commit((design) => ({ ...design, elements: design.elements.filter((element) => !ids.has(element.id)).map((element) => ids.has(element.parentId ?? '') ? { ...element, parentId: null } : element) }))
    setSelected(new Set(children)); setPrimary(children[0])
  }

  const addPrimitive = async (kind: 'text' | 'panel' | 'rectangle' | 'button') => {
    if (!present) return
    let activeDesign = present
    const startingDesignId = present.id
    const startingProjectId = projectId
    let buttonNormal: VisualAssetV1 | undefined
    let buttonStates: DesignElementV1['stateAssets']
    if (kind === 'button') {
      if (addingPrimitiveInFlight.current) return
      addingPrimitiveInFlight.current = true
      setAddingPrimitive(true); setError('')
      try {
        let candidates = buttonAssets
        const prefetched = buttonAssetRequest.current
        if (!candidates && prefetched?.projectId === projectId) candidates = (await prefetched.promise)?.assets
        if (!candidates) candidates = (await call<AssetCatalogV1>('asset.list', { projectId, category: 'all', query: 'button', limit: 80 })).assets
        const complete = preferredButtonFamily(candidates)
        buttonNormal = complete?.find((asset) => asset.state === 'normal')
        buttonStates = complete ? Object.fromEntries(complete.map((asset) => [asset.state, asset.id])) as DesignElementV1['stateAssets'] : undefined
      } catch (problem) { setError(`Could not load a project Button family: ${message(problem)}`); return }
      finally { addingPrimitiveInFlight.current = false; setAddingPrimitive(false) }
      const currentDesign = presentRef.current
      if (!currentDesign || currentDesign.id !== startingDesignId || projectIdRef.current !== startingProjectId) {
        setToast('Button creation was cancelled because the active design changed')
        return
      }
      activeDesign = currentDesign
    }
    const width = kind === 'text' ? 280 : kind === 'button' ? 240 : 300
    const height = kind === 'text' ? 56 : kind === 'button' ? 72 : 180
    const placement = openPlacement(activeDesign, width, height)
    const id = nextId(kind)
    const value: DesignElementV1 = {
      id, name: kind === 'text' ? 'New heading' : kind === 'button' ? 'Action button' : kind === 'panel' ? 'Panel' : 'Rectangle', kind,
      godotType: kind === 'text' ? 'Label' : kind === 'button' ? 'Button' : kind === 'panel' ? 'PanelContainer' : 'ColorRect',
      parentId: null, childIds: [], assetId: buttonNormal?.id, assetPath: buttonNormal?.canonicalPath, stateAssets: buttonStates, x: placement.x, y: placement.y, width, height,
      rotation: 0, opacity: 1, zIndex: 40, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('center'),
      text: kind === 'text' ? '新的标题' : kind === 'button' ? '确认' : undefined, fontSize: kind === 'text' ? 32 : 22, color: '#f7ead0', backgroundColor: kind === 'rectangle' ? '#2b4840' : kind === 'panel' ? '#1c2a27e6' : '#31584c',
      confidence: 'manual', provenance: buttonNormal ? `Created with complete project Button family ${buttonNormal.family}.` : 'Created with a Godot-native Asset Canvas primitive.',
    }
    commit((design) => ({ ...design, elements: [...design.elements, value] })); setSelected(new Set([id])); setPrimary(id)
  }

  const replaceSelectedAsset = (asset: VisualAssetV1): boolean => {
    if (!selectedElement || selected.size !== 1 || selectedElement.kind !== 'image' || selectedElement.locked || selectedElement.contextOnly || asset.kind !== 'image' || asset.availability === 'preview-only') return false
    const label = asset.label.replace(/\.[^.]+$/, '')
    commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? {
      ...element,
      name: label,
      assetId: asset.id,
      assetPath: asset.canonicalPath,
      stateAssets: undefined,
      confidence: 'manual' as const,
      provenance: `Replaced with project asset ${asset.canonicalPath}; hierarchy and geometry preserved.`,
    } : element) }))
    setToast(`Replaced ${selectedElement.name}; parent, anchors and geometry preserved`)
    return true
  }

  const addAsset = (asset: VisualAssetV1, x: number, y: number) => {
    if (!present || asset.availability === 'preview-only' || !['image', 'scene', 'font'].includes(asset.kind)) { setToast('This asset is reference-only'); return }
    if (asset.kind === 'font') {
      const id = nextId('text')
      const value: DesignElementV1 = {
        id, name: asset.label.replace(/\.[^.]+$/, ''), kind: 'text', godotType: 'Label', parentId: null, childIds: [], fontAssetId: asset.id,
        x: Math.round(clamp(x - 180, 0, present.viewport.width - 360)), y: Math.round(clamp(y - 34, 0, present.viewport.height - 68)), width: 360, height: 68,
        rotation: 0, opacity: 1, zIndex: 35, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('top-left'), text: '刀盾 · Typography', fontSize: 30, color: '#f7ead0',
        confidence: 'manual', provenance: `Uses project font ${asset.path}.`,
      }
      commit((design) => ({ ...design, elements: [...design.elements, value] })); setSelected(new Set([id])); setPrimary(id)
      return
    }
    const maximumWidth = Math.min(360, present.viewport.width * .32)
    const maximumHeight = Math.min(260, present.viewport.height * .32)
    const ratio = Math.min(1, maximumWidth / Math.max(1, asset.width ?? 180), maximumHeight / Math.max(1, asset.height ?? 120))
    const width = Math.max(40, Math.round((asset.width ?? 180) * ratio)); const height = Math.max(40, Math.round((asset.height ?? 120) * ratio))
    const id = nextId(asset.kind === 'scene' ? 'scene' : 'image')
    const states = asset.family ? familyStates.get(asset.family) : undefined
    const value: DesignElementV1 = {
      id, name: asset.label.replace(/\.[^.]+$/, ''), kind: states ? 'button' : asset.kind === 'scene' ? 'scene-instance' : 'image',
      godotType: states ? 'Button' : asset.kind === 'scene' ? 'Control' : asset.category === 'world' || asset.category === 'characters' ? 'Sprite2D' : 'TextureRect',
      parentId: null, childIds: [], assetId: asset.id, assetPath: asset.canonicalPath, x: Math.round(clamp(x - width / 2, 0, present.viewport.width - width)), y: Math.round(clamp(y - height / 2, 0, present.viewport.height - height)), width, height,
      rotation: 0, opacity: 1, zIndex: 35, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('top-left'), stretchMode: 'keep-aspect', stateAssets: states,
      confidence: 'manual', provenance: `Dragged from project asset ${asset.path}.`,
    }
    commit((design) => ({ ...design, elements: [...design.elements, value] })); setSelected(new Set([id])); setPrimary(id)
  }

  const exportDesign = async (send: boolean) => {
    if (!present || !projectId) return
    if (send && inputImageIds.length) { setError('Clear the existing conversation images before sending this design.'); return }
    if (send && inputDraft.trim() && !window.confirm('Replace the current unsent conversation draft with this UI Studio task?')) return
    setBusy(true); setError('')
    try {
      await flushAutosave()
      const currentDesign = presentRef.current
      if (!currentDesign) return
      const identity = saveIdentity.current
      const currentLayoutId = layoutIdRef.current
      const allIds = new Set<string>()
      for (const design of [initialDesign ?? currentDesign, currentDesign]) for (const element of design.elements) { if (element.assetId) allIds.add(element.assetId); if (element.fontAssetId) allIds.add(element.fontAssetId); Object.values(element.stateAssets ?? {}).forEach((id) => { if (id) allIds.add(id) }) }
      // UI previews are deliberately small and transport-friendly. Export
      // fetches exact source pixels into a short-lived map so target.png keeps
      // verifier-grade fidelity without retaining large data URLs in React.
      const exportAssets = new Map<string, string>()
      for (const id of allIds) { const result = await call<AssetThumbnailResponse>('asset.thumbnail', { projectId, assetId: id, full: true }); exportAssets.set(id, result.imageDataUrl) }
      const initialImageDataUrl = await renderPng(initialDesign ?? currentDesign, exportAssets)
      const targetImageDataUrl = await renderPng(currentDesign, exportAssets)
      if (saveIdentity.current !== identity) return
      const result = await call<ScreenDesignExportResult>('design.export', { projectId, layoutId: currentLayoutId, design: currentDesign, initialImageDataUrl, targetImageDataUrl })
      if (saveIdentity.current !== identity || presentRef.current !== currentDesign) return
      setExported(result); setLint(result.lint); setToast('Design contract exported')
      if (send) { await props.queueAgentMessage(result.agentPrompt); setToast('Implementation task queued for the project workspace') }
    } catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }

  const verify = async () => {
    if (!present || !projectId) return
    setBusy(true); setError('')
    try {
      await flushAutosave()
      const design = presentRef.current
      const identity = saveIdentity.current
      if (!design) return
      const result = await call<ScreenDesignVerifyResponse>('design.verify', { projectId, layoutId: layoutIdRef.current, design })
      if (saveIdentity.current !== identity || presentRef.current !== design) return
      setVerification(result); setToast(`Static verification: ${result.status}`)
    }
    catch (problem) { setError(message(problem)) } finally { setBusy(false) }
  }

  if (sceneLayout) return <SceneStudio projectId={projectId} layout={sceneLayout.layout} rendered={sceneLayout.rendered} call={call} queueAgentMessage={props.queueAgentMessage} onBack={sourceScene => { if (sourceScene) { setSceneToImport(sourceScene); setAllowCaptureScripts(false) } setSceneLayout(undefined); void refreshLayouts().catch(() => undefined) }} />

  if (loading && !projects.length) return <div className="gac-root"><div className="gac-empty"><div className="gac-loader" /><h2>Understanding your Godot project…</h2><p>Indexing visual systems without running project scripts.</p></div></div>
  if (projectId && loading && !present && (!suggestions.length || !catalog)) return <div className="gac-root"><div className="gac-empty"><div className="gac-loader" /><h2>Building the project visual map…</h2><p>Connecting scenes, asset families and static references. Project scripts stay off.</p></div></div>

  const responsiveClasses = layout === 'narrow' ? 'gac-compact gac-narrow' : `gac-${layout}`
  const selectedScene = scenes.find(scene => scene.path === sceneToImport)
  const canAlign = present?.elements.some(element => selected.has(element.id) && !element.locked && element.kind !== 'group') ?? false

  return <div ref={root} tabIndex={-1} onPointerDownCapture={event => { if (!(event.target as Element).closest('button, input, textarea, select, [contenteditable]')) root.current?.focus({ preventScroll: true }) }} className={`gac-root ${responsiveClasses} ${focusCanvas ? 'gac-focus' : ''}`} data-testid="asset-studio" data-layout={layout}>
    <header className="gac-header">
      <div className="gac-brand"><span className="gac-brand-mark">G</span><span><strong>UI Studio</strong><small>Design with the game you already have</small></span></div>
      <select className="gac-select gac-project" aria-label="Godot project" value={projectId} disabled={busy} onChange={(event) => void changeProject(event.target.value)}>
        <option value="">Select project…</option>{projects.map((project) => <option key={project.id} value={project.id}>{project.name}</option>)}
      </select>
      <span className="gac-spacer" />
      {present && (layout === 'wide' ? <>
        <button className="gac-button" type="button" disabled={!history?.past.length} onClick={() => setHistory((current) => current ? undoDesignHistory(current) : current)}>Undo</button>
        <button className="gac-button" type="button" disabled={!history?.future.length} onClick={() => setHistory((current) => current ? redoDesignHistory(current) : current)}>Redo</button>
        <button className="gac-button" type="button" onClick={() => fitCanvas()}>Fit viewport</button>
        <button className="gac-button" type="button" onClick={() => setFocusCanvas((value) => !value)}>{focusCanvas ? 'Exit focus' : 'Focus canvas'}</button>
        <button className="gac-button" type="button" disabled={busy || !lint?.canExport} onClick={() => void exportDesign(false)}>Export change package</button>
        <button className="gac-button gac-primary" type="button" disabled={busy || !lint?.canExport} title="Export a change package and ask the current Agent to apply it to the game" onClick={() => void exportDesign(true)}>Send to Agent</button>
      </> : <>
        <button className="gac-button" type="button" aria-expanded={drawer === 'assets'} onClick={() => setDrawer((current) => current === 'assets' ? undefined : 'assets')}>Assets</button>
        <button className="gac-button" type="button" aria-expanded={drawer === 'inspector'} onClick={() => setDrawer((current) => current === 'inspector' ? undefined : 'inspector')}>Inspect</button>
        <details className="gac-overflow" onToggle={event => { if (event.currentTarget.open) setDrawer(undefined) }}>
          <summary>More</summary>
          <div className="gac-overflow-menu">
            <button type="button" onClick={() => void changePage()}>Change page</button>
            <button type="button" disabled={!history?.past.length} onClick={() => setHistory((current) => current ? undoDesignHistory(current) : current)}>Undo</button>
            <button type="button" disabled={!history?.future.length} onClick={() => setHistory((current) => current ? redoDesignHistory(current) : current)}>Redo</button>
            <button type="button" onClick={() => fitCanvas()}>Fit viewport</button>
            <button type="button" onClick={() => fitElements(present.elements.filter((element) => element.visible && !element.contextOnly && element.kind !== 'group'))}>Fit content</button>
            <button type="button" disabled={!selected.size} onClick={() => fitElements(present.elements.filter((element) => selected.has(element.id)))}>Fit selection</button>
            <button type="button" onClick={() => setFocusCanvas((value) => !value)}>{focusCanvas ? 'Exit focus' : 'Focus canvas'}</button>
            <button type="button" disabled={busy || !lint?.canExport} onClick={() => void exportDesign(false)}>Export change package</button>
          </div>
        </details>
        <button className="gac-button gac-primary" type="button" disabled={busy || !lint?.canExport} title="Export a change package and ask the current Agent to apply it to the game" onClick={() => void exportDesign(true)}>{layout === 'narrow' ? 'Send' : 'Send to Agent'}</button>
      </>)}
    </header>

    {!projectId ? <div className="gac-empty"><div className="gac-empty-mark">◇</div><h2>Open a Godot workspace</h2><p>The selected workspace must contain a Godot 4 project within three directory levels.</p></div>
      : !present ? <main className="gac-welcome">
        <section className="gac-hero"><span className="gac-eyebrow">PROJECT VISUAL SYSTEM</span><h1>Build with your game’s assets and layouts.</h1><p>Open an existing layout, resume your work, or start a new screen with the project’s artwork.</p>
          <div className="gac-scan-summary"><span><strong>{catalog?.collections.find((item) => item.id === 'all')?.count ?? catalog?.total ?? 0}</strong> visual assets</span><span><strong>{layouts.length}</strong> shared layouts</span></div><p className="gac-help">Asset indexing does not run game scripts.</p>
        </section>
        <section className="gac-layout-actions" aria-label="Create or import layout">
          <article><span>＋</span><div><h2>New blank layout</h2><p>Start with the project viewport and place primitives or real game assets manually.</p></div><button className="gac-button gac-primary" type="button" disabled={busy} onClick={() => void createBlank()}>Create layout</button></article>
          <article><span>↳</span><div><h2>Open existing layout</h2><p>Import scene nodes directly, or capture a game whose layout is built by scripts.</p></div>
            <select aria-label="Scene to open" value={sceneToImport} disabled={busy} onChange={event => { setSceneToImport(event.target.value); setAllowCaptureScripts(false) }}><option value="">Choose scene…</option>{scenes.map(scene => <option key={scene.path} value={scene.path}>{scene.isMain ? '★ ' : ''}{scene.path.replace(/^res:\/\//, '')}{scene.runtimeBuilt ? ' · runtime-built' : ''}</option>)}</select>
            {!selectedScene?.runtimeBuilt && <button className="gac-button" type="button" disabled={busy || !sceneToImport || !status?.available} onClick={() => void importScene()}>Import</button>}
          </article>
          {selectedScene && <article className="gac-runtime-import"><span>▷</span><div><h2>{selectedScene.runtimeBuilt ? 'This layout is built at runtime' : 'Need the runtime layout?'}</h2><p>Capture a snapshot from a temporary game copy. Independent native nodes can be edited; custom drawing remains a locked reference.</p>
            <p><strong>Capture selected scene: {sceneToImport.replace(/^res:\/\//, '')}</strong></p>
            {selectedScene.suggestedScenes?.length ? <p className="gac-help">Referenced scenes you can select instead:</p> : null}
            {selectedScene.suggestedScenes?.map(scene => <button key={scene} type="button" className="gac-button" disabled={busy} onClick={() => { setSceneToImport(scene); setAllowCaptureScripts(false) }}>Select {scene.replace(/^res:\/\//, '')} instead</button>)}
            <label><input type="checkbox" checked={allowCaptureScripts} disabled={busy} onChange={event => setAllowCaptureScripts(event.target.checked)} />I trust this game and allow its scripts to run for capture</label>
            <label>Capture after (seconds)<input aria-label="Capture delay" type="number" min="1" max="15" value={captureDelay} disabled={busy} onChange={event => setCaptureDelay(Number(event.target.value))} /></label>
            <div className="gac-capture-action"><button className="gac-button gac-primary" type="button" disabled={busy || status?.canCapture === false || !allowCaptureScripts || !status?.available || !Number.isFinite(captureDelay) || captureDelay < 1 || captureDelay > 15} onClick={() => void captureScene()}>Capture layout</button><span>{status?.canCapture === false ? 'Only the machine owner can run game scripts for capture.' : !status?.available ? 'Godot 4 is required for capture.' : !allowCaptureScripts ? 'Tick the trust box to enable capture.' : captureDelay < 1 || captureDelay > 15 ? 'Choose a delay from 1 to 15 seconds.' : `Ready to capture ${sceneToImport.replace(/^res:\/\//, '')}.`}</span></div>
          </div></article>}
          {busy && <div className="gac-capture-action" role="status"><span>{captureCancelling ? 'Stopping the game and cleaning temporary files' : captureProgress || 'Preparing the layout…'}</span>{captureJobId && <button className="gac-button" type="button" disabled={captureCancelling} onClick={() => void cancelCapture()}>{captureCancelling ? 'Cancelling…' : 'Cancel capture'}</button>}</div>}
        </section>
        {layouts.length > 0 && <section className="gac-layout-library" aria-label="Shared project layouts"><div className="gac-section-title"><div><span className="gac-eyebrow">SHARED WITH THE PROJECT</span><h2>Saved layouts</h2></div><small>Versioned JSON in .ui-studio/layouts</small></div><div>{layouts.map(item => <button type="button" key={item.id} disabled={busy} onClick={() => void openSavedLayout(item)}><span>{item.kind === 'scene-patch' ? 'S' : 'D'}</span><strong>{item.name}</strong><small>{item.scenePath ?? (item.kind === 'scene-patch' ? 'Existing scene' : 'New screen')} · {item.legacy ? 'local draft' : `r${item.revision}`}</small></button>)}</div></section>}
        <section className="gac-recommendations" aria-label="Recommended design pages">
          {suggestions.map((suggestion, index) => <article className={`gac-page-card ${index === 0 ? 'gac-page-featured' : ''}`} key={suggestion.id}>
            <div className="gac-page-preview">{suggestion.heroAssetIds.slice(0, 4).map((id) => thumbnails.get(id) ? <img key={id} src={thumbnails.get(id)} alt="" /> : <span key={id} className="gac-preview-placeholder" />)}<span className="gac-confidence">{suggestion.confidence} confidence</span></div>
            <div className="gac-page-body"><div className="gac-page-title"><h2>{suggestion.title}</h2>{index === 0 && <span>Best match</span>}</div><p>{suggestion.description}</p><div className="gac-reason"><strong>Why this page</strong>{suggestion.reason}</div><div className="gac-chain">{suggestion.referenceChain.map((part, chainIndex) => <React.Fragment key={`${part}-${chainIndex}`}><code>{part}</code>{chainIndex < suggestion.referenceChain.length - 1 && <span>→</span>}</React.Fragment>)}</div><button className="gac-button gac-primary gac-create" type="button" disabled={busy} onClick={() => void createDesign(suggestion)}>{busy ? 'Opening canvas…' : 'Open editable draft'}</button><small className="gac-autosave-note">Creates a deterministic first draft once, then resumes your autosaved design.</small></div>
          </article>)}
        </section>
      </main>
        : <><div className="gac-workspace">
          <button className={`gac-backdrop ${drawer ? 'is-visible' : ''}`} type="button" aria-label="Close drawer" onClick={() => setDrawer(undefined)} />
          <aside className={`gac-assets ${drawer === 'assets' ? 'is-open' : ''}`} aria-label="Project assets">
            <div className="gac-panel-head"><div><span className="gac-eyebrow">ASSET LIBRARY</span><h2>{libraryTab === 'library' ? 'Project visuals' : 'Layout layers'}</h2></div><button className="gac-drawer-close" type="button" aria-label="Close panel" onClick={() => setDrawer(undefined)}>×</button></div>
            <div className="gac-library-tabs" role="tablist" aria-label="Asset sidebar"><button type="button" role="tab" aria-selected={libraryTab === 'library'} aria-controls="gac-library" onClick={() => setLibraryTab('library')}>Library</button><button type="button" role="tab" aria-selected={libraryTab === 'layers'} aria-controls="gac-layers" onClick={() => setLibraryTab('layers')}>Layers</button></div>
            {libraryTab === 'layers' ? <div className="gac-layer-panel" role="tabpanel" id="gac-layers" aria-label="Layers"><div className="gac-layer-list">{[...present.elements].sort((a, b) => b.zIndex - a.zIndex).map((element) => <button type="button" key={element.id} className={`${selected.has(element.id) ? 'is-selected' : ''} ${element.visible ? '' : 'is-hidden'}`} onClick={(event) => chooseElement(element.id, event.shiftKey)}><span>{element.locked ? '▣' : element.kind === 'group' ? '▱' : element.kind === 'text' ? 'T' : '◇'}</span><strong>{element.name}</strong><small>{element.visible ? element.godotType : 'Hidden'}</small></button>)}</div></div> : <div className="gac-library-content" role="tabpanel" id="gac-library" aria-label="Library">
            <label className="gac-search"><span>⌕</span><input value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Search art, scenes, states…" aria-label="Search visual assets" /></label>
            <div className="gac-collections" aria-label="Asset collections">{(catalog?.collections ?? []).filter((collection) => collection.count > 0).map((collection) => <button key={collection.id} type="button" className={category === collection.id ? 'is-active' : ''} onClick={() => setCategory(collection.id)}><span>{CATEGORY_LABELS[collection.id] ?? collection.label}</span><small>{collection.count}</small></button>)}</div>
            <div className="gac-assets-meta"><span>{CATEGORY_LABELS[category] ?? category}</span><strong>{catalog?.total ?? 0}</strong></div>
            {failedThumbnails.size > 0 && <button className="gac-button gac-retry-previews" type="button" onClick={() => setFailedThumbnails(new Set())}>Retry {failedThumbnails.size} failed previews</button>}
            {selectedElement?.kind === 'image' && !selectedElement.locked && !selectedElement.contextOnly && <div className="gac-replace-hint"><strong>Replace {selectedElement.name}</strong><span>Double-click an image to preserve its group, anchors and exact geometry.</span></div>}
            <div className="gac-asset-grid">{displayAssets.map((asset) => {
              const stateCount = asset.family ? Object.keys(familyStates.get(asset.family) ?? {}).length : 0
              return <button className="gac-asset-card" type="button" key={asset.id} draggable={asset.availability !== 'preview-only'} onDragStart={(event) => event.dataTransfer.setData('application/x-godot-asset', asset.id)} onDoubleClick={() => present && (replaceSelectedAsset(asset) || addAsset(asset, present.viewport.width / 2, present.viewport.height / 2))} title={`${asset.path}\n${asset.width ?? '?'}×${asset.height ?? '?'} · used ${asset.usageCount} times${selectedElement?.kind === 'image' ? `\nDouble-click to replace ${selectedElement.name}` : ''}`}>
                <span className="gac-thumb">{asset.kind === 'font' ? <span aria-hidden="true">Aa</span> : failedThumbnails.has(asset.id) ? <span className="gac-thumb-state">Preview unavailable</span> : thumbnails.get(asset.id) ? <img src={thumbnails.get(asset.id)} alt="" onError={() => failThumbnail(asset.id)} /> : <><span className="gac-shimmer" /><span className="gac-thumb-state">Loading preview…</span></>}{asset.availability === 'preview-only' && <span className="gac-readonly">Preview</span>}</span>
                <span className="gac-asset-copy"><strong>{asset.label.replace(/\.[^.]+$/, '')}</strong><small>{asset.width && asset.height ? `${asset.width}×${asset.height}` : asset.kind}{stateCount > 1 ? ` · ${stateCount} states` : ''}</small></span>
              </button>
            })}</div>
            {!displayAssets.length && <div className="gac-panel-empty">No visual assets match this collection and search.</div>}
            </div>}
          </aside>

          <main ref={canvasShell} className={`gac-canvas-shell ${panDrag ? 'is-panning' : ''}`} onWheel={(event) => {
            if (event.ctrlKey || event.metaKey || event.altKey) {
              event.preventDefault(); autoFit.current = false
              setZoom((value) => clamp(value * Math.exp(-event.deltaY * .0016), .12, 2))
            } else {
              autoFit.current = false; setPan((value) => ({ x: value.x - event.deltaX, y: value.y - event.deltaY }))
            }
          }} onDragOver={(event) => event.preventDefault()} onDrop={(event) => {
            event.preventDefault(); if (!present) return
            const id = event.dataTransfer.getData('application/x-godot-asset'); const asset = assetsById.get(id)
            const rect = event.currentTarget.getBoundingClientRect(); if (asset) addAsset(asset, (event.clientX - rect.left - pan.x) / zoom, (event.clientY - rect.top - pan.y) / zoom)
          }} onPointerDown={(event) => {
            if (event.button === 1 || event.altKey) { event.preventDefault(); autoFit.current = false; setPanDrag({ clientX: event.clientX, clientY: event.clientY, x: pan.x, y: pan.y }); return }
            setSelected(new Set()); setPrimary(undefined)
          }}>
            <div className="gac-canvas-topline" onPointerDown={(event) => event.stopPropagation()}><span><i /> Editing <strong>{present.name}</strong></span><span>Background locked · {present.viewport.width}×{present.viewport.height}</span><span className={`gac-save-state is-${saveState}`} aria-live="polite">{saveState === 'pending' ? 'Unsaved changes' : saveState === 'saving' ? 'Saving…' : saveState === 'error' ? 'Save failed' : 'Autosaved'}</span><button type="button" onClick={() => void changePage()}>Change page</button></div>
            {selected.size > 0 && <div className="gac-selection-tools" onPointerDown={(event) => event.stopPropagation()}>
              <span>{selected.size} selected</span>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('left')} title="Align left; a single item aligns to the viewport">Left</button>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('center-x')} title="Align horizontal centers; a single item aligns to the viewport">Center H</button>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('right')} title="Align right; a single item aligns to the viewport">Right</button>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('top')} title="Align top; a single item aligns to the viewport">Top</button>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('center-y')} title="Align vertical centers; a single item aligns to the viewport">Center V</button>
              <button type="button" disabled={!canAlign} onClick={() => alignSelected('bottom')} title="Align bottom; a single item aligns to the viewport">Bottom</button>
              <button type="button" disabled={selected.size < 3} onClick={() => distributeSelected('x')} title="Distribute horizontally">Distribute H</button>
              <button type="button" disabled={selected.size < 3} onClick={() => distributeSelected('y')} title="Distribute vertically">Distribute V</button>
              <button type="button" disabled={selected.size < 2} onClick={groupSelected}>Group</button>
              <button type="button" disabled={!selectedElement || selectedElement.kind !== 'group'} onClick={ungroupSelected}>Ungroup</button>
            </div>}
            <div className="gac-canvas-transform" style={{ width: present.viewport.width, height: present.viewport.height, transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})` }}>
              <div className="gac-artboard" style={{ width: present.viewport.width, height: present.viewport.height }}>
                {present.elements.filter((element) => element.visible && element.kind !== 'group').sort((a, b) => a.zIndex - b.zIndex).map((element) => {
                  const start = drag?.start.get(element.id)
                  const x = start && drag?.mode === 'move' ? start.x + interaction.x : element.x
                  const y = start && drag?.mode === 'move' ? start.y + interaction.y : element.y
                  const width = start && drag?.mode === 'resize' && drag.primary === element.id ? Math.max(8, start.width + interaction.x) : element.width
                  const height = start && drag?.mode === 'resize' && drag.primary === element.id ? Math.max(8, start.height + interaction.y) : element.height
                  const assetId = element.kind === 'button' ? element.stateAssets?.normal ?? element.assetId : element.assetId
                  return <div key={element.id} className={`gac-design-element ${selected.has(element.id) ? 'is-selected' : ''} ${element.locked ? 'is-locked' : ''}`} style={{ left: x, top: y, width, height, opacity: element.opacity, zIndex: element.zIndex, transform: `rotate(${element.rotation}deg)` }} onPointerDown={(event) => { movedPointer.current = false; if (element.locked) event.stopPropagation(); else startInteraction(event, element.id, 'move') }} onClick={(event) => { event.stopPropagation(); if (!movedPointer.current) chooseElement(element.id, event.shiftKey) }}>
                    {assetId && thumbnails.get(assetId) ? <img src={thumbnails.get(assetId)} alt="" onError={() => failThumbnail(assetId)} className={`gac-element-image is-${element.stretchMode ?? 'scale'}`} /> : assetId ? <span className="gac-image-placeholder"><strong>{element.name}</strong>{failedThumbnails.has(assetId) ? 'Preview unavailable · retry in Library' : 'Loading image…'}</span> : element.kind === 'rectangle' || element.kind === 'panel' || element.kind === 'button' ? <span className={`gac-primitive gac-primitive-${element.kind}`} style={{ background: element.backgroundColor }} /> : null}
                    {element.text && <span className="gac-element-text" style={{ color: element.color, fontSize: element.fontSize, fontFamily: element.fontAssetId ? `"${fontFamily(element.fontAssetId)}", system-ui, sans-serif` : undefined }}>{element.text}</span>}
                    {selected.has(element.id) && !element.locked && <><span className="gac-selection-label">{element.name}</span><button className="gac-resize-handle" type="button" aria-label={`Resize ${element.name}`} onPointerDown={(event) => startInteraction(event, element.id, 'resize')} /></>}
                    {element.locked && <span className="gac-lock">Locked context</span>}
                  </div>
                })}
                {present.elements.filter((element) => element.visible && element.kind === 'group' && selected.has(element.id)).map((element) => {
                  const start = drag?.start.get(element.id)
                  const x = start && drag?.mode === 'move' ? start.x + interaction.x : element.x
                  const y = start && drag?.mode === 'move' ? start.y + interaction.y : element.y
                  return <div key={`group-overlay-${element.id}`} className="gac-design-group is-selected" style={{ left: x, top: y, width: element.width, height: element.height }} onPointerDown={(event) => startInteraction(event, element.id, 'move')} onClick={(event) => { event.stopPropagation(); if (!movedPointer.current) chooseElement(element.id, event.shiftKey) }}>
                    <span className="gac-selection-label">{element.name} group · drag to move all</span>
                  </div>
                })}
                <div className="gac-safe-area" style={{ left: present.safeArea.left, top: present.safeArea.top, width: present.safeArea.right - present.safeArea.left, height: present.safeArea.bottom - present.safeArea.top }} />
                {guides.x !== undefined && <span className="gac-guide is-vertical" style={{ left: guides.x }} />}
                {guides.y !== undefined && <span className="gac-guide is-horizontal" style={{ top: guides.y }} />}
              </div>
            </div>
            <div className="gac-canvas-actions" onPointerDown={(event) => event.stopPropagation()}><button type="button" aria-label="Zoom out" onClick={() => { autoFit.current = false; setZoom((value) => clamp(value - .08, .12, 2)) }}>−</button><span>{Math.round(zoom * 100)}%</span><button type="button" aria-label="Zoom in" onClick={() => { autoFit.current = false; setZoom((value) => clamp(value + .08, .12, 2)) }}>+</button><button type="button" onClick={() => fitCanvas()}>Fit viewport</button><button type="button" onClick={() => fitElements(present.elements.filter((element) => element.visible && !element.contextOnly && element.kind !== 'group'))}>Fit content</button><button type="button" disabled={!selected.size} onClick={() => fitElements(present.elements.filter((element) => selected.has(element.id)))}>Fit selection</button></div>
            <div className="gac-add-bar" onPointerDown={(event) => event.stopPropagation()}><span>{addingPrimitive ? 'Loading states' : 'Add'}</span><button type="button" disabled={addingPrimitive} onClick={() => void addPrimitive('text')}>Text</button><button type="button" disabled={addingPrimitive} onClick={() => void addPrimitive('panel')}>Panel</button><button type="button" disabled={addingPrimitive} aria-busy={addingPrimitive} onClick={() => void addPrimitive('button')}>{addingPrimitive ? 'Adding…' : 'Button'}</button><button type="button" disabled={addingPrimitive} onClick={() => void addPrimitive('rectangle')}>Rectangle</button></div>
            {busy && <div className="gac-busy" onPointerDown={(event) => event.stopPropagation()}><div className="gac-loader" />Preparing a faithful design package…</div>}
          </main>

          <aside className={`gac-inspector ${drawer === 'inspector' ? 'is-open' : ''}`} aria-label="Design inspector">
            <div className="gac-panel-head"><div><span className="gac-eyebrow">INSPECTOR</span><h2>{selectedElement?.name ?? 'Design overview'}</h2></div><button className="gac-drawer-close" type="button" aria-label="Close panel" onClick={() => setDrawer(undefined)}>×</button></div>
            {selectedElement ? <>
              <div className="gac-inspector-kind"><span>{selectedElement.godotType}</span><code>{selectedElement.assetPath ?? selectedElement.kind}</code></div>
              <fieldset className="gac-editable-fields" disabled={selectedElement.locked || selectedElement.contextOnly}><div className="gac-inspector-section"><h3>Layout</h3><div className="gac-property-grid">{(['x', 'y', 'width', 'height'] as const).map((key) => <label key={key}><span>{key.toUpperCase()}</span><input type="number" value={Math.round(selectedElement[key])} disabled={selectedElement.kind === 'group' && (key === 'width' || key === 'height')} title={selectedElement.kind === 'group' && (key === 'width' || key === 'height') ? 'Group size follows its children' : undefined} onChange={(event) => updateSelectedLayout(key, Number(event.target.value))} /></label>)}</div>{selectedElement.kind === 'group' && <p className="gac-help">Drag this outline or edit X/Y to move every child together. Group size follows its contents.</p>}<div className="gac-property-grid"><label><span>ROTATE</span><input type="number" value={selectedElement.rotation} disabled={selectedElement.kind === 'group'} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, rotation: Number(event.target.value) } : element) }))} /></label><label><span>Z INDEX</span><input type="number" value={selectedElement.zIndex} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, zIndex: Math.round(Number(event.target.value)) } : element) }))} /></label></div><label className="gac-field"><span>Opacity · {Math.round(selectedElement.opacity * 100)}%</span><input type="range" min="0" max="1" step="0.05" value={selectedElement.opacity} disabled={selectedElement.kind === 'group'} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, opacity: Number(event.target.value) } : element) }))} /></label><label className="gac-field"><span>Anchor preset</span><select value={selectedElement.anchors.preset} disabled={selectedElement.kind === 'group'} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, anchors: defaultAnchors(event.target.value as DesignElementV1['anchors']['preset']) } : element) }))}>{['top-left', 'top-center', 'top-right', 'center', 'bottom-left', 'bottom-center', 'bottom-right', 'full-rect'].map((value) => <option key={value}>{value}</option>)}</select></label>{(selectedElement.assetId || selectedElement.stateAssets?.normal) && <label className="gac-field"><span>Image sizing</span><select value={selectedElement.stretchMode ?? 'scale'} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, stretchMode: event.target.value as DesignElementV1['stretchMode'] } : element) }))}><option value="keep-aspect">Fit inside</option><option value="keep-aspect-covered">Crop to fill</option><option value="scale">Stretch</option><option value="tile">Tile</option></select></label>}</div>
              {(selectedElement.text !== undefined || selectedElement.kind === 'text' || selectedElement.kind === 'button') && <div className="gac-inspector-section"><h3>Content</h3><label className="gac-field"><span>Text</span><input value={selectedElement.text ?? ''} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, text: event.target.value } : element) }))} /></label><div className="gac-property-grid"><label><span>Size</span><input type="number" min="1" value={selectedElement.fontSize ?? 18} onChange={(event) => { const value = Number(event.target.value); commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, fontSize: Number.isFinite(value) ? Math.max(1, value) : 1 } : element) })) }} /></label><label><span>Color</span><input type="color" value={(selectedElement.color ?? '#f7ead0').slice(0, 7)} onChange={(event) => commit((design) => ({ ...design, elements: design.elements.map((element) => element.id === selectedElement.id ? { ...element, color: event.target.value } : element) }))} /></label></div></div>}
              </fieldset><div className="gac-inspector-section"><h3>Intent</h3><p className="gac-provenance">{selectedElement.provenance}</p><span className={`gac-quality gac-${selectedElement.confidence}`}>{selectedElement.confidence}</span></div>
              <div className="gac-inspector-actions"><button type="button" disabled={selectedElement.contextOnly} onClick={() => commit((design) => { const affected = expandDesignSelection(design.elements, selected); return { ...design, elements: design.elements.map((element) => affected.has(element.id) ? { ...element, visible: !selectedElement.visible } : element) } })}>{selectedElement.visible ? 'Hide' : 'Show'}</button><button type="button" disabled={selectedElement.contextOnly} onClick={() => commit((design) => { const affected = expandDesignSelection(design.elements, selected); return { ...design, elements: design.elements.map((element) => affected.has(element.id) ? { ...element, locked: !selectedElement.locked } : element) } })}>{selectedElement.locked ? 'Unlock' : 'Lock'}</button><button type="button" onClick={duplicateSelected}>Duplicate</button><button type="button" className="is-danger" disabled={selectedElement.locked} onClick={removeSelected}>Delete</button></div>
            </> : <>
              <div className="gac-inspector-section"><h3>Implementation target</h3><label className="gac-field"><span>Existing or new .tscn</span><input value={present.createScenePath ?? present.targetScene ?? ''} onChange={(event) => commit((design) => ({ ...design, targetScene: undefined, createScenePath: event.target.value }))} placeholder="Scenes/UI/GameplayHUDDesign.tscn" /></label><p className="gac-help">Runtime-built screens should be extracted into a serialized scene so the Agent cannot scatter layout constants through scripts.</p></div>
              <div className="gac-inspector-section"><h3>Static design check</h3><div className="gac-lint-summary"><strong className={lint?.canExport ? 'is-pass' : 'is-fail'}>{lint?.canExport ? 'Ready to hand off' : 'Needs attention'}</strong><span>{lint?.errorCount ?? 0} errors · {lint?.warningCount ?? 0} warnings</span></div><div className="gac-lint-list">{lint?.issues.slice(0, 5).map((issue) => <button type="button" key={issue.id} className={`is-${issue.severity}`} onClick={() => { const id = issue.elementIds[0]; if (id) chooseElement(id, false) }}><strong>{issue.code.replaceAll('_', ' ')}</strong><span>{issue.message}</span></button>)}</div></div>
            </>}
            {exported && <div className="gac-inspector-section gac-exported"><h3>Exported change package</h3><p className="gac-help">Files are ready. Send to Agent asks it to apply the design to the game.</p><code title={exported.directory}>{exported.directory.replace(/^.*[\\/]\.ui-studio[\\/]/, '.ui-studio/')}</code><button type="button" onClick={() => void copyExportPath(exported.directory)}>Copy full path</button><button type="button" disabled={busy} onClick={() => void verify()}>Verify Agent result</button>{verification && <><p className={`is-${verification.status}`}>{verification.status.toUpperCase()} · {Math.round(verification.structureCoverage * 100)}% structure · {Math.round(verification.layoutCoverage * 100)}% layout · {Math.round(verification.assetCoverage * 100)}% assets{verification.screenshotSimilarity !== undefined ? ` · ${(verification.screenshotSimilarity * 100).toFixed(1)}% screenshot` : ''}</p>{verification.issues.length > 0 && <ol className="gac-verification-issues" role="list" aria-label="Verification issues">{verification.issues.map(issue => <li key={issue.id} className={`is-${issue.severity}`}><strong>{issue.code.replaceAll('_', ' ')}</strong><span>{issue.message}</span></li>)}</ol>}{verification.notes.slice(0, 2).map((note) => <small key={note}>{note}</small>)}</>}</div>}
          </aside>
        </div>{conflict && <div className="gac-conflict" role="alert"><strong>Another editor saved this layout.</strong><span>Your local changes were not overwritten.</span><button type="button" onClick={() => void loadSharedScreen().catch(problem => setError(message(problem)))}>Load shared version</button><button type="button" onClick={() => void saveScreenCopy().catch(problem => setError(message(problem)))}>Save local as copy</button></div>}</>}

    {error && <div className="gac-toast is-error" role="alert"><span>{error}</span><button type="button" onClick={() => setError('')}>Dismiss</button></div>}
    {toast && !error && <div className="gac-toast" role="status">{toast}</div>}
    {!status?.available && status && <div className="gac-godot-note">Asset Canvas is available. Godot scene thumbnails are limited because {status.error?.message ?? 'Godot 4 is unavailable'}.</div>}
  </div>
}
